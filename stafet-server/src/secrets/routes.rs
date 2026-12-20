//! Writing secrets, listing them without their values, and the audit.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write};
use stafet_proto::{
    Id, IdKind, PrincipalKind, Resource, Timestamp, Verb,
    api::{
        access::Grant,
        secrets::{Audit, AuditEntry, PutSecret, SecretInfo, Secrets, UsesRequest},
    },
};
use time::OffsetDateTime;

use super::{check_name, context, release::released_to};
use crate::access::grants;

/// The most a value may be: enough for a key file or a certificate.
const MAX_VALUE: usize = 64 * 1024;
const MAX_USES: usize = 1000;
/// Uses listed on one release's audit row; more are counted.
const MAX_LISTED: i32 = 100_000;

fn info(r: &PgRow) -> Result<SecretInfo> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored secret: {e}"));
    Ok(SecretInfo {
        name: r.get("name"),
        owner: r.get::<String, _>("owner").parse().map_err(bad)?,
        version: u32::try_from(r.get::<i32, _>("version")).unwrap_or(0),
        updated_at: Timestamp::new(r.get::<OffsetDateTime, _>("updated_at")),
    })
}

async fn load(conn: &mut PgConnection, name: &str) -> Result<Option<SecretInfo>> {
    let row = sqlx::query("select name, owner, version, updated_at from secrets where name = $1")
        .bind(name)
        .fetch_optional(conn)
        .await?;
    row.as_ref().map(info).transpose()
}

fn missing(name: &str) -> Error {
    Error::not_found(format!("no secret {name}"))
}

/// Manage on the secret: its owner has it from the start, by a grant, so
/// it can hand out `use` with `PUT /grants`.
fn require_manage(caller: &Caller, resource: &Resource, name: &str) -> Result<()> {
    if caller.can(Verb::Manage, resource) {
        Ok(())
    } else {
        Err(missing(name))
    }
}

/// `PUT /secrets/{name}`: a new version. Made, it names an owner the
/// caller is or is in; that owner gets `manage` on it.
pub(super) async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutSecret>,
) -> Result<Response> {
    let resource = check_name(&name)?;
    let PutSecret { value, owner } = w.body;
    if value.expose().is_empty() || value.expose().len() > MAX_VALUE {
        return Err(Error::invalid(format!("a value is 1 to {MAX_VALUE} bytes")));
    }
    if !matches!(owner.kind(), PrincipalKind::User | PrincipalKind::Team) {
        return Err(Error::invalid("a secret's owner is a user or a team"));
    }
    let may_own = caller.is_admin() || owner == caller.principal || caller.teams().contains(&owner);
    let keyring = ctx.keyring()?;
    let mut tx = ctx.begin_unlocked().await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let before = load(&mut tx, &name).await?;
    if before.is_some() {
        require_manage(&caller, &resource, &name)?;
    }
    if before.as_ref().is_none_or(|b| b.owner != owner) && !may_own {
        return Err(Error::forbidden(format!(
            "{} cannot make {owner} a secret's owner",
            caller.principal
        ))
        .with_hint("name yourself or a team you are in"));
    }
    let version: i32 = sqlx::query_scalar(
        "insert into secrets (name, owner, version, created_by) values ($1, $2, 1, $3)
         on conflict (name) do update set owner = excluded.owner,
             version = secrets.version + 1, updated_at = now()
         returning version",
    )
    .bind(&name)
    .bind(owner.to_string())
    .bind(caller.principal.to_string())
    .fetch_one(&mut *tx)
    .await?;
    let sealed = keyring
        .seal(&context(&name, version), value.expose().as_bytes())
        .map_err(|_| Error::internal("the value could not be sealed"))?;
    drop(value);
    sqlx::query(
        "insert into secret_versions (name, version, value, created_by) values ($1, $2, $3, $4)",
    )
    .bind(&name)
    .bind(version)
    .bind(sealed)
    .bind(caller.principal.to_string())
    .execute(&mut *tx)
    .await?;
    // Older versions are kept only for a release in flight: one is enough.
    sqlx::query("delete from secret_versions where name = $1 and version < $2 - 1")
        .bind(&name)
        .bind(version)
        .execute(&mut *tx)
        .await?;
    if before.as_ref().is_none_or(|b| b.owner != owner) {
        let g = Grant {
            principal: owner,
            verb: Verb::Manage,
            resource,
            conditions: None,
        };
        grants::put(&mut tx, &g, &caller.principal).await?;
    }
    let saved = load(&mut tx, &name).await?.ok_or_else(|| missing(&name))?;
    let status = if before.is_some() {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    tracing::info!(secret = %name, version, by = %caller.principal, "secret written");
    tx.commit_with(status, &saved).await
}

pub(super) async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<Secrets>> {
    let rows = sqlx::query("select name, owner, version, updated_at from secrets order by name")
        .fetch_all(ctx.pool())
        .await?;
    let mut secrets = vec![];
    for r in &rows {
        let s = info(r)?;
        if caller.can(Verb::Manage, &Resource::Secret(s.name.clone())) {
            secrets.push(s);
        }
    }
    Ok(Json(Secrets { secrets }))
}

pub(super) async fn read(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<SecretInfo>> {
    let resource = check_name(&name)?;
    require_manage(&caller, &resource, &name)?;
    let s = load(&mut *ctx.conn().await?, &name).await?;
    s.map(Json).ok_or_else(|| missing(&name))
}

/// `DELETE /secrets/{name}`: the value and every grant on it go; the
/// audit stays.
pub(super) async fn remove(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Response> {
    let resource = check_name(&name)?;
    require_manage(&caller, &resource, &name)?;
    let mut tx = ctx.begin_unlocked().await?;
    let n = sqlx::query("delete from secrets where name = $1")
        .bind(&name)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(missing(&name));
    }
    // A secret made again under this name starts with no one's grants.
    sqlx::query("delete from grants where resource = $1")
        .bind(resource.to_string())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /secrets/{name}/uses`: the runner a value went to reports what its
/// proxy did with it, onto that release's audit row.
pub(super) async fn uses(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    stafet_kernel::Json(req): stafet_kernel::Json<UsesRequest>,
) -> Result<Response> {
    check_name(&name)?;
    if req.uses.len() > MAX_USES {
        return Err(Error::too_large(format!(
            "at most {MAX_USES} uses at a time"
        )));
    }
    let bad = req.uses.iter().any(|u| {
        u.method.len() > 20 || u.host.len() > 255 || u.path.len() > 2000 || u.path.contains('?')
    });
    if bad {
        return Err(Error::invalid(
            "a use is a method, a host and a path without its query",
        ));
    }
    let mut tx = ctx.begin_unlocked().await?;
    let Some(id) = released_to(&mut tx, &name, req.task, &caller.principal).await? else {
        return Err(Error::not_found(format!(
            "{name} was not released to you for {}",
            req.task
        )));
    };
    // Past the row's limit, uses are counted rather than listed, so a
    // runner that reports too much is still seen to have done so.
    let skipped = i64::try_from(req.skipped).map_err(|_| Error::invalid("skipped is too large"))?;
    sqlx::query(
        "update secret_audit set
             uses = case when jsonb_array_length(uses) + jsonb_array_length($2) <= $4
                 then uses || $2 else uses end,
             uses_skipped = uses_skipped + $3
                 + case when jsonb_array_length(uses) + jsonb_array_length($2) <= $4
                   then 0 else jsonb_array_length($2) end
         where id = $1",
    )
    .bind(id)
    .bind(serde_json::to_value(&req.uses)?)
    .bind(skipped)
    .bind(MAX_LISTED)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((StatusCode::OK, Json(json!({ "recorded": req.uses.len() }))).into_response())
}

/// `GET /secrets/{name}/audit`: newest first, releases and refusals.
pub(super) async fn audit(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<Audit>> {
    let resource = check_name(&name)?;
    require_manage(&caller, &resource, &name)?;
    let rows = sqlx::query(
        "select at, secret, version, agent, runner, task, epoch, mode, isolation, allowed,
             reason, uses, uses_skipped
         from secret_audit where secret = $1 order by id desc limit 500",
    )
    .bind(&name)
    .fetch_all(ctx.pool())
    .await?;
    let entries = rows.iter().map(entry).collect::<Result<_>>()?;
    Ok(Json(Audit { entries }))
}

fn entry(r: &PgRow) -> Result<AuditEntry> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored audit: {e}"));
    let word = |col: &str| {
        r.get::<Option<String>, _>(col)
            .map(serde_json::Value::String)
    };
    Ok(AuditEntry {
        at: Timestamp::new(r.get::<OffsetDateTime, _>("at")),
        secret: r.get("secret"),
        version: r
            .get::<Option<i32>, _>("version")
            .and_then(|v| u32::try_from(v).ok()),
        agent: r
            .get::<Option<String>, _>("agent")
            .map(|a| a.parse())
            .transpose()
            .map_err(bad)?,
        runner: r
            .get::<Option<String>, _>("runner")
            .map(|a| a.parse())
            .transpose()
            .map_err(bad)?,
        task: r
            .get::<Option<uuid::Uuid>, _>("task")
            .map(|t| Id::from_uuid(IdKind::Message, t))
            .transpose()
            .map_err(bad)?,
        epoch: r
            .get::<Option<i64>, _>("epoch")
            .and_then(|e| u64::try_from(e).ok()),
        mode: word("mode").map(serde_json::from_value).transpose()?,
        isolation: word("isolation").map(serde_json::from_value).transpose()?,
        allowed: r.get("allowed"),
        reason: r.get("reason"),
        uses: serde_json::from_value(r.get("uses"))?,
        uses_skipped: u64::try_from(r.get::<i64, _>("uses_skipped")).unwrap_or(0),
    })
}
