//! `/agents`: anyone signed in reads the directory; an agent's owner, or
//! whoever manages it, changes it.

use axum::{Json, extract::State, http::StatusCode, response::Response};
use serde_json::json;
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write};
use stafet_proto::{
    Agent, Principal, Resource, Verb,
    api::directory::{Agents, PutAgent},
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

/// The caller is `owner`, or a member of it.
fn is_of(caller: &Caller, owner: &Principal) -> bool {
    caller.principal == *owner || caller.teams().contains(owner)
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

/// Managing the agent allows anything. Otherwise the caller must be of
/// its current owner, and of the new one if that changes, so nobody takes
/// an agent over by naming themselves its owner.
pub(super) async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutAgent>,
) -> Result<Response> {
    refuse_attempt(&caller)?;
    let name = agent_name(&name)?;
    let d = w.body;
    let channel = store::channel();
    // The names `takes_from` writes grants to are locked too: a grant
    // claims a name (`access::names`), so it must not slip past a check.
    let mut tx = ctx
        .begin_for(std::iter::once(&name).chain(&d.takes_from), [&channel])
        .await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let manages = caller.can(Verb::Manage, &Resource::agent(&name)?);
    let current = store::get(&mut tx, &name).await?.map(|a| a.owner);
    if current.is_none() {
        names::require_free(&mut tx, &caller, &name).await?;
    }
    let allowed = manages
        || match &current {
            None => is_of(&caller, &d.owner),
            Some(o) => is_of(&caller, o) && (*o == d.owner || is_of(&caller, &d.owner)),
        };
    if !allowed {
        return Err(Error::forbidden(format!(
            "{} may not register {name} for {}",
            caller.principal, d.owner
        ))
        .with_hint("be of the agent's owner, or have manage on it"));
    }
    let agent = store::put(&mut tx, &caller.actor(), &name, d).await?;
    tx.commit_with(StatusCode::OK, &agent).await
}

pub(super) async fn delete(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<serde_json::Value>,
) -> Result<Response> {
    refuse_attempt(&caller)?;
    let name = agent_name(&name)?;
    let channel = store::channel();
    let mut tx = ctx.begin_for([&name], [&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let Some(owner) = store::get(&mut tx, &name).await?.map(|a| a.owner) else {
        return Err(Error::not_found(format!("no agent {name}")));
    };
    if !(caller.can(Verb::Manage, &Resource::agent(&name)?) || is_of(&caller, &owner)) {
        return Err(Error::forbidden(format!(
            "{} may not remove {name}",
            caller.principal
        )));
    }
    store::remove(&mut tx, &caller.actor(), &name).await?;
    tx.commit_with(StatusCode::OK, &json!({ "removed": name }))
        .await
}
