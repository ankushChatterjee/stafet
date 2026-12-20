//! The directory's rows, as functions other features call: tasks reads an
//! agent's limits on every claim, secrets and hooks read declarations.

use serde_json::json;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Actor, Caller, Error, NewEvent, Result, Tx};
use stafet_proto::{
    Agent, ChannelPath, EventKind, Limits, Principal, PrincipalKind, Resource, Timestamp, Verb,
    api::{access::Grant, directory::PutAgent},
    check_secret_name,
};
use time::OffsetDateTime;

use crate::access::grants;

/// Who `instruct` grants written from `takes_from` are recorded as. Not a
/// principal, so no caller can write a grant that looks like one of these.
const WRITER: &str = "directory";

/// An agent seen polling for claims this recently is online.
const ONLINE_SECS: i64 = 90;

/// A claim poll records itself at most this often per agent.
const TOUCH_SECS: i64 = 10;

macro_rules! select_agents {
    ($rest:literal) => {
        concat!(
            "select a.name, a.decl, a.version, a.updated_at,
                coalesce(a.polled_at > now() - make_interval(secs => $1), false) as polled
             from agents a ",
            $rest
        )
    };
}

pub(super) fn channel() -> ChannelPath {
    super::CHANNEL.parse().expect("a valid channel")
}

async fn agents_from(conn: &mut PgConnection, rows: &[PgRow]) -> Result<Vec<Agent>> {
    let names: Vec<String> = rows.iter().map(|r| r.get("name")).collect();
    let claimed = crate::tasks::live_claims(conn, &names).await?;
    rows.iter()
        .map(|r| {
            let name: String = r.get("name");
            let d: PutAgent = serde_json::from_value(r.get("decl"))?;
            let claimed = claimed.get(&name).copied().unwrap_or(0);
            Ok(Agent {
                name: name
                    .parse()
                    .map_err(|e| Error::internal(format!("stored agent: {e}")))?,
                owner: d.owner,
                card: d.card,
                takes_from: d.takes_from,
                wants: d.wants,
                limits: d.limits,
                run: d.run,
                source: d.source,
                version: u64::try_from(r.get::<i64, _>("version")).unwrap_or(0),
                online: r.get::<bool, _>("polled") || claimed > 0,
                claimed,
                updated_at: Timestamp::new(r.get::<OffsetDateTime, _>("updated_at")),
            })
        })
        .collect()
}

/// An agent as registered now, or `None`.
pub async fn get(conn: &mut PgConnection, name: &Principal) -> Result<Option<Agent>> {
    let rows = sqlx::query(select_agents!("where a.name = $2"))
        .bind(ONLINE_SECS as f64)
        .bind(name.to_string())
        .fetch_all(&mut *conn)
        .await?;
    Ok(agents_from(conn, &rows).await?.pop())
}

/// Every registered agent, by name.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Agent>> {
    let rows = sqlx::query(select_agents!("order by a.name"))
        .bind(ONLINE_SECS as f64)
        .fetch_all(&mut *conn)
        .await?;
    agents_from(conn, &rows).await
}

/// A declaration as it was applied at `version`, even if since replaced
/// or removed.
pub async fn get_version(
    conn: &mut PgConnection,
    name: &Principal,
    version: u64,
) -> Result<Option<PutAgent>> {
    let decl: Option<serde_json::Value> =
        sqlx::query_scalar("select decl from agent_versions where name = $1 and version = $2")
            .bind(name.to_string())
            .bind(i64::try_from(version).unwrap_or(i64::MAX))
            .fetch_optional(conn)
            .await?;
    Ok(decl.map(serde_json::from_value).transpose()?)
}

/// An agent's limits; the defaults for one not registered.
pub async fn limits(conn: &mut PgConnection, name: &Principal) -> Result<Limits> {
    let decl: Option<serde_json::Value> =
        sqlx::query_scalar("select decl -> 'limits' from agents where name = $1")
            .bind(name.to_string())
            .fetch_optional(conn)
            .await?;
    Ok(decl
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default())
}

/// Records a claim poll for `online`. At most one write per agent every
/// few seconds, however often it polls.
pub async fn touch(conn: &mut PgConnection, names: &[Principal]) -> Result<()> {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    // Many polls at once for one agent: the first records it, the rest
    // skip the row it holds rather than wait for it.
    sqlx::query(
        "update agents set polled_at = now() where name in (
             select name from agents where name = any($1)
               and (polled_at is null or polled_at < now() - make_interval(secs => $2))
             for update skip locked)",
    )
    .bind(&names)
    .bind(TOUCH_SECS as f64)
    .execute(conn)
    .await?;
    Ok(())
}

/// Whether `runner` may claim for `agent`: the runner's owner is the
/// agent's owner, or the runner may `host` on the agent's pool.
pub async fn may_host(conn: &mut PgConnection, runner: &Caller, agent: &Principal) -> Result<bool> {
    let Some(a) = get(conn, agent).await? else {
        return Ok(false);
    };
    if crate::identity::runner_owner(conn, &runner.principal)
        .await?
        .as_ref()
        == Some(&a.owner)
    {
        return Ok(true);
    }
    let pool = a.run.and_then(|r| r.runs_on).and_then(|r| r.pool);
    Ok(pool.is_some_and(|p| runner.can(Verb::Host, &Resource::Pool(p))))
}

fn check(name: &Principal, d: &PutAgent) -> Result<()> {
    let bad = |m: String| Err(Error::invalid(m));
    if !name.is_agent() || *name == Actor::system().principal {
        return bad(format!("{name} cannot be registered as an agent"));
    }
    if !matches!(d.owner.kind(), PrincipalKind::User | PrincipalKind::Team) {
        return bad(format!(
            "an agent's owner is a user or a team, not {}",
            d.owner
        ));
    }
    if d.takes_from.len() > 100 {
        return bad("takes_from has at most 100 entries".into());
    }
    if d.takes_from
        .iter()
        .any(|p| p.kind() == PrincipalKind::Runner)
    {
        return bad("a runner does not instruct; name its owner instead".into());
    }
    let l = &d.limits;
    if !(1..=1000).contains(&l.concurrent) {
        return bad("limits.concurrent is 1 to 1000".into());
    }
    if l.attempt == Some(0) {
        return bad("limits.attempt is at least 1 second".into());
    }
    if l.budget_usd.is_some_and(|b| !(b.is_finite() && b >= 0.0)) {
        return bad("limits.budget_usd is a number of dollars, 0 or more".into());
    }
    if let Some(run) = &d.run {
        match (&run.command, &run.harness) {
            (Some(c), None) if !c.is_empty() => {}
            (None, Some(h)) if !h.is_empty() => {}
            _ => return bad("run takes either a command or a harness".into()),
        }
        for s in &run.secrets {
            check_secret_name(&s.name)?;
        }
    }
    Ok(())
}

/// Registers or replaces `name`'s declaration and its `instruct` grants.
/// `tx` holds the agent's lock and [`super::CHANNEL`]'s. A declaration
/// equal to the current one changes nothing.
pub async fn put(tx: &mut Tx, by: &Actor, name: &Principal, d: PutAgent) -> Result<Agent> {
    check(name, &d)?;
    let channel = channel();
    if !(tx.holds(&channel) && tx.holds_agent(name)) {
        return Err(Error::internal("directory::put without its locks"));
    }
    let decl = serde_json::to_value(&d)?;
    let same: Option<bool> = sqlx::query_scalar("select decl = $2 from agents where name = $1")
        .bind(name.to_string())
        .bind(&decl)
        .fetch_optional(&mut **tx)
        .await?;
    if same != Some(true) {
        let version: i64 = sqlx::query_scalar(
            "insert into agent_versions (name, version, decl, by)
             select $1, coalesce(max(version), 0) + 1, $2, $3 from agent_versions where name = $1
             returning version",
        )
        .bind(name.to_string())
        .bind(&decl)
        .bind(by.principal.to_string())
        .fetch_one(&mut **tx)
        .await?;
        sqlx::query(
            "insert into agents (name, owner, decl, version, updated_by) values ($1, $2, $3, $4, $5)
             on conflict (name) do update set owner = excluded.owner, decl = excluded.decl,
                 version = excluded.version, updated_by = excluded.updated_by, updated_at = now()",
        )
        .bind(name.to_string())
        .bind(d.owner.to_string())
        .bind(&decl)
        .bind(version)
        .bind(by.principal.to_string())
        .execute(&mut **tx)
        .await?;
        let resource = Resource::agent(name)?;
        for p in &d.takes_from {
            let g = Grant {
                principal: p.clone(),
                verb: Verb::Instruct,
                resource: resource.clone(),
                conditions: None,
            };
            grants::add_kept(tx, &g, WRITER).await?;
        }
        grants::remove_kept(tx, Verb::Instruct, &resource, WRITER, &d.takes_from).await?;
        tx.append(NewEvent {
            channel: &channel,
            kind: EventKind::AgentApplied,
            subject: name.to_string(),
            actor: by,
            data: json!({ "version": version, "owner": d.owner }),
        })
        .await?;
    }
    get(tx, name)
        .await?
        .ok_or_else(|| Error::internal("an agent just written is missing"))
}

/// Removes `name` and the grants its declaration wrote; its history
/// stays. False if it was not registered. Locks as [`put`].
pub async fn remove(tx: &mut Tx, by: &Actor, name: &Principal) -> Result<bool> {
    let channel = channel();
    if !(tx.holds(&channel) && tx.holds_agent(name)) {
        return Err(Error::internal("directory::remove without its locks"));
    }
    let gone = sqlx::query("delete from agents where name = $1")
        .bind(name.to_string())
        .execute(&mut **tx)
        .await?
        .rows_affected()
        > 0;
    if gone {
        // Everything given to the name ends with it: registered again, by
        // anyone, it starts clean.
        crate::access::names::release(tx, name).await?;
        tx.append(NewEvent {
            channel: &channel,
            kind: EventKind::AgentRemoved,
            subject: name.to_string(),
            actor: by,
            data: json!({}),
        })
        .await?;
    }
    Ok(gone)
}
