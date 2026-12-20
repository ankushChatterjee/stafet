//! Runners: a machine's key, enrolled under the person who owns it. A
//! runner hosts its owner's agents, and those of pools that granted it
//! `host`. Removing one revokes every token it holds or acts through.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::Value;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_crypto::mldsa::{self, PublicKey};
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write};
use stafet_proto::{
    ErrorCode, Labels, Principal, PrincipalKind, Resource, Timestamp,
    api::identity::{PublicJwk, Runner, RunnerRequest, Runners},
};
use time::OffsetDateTime;

use super::stored;
use crate::access::tokens;

const MAX_LABELS: usize = 64;
const MAX_POOLS: usize = 32;

/// Who owns a runner: whose agents it may host without a pool's grant.
pub async fn runner_owner(
    conn: &mut PgConnection,
    runner: &Principal,
) -> Result<Option<Principal>> {
    Ok(self::runner(conn, runner).await?.map(|r| r.owner))
}

/// A runner as enrolled.
pub async fn runner(conn: &mut PgConnection, runner: &Principal) -> Result<Option<Runner>> {
    if runner.kind() != PrincipalKind::Runner {
        return Ok(None);
    }
    let row = sqlx::query(
        "select name, owner, public_key, labels, pools, created_at from runners where name = $1",
    )
    .bind(runner.to_string())
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(from_row).transpose()
}

fn from_row(r: &PgRow) -> Result<Runner> {
    Ok(Runner {
        name: stored(&r.get::<String, _>("name"))?,
        owner: stored(&r.get::<String, _>("owner"))?,
        public_key: PublicJwk {
            kty: "AKP".into(),
            alg: mldsa::ALG.into(),
            public: r.get("public_key"),
        },
        labels: serde_json::from_value(r.get::<Value, _>("labels"))?,
        pools: r.get("pools"),
        created_at: Timestamp::new(r.get::<OffsetDateTime, _>("created_at")),
    })
}

/// An ML-DSA-65 key in its JOSE form.
pub(super) fn check_key(jwk: &PublicJwk) -> Result<PublicKey> {
    if jwk.kty != "AKP" || jwk.alg != mldsa::ALG {
        return Err(Error::invalid(format!(
            "keys are {{\"kty\": \"AKP\", \"alg\": \"{}\"}}",
            mldsa::ALG
        )));
    }
    PublicKey::from_base64url(&jwk.public).map_err(|e| Error::invalid(format!("public_key: {e}")))
}

fn check(req: &RunnerRequest) -> Result<(Principal, PublicKey)> {
    let name = Principal::runner(&req.name)?;
    let key = check_key(&req.public_key)?;
    if req.labels.len() > MAX_LABELS || req.pools.len() > MAX_POOLS {
        return Err(Error::invalid(format!(
            "at most {MAX_LABELS} labels and {MAX_POOLS} pools"
        )));
    }
    check_labels(&req.labels)?;
    for p in &req.pools {
        format!("pool:{p}").parse::<Resource>()?;
    }
    Ok((name, key))
}

fn check_labels(labels: &Labels) -> Result<()> {
    if labels
        .iter()
        .any(|(k, v)| k.is_empty() || k.len() > 100 || v.len() > 1000)
    {
        return Err(Error::invalid(
            "a label key is 1 to 100 bytes and its value at most 1000",
        ));
    }
    Ok(())
}

/// Adds a runner under `owner`, or with `replace` updates one `owner`
/// already has. A new key revokes the runner's tokens.
pub(super) async fn insert(
    conn: &mut PgConnection,
    owner: &Principal,
    req: &RunnerRequest,
    replace: bool,
) -> Result<Runner> {
    let (name, key) = check(req)?;
    let before = runner(conn, &name).await?;
    match &before {
        Some(r) if !replace || r.owner != *owner => {
            return Err(Error::conflict(
                ErrorCode::Conflict,
                format!("{name} is already enrolled"),
            )
            .with_hint("pick another name, or remove it first"));
        }
        Some(r) if r.public_key.public != key.to_base64url() => {
            tokens::revoke_principal(conn, &name).await?;
        }
        _ => {}
    }
    // The check above read without a lock: a name enrolled since by someone
    // else is refused here, or their runner would get this key.
    let row = sqlx::query(
        "insert into runners (name, owner, public_key, labels, pools) values ($1, $2, $3, $4, $5)
         on conflict (name) do update set public_key = excluded.public_key,
             labels = excluded.labels, pools = excluded.pools, updated_at = now()
             where $6 and runners.owner = excluded.owner
         returning name, owner, public_key, labels, pools, created_at",
    )
    .bind(name.to_string())
    .bind(owner.to_string())
    .bind(key.to_base64url())
    .bind(serde_json::to_value(&req.labels)?)
    .bind(&req.pools)
    .bind(replace && before.is_some())
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| {
        Error::conflict(ErrorCode::Conflict, format!("{name} is already enrolled"))
            .with_hint("pick another name, or remove it first")
    })?;
    from_row(&row)
}

/// `POST /runners`: a person enrols a machine. Enrolling the same name
/// again updates it.
pub(super) async fn enrol(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<RunnerRequest>,
) -> Result<Response> {
    if caller.principal.kind() != PrincipalKind::User || caller.attempt.is_some() {
        return Err(Error::forbidden("only a person enrols a runner"));
    }
    let name = Principal::runner(&w.body.name)?;
    let mut tx = ctx.begin_for([&name], []).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    if runner(&mut tx, &name).await?.is_none() {
        crate::access::names::require_free(&mut tx, &caller, &name).await?;
    }
    let r = insert(&mut tx, &caller.principal, &w.body, true).await?;
    tx.commit_with(StatusCode::CREATED, &r).await
}

/// The caller's runners; an admin's, everyone's.
pub(super) async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<Runners>> {
    let rows = sqlx::query(
        "select name, owner, public_key, labels, pools, created_at from runners
         where $1 or owner = $2 order by name",
    )
    .bind(caller.is_admin())
    .bind(caller.principal.to_string())
    .fetch_all(ctx.pool())
    .await?;
    let runners = rows.iter().map(from_row).collect::<Result<_>>()?;
    Ok(Json(Runners { runners }))
}

/// `DELETE /runners/{name}`, by its owner or an admin.
pub(super) async fn remove(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Response> {
    let name = Principal::runner(name.strip_prefix("runner:").unwrap_or(&name))?;
    let mut tx = ctx.begin_for([&name], []).await?;
    match runner(&mut tx, &name).await? {
        Some(r) if r.owner == caller.principal || caller.is_admin() => {}
        _ => return Err(Error::not_found(format!("no runner {name}"))),
    }
    sqlx::query("delete from runners where name = $1")
        .bind(name.to_string())
        .execute(&mut *tx)
        .await?;
    crate::access::names::release(&mut tx, &name).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
