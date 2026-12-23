//! `/policies`: people and service accounts write them, under
//! [`stafet_policy::may_write`]; whoever may see one reads it.

use std::collections::HashSet;

use axum::{Json, extract::State, http::StatusCode, response::Response};
use sqlx::PgConnection;
use stafet_kernel::{Caller, Ctx, Error, Idempotency, Path, Query, Result, Tx, Write};
use stafet_policy::{PolicyRef, PrincipalScope, Vetted, Writer, may_write, vet};
use stafet_proto::{
    ErrorCode, Id, IdKind, Principal, PrincipalKind, Resource, Verb,
    api::{
        Reason,
        policies::{Policies, PoliciesQuery, Policy, PolicyQuery, PutPolicy},
    },
};

use super::{cache, kept::agent_of, store};
use crate::directory;

/// Only a person or a service account writes a policy. An agent, with its
/// attempt token or its own key, and a hook, do not: what an agent may take
/// is not the agent's to say.
pub fn require_writer(caller: &Caller) -> Result<()> {
    if !caller.principal.is_account() || caller.attempt.is_some() {
        return Err(
            Error::forbidden("only a person or a service account writes policies")
                .with_hint("an agent cannot change what agents may take"),
        );
    }
    Ok(())
}

fn parse_id(s: &str) -> Result<Id> {
    Ok(Id::parse_as(IdKind::Policy, s)?)
}

/// Whether the caller may read `p`: its writers and admins, whoever may
/// read the channel it names, and anyone for one that names no channel.
fn visible(caller: &Caller, p: &Policy) -> bool {
    caller.is_admin()
        || p.written_by == caller.principal
        || p.created_by == caller.principal
        || p.path
            .as_ref()
            .is_none_or(|path| caller.can_on_channel(Verb::Read, path))
}

/// The IDs among `refs` that the caller may read: those `GET` would show
/// it, and the built-in ones, which are no secret.
pub async fn readable(
    conn: &mut PgConnection,
    caller: &Caller,
    refs: &[PolicyRef],
) -> Result<HashSet<String>> {
    let (stored, built_in): (Vec<_>, Vec<_>) = refs
        .iter()
        .map(|r| (r.id.clone(), Id::parse_as(IdKind::Policy, &r.id).ok()))
        .partition(|(_, id)| id.is_some());
    let ids: Vec<Id> = stored.into_iter().filter_map(|(_, id)| id).collect();
    let shown = store::get_all(conn, &ids).await?;
    Ok(shown
        .iter()
        .filter(|p| visible(caller, p))
        .map(|p| p.id.to_string())
        .chain(built_in.into_iter().map(|(id, _)| id))
        .collect())
}

fn vet_source(source: &str) -> Result<Vetted> {
    vet(source).map_err(|e| {
        Error::invalid(format!("not a policy Stafet accepts: {e}")).with_hint(
            "one `permit` or `forbid` for `Action::\"take\"` or `Action::\"obey\"`; see docs/20_policies.md",
        )
    })
}

/// What the caller may write, as [`may_write`] asks it. The caller acts as
/// itself and as a service account it manages; it manages a path when the
/// grants say so for it and all below (an admin does everywhere). `owner` is the owner of the
/// agent the policy names, if it names one.
fn writer_for(caller: &Caller, v: &Vetted, owner: Option<&Principal>) -> Writer {
    let acts_as = |a: &Principal| {
        *a == caller.principal
            || (a.kind() == PrincipalKind::Svc
                && Resource::svc(a).is_ok_and(|r| caller.can(Verb::Manage, &r)))
    };
    let mut accounts = vec![caller.principal.clone()];
    let named = match &v.principal {
        PrincipalScope::Account(a) => Some(a),
        _ => owner,
    };
    if let Some(a) = named
        && !accounts.contains(a)
        && acts_as(a)
    {
        accounts.push(a.clone());
    }
    Writer {
        admin: caller.is_admin(),
        accounts,
        teams: caller
            .teams()
            .iter()
            .filter(|t| t.kind() == PrincipalKind::Team)
            .cloned()
            .collect(),
        manages: v
            .path
            .iter()
            .filter(|p| caller.can_on_tree(Verb::Manage, p))
            .cloned()
            .collect(),
    }
}

/// Refuses unless the caller may write `v`.
pub fn check_may_write(caller: &Caller, v: &Vetted, owner: Option<&Principal>) -> Result<()> {
    may_write(v, &writer_for(caller, v, owner), owner).map_err(|why| {
        Error::forbidden(format!(
            "{} may not write this policy: {why}",
            caller.principal
        ))
        .with_hint("docs/20_policies.md says who may write what")
    })
}

/// The owner of the agent `v` names, read inside the transaction that
/// holds that agent's lock.
async fn owner_of(tx: &mut Tx, v: &Vetted) -> Result<Option<Principal>> {
    let Some(agent) = agent_of(v) else {
        return Ok(None);
    };
    Ok(directory::owners(tx, std::slice::from_ref(agent))
        .await?
        .remove(agent))
}

/// `POST /policies`.
pub(super) async fn create(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<PutPolicy>,
) -> Result<Response> {
    require_writer(&caller)?;
    let v = vet_source(&w.body.source)?;
    let channel = store::channel();
    // Every name it mentions is then in use (`access::names`), so each is
    // locked as whoever would make it does.
    let mut tx = ctx.begin_for(&v.mentions, [&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let owner = owner_of(&mut tx, &v).await?;
    check_may_write(&caller, &v, owner.as_ref())?;
    let p = store::create(&mut tx, &caller.actor(), &v, &w.body.source, None).await?;
    tracing::info!(policy = %p.id, by = %caller.principal, "policy written");
    tx.commit_with(StatusCode::CREATED, &p).await
}

/// `GET /policies`.
pub(super) async fn list(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<PoliciesQuery>,
) -> Result<Json<Policies>> {
    let mut conn = ctx.conn().await?;
    let mut policies = store::list(&mut conn, &q).await?;
    policies.retain(|p| visible(&caller, p));
    Ok(Json(Policies { policies }))
}

/// The policy `id`, if the caller may see it; else 404.
async fn seen(ctx: &Ctx, caller: &Caller, id: Id, history: bool) -> Result<Policy> {
    let mut conn = ctx.conn().await?;
    store::get(&mut conn, id, history)
        .await?
        .filter(|p| visible(caller, p))
        .ok_or_else(|| Error::not_found(format!("no policy {id}")))
}

/// `GET /policies/{id}`.
pub(super) async fn one(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
    Query(q): Query<PolicyQuery>,
) -> Result<Json<Policy>> {
    Ok(Json(seen(&ctx, &caller, parse_id(&id)?, q.history).await?))
}

/// Replaces (`new`) or retires (`None`) the live policy `id`. The caller
/// must be able to write what the policy says now, and what it will say.
async fn change(
    ctx: &Ctx,
    caller: &Caller,
    id: Id,
    idempotency: Option<&Idempotency>,
    new: Option<(&str, &Vetted)>,
    reason: Option<&str>,
) -> Result<Response> {
    require_writer(caller)?;
    // Read first to know which names to lock; read again under the lock.
    let first = seen(ctx, caller, id, false).await?;
    let old = vet(&first.source).ok();
    let named: Vec<&Principal> = old
        .iter()
        .chain(new.map(|(_, v)| v))
        .flat_map(|v| &v.mentions)
        .collect();
    let channel = store::channel();
    let mut tx = ctx.begin_for(named, [&channel]).await?;
    if let Some(r) = tx.replay(caller, idempotency).await? {
        return Ok(r);
    }
    let current = store::get(&mut tx, id, false)
        .await?
        .filter(|p| visible(caller, p))
        .ok_or_else(|| Error::not_found(format!("no policy {id}")))?;
    if current.retired_at.is_some() {
        return Err(Error::conflict(
            ErrorCode::Conflict,
            format!("{id} is retired; write a new policy instead"),
        ));
    }
    if current.version != first.version {
        return Err(Error::conflict(
            ErrorCode::Conflict,
            format!("{id} changed while this was written; try again"),
        ));
    }
    // An admin may change a policy that no longer passes `vet`.
    match &old {
        Some(v) => {
            let owner = owner_of(&mut tx, v).await?;
            check_may_write(caller, v, owner.as_ref())?;
        }
        None => caller.require_admin()?,
    }
    let actor = caller.actor();
    let p = match new {
        Some((source, v)) => {
            let owner = owner_of(&mut tx, v).await?;
            check_may_write(caller, v, owner.as_ref())?;
            store::replace(&mut tx, &actor, &current, v, source).await?
        }
        None => store::retire(&mut tx, &actor, &current, reason).await?,
    };
    tracing::info!(policy = %p.id, version = p.version, by = %caller.principal,
        retired = p.retired_at.is_some(), "policy changed");
    let out = tx.commit_with(StatusCode::OK, &p).await?;
    cache::forget(&p.id.to_string());
    Ok(out)
}

/// `PUT /policies/{id}`: the next version.
pub(super) async fn replace(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
    w: Write<PutPolicy>,
) -> Result<Response> {
    require_writer(&caller)?;
    let v = vet_source(&w.body.source)?;
    change(
        &ctx,
        &caller,
        parse_id(&id)?,
        w.idempotency.as_ref(),
        Some((&w.body.source, &v)),
        None,
    )
    .await
}

/// `DELETE /policies/{id}`: retires it; its versions stay.
pub(super) async fn retire(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
    w: Write<Reason>,
) -> Result<Response> {
    change(
        &ctx,
        &caller,
        parse_id(&id)?,
        w.idempotency.as_ref(),
        None,
        w.body.reason.as_deref(),
    )
    .await
}
