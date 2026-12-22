//! `/sessions`: an account opens, lists and ends its runner sessions; a
//! manager of a service account does so for it, and an admin for anyone.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use stafet_kernel::{Caller, Ctx, Error, Path, Query, Result, Write};
use stafet_proto::{
    Id, IdKind, Labels, Principal, PrincipalKind, Resource, Verb,
    api::identity::{OpenSession, Session, Sessions, SessionsQuery},
};

use super::store;

const MAX_AGENTS: usize = 100;
const MAX_SLOTS: u32 = 1000;
const MAX_LABELS: usize = 64;
const MAX_CREDENTIALS: usize = 100;

/// Whether `caller` may see and end the sessions of `account`: the account
/// itself, whoever manages a service account, and an admin.
fn speaks_for(caller: &Caller, account: &Principal) -> bool {
    if caller.attempt.is_some() {
        return false;
    }
    caller.principal == *account
        || caller.is_admin()
        || (account.kind() == PrincipalKind::Svc
            && Resource::svc(account).is_ok_and(|r| caller.can(Verb::Manage, &r)))
}

fn check_labels(labels: &Labels) -> Result<()> {
    if labels.len() > MAX_LABELS
        || labels
            .iter()
            .any(|(k, v)| k.is_empty() || k.len() > 100 || v.len() > 1000)
    {
        return Err(Error::invalid(format!(
            "at most {MAX_LABELS} labels; a key is 1 to 100 bytes and a value at most 1000"
        )));
    }
    Ok(())
}

/// `POST /sessions`.
pub(super) async fn open(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<OpenSession>,
) -> Result<Response> {
    if !caller.principal.is_account() || caller.attempt.is_some() {
        return Err(Error::forbidden(
            "only a person or a service account opens a session",
        ));
    }
    let b = &w.body;
    if b.all_agents {
        if !b.agents.is_empty() {
            return Err(Error::invalid("give agents, or all_agents, not both"));
        }
    } else if b.agents.is_empty()
        || b.agents.len() > MAX_AGENTS
        || b.agents.iter().any(|a| !a.is_named_agent())
    {
        return Err(Error::invalid(format!(
            "a session runs 1 to {MAX_AGENTS} named agents"
        )));
    }
    if !(1..=MAX_SLOTS).contains(&b.slots) {
        return Err(Error::invalid(format!("slots is 1 to {MAX_SLOTS}")));
    }
    check_labels(&b.labels)?;
    if b.credentials.len() > MAX_AGENTS {
        return Err(Error::invalid(format!(
            "a session states credentials for at most {MAX_AGENTS} agents"
        )));
    }
    for (agent, names) in &b.credentials {
        if !b.all_agents && !b.agents.contains(agent) {
            return Err(Error::invalid(format!(
                "credentials are stated for {agent}, which is not one of the session's agents"
            )));
        }
        if names.len() > MAX_CREDENTIALS {
            return Err(Error::invalid(format!(
                "a session states at most {MAX_CREDENTIALS} credentials per agent"
            )));
        }
        for n in names {
            stafet_proto::credentials::check_name(n)?;
        }
    }
    let mut tx = ctx.begin_unlocked().await?;
    let s = store::open(&mut tx, &caller.principal, b).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(s)).into_response())
}

/// `GET /sessions`.
pub(super) async fn list(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<SessionsQuery>,
) -> Result<Json<Sessions>> {
    let account = match (&q.account, q.all) {
        (Some(_), true) => return Err(Error::invalid("give an account, or all, not both")),
        (None, true) => {
            caller.require_admin()?;
            None
        }
        (Some(a), false) => {
            if !speaks_for(&caller, a) {
                return Err(Error::forbidden(format!(
                    "{} may not list {a}'s sessions",
                    caller.principal
                )));
            }
            Some(a.clone())
        }
        (None, false) => Some(caller.principal.clone()),
    };
    let mut conn = ctx.conn().await?;
    let sessions = store::list(&mut conn, account.as_ref(), q.ended).await?;
    Ok(Json(Sessions { sessions }))
}

fn id(s: &str) -> Result<Id> {
    Ok(Id::parse_as(IdKind::Session, s)?)
}

/// A session the caller may see, or 404.
async fn visible(ctx: &Ctx, caller: &Caller, id: Id) -> Result<Session> {
    let mut conn = ctx.conn().await?;
    store::get(&mut conn, id)
        .await?
        .filter(|s| speaks_for(caller, &s.account))
        .ok_or_else(|| Error::not_found(format!("no session {id}")))
}

/// `GET /sessions/{id}`.
pub(super) async fn one(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(i): Path<String>,
) -> Result<Json<Session>> {
    Ok(Json(visible(&ctx, &caller, id(&i)?).await?))
}

/// `DELETE /sessions/{id}`: ends it, and revokes the attempt tokens held
/// through it. Ending one already ended is not an error.
pub(super) async fn end(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(i): Path<String>,
) -> Result<Response> {
    let id = id(&i)?;
    let s = visible(&ctx, &caller, id).await?;
    let why = if s.account == caller.principal {
        "stopped".to_owned()
    } else {
        format!("ended by {}", caller.principal)
    };
    let mut tx = ctx.begin_unlocked().await?;
    store::end(&mut tx, id, &why).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
