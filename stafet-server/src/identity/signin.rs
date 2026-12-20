//! `POST /auth/token` and `POST /auth/challenge`. Each grant proves who the
//! caller is a different way and ends the same: a token of the server's
//! own. Answers carry tokens, so none is stored for a replay.

use std::sync::Arc;

use axum::{Extension, Json, extract::State};
use serde_json::Value;
use sqlx::PgConnection;
use stafet_crypto::{
    mldsa::{Payload, PublicKey},
    token::{Token, TokenKind},
};
use stafet_kernel::{Ctx, Error, Result};
use stafet_proto::{
    ErrorCode, Principal, PrincipalKind, Timestamp,
    api::{
        Redacted,
        identity::{
            AUTH_DOMAIN, Challenge, ChallengeRequest, PublicJwk, TokenRequest, TokenResponse,
        },
    },
};
use time::OffsetDateTime;

use super::{
    ACCESS_TTL, RUNNER_TTL, audience, db_now,
    limit::{ClientIp, Limiter},
    logins, oidc, runners, trust, use_challenge,
};
use crate::access::{
    grants,
    tokens::{self, Mint},
};

/// A key's nonce lives a minute; a sign-in's, long enough to type a password.
const KEY_NONCE_TTL: u64 = 60;
const LOGIN_NONCE_TTL: u64 = 600;

pub(super) async fn token(
    State(ctx): State<Ctx>,
    Extension(limiter): Extension<Arc<Limiter>>,
    ip: ClientIp,
    stafet_kernel::Json(req): stafet_kernel::Json<TokenRequest>,
) -> Result<Json<TokenResponse>> {
    limiter.check(ip)?;
    let answer = match req {
        TokenRequest::IdToken { id_token } => id_token_grant(&ctx, &id_token).await,
        TokenRequest::Workload { token } => workload(&ctx, &token).await,
        TokenRequest::Key {
            principal,
            nonce,
            signature,
        } => key(&ctx, &principal, &nonce, &signature).await,
        TokenRequest::Refresh { refresh_token } => refresh(&ctx, &refresh_token).await,
        TokenRequest::Invite { invite, public_key } => {
            redeem(&ctx, &invite, public_key.as_ref()).await
        }
    };
    if answer
        .as_ref()
        .is_err_and(|e| matches!(e.code(), ErrorCode::Unauthenticated | ErrorCode::Forbidden))
    {
        limiter.fail(ip);
    }
    answer.map(Json)
}

pub(super) async fn challenge(
    State(ctx): State<Ctx>,
    stafet_kernel::Json(req): stafet_kernel::Json<ChallengeRequest>,
) -> Result<Json<Challenge>> {
    let nonce = Token::generate(TokenKind::Nonce).map_err(|e| Error::internal(e.to_string()))?;
    let ttl = if req.principal.is_some() {
        KEY_NONCE_TTL
    } else {
        LOGIN_NONCE_TTL
    };
    // Made for anyone who asks, so it says nothing about whether the
    // principal exists.
    let expires_at: OffsetDateTime = sqlx::query_scalar(
        "insert into challenges (hash, principal, expires_at)
         values ($1, $2, now() + make_interval(secs => $3)) returning expires_at",
    )
    .bind(nonce.hash().as_bytes().as_slice())
    .bind(req.principal.as_ref().map(ToString::to_string))
    .bind(ttl as f64)
    .fetch_one(ctx.pool())
    .await?;
    Ok(Json(Challenge {
        nonce: nonce.expose().to_owned(),
        expires_at: Timestamp::new(expires_at),
    }))
}

/// A person, by an ID token from the configured provider. The token's nonce
/// must be one this server gave out, so a token cannot be replayed.
async fn id_token_grant(ctx: &Ctx, id_token: &Redacted) -> Result<TokenResponse> {
    let config = ctx.config();
    let (Some(issuer), Some(client_id)) = (&config.oidc_issuer, &config.oidc_client_id) else {
        return Err(Error::invalid("this server has no identity provider")
            .with_hint("sign in with an invite, or set STAFET_OIDC_ISSUER"));
    };
    let now = db_now(&mut *ctx.conn().await?).await?;
    let claims = oidc::verify(config, issuer, id_token.expose(), now).await?;
    if !oidc::audience_ok(&claims, client_id) {
        return Err(Error::unauthenticated(
            "the token was refused: it is for another client",
        ));
    }
    let text = |k: &str| claims.get(k).and_then(Value::as_str);
    let subject =
        text("sub").ok_or_else(|| Error::unauthenticated("the token names no subject"))?;
    let nonce = text("nonce").ok_or_else(|| Error::unauthenticated("the token has no nonce"))?;
    let mut tx = ctx.begin_unlocked().await?;
    if !use_challenge(&mut tx, None, nonce).await? {
        return Err(Error::unauthenticated(
            "the token's nonce is unknown, expired or used",
        ));
    }
    let email = text("email").filter(|_| claims.get("email_verified") == Some(&Value::Bool(true)));
    let principal = person(&mut tx, issuer, subject, email).await?;
    let groups: Vec<String> = claims
        .get("groups")
        .and_then(Value::as_array)
        .map(|g| {
            g.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    grants::sync_idp_groups(&mut tx, &principal, &groups).await?;
    let answer = logins::start(&mut tx, &principal).await?;
    tx.commit().await?;
    Ok(answer)
}

/// The user a provider's subject is. The first sign-in by a verified email
/// makes `user:<email>`; a name already held by another subject is refused.
async fn person(
    conn: &mut PgConnection,
    issuer: &str,
    subject: &str,
    email: Option<&str>,
) -> Result<Principal> {
    let known: Option<String> = sqlx::query_scalar(
        "update identities set last_login_at = now()
         where issuer = $1 and subject = $2 returning principal",
    )
    .bind(issuer)
    .bind(subject)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(p) = known {
        return super::stored(&p);
    }
    let email = email.ok_or_else(|| {
        Error::forbidden("a first sign-in needs a verified email from the provider")
    })?;
    let principal = Principal::user(&email.to_lowercase())
        .map_err(|e| Error::forbidden(format!("the email cannot be a user's name: {e}")))?;
    let made = sqlx::query(
        "insert into identities (issuer, subject, principal, email) values ($1, $2, $3, $4)
         on conflict do nothing",
    )
    .bind(issuer)
    .bind(subject)
    .bind(principal.to_string())
    .bind(email)
    .execute(conn)
    .await?
    .rows_affected();
    if made == 0 {
        return Err(Error::forbidden(format!(
            "{principal} belongs to another account at the provider"
        )));
    }
    Ok(principal)
}

/// An agent, by a platform's token for its workload, as a trust rule maps it.
async fn workload(ctx: &Ctx, token: &Redacted) -> Result<TokenResponse> {
    let issuer = oidc::peek_issuer(token.expose())?;
    let mut conn = ctx.conn().await?;
    let rules = trust::for_issuer(&mut conn, &issuer).await?;
    if rules.is_empty() {
        return Err(Error::unauthenticated(
            "no trust rule takes tokens from this issuer",
        ));
    }
    let now = db_now(&mut conn).await?;
    drop(conn);
    let claims = oidc::verify(ctx.config(), &issuer, token.expose(), now).await?;
    let mut matched: Vec<&Principal> = rules
        .iter()
        .filter(|r| trust::matches(r, &claims))
        .map(|r| &r.principal)
        .collect();
    matched.dedup();
    let [principal] = matched[..] else {
        return Err(Error::unauthenticated(if matched.is_empty() {
            "no trust rule matches this token"
        } else {
            "trust rules map this token to more than one agent"
        }));
    };
    let mut tx = ctx.begin_unlocked().await?;
    let t = tokens::mint(&mut tx, Mint::new(TokenKind::Access, principal, ACCESS_TTL)).await?;
    tx.commit().await?;
    Ok(TokenResponse {
        access_token: t.token,
        expires_in: ACCESS_TTL,
        refresh_token: None,
        principal: principal.clone(),
    })
}

/// A runner or an agent, by its key's signature over a fresh nonce.
async fn key(
    ctx: &Ctx,
    principal: &Principal,
    nonce: &str,
    signature: &str,
) -> Result<TokenResponse> {
    let refused = || Error::unauthenticated("the signature does not prove this principal");
    let ttl = match principal.kind() {
        PrincipalKind::Runner => RUNNER_TTL,
        PrincipalKind::Agent => ACCESS_TTL,
        _ => return Err(refused()),
    };
    let sig = decode_signature(signature).ok_or_else(refused)?;
    let mut tx = ctx.begin_unlocked().await?;
    let key = public_key(&mut tx, principal).await?.ok_or_else(refused)?;
    let payload = Payload::of(
        AUTH_DOMAIN,
        &[audience(ctx.config()), &principal.to_string(), nonce],
    )
    .map_err(|_| refused())?;
    key.verify(&payload, &sig).map_err(|_| refused())?;
    if !use_challenge(&mut tx, Some(principal), nonce).await? {
        return Err(Error::unauthenticated(
            "the nonce is unknown, expired or used",
        ));
    }
    let t = tokens::mint(&mut tx, Mint::new(TokenKind::Access, principal, ttl)).await?;
    tx.commit().await?;
    Ok(TokenResponse {
        access_token: t.token,
        expires_in: ttl,
        refresh_token: None,
        principal: principal.clone(),
    })
}

pub(crate) fn decode_signature(s: &str) -> Option<Vec<u8>> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.decode(s).ok()
}

/// A runner's or an agent's registered key.
pub(crate) async fn public_key(
    conn: &mut PgConnection,
    p: &Principal,
) -> Result<Option<PublicKey>> {
    let stored: Option<String> = match p.kind() {
        PrincipalKind::Runner => runners::runner(conn, p).await?.map(|r| r.public_key.public),
        PrincipalKind::Agent => {
            sqlx::query_scalar("select public_key from principal_keys where principal = $1")
                .bind(p.to_string())
                .fetch_optional(conn)
                .await?
        }
        _ => None,
    };
    stored
        .map(|k| {
            PublicKey::from_base64url(&k).map_err(|e| Error::internal(format!("stored key: {e}")))
        })
        .transpose()
}

async fn refresh(ctx: &Ctx, token: &Redacted) -> Result<TokenResponse> {
    let mut tx = ctx.begin_unlocked().await?;
    let answer = logins::refresh(&mut tx, token).await?;
    // A reuse's revocation is kept even though the request is refused.
    tx.commit().await?;
    answer
}

/// An invite, for someone who has nothing yet. A person gets a sign-in; an
/// agent or a runner registers the key it will sign in with from now on.
async fn redeem(ctx: &Ctx, invite: &Redacted, key: Option<&PublicJwk>) -> Result<TokenResponse> {
    let mut tx = ctx.begin_unlocked().await?;
    let invited = tokens::redeem(&mut tx, invite)
        .await?
        .ok_or_else(|| Error::unauthenticated("the invite is unknown, expired or used"))?;
    let p = invited.principal;
    let answer = match (p.kind(), key) {
        (PrincipalKind::User, None) => logins::start(&mut tx, &p).await?,
        (PrincipalKind::Agent, Some(jwk)) => {
            let k = runners::check_key(jwk)?;
            let n = sqlx::query(
                "insert into principal_keys (principal, public_key) values ($1, $2)
                 on conflict do nothing",
            )
            .bind(p.to_string())
            .bind(k.to_base64url())
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if n == 0 {
                return Err(Error::conflict(
                    ErrorCode::Conflict,
                    format!("{p} already has a key"),
                ));
            }
            single(&mut tx, &p, ACCESS_TTL).await?
        }
        (PrincipalKind::Runner, Some(jwk)) => {
            let owner = invited.created_by.ok_or_else(|| {
                Error::invalid("a runner's invite needs someone to own the runner")
            })?;
            let req = stafet_proto::api::identity::RunnerRequest {
                name: p.name().to_owned(),
                public_key: jwk.clone(),
                labels: Default::default(),
                pools: vec![],
            };
            runners::insert(&mut tx, &owner, &req, false).await?;
            single(&mut tx, &p, RUNNER_TTL).await?
        }
        (PrincipalKind::User, Some(_)) => {
            return Err(Error::invalid("a person's invite takes no key"));
        }
        _ => {
            return Err(Error::invalid(format!("{p}'s invite needs a public_key"))
                .with_hint("send the key this principal will sign in with"));
        }
    };
    tx.commit().await?;
    Ok(answer)
}

async fn single(conn: &mut PgConnection, p: &Principal, ttl: u64) -> Result<TokenResponse> {
    let t = tokens::mint(conn, Mint::new(TokenKind::Access, p, ttl)).await?;
    Ok(TokenResponse {
        access_token: t.token,
        expires_in: ttl,
        refresh_token: None,
        principal: p.clone(),
    })
}
