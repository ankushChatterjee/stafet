//! Bearer tokens to callers. A token is a random string the server alone
//! checks (`stafet_crypto::token`), stored only as its SHA-256, so a copy
//! of the table signs nobody in. Each request loads the token, the caller's teams and every grant
//! that could apply, in one statement, and then holds no connection.

use std::{sync::Arc, time::Instant};

use axum::{extract::FromRequestParts, http::request::Parts};
use serde_json::Value;
use sqlx::{PgConnection, Row};
use stafet_crypto::token::{Token, TokenKind};
use stafet_proto::{ErrorCode, Id, IdKind, Principal, api::access::Grant};
use uuid::Uuid;

use crate::{Ctx, Error, Result, access::Policy, log::Actor, rate, sweep::BoxFuture};

/// Who is calling. `via` is the runner session it acts through (an agent
/// through its account's session); `attempt` is set for an attempt token, which covers one claim.
#[derive(Debug, Clone)]
pub struct Caller {
    pub principal: Principal,
    pub via: Option<Id>,
    pub attempt: Option<Attempt>,
    /// The token's row, so the caller can revoke it.
    pub token_id: Uuid,
    pub(crate) policy: Arc<Policy>,
}

/// The claim an attempt token was issued for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub task: Id,
    pub epoch: u64,
}

/// Whether an attempt token's claim is still live: the task is claimed,
/// at this epoch, and its lease has not run out. The tasks feature
/// supplies it ([`crate::Feature::attempt_check`]); without one, every
/// attempt token is refused.
pub trait AttemptCheck: Send + Sync + 'static {
    fn live<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        attempt: &'a Attempt,
    ) -> BoxFuture<'a, Result<bool>>;
}

/// Which account an agent or a hook acts for: an agent's owner, a hook's
/// maker. The feature that owns agents supplies it ([`crate::Feature::accounts`]);
/// without one, an agent acts for no account and so has no rights.
pub trait Accounts: Send + Sync + 'static {
    fn account_of<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        principal: &'a Principal,
    ) -> BoxFuture<'a, Result<Option<Principal>>>;
}

/// Token kinds a request may carry. Invites and refresh tokens are
/// exchanged at `/auth/token`, never presented.
const BEARER: [TokenKind; 3] = [TokenKind::Access, TokenKind::Attempt, TokenKind::ApiKey];
const BEARER_KINDS: &[&str] = &["access", "attempt", "api_key"];

/// How a token's kind is stored.
pub fn kind_name(kind: TokenKind) -> &'static str {
    match kind {
        TokenKind::Access => "access",
        TokenKind::Refresh => "refresh",
        TokenKind::Attempt => "attempt",
        TokenKind::ApiKey => "api_key",
        TokenKind::Invite => "invite",
        TokenKind::Hook => "hook",
        TokenKind::Nonce => "nonce",
    }
}

const LOAD: &str = "
    select t.id, t.principal, t.via, t.task, t.epoch,
        array(select 'team:' || team from team_members where member = t.principal) as teams,
        coalesce((
            select jsonb_agg(jsonb_build_object(
                'principal', g.principal, 'verb', g.verb,
                'resource', g.resource))
            from grants g
            -- `host` grants (pools) are unused since the identity rework.
            where g.verb not in ('host', 'use') and g.resource not like 'secret:%'
                       and (g.principal = t.principal or g.principal = 'everyone'
               or g.principal in (select 'team:' || team from team_members where member = t.principal))
        ), '[]') as grants
    from tokens t
    where t.hash = $1 and t.kind = any($2) and t.revoked_at is null and t.expires_at > now()";

impl Caller {
    /// The token's caller, or 401. Checks an attempt token's claim.
    pub async fn from_token(conn: &mut PgConnection, ctx: &Ctx, token: &str) -> Result<Caller> {
        let unknown = || {
            Error::unauthenticated("the token is unknown, expired or revoked")
                .with_hint("sign in again with `stafet login`")
        };
        let token = Token::parse(token).map_err(|_| unknown())?;
        if !BEARER.contains(&token.kind()) {
            return Err(unknown());
        }
        let row = sqlx::query(LOAD)
            .bind(token.hash().as_bytes().as_slice())
            .bind(BEARER_KINDS)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(unknown)?;
        let stored = |e: stafet_proto::Invalid| Error::internal(format!("stored token: {e}"));
        let principal: Principal = row.get::<String, _>("principal").parse().map_err(stored)?;
        let via = row
            .get::<Option<String>, _>("via")
            .map(|v| Id::parse_as(IdKind::Session, &v))
            .transpose()
            .map_err(stored)?;
        let attempt = match (
            row.get::<Option<Uuid>, _>("task"),
            row.get::<Option<i64>, _>("epoch"),
        ) {
            (Some(task), Some(epoch)) => Some(Attempt {
                task: Id::from_uuid(IdKind::Message, task).map_err(stored)?,
                epoch: u64::try_from(epoch).unwrap_or(0),
            }),
            _ => None,
        };
        let teams = row
            .get::<Vec<String>, _>("teams")
            .into_iter()
            .map(|t| t.parse())
            .collect::<Result<Vec<Principal>, _>>()
            .map_err(stored)?;
        let grants: Vec<Grant> = serde_json::from_value(row.get::<Value, _>("grants"))?;
        if let Some(a) = &attempt {
            let live = match ctx.attempt_check() {
                Some(check) => check.live(conn, a).await?,
                None => false,
            };
            if !live {
                return Err(Error::conflict(
                    ErrorCode::StaleClaim,
                    "this attempt's claim has ended",
                )
                .with_hint("the task moved on; stop work on it"));
            }
        }
        let mut policy = Policy::new(
            stafet_core::Caller {
                principal: principal.clone(),
                via,
                attempt: attempt.as_ref().map(|a| (a.task, a.epoch)),
            },
            teams,
            grants,
        );
        // An agent, through an attempt token or its own key, acts with its
        // owner's rights, so those are loaded too.
        if stafet_core::acts_for_account(&principal) {
            let account = match ctx.accounts() {
                Some(a) => a.account_of(conn, &principal).await?,
                None => None,
            };
            policy = match account {
                Some(a) => {
                    let (teams, grants) = crate::access::load_rights(conn, &a).await?;
                    policy.acting_for(Some(a), teams, grants)
                }
                None => policy.acting_for(None, vec![], vec![]),
            };
        }
        Ok(Caller {
            policy: Arc::new(policy),
            principal,
            via,
            attempt,
            token_id: row.get("id"),
        })
    }

    /// Who an event or a message written by this caller is by, and the
    /// account acting: itself for a person or a service account, an
    /// agent's owner for an agent.
    pub fn actor(&self) -> Actor {
        Actor {
            principal: self.principal.clone(),
            via: self.via,
            account: self.policy.account().cloned(),
            attempt: self.attempt.clone(),
        }
    }

    /// The account acting: this caller if it is one, an agent's owner, or
    /// none.
    pub fn account(&self) -> Option<&Principal> {
        self.policy.account()
    }

    /// The teams the caller is a member of.
    pub fn teams(&self) -> &[Principal] {
        self.policy.teams()
    }
}

/// The token in `Authorization: Bearer`, if there is one.
pub fn bearer(parts: &Parts) -> Result<Option<&str>> {
    let Some(h) = parts.headers.get(axum::http::header::AUTHORIZATION) else {
        return Ok(None);
    };
    let h = h
        .to_str()
        .map_err(|_| Error::unauthenticated("the Authorization header is not text"))?;
    match h.split_once(' ') {
        Some((scheme, token))
            if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() =>
        {
            Ok(Some(token.trim()))
        }
        _ => Err(Error::unauthenticated(
            "expected `Authorization: Bearer <token>`",
        )),
    }
}

impl FromRequestParts<Ctx> for Caller {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, ctx: &Ctx) -> Result<Self> {
        if let Some(c) = parts.extensions.get::<Caller>() {
            return Ok(c.clone());
        }
        let token = bearer(parts)?.ok_or_else(|| {
            Error::unauthenticated("this route needs a token")
                .with_hint("send `Authorization: Bearer <token>`; `stafet login` gets one")
        })?;
        let hash = Token::parse(token)
            .ok()
            .filter(|_| rate::counted(parts))
            .map(|t| *t.hash().as_bytes());
        if let Some(h) = &hash {
            ctx.limiter().known(h, Instant::now())?;
        }
        let mut conn = ctx.conn().await?;
        let caller = Caller::from_token(&mut conn, ctx, token).await?;
        drop(conn);
        if let Some(h) = &hash {
            ctx.limiter().take(&caller.principal, h, Instant::now())?;
        }
        tracing::Span::current().record("principal", tracing::field::display(&caller.principal));
        parts.extensions.insert(caller.clone());
        Ok(caller)
    }
}

/// A caller if the request has a token, for routes anyone may call.
pub struct MaybeCaller(pub Option<Caller>);

impl FromRequestParts<Ctx> for MaybeCaller {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, ctx: &Ctx) -> Result<Self> {
        if bearer(parts)?.is_none() {
            return Ok(Self(None));
        }
        Caller::from_request_parts(parts, ctx)
            .await
            .map(|c| Self(Some(c)))
    }
}
