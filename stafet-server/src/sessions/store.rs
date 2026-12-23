//! The sessions table, as functions other features call: tasks sees a
//! session on each claim poll and renewal, identity ends an account's
//! sessions when the account goes.

use std::collections::{BTreeMap, BTreeSet};

use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_core::{SESSION_TIMEOUT_SECS, session_is_live};
use stafet_kernel::{Error, Result};
use stafet_proto::{
    AgentPattern, ErrorCode, Id, IdKind, Principal, Timestamp,
    api::identity::{OpenSession, Session},
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::access::tokens;

/// A sighting is recorded at most this often per session, however often
/// it polls.
const SEEN_EVERY_SECS: f64 = 10.0;

fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored session: {e}"))
}

/// What [`runs`] reads: the agents a session named, its patterns, and what
/// its account owns at this moment, if there is a pattern to match.
macro_rules! runs {
    () => {
        "agents, patterns,
         case when patterns = '{}' then '{}'
              else coalesce((select array_agg(a.name order by a.name) from agents a
                             where a.owner = sessions.account), '{}') end as owned"
    };
}

/// Whether a session could run one of the agents in `$1`; [`runs`] tells.
macro_rules! runs_any {
    () => {
        "(agents && $1 or (patterns <> '{}' and account in
                           (select a.owner from agents a where a.name = any($1))))"
    };
}

fn parsed<T: std::str::FromStr<Err: std::fmt::Display>>(r: &PgRow, column: &str) -> Result<Vec<T>> {
    let l = r.get::<Vec<String>, _>(column);
    l.iter()
        .map(|a| a.parse())
        .collect::<Result<_, _>>()
        .map_err(stored)
}

/// The agents a session runs: those it named, and those of `owned` that one
/// of its patterns matches.
pub fn select(
    named: &[Principal],
    patterns: &[AgentPattern],
    owned: Vec<Principal>,
) -> Vec<Principal> {
    let mut out = named.to_vec();
    out.extend(
        owned
            .into_iter()
            .filter(|a| !named.contains(a) && patterns.iter().any(|p| p.matches(a))),
    );
    out
}

/// The agents the session in `r` runs now.
fn runs(r: &PgRow) -> Result<Vec<Principal>> {
    let (named, patterns) = (parsed(r, "agents")?, parsed(r, "patterns")?);
    Ok(select(&named, &patterns, parsed(r, "owned")?))
}

macro_rules! columns {
    () => {
        concat!(
            "id, account, ",
            runs!(),
            ", slots, labels, credentials, started_at, seen_at, ended_at, ended,
         extract(epoch from now() - seen_at)::float8 as idle"
        )
    };
}

fn from_row(r: &PgRow) -> Result<Session> {
    let ended_at: Option<OffsetDateTime> = r.get("ended_at");
    let live = session_is_live(ended_at.is_some(), r.get("idle"), SESSION_TIMEOUT_SECS);
    Ok(Session {
        id: Id::from_uuid(IdKind::Session, r.get("id")).map_err(stored)?,
        account: r.get::<String, _>("account").parse().map_err(stored)?,
        agents: runs(r)?,
        patterns: parsed(r, "patterns")?,
        slots: u32::try_from(r.get::<i32, _>("slots")).unwrap_or(0),
        labels: serde_json::from_value(r.get("labels"))?,
        credentials: serde_json::from_value(r.get("credentials"))?,
        started_at: Timestamp::new(r.get::<OffsetDateTime, _>("started_at")),
        seen_at: Timestamp::new(r.get::<OffsetDateTime, _>("seen_at")),
        ended_at: ended_at.map(Timestamp::new),
        ended: r.get("ended"),
        live,
    })
}

/// Opens a session for `account`. The caller checked the request.
pub async fn open(
    conn: &mut PgConnection,
    account: &Principal,
    req: &OpenSession,
) -> Result<Session> {
    let id = Uuid::now_v7();
    let (named, patterns): (Vec<_>, Vec<_>) = req.agents.iter().partition(|p| p.exact().is_some());
    let text = |l: Vec<&AgentPattern>| l.iter().map(ToString::to_string).collect::<Vec<_>>();
    let row = sqlx::query(concat!(
        "insert into sessions (id, account, agents, slots, labels, credentials, fetches, patterns)
         values ($1, $2, $3, $4, $5, $6, $7, $8)
         returning ",
        columns!()
    ))
    .bind(id)
    .bind(account.to_string())
    .bind(text(named))
    .bind(i32::try_from(req.slots).unwrap_or(i32::MAX))
    .bind(serde_json::to_value(&req.labels)?)
    .bind(serde_json::to_value(&req.credentials)?)
    .bind(req.fetches)
    .bind(text(patterns))
    .fetch_one(conn)
    .await?;
    from_row(&row)
}

/// A session, ended or not.
pub async fn get(conn: &mut PgConnection, id: Id) -> Result<Option<Session>> {
    let row = sqlx::query(concat!(
        "select ",
        columns!(),
        " from sessions where id = $1"
    ))
    .bind(id.uuid())
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// The sessions of `account`, or every one; ended ones only on request.
/// Newest first.
pub async fn list(
    conn: &mut PgConnection,
    account: Option<&Principal>,
    ended: bool,
) -> Result<Vec<Session>> {
    let rows = sqlx::query(concat!(
        "select ",
        columns!(),
        " from sessions
         where ($1::text is null or account = $1) and ($2 or ended_at is null)
         order by started_at desc, id desc limit 1000"
    ))
    .bind(account.map(ToString::to_string))
    .bind(ended)
    .fetch_all(conn)
    .await?;
    rows.iter().map(from_row).collect()
}

/// The credential names a runner stated, by the agents they are for.
#[derive(Debug, Clone, Default)]
pub struct Stated(BTreeMap<AgentPattern, Vec<String>>);

impl Stated {
    fn read(r: &PgRow) -> Result<Self> {
        Ok(Self(serde_json::from_value(r.get("credentials"))?))
    }

    pub fn of(&self, agent: &Principal) -> BTreeSet<String> {
        let mine = self.0.iter().filter(|(p, _)| p.matches(agent));
        mine.flat_map(|(_, names)| names.iter().cloned()).collect()
    }
}

/// What a sighting found.
#[derive(Debug, Clone)]
pub struct Seen {
    pub account: Principal,
    /// Those it runs now.
    pub agents: Vec<Principal>,
    /// Those it named, whatever the account owns.
    pub named: Vec<Principal>,
    pub patterns: Vec<AgentPattern>,
    pub slots: u32,
    /// The credential names the runner stated, per agent.
    pub credentials: Stated,
    /// It can also fetch from the credential store.
    pub fetches: bool,
}

/// A sighting of `id`, for `account`'s claim poll: records it, and brings
/// back a session that was ended only for not being seen. `None` if the
/// session is not `account`'s or was ended on purpose.
pub async fn see(conn: &mut PgConnection, id: Id, account: &Principal) -> Result<Option<Seen>> {
    let row = sqlx::query(concat!(
        "update sessions set seen_at = now(), ended_at = null, ended = null
         where id = $1 and account = $2 and (ended_at is null or ended = 'not seen')
           and (ended_at is not null or seen_at < now() - make_interval(secs => $3))
         returning ",
        runs!(),
        ", slots, credentials, fetches"
    ))
    .bind(id.uuid())
    .bind(account.to_string())
    .bind(SEEN_EVERY_SECS)
    .fetch_optional(&mut *conn)
    .await?;
    let row = match row {
        Some(r) => r,
        // Seen a moment ago, or not usable: read it to tell which.
        None => match sqlx::query(concat!(
            "select ",
            runs!(),
            ", slots, credentials, fetches from sessions
             where id = $1 and account = $2 and ended_at is null"
        ))
        .bind(id.uuid())
        .bind(account.to_string())
        .fetch_optional(conn)
        .await?
        {
            Some(r) => r,
            None => return Ok(None),
        },
    };
    Ok(Some(Seen {
        account: account.clone(),
        agents: runs(&row)?,
        named: parsed(&row, "agents")?,
        patterns: parsed(&row, "patterns")?,
        slots: u32::try_from(row.get::<i32, _>("slots")).unwrap_or(0),
        fetches: row.get("fetches"),
        credentials: Stated::read(&row)?,
    }))
}

/// Which of `names` have a live session whose stated credentials fill
/// `needs`. One query for all of them, however many agents.
pub async fn fillers(
    conn: &mut PgConnection,
    names: &[String],
    needs: &[&str],
) -> Result<std::collections::HashSet<String>> {
    let stored = crate::credentials::usable(conn, names).await?;
    let rows = sqlx::query(concat!(
        "select credentials, fetches, ",
        runs!(),
        ", extract(epoch from now() - seen_at)::float8 as idle
         from sessions where ended_at is null and ",
        runs_any!()
    ))
    .bind(names)
    .fetch_all(conn)
    .await?;
    let mut out = std::collections::HashSet::new();
    for r in &rows {
        if !session_is_live(false, r.get("idle"), SESSION_TIMEOUT_SECS) {
            continue;
        }
        let held = Stated::read(r)?;
        for agent in runs(r)? {
            let mut stated = held.of(&agent);
            let agent = agent.to_string();
            if r.get::<bool, _>("fetches") {
                stated.extend(stored.get(&agent).into_iter().flatten().cloned());
            }
            if names.contains(&agent)
                && stafet_proto::credentials::missing(needs.iter().copied(), &stated).is_empty()
            {
                out.insert(agent);
            }
        }
    }
    Ok(out)
}

/// The capacity of each of `names`: the slots of the live sessions that run
/// it ([`stafet_core::capacity`]). One query for all of them, however many
/// agents; liveness is the rule's, from each session's idle time by the
/// database's clock. Absent means none.
pub async fn capacities(
    conn: &mut PgConnection,
    names: &[String],
) -> Result<std::collections::HashMap<String, u32>> {
    let rows = sqlx::query(concat!(
        "select ",
        runs!(),
        ", slots, extract(epoch from now() - seen_at)::float8 as idle
         from sessions where ended_at is null and ",
        runs_any!()
    ))
    .bind(names)
    .fetch_all(conn)
    .await?;
    let mut loaded = Vec::with_capacity(rows.len());
    for r in &rows {
        loaded.push((
            runs(r)?,
            u32::try_from(r.get::<i32, _>("slots")).unwrap_or(0),
            r.get::<f64, _>("idle"),
        ));
    }
    let sessions: Vec<_> = loaded
        .iter()
        .map(
            |(agents, slots, idle)| stafet_core::capacity::SessionSlots {
                agents,
                slots: *slots,
                ended: false,
                idle_secs: *idle,
            },
        )
        .collect();
    let mut out = std::collections::HashMap::new();
    for name in names {
        let Ok(p) = name.parse::<Principal>() else {
            continue;
        };
        let n = stafet_core::capacity::capacity(&p, &sessions);
        if n > 0 {
            out.insert(name.clone(), n);
        }
    }
    Ok(out)
}

/// A sighting of `id` through a lease renewal. No effect on a session that
/// was ended on purpose.
pub async fn touch(conn: &mut PgConnection, id: Id) -> Result<()> {
    sqlx::query(
        "update sessions set seen_at = now(), ended_at = null, ended = null
         where id = $1 and (ended_at is null or ended = 'not seen')
           and (ended_at is not null or seen_at < now() - make_interval(secs => $2))",
    )
    .bind(id.uuid())
    .bind(SEEN_EVERY_SECS)
    .execute(conn)
    .await?;
    Ok(())
}

/// Ends `id` on purpose, and revokes the attempt tokens held through it,
/// so what it was running stops at its next request. False if it was
/// already ended on purpose.
pub async fn end(conn: &mut PgConnection, id: Id, why: &str) -> Result<bool> {
    let n = sqlx::query(
        "update sessions set ended_at = coalesce(ended_at, now()), ended = $2
         where id = $1 and (ended_at is null or ended = 'not seen')",
    )
    .bind(id.uuid())
    .bind(why)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    tokens::revoke_session(conn, id).await?;
    Ok(n > 0)
}

/// Ends every session of `account`, as it is removed.
pub async fn end_account(conn: &mut PgConnection, account: &Principal) -> Result<()> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "select id from sessions where account = $1 and (ended_at is null or ended = 'not seen')",
    )
    .bind(account.to_string())
    .fetch_all(&mut *conn)
    .await?;
    for id in ids {
        end(
            conn,
            Id::from_uuid(IdKind::Session, id).map_err(stored)?,
            "account removed",
        )
        .await?;
    }
    Ok(())
}

/// The answer to a claim or a renewal through a session that was ended.
pub fn ended(id: Id) -> Error {
    Error::conflict(ErrorCode::SessionEnded, format!("session {id} has ended"))
        .with_hint("open a new session")
}
