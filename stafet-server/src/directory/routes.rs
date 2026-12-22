//! `/agents`: anyone signed in reads the directory; an agent's owner (a
//! person, or a service account its managers act as) changes it.

use axum::{Json, extract::State, http::StatusCode, response::Response};
use serde_json::json;
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write};
use stafet_proto::{
    Agent, Principal, PrincipalKind, Resource, Verb,
    api::directory::{AgentVersions, Agents, PutAgent, RollbackAgent},
};

use super::store;
use crate::access::names;

/// `agent:web/fixer`, or just `web/fixer`.
fn agent_name(s: &str) -> Result<Principal> {
    if s.starts_with("agent:") {
        Ok(s.parse()?)
    } else {
        Ok(Principal::agent(s)?)
    }
}

/// The service accounts among `owners` that the caller manages.
fn managed(caller: &Caller, owners: &[&Principal]) -> Vec<Principal> {
    owners
        .iter()
        .filter(|o| o.kind() == PrincipalKind::Svc)
        .filter(|o| Resource::svc(o).is_ok_and(|r| caller.can(Verb::Manage, &r)))
        .map(|o| (*o).clone())
        .collect()
}

fn refuse_attempt(caller: &Caller) -> Result<()> {
    if caller.attempt.is_some() {
        return Err(Error::forbidden(
            "an attempt token cannot change the directory",
        ));
    }
    Ok(())
}

pub(super) async fn list(State(ctx): State<Ctx>, _caller: Caller) -> Result<Json<Agents>> {
    let mut conn = ctx.conn().await?;
    Ok(Json(Agents {
        agents: store::list(&mut conn).await?,
    }))
}

pub(super) async fn get(
    State(ctx): State<Ctx>,
    _caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<Agent>> {
    let name = agent_name(&name)?;
    let mut conn = ctx.conn().await?;
    store::get(&mut conn, &name)
        .await?
        .map(Json)
        .ok_or_else(|| Error::not_found(format!("no agent {name}")))
}

/// The caller must be the new owner or manage it (a service account), and
/// of the current owner too if the agent exists, so nobody takes an agent
/// over by naming themselves its owner ([`stafet_core::may_apply`]).
fn may_apply(
    caller: &Caller,
    name: &Principal,
    current: Option<&Principal>,
    owner: &Principal,
) -> Result<()> {
    if !owner.is_account() {
        return Err(Error::invalid(format!(
            "an agent's owner is a user or a service account, not {owner}"
        )));
    }
    let owners: Vec<&Principal> = std::iter::once(owner).chain(current).collect();
    stafet_core::may_apply(
        &caller.principal,
        caller.teams(),
        &managed(caller, &owners),
        current,
        owner,
    )
    .map_err(|why| {
        Error::forbidden(format!(
            "{} may not register {name} for {owner}: {why}",
            caller.principal
        ))
        .with_hint("apply it as yourself, or as a service account you manage")
    })
}

pub(super) async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutAgent>,
) -> Result<Response> {
    refuse_attempt(&caller)?;
    let name = agent_name(&name)?;
    let d = w.body;
    let channels = store::locks();
    // The names `takes_from` lists are locked too: its policy then mentions
    // them, which claims a name (`access::names`), so it must not slip past
    // a check.
    let mut tx = ctx
        .begin_for(std::iter::once(&name).chain(&d.takes_from), &channels)
        .await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let current = store::get(&mut tx, &name).await?.map(|a| a.owner);
    if current.is_none() {
        names::require_free(&mut tx, &caller, &name).await?;
    }
    may_apply(&caller, &name, current.as_ref(), &d.owner)?;
    let agent = store::put(&mut tx, &caller.actor(), &name, d).await?;
    tx.commit_with(StatusCode::OK, &agent).await
}

/// `GET /agent-versions/{name}`: every version applied, newest first.
pub(super) async fn versions(
    State(ctx): State<Ctx>,
    _caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<AgentVersions>> {
    let name = agent_name(&name)?;
    let mut conn = ctx.conn().await?;
    let versions = store::versions(&mut conn, &name).await?;
    if versions.is_empty() {
        return Err(Error::not_found(format!("no agent {name}")));
    }
    Ok(Json(AgentVersions { versions }))
}

/// `POST /agent-rollbacks/{name}`: applies an earlier declaration again,
/// as the next version. It is a `PUT` of that declaration, so the same
/// rules decide who may; the history only grows. When that declaration is
/// the current one, nothing changes.
pub(super) async fn rollback(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<RollbackAgent>,
) -> Result<Response> {
    refuse_attempt(&caller)?;
    let name = agent_name(&name)?;
    let channels = store::locks();
    // Its `takes_from` is locked as a `PUT`'s is, so it is read first.
    let wanted = {
        let mut conn = ctx.conn().await?;
        let (_, d) = target(&mut conn, &caller, &name, w.body.to).await?;
        d
    };
    let mut tx = ctx
        .begin_for(std::iter::once(&name).chain(&wanted.takes_from), &channels)
        .await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    // Read again under the lock: this is the one that is applied.
    let (to, d) = target(&mut tx, &caller, &name, w.body.to).await?;
    let current = store::get(&mut tx, &name).await?.map(|a| a.owner);
    may_apply(&caller, &name, current.as_ref(), &d.owner)?;
    let agent = store::apply(&mut tx, &caller.actor(), &name, d, Some(to)).await?;
    tx.commit_with(StatusCode::OK, &agent).await
}

/// The version a rollback copies back, and its declaration. The caller
/// must act for the agent's current owner before it learns anything of
/// the history.
async fn target(
    conn: &mut sqlx::PgConnection,
    caller: &Caller,
    name: &Principal,
    to: Option<u64>,
) -> Result<(u64, PutAgent)> {
    let Some(current) = store::get(conn, name).await? else {
        return Err(Error::not_found(format!("no agent {name}")));
    };
    may_apply(caller, name, Some(&current.owner), &current.owner)?;
    let all = store::versions(conn, name).await?;
    let to = stafet_core::version::rollback_target(current.version, to, |n| {
        all.iter().any(|v| v.version == n)
    })
    .map_err(Error::invalid)?;
    let d = store::get_version(conn, name, to)
        .await?
        .ok_or_else(|| Error::not_found(format!("no version {to} of {name}")))?;
    Ok((to, d))
}

pub(super) async fn delete(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<serde_json::Value>,
) -> Result<Response> {
    refuse_attempt(&caller)?;
    let name = agent_name(&name)?;
    let channels = store::locks();
    let mut tx = ctx.begin_for([&name], &channels).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let Some(owner) = store::get(&mut tx, &name).await?.map(|a| a.owner) else {
        return Err(Error::not_found(format!("no agent {name}")));
    };
    if !stafet_core::may_remove(
        &caller.principal,
        caller.teams(),
        &managed(&caller, &[&owner]),
        &owner,
    ) {
        return Err(
            Error::forbidden(format!("{} may not remove {name}", caller.principal))
                .with_hint("remove it as its owner, or as a service account you manage"),
        );
    }
    store::remove(&mut tx, &caller.actor(), &name).await?;
    tx.commit_with(StatusCode::OK, &json!({ "removed": name }))
        .await
}
