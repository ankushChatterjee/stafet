//! Minting, revoking and redeeming tokens. Other features call these: the
//! tasks feature mints attempt tokens, identity mints access tokens and
//! redeems invites. A token (`stafet_crypto::token`) is shown once and
//! stored only as its hash.

use sqlx::PgConnection;
use stafet_crypto::token::Token;
use stafet_kernel::{Attempt, Error, Result, kind_name};
use stafet_proto::{Id, Principal, Timestamp, api::Redacted};
use time::OffsetDateTime;
use uuid::Uuid;

pub use stafet_crypto::token::TokenKind;

/// A token to mint. `ttl_secs` is counted on the database's clock.
#[derive(Debug, Clone)]
pub struct Mint<'a> {
    pub kind: TokenKind,
    pub principal: &'a Principal,
    pub via: Option<Id>,
    pub attempt: Option<&'a Attempt>,
    pub ttl_secs: u64,
    pub name: Option<&'a str>,
    pub created_by: Option<&'a Principal>,
}

impl<'a> Mint<'a> {
    pub fn new(kind: TokenKind, principal: &'a Principal, ttl_secs: u64) -> Self {
        Self {
            kind,
            principal,
            via: None,
            attempt: None,
            ttl_secs,
            name: None,
            created_by: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Minted {
    pub id: Uuid,
    /// The token itself. Give it to its holder and nowhere else.
    pub token: Redacted,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

/// Mints a token in the caller's transaction, so it exists only if the
/// rest of the write does. Only its hash is stored.
pub async fn mint(conn: &mut PgConnection, m: Mint<'_>) -> Result<Minted> {
    let token = Token::generate(m.kind).map_err(|e| Error::internal(format!("token: {e}")))?;
    let id = Uuid::now_v7();
    let ttl = f64::from(u32::try_from(m.ttl_secs).map_err(|_| Error::invalid("ttl is too long"))?);
    let (created_at, expires_at): (OffsetDateTime, OffsetDateTime) = sqlx::query_as(
        "insert into tokens (id, hash, kind, principal, via, task, epoch, name, created_by, expires_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + make_interval(secs => $10))
         returning created_at, expires_at",
    )
    .bind(id)
    .bind(token.hash().as_bytes().as_slice())
    .bind(kind_name(m.kind))
    .bind(m.principal.to_string())
    .bind(m.via.map(|v| v.to_string()))
    .bind(m.attempt.map(|a| a.task.uuid()))
    .bind(m.attempt.map(|a| i64::try_from(a.epoch).unwrap_or(i64::MAX)))
    .bind(m.name)
    .bind(m.created_by.map(ToString::to_string))
    .bind(ttl)
    .fetch_one(conn)
    .await?;
    Ok(Minted {
        id,
        token: Redacted::new(token.expose()),
        created_at: Timestamp::new(created_at),
        expires_at: Timestamp::new(expires_at),
    })
}

/// Moves a live token's end to `secs` from now, on the database's clock:
/// an attempt token lasts as long as its renewed claim.
pub async fn extend(conn: &mut PgConnection, id: Uuid, secs: u64) -> Result<()> {
    let secs = f64::from(u32::try_from(secs).map_err(|_| Error::invalid("ttl is too long"))?);
    sqlx::query(
        "update tokens set expires_at = now() + make_interval(secs => $2)
         where id = $1 and revoked_at is null",
    )
    .bind(id)
    .bind(secs)
    .execute(conn)
    .await?;
    Ok(())
}

/// Revokes one token by its row. Idempotent.
pub async fn revoke(conn: &mut PgConnection, id: Uuid) -> Result<()> {
    sqlx::query("update tokens set revoked_at = coalesce(revoked_at, now()) where id = $1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// An invite, used up.
#[derive(Debug, Clone)]
pub struct Invited {
    pub principal: Principal,
    /// Who wrote it; `None` for the first admin's.
    pub created_by: Option<Principal>,
}

/// Uses up an invite: the principal it was for, once, before it expires.
pub async fn redeem_invite(conn: &mut PgConnection, token: &Redacted) -> Result<Option<Principal>> {
    Ok(redeem(conn, token).await?.map(|i| i.principal))
}

/// Like [`redeem_invite`], with who wrote the invite.
pub async fn redeem(conn: &mut PgConnection, token: &Redacted) -> Result<Option<Invited>> {
    let Ok(token) = Token::parse(token.expose()) else {
        return Ok(None);
    };
    if token.kind() != TokenKind::Invite {
        return Ok(None);
    }
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        "update tokens set used_at = now()
         where hash = $1 and kind = 'invite'
           and used_at is null and revoked_at is null and expires_at > now()
         returning principal, created_by",
    )
    .bind(token.hash().as_bytes().as_slice())
    .fetch_optional(conn)
    .await?;
    row.map(|(p, by)| {
        Ok(Invited {
            principal: stored(&p)?,
            created_by: by.as_deref().map(stored).transpose()?,
        })
    })
    .transpose()
}

fn stored(p: &str) -> Result<Principal> {
    p.parse()
        .map_err(|e| Error::internal(format!("stored principal: {e}")))
}

/// A refresh token, used: its row and principal, and whether it had been
/// used before, which means it was copied.
#[derive(Debug, Clone)]
pub struct RefreshUse {
    pub id: Uuid,
    pub principal: Principal,
    pub reused: bool,
}

/// Marks a refresh token used. A token used twice is answered, with
/// `reused`, rather than refused, so the caller can end its whole login.
pub async fn use_refresh(conn: &mut PgConnection, token: &Redacted) -> Result<Option<RefreshUse>> {
    let Ok(token) = Token::parse(token.expose()) else {
        return Ok(None);
    };
    if token.kind() != TokenKind::Refresh {
        return Ok(None);
    }
    // Locked first, so of two concurrent uses the second sees the first's mark.
    let row: Option<(Uuid, String, bool)> = sqlx::query_as(
        "select id, principal, used_at is not null from tokens
         where hash = $1 and kind = 'refresh' and revoked_at is null and expires_at > now()
         for update",
    )
    .bind(token.hash().as_bytes().as_slice())
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((id, _, false)) = &row {
        sqlx::query("update tokens set used_at = now() where id = $1")
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    row.map(|(id, p, reused)| {
        Ok(RefreshUse {
            id,
            principal: stored(&p)?,
            reused,
        })
    })
    .transpose()
}

/// Revokes these tokens. Idempotent.
pub async fn revoke_all(conn: &mut PgConnection, ids: &[Uuid]) -> Result<()> {
    sqlx::query("update tokens set revoked_at = coalesce(revoked_at, now()) where id = any($1)")
        .bind(ids)
        .execute(conn)
        .await?;
    Ok(())
}

/// Revokes every token of `principal`.
pub async fn revoke_principal(conn: &mut PgConnection, principal: &Principal) -> Result<u64> {
    let n = sqlx::query(
        "update tokens set revoked_at = now()
         where principal = $1 and revoked_at is null and expires_at > now()",
    )
    .bind(principal.to_string())
    .execute(conn)
    .await?
    .rows_affected();
    Ok(n)
}

/// Revokes every attempt token held through a session.
pub async fn revoke_session(conn: &mut PgConnection, session: Id) -> Result<u64> {
    Ok(sqlx::query(
        "update tokens set revoked_at = now()
         where via = $1 and revoked_at is null and expires_at > now()",
    )
    .bind(session.to_string())
    .execute(conn)
    .await?
    .rows_affected())
}

/// A named, long-lived token such as an API key, as listed.
#[derive(Debug, Clone)]
pub struct Named {
    pub id: Uuid,
    pub principal: Principal,
    pub name: Option<String>,
    pub created_by: Option<Principal>,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

/// A named token's row: id, principal, name, created by, at, until.
type NamedRow = (
    Uuid,
    String,
    Option<String>,
    Option<String>,
    OffsetDateTime,
    OffsetDateTime,
);

fn named((id, p, name, by, at, until): NamedRow) -> Result<Named> {
    Ok(Named {
        id,
        principal: stored(&p)?,
        name,
        created_by: by.as_deref().map(stored).transpose()?,
        created_at: Timestamp::new(at),
        expires_at: Timestamp::new(until),
    })
}

/// Live tokens of `kind`, of `principal` if given, else of or by `who`.
pub async fn list_named(
    conn: &mut PgConnection,
    kind: TokenKind,
    principal: Option<&Principal>,
    who: &Principal,
) -> Result<Vec<Named>> {
    let rows: Vec<NamedRow> = sqlx::query_as(
        "select id, principal, name, created_by, created_at, expires_at from tokens
             where kind = $1 and revoked_at is null and expires_at > now()
               and (case when $2::text is null then principal = $3 or created_by = $3
                         else principal = $2 end)
             order by created_at",
    )
    .bind(kind_name(kind))
    .bind(principal.map(ToString::to_string))
    .bind(who.to_string())
    .fetch_all(conn)
    .await?;
    rows.into_iter().map(named).collect()
}

/// One live token of `kind` by its row.
pub async fn find_named(
    conn: &mut PgConnection,
    kind: TokenKind,
    id: Uuid,
) -> Result<Option<Named>> {
    let row: Option<NamedRow> = sqlx::query_as(
        "select id, principal, name, created_by, created_at, expires_at from tokens
             where id = $1 and kind = $2 and revoked_at is null and expires_at > now()",
    )
    .bind(id)
    .bind(kind_name(kind))
    .fetch_optional(conn)
    .await?;
    row.map(named).transpose()
}
