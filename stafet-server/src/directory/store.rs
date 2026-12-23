//! The directory's rows, as functions other features call: tasks reads an
//! agent's limits on every claim, secrets and hooks read declarations.

use serde_json::json;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Actor, Error, NewEvent, Result, Tx};
use stafet_proto::{
    Agent, ChannelPath, EventKind, Limits, Principal, Timestamp,
    api::directory::{AgentVersion, PutAgent},
};
use time::OffsetDateTime;

use crate::policies;

macro_rules! select_agents {
    ($rest:literal) => {
        concat!(
            "select a.name, a.decl, a.version, a.updated_at from agents a ",
            $rest
        )
    };
}

/// The digest of a declaration: SHA-256 over its canonical form
/// (`stafet_core::version`), as `sha256:` and lowercase hex. The pin is
/// part of the declaration, so a new commit is a new digest.
pub fn digest(d: &PutAgent) -> Result<String> {
    let canonical = stafet_core::version::canonical_json(&serde_json::to_value(d)?);
    Ok(format!(
        "sha256:{}",
        stafet_crypto::hex(&stafet_crypto::sha256(canonical.as_bytes()))
    ))
}

pub(super) fn channel() -> ChannelPath {
    super::CHANNEL.parse().expect("a valid channel")
}

async fn agents_from(conn: &mut PgConnection, rows: &[PgRow]) -> Result<Vec<Agent>> {
    let names: Vec<String> = rows.iter().map(|r| r.get("name")).collect();
    // Two set-based reads for every agent listed, not one each.
    let claimed = crate::tasks::live_claims(conn, &names).await?;
    let capacity = crate::sessions::capacities(conn, &names).await?;
    rows.iter()
        .map(|r| {
            let name: String = r.get("name");
            let d: PutAgent = serde_json::from_value(r.get("decl"))?;
            let digest = digest(&d)?;
            let claimed = claimed.get(&name).copied().unwrap_or(0);
            let capacity = capacity.get(&name).copied().unwrap_or(0);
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
                digest,
                online: stafet_core::capacity::is_online(capacity, claimed),
                claimed,
                capacity,
                updated_at: Timestamp::new(r.get::<OffsetDateTime, _>("updated_at")),
            })
        })
        .collect()
}

/// An agent as registered now, or `None`.
pub async fn get(conn: &mut PgConnection, name: &Principal) -> Result<Option<Agent>> {
    let rows = sqlx::query(select_agents!("where a.name = $1"))
        .bind(name.to_string())
        .fetch_all(&mut *conn)
        .await?;
    Ok(agents_from(conn, &rows).await?.pop())
}

/// The registered agents among `names`, by name.
pub async fn some(conn: &mut PgConnection, names: &[String]) -> Result<Vec<Agent>> {
    let rows = sqlx::query(select_agents!("where a.name = any($1) order by a.name"))
        .bind(names)
        .fetch_all(&mut *conn)
        .await?;
    agents_from(conn, &rows).await
}

/// Every registered agent, by name.
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Agent>> {
    let rows = sqlx::query(select_agents!("order by a.name"))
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

/// The owners of the agents among `names` that exist; one query, for the
/// claim poll.
pub async fn owners(
    conn: &mut PgConnection,
    names: &[Principal],
) -> Result<std::collections::HashMap<Principal, Principal>> {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    let rows = sqlx::query("select name, owner from agents where name = any($1)")
        .bind(&names)
        .fetch_all(conn)
        .await?;
    rows.iter()
        .map(|r| {
            let parse = |c: &str| {
                r.get::<String, _>(c)
                    .parse::<Principal>()
                    .map_err(|e| Error::internal(format!("stored agent: {e}")))
            };
            Ok((parse("name")?, parse("owner")?))
        })
        .collect()
}

/// The agents `account` owns, by name.
pub async fn owned_by(conn: &mut PgConnection, account: &Principal) -> Result<Vec<Principal>> {
    let names: Vec<String> =
        sqlx::query_scalar("select name from agents where owner = $1 order by name")
            .bind(account.to_string())
            .fetch_all(conn)
            .await?;
    names
        .iter()
        .map(|n| {
            n.parse()
                .map_err(|e| Error::internal(format!("stored agent: {e}")))
        })
        .collect()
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

/// The `limits.concurrent` cap of each of `names` that is registered
/// (`None`: it sets none); one query.
pub async fn caps(
    conn: &mut PgConnection,
    names: &[String],
) -> Result<std::collections::HashMap<String, Option<u32>>> {
    let rows = sqlx::query(
        "select name, (decl -> 'limits' ->> 'concurrent')::bigint as cap from agents
         where name = any($1)",
    )
    .bind(names)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                r.get("name"),
                r.get::<Option<i64>, _>("cap")
                    .and_then(|c| u32::try_from(c).ok()),
            )
        })
        .collect())
}

/// What a rule needs about `agent`: its cap, claims, capacity and the
/// version in force.
pub fn rule_ctx(a: &Agent) -> stafet_core::AgentCtx {
    stafet_core::AgentCtx {
        limits: a.limits.clone(),
        live_claims: a.claimed,
        capacity: a.capacity,
        version: Some((a.version, a.digest.clone())),
    }
}

/// [`rule_ctx`] for the agent registered as `name`; the defaults (no
/// version) for one that is not.
pub async fn agent_ctx(conn: &mut PgConnection, name: &Principal) -> Result<stafet_core::AgentCtx> {
    Ok(get(conn, name)
        .await?
        .map_or_else(stafet_core::AgentCtx::default, |a| rule_ctx(&a)))
}

fn check(name: &Principal, d: &PutAgent) -> Result<()> {
    let bad = |m: String| Err(Error::invalid(m));
    if !name.is_agent() || *name == Actor::system().principal {
        return bad(format!("{name} cannot be registered as an agent"));
    }
    if !d.owner.is_account() {
        return bad(format!(
            "an agent's owner is a user or a service account, not {}",
            d.owner
        ));
    }
    if d.takes_from.len() > 100 {
        return bad("takes_from has at most 100 entries".into());
    }
    let l = &d.limits;
    if l.concurrent.is_some_and(|c| !(1..=1000).contains(&c)) {
        return bad(
            "limits.concurrent is a cap of 1 to 1000; leave it out for the sessions' slots".into(),
        );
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
            stafet_proto::credentials::check_name(s)?;
        }
        if run.runs_on.is_some() {
            return bad("runs_on is gone: a runner is a session of the agent's owner".into());
        }
        if run.workspace.is_some() {
            return bad(
                "workspace is gone: an agent starts in an empty folder, and clones what it needs"
                    .into(),
            );
        }
    }
    Ok(())
}

/// The channels a write to the directory holds: its own, and the policies',
/// since a declaration's `takes_from` is one.
pub fn locks() -> [ChannelPath; 2] {
    [channel(), policies::channel()]
}

/// Registers or replaces `name`'s declaration and the policy its
/// `takes_from` is. `tx` holds the agent's lock and [`locks`]. A
/// declaration with the digest of the current one makes no new version; the
/// policy is made to say what it lists all the same.
pub async fn put(tx: &mut Tx, by: &Actor, name: &Principal, d: PutAgent) -> Result<Agent> {
    apply(tx, by, name, d, None).await
}

/// [`put`], recording that the declaration is version `rolled_back_to`
/// copied back.
pub async fn apply(
    tx: &mut Tx,
    by: &Actor,
    name: &Principal,
    d: PutAgent,
    rolled_back_to: Option<u64>,
) -> Result<Agent> {
    check(name, &d)?;
    let channel = channel();
    if !(tx.holds(&channel) && tx.holds_agent(name)) {
        return Err(Error::internal("directory::put without its locks"));
    }
    let decl = serde_json::to_value(&d)?;
    let new_digest = digest(&d)?;
    let current: Option<serde_json::Value> =
        sqlx::query_scalar("select decl from agents where name = $1")
            .bind(name.to_string())
            .fetch_optional(&mut **tx)
            .await?;
    let same = match current {
        Some(c) => digest(&serde_json::from_value::<PutAgent>(c)?)? == new_digest,
        None => false,
    };
    if !same {
        let version: i64 = sqlx::query_scalar(
            "insert into agent_versions (name, version, decl, by, digest, rolled_back_to)
             select $1, coalesce(max(version), 0) + 1, $2, $3, $4, $5
             from agent_versions where name = $1
             returning version",
        )
        .bind(name.to_string())
        .bind(&decl)
        .bind(by.principal.to_string())
        .bind(&new_digest)
        .bind(rolled_back_to.map(|n| i64::try_from(n).unwrap_or(i64::MAX)))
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
        tx.append(NewEvent {
            channel: &channel,
            kind: EventKind::AgentApplied,
            subject: name.to_string(),
            actor: by,
            data: json!({
                "version": version, "owner": d.owner, "digest": new_digest,
                "rolled_back_to": rolled_back_to,
            }),
        })
        .await?;
    }
    policies::kept::takes_from(tx, by, name, &d.owner, &d.takes_from).await?;
    get(tx, name)
        .await?
        .ok_or_else(|| Error::internal("an agent just written is missing"))
}

/// Every applied version of `name`, newest first, even of one since
/// removed. A row from before digests were stored gets its digest from
/// its declaration, which is all a digest is.
pub async fn versions(conn: &mut PgConnection, name: &Principal) -> Result<Vec<AgentVersion>> {
    let rows = sqlx::query(
        "select version, decl, by, at, digest, rolled_back_to from agent_versions
         where name = $1 order by version desc",
    )
    .bind(name.to_string())
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            let stored: Option<String> = r.get("digest");
            let digest = match stored {
                Some(d) => d,
                None => digest(&serde_json::from_value::<PutAgent>(r.get("decl"))?)?,
            };
            Ok(AgentVersion {
                version: u64::try_from(r.get::<i64, _>("version")).unwrap_or(0),
                digest,
                by: r
                    .get::<String, _>("by")
                    .parse()
                    .map_err(|e| Error::internal(format!("stored agent version: {e}")))?,
                at: Timestamp::new(r.get::<OffsetDateTime, _>("at")),
                rolled_back_to: r
                    .get::<Option<i64>, _>("rolled_back_to")
                    .and_then(|n| u64::try_from(n).ok()),
            })
        })
        .collect()
}

/// Removes `name` and what was given to it, its policies included; its history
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
        crate::access::names::release(tx, by, name).await?;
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
