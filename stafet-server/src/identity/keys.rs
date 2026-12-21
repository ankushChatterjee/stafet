//! Invites and API keys: tokens made for someone else, shown once. Their
//! answers are never kept for a replay, so a token is stored only as its
//! hash.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sqlx::PgConnection;
use stafet_kernel::{Caller, Ctx, Error, Path, Query, Result, Write};
use stafet_proto::{
    ErrorCode, Id, IdKind, Principal, PrincipalKind, Resource, Verb,
    api::identity::{
        ApiKey, ApiKeyCreated, ApiKeyRequest, ApiKeys, ApiKeysQuery, Invite, InviteRequest,
    },
};

use crate::{
    access::tokens::{self, Mint, Named, TokenKind},
    directory,
};

const MAX_INVITE_TTL: u64 = 7 * 24 * 3600;
const MAX_API_KEY_TTL: u64 = 365 * 24 * 3600;
const MIN_TTL: u64 = 60;

/// Whether `caller` may make tokens for `p`: an admin for anyone, a person
/// for themself, whoever manages a service account, and whoever manages an
/// agent or is (in) its owner.
async fn may_manage(conn: &mut PgConnection, caller: &Caller, p: &Principal) -> Result<bool> {
    if caller.is_admin() {
        return Ok(true);
    }
    if caller.attempt.is_some() {
        return Ok(false);
    }
    match p.kind() {
        PrincipalKind::User => Ok(*p == caller.principal),
        PrincipalKind::Svc => Ok(caller.can(Verb::Manage, &Resource::svc(p)?)),
        PrincipalKind::Agent => {
            if caller.can(Verb::Manage, &Resource::agent(p)?) {
                return Ok(true);
            }
            let owner = directory::get(conn, p).await?.map(|a| a.owner);
            Ok(owner.is_some_and(|o| o == caller.principal || caller.teams().contains(&o)))
        }
        _ => Ok(false),
    }
}

fn ttl(ttl: u64, max: u64) -> Result<u64> {
    if (MIN_TTL..=max).contains(&ttl) {
        Ok(ttl)
    } else {
        Err(Error::invalid(format!("ttl is {MIN_TTL} to {max} seconds")))
    }
}

/// `POST /invites`: for a person, an agent or a service account that has
/// nothing yet.
pub(super) async fn invite(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<InviteRequest>,
) -> Result<Response> {
    let p = w.body.principal;
    let ttl = ttl(w.body.ttl, MAX_INVITE_TTL)?;
    let mut tx = ctx.begin_for([&p], []).await?;
    let allowed = match p.kind() {
        PrincipalKind::Agent => may_manage(&mut tx, &caller, &p).await?,
        PrincipalKind::Svc => {
            if !super::accounts::exists(&mut tx, &p).await? {
                return Err(Error::not_found(format!("no service account {p}")));
            }
            may_manage(&mut tx, &caller, &p).await?
        }
        PrincipalKind::User => caller.is_admin(),
        _ => return Err(Error::invalid(format!("{p} cannot sign in"))),
    };
    if !allowed {
        return Err(Error::forbidden(format!(
            "{} may not invite {p}",
            caller.principal
        )));
    }
    if has_something(&mut tx, &p).await? {
        return Err(Error::conflict(
            ErrorCode::Conflict,
            format!("{p} can already sign in; an invite is for someone new"),
        ));
    }
    let mut m = Mint::new(TokenKind::Invite, &p, ttl);
    m.created_by = Some(&caller.principal);
    let minted = tokens::mint(&mut tx, m).await?;
    tx.commit().await?;
    let answer = Invite {
        token: minted.token,
        expires_at: minted.expires_at,
    };
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

/// A key, or a provider's identity.
async fn has_something(conn: &mut PgConnection, p: &Principal) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "select exists (select 1 from principal_keys where principal = $1)
             or exists (select 1 from identities where principal = $1)",
    )
    .bind(p.to_string())
    .fetch_one(conn)
    .await?)
}

fn api_key(n: Named) -> Result<ApiKey> {
    Ok(ApiKey {
        id: Id::from_uuid(IdKind::ApiKey, n.id)?,
        principal: n.principal,
        name: n.name.unwrap_or_default(),
        created_at: n.created_at,
        expires_at: n.expires_at,
    })
}

pub(super) async fn create(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<ApiKeyRequest>,
) -> Result<Response> {
    let b = w.body;
    let ttl = ttl(b.ttl, MAX_API_KEY_TTL)?;
    if b.name.is_empty() || b.name.len() > 100 || b.name.chars().any(char::is_control) {
        return Err(Error::invalid("an API key's name is 1 to 100 characters"));
    }
    let mut tx = ctx.begin_for([&b.principal], []).await?;
    if !may_manage(&mut tx, &caller, &b.principal).await? {
        return Err(Error::forbidden(format!(
            "{} may not make keys for {}",
            caller.principal, b.principal
        )));
    }
    let mut m = Mint::new(TokenKind::ApiKey, &b.principal, ttl);
    m.name = Some(&b.name);
    m.created_by = Some(&caller.principal);
    let minted = tokens::mint(&mut tx, m).await?;
    tx.commit().await?;
    let answer = ApiKeyCreated {
        key: ApiKey {
            id: Id::from_uuid(IdKind::ApiKey, minted.id)?,
            principal: b.principal,
            name: b.name,
            created_at: minted.created_at,
            expires_at: minted.expires_at,
        },
        token: minted.token,
    };
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

pub(super) async fn list(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<ApiKeysQuery>,
) -> Result<Json<ApiKeys>> {
    let mut conn = ctx.conn().await?;
    if let Some(p) = &q.principal
        && !may_manage(&mut conn, &caller, p).await?
    {
        return Err(Error::forbidden(format!(
            "{} may not see {p}'s keys",
            caller.principal
        )));
    }
    let all = tokens::list_named(
        &mut conn,
        TokenKind::ApiKey,
        q.principal.as_ref(),
        &caller.principal,
    )
    .await?;
    let keys = all.into_iter().map(api_key).collect::<Result<_>>()?;
    Ok(Json(ApiKeys { keys }))
}

pub(super) async fn remove(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Response> {
    let id = Id::parse_as(IdKind::ApiKey, &id)?;
    let mut tx = ctx.begin_unlocked().await?;
    let missing = || Error::not_found(format!("no API key {id}"));
    let key = tokens::find_named(&mut tx, TokenKind::ApiKey, id.uuid())
        .await?
        .ok_or_else(missing)?;
    let mine = key.created_by.as_ref() == Some(&caller.principal);
    if !mine && !may_manage(&mut tx, &caller, &key.principal).await? {
        return Err(missing());
    }
    tokens::revoke(&mut tx, key.id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
