//! A person's sign-in: an access token and a refresh token that rotates.
//! Each refresh token works once. Using one again means it was copied, so
//! every token of that sign-in is revoked.

use sqlx::PgConnection;
use stafet_kernel::{Error, Result};
use stafet_proto::{Principal, api::identity::TokenResponse};
use uuid::Uuid;

use super::{ACCESS_TTL, LOGIN_TTL, stored};
use crate::access::tokens::{self, Mint, TokenKind};

/// Starts a sign-in for `principal`: 15 minutes of access, and a refresh
/// token good until the sign-in ends 30 days from now.
pub(super) async fn start(conn: &mut PgConnection, principal: &Principal) -> Result<TokenResponse> {
    let login = Uuid::now_v7();
    sqlx::query(
        "insert into logins (id, principal, expires_at)
         values ($1, $2, now() + make_interval(secs => $3))",
    )
    .bind(login)
    .bind(principal.to_string())
    .bind(LOGIN_TTL as f64)
    .execute(&mut *conn)
    .await?;
    issue(conn, login, principal, LOGIN_TTL).await
}

/// Exchanges a refresh token for a new pair. A reuse ends the sign-in and
/// answers `Ok(Err(..))`: the caller commits the revocation, then refuses.
pub(super) async fn refresh(
    conn: &mut PgConnection,
    token: &stafet_proto::api::Redacted,
) -> Result<Result<TokenResponse, Error>> {
    let refused = || Error::unauthenticated("the refresh token is unknown, expired or revoked");
    let Some(used) = tokens::use_refresh(conn, token).await? else {
        return Ok(Err(refused()));
    };
    let row: Option<(Uuid, String, Option<i64>)> = sqlx::query_as(
        "select l.id, l.principal,
            case when l.revoked_at is null and l.expires_at > now()
                 then extract(epoch from l.expires_at - now())::bigint end
         from login_tokens t join logins l on l.id = t.login
         where t.token = $1",
    )
    .bind(used.id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((login, principal, Some(left))) = row else {
        return Ok(Err(refused()));
    };
    if used.reused {
        revoke(conn, login).await?;
        tracing::warn!(
            principal,
            "a refresh token was used twice; its sign-in is ended"
        );
        return Ok(Err(Error::unauthenticated(
            "this refresh token was already used, so its sign-in has been ended",
        )
        .with_hint("sign in again with `stafet login`")));
    }
    let left = u64::try_from(left).unwrap_or(0);
    if left == 0 {
        return Ok(Err(refused()));
    }
    Ok(Ok(issue(conn, login, &stored(&principal)?, left).await?))
}

/// Ends the sign-in a token belongs to, if it belongs to one: signing out.
pub async fn end_login(conn: &mut PgConnection, token: Uuid) -> Result<()> {
    let login: Option<Uuid> = sqlx::query_scalar("select login from login_tokens where token = $1")
        .bind(token)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(login) = login {
        revoke(conn, login).await?;
    }
    Ok(())
}

async fn revoke(conn: &mut PgConnection, login: Uuid) -> Result<()> {
    let all: Vec<Uuid> = sqlx::query_scalar("select token from login_tokens where login = $1")
        .bind(login)
        .fetch_all(&mut *conn)
        .await?;
    tokens::revoke_all(conn, &all).await?;
    sqlx::query("update logins set revoked_at = coalesce(revoked_at, now()) where id = $1")
        .bind(login)
        .execute(conn)
        .await?;
    Ok(())
}

async fn issue(
    conn: &mut PgConnection,
    login: Uuid,
    principal: &Principal,
    refresh_ttl: u64,
) -> Result<TokenResponse> {
    let access = tokens::mint(conn, Mint::new(TokenKind::Access, principal, ACCESS_TTL)).await?;
    let refresh = tokens::mint(conn, Mint::new(TokenKind::Refresh, principal, refresh_ttl)).await?;
    sqlx::query("insert into login_tokens (token, login) values ($1, $3), ($2, $3)")
        .bind(access.id)
        .bind(refresh.id)
        .bind(login)
        .execute(conn)
        .await?;
    Ok(TokenResponse {
        access_token: access.token,
        expires_in: ACCESS_TTL,
        refresh_token: Some(refresh.token),
        principal: principal.clone(),
    })
}
