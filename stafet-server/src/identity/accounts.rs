//! Service accounts: `svc:NAME`, made by an admin and run by the people
//! and teams that manage it. They hold `manage` on `svc:NAME`, which is
//! all "manage" means here: making the account's invites and API keys,
//! listing and ending its sessions, applying agents for it. It signs in by
//! a key (an invite registers it), by a workload token a trust rule maps
//! to it, or by an API key a manager makes.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sqlx::{PgConnection, Row};
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write};
use stafet_proto::{
    ErrorCode, Principal, PrincipalKind, Resource, Timestamp, Verb,
    api::{
        access::Grant,
        identity::{PutServiceAccount, ServiceAccount, ServiceAccounts},
    },
};
use time::OffsetDateTime;

use super::stored;
use crate::access::{grants, names};

/// Who the `manage` grants a service account's managers hold are recorded
/// as written by. Not a principal.
const WRITER: &str = "service-accounts";

const MAX_MANAGERS: usize = 100;

/// Whether `svc` is a service account that exists.
pub async fn exists(conn: &mut PgConnection, svc: &Principal) -> Result<bool> {
    Ok(
        sqlx::query_scalar("select exists (select 1 from service_accounts where name = $1)")
            .bind(svc.to_string())
            .fetch_one(conn)
            .await?,
    )
}

fn name(s: &str) -> Result<Principal> {
    let bare = s.strip_prefix("svc:").unwrap_or(s);
    Ok(Principal::svc(bare)?)
}

async fn load(conn: &mut PgConnection, p: &Principal) -> Result<Option<ServiceAccount>> {
    let row = sqlx::query(
        "select created_by, created_at,
                exists (select 1 from principal_keys k where k.principal = a.name) as has_key
         from service_accounts a where name = $1",
    )
    .bind(p.to_string())
    .fetch_optional(&mut *conn)
    .await?;
    let Some(r) = row else { return Ok(None) };
    let managers = grants::list(conn, Some(&Resource::svc(p)?), None)
        .await?
        .into_iter()
        .filter(|g| g.verb == Verb::Manage)
        .map(|g| g.principal)
        .collect();
    Ok(Some(ServiceAccount {
        name: p.clone(),
        managers,
        created_by: stored(&r.get::<String, _>("created_by"))?,
        created_at: Timestamp::new(r.get::<OffsetDateTime, _>("created_at")),
        has_key: r.get("has_key"),
    }))
}

fn manages(caller: &Caller, p: &Principal) -> bool {
    caller.attempt.is_none() && Resource::svc(p).is_ok_and(|r| caller.can(Verb::Manage, &r))
}

/// `PUT /service-accounts/{name}`: an admin makes one, or sets who manages
/// it. Managers are users or teams.
pub(super) async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(n): Path<String>,
    w: Write<PutServiceAccount>,
) -> Result<Response> {
    caller.require_admin()?;
    let p = name(&n)?;
    let managers = &w.body.managers;
    if managers.len() > MAX_MANAGERS
        || managers
            .iter()
            .any(|m| !matches!(m.kind(), PrincipalKind::User | PrincipalKind::Team))
    {
        return Err(Error::invalid(format!(
            "managers are at most {MAX_MANAGERS} users or teams"
        )));
    }
    let mut tx = ctx
        .begin_for(std::iter::once(&p).chain(managers), [])
        .await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let known: bool =
        sqlx::query_scalar("select exists (select 1 from service_accounts where name = $1)")
            .bind(p.to_string())
            .fetch_one(&mut *tx)
            .await?;
    // Checked before the row exists, since the row would count as a use.
    if !known && !names::unclaimed(&mut tx, &p).await? {
        // Something already refers to the name (a key, a grant): it would
        // be inherited by the account.
        return Err(Error::conflict(
            ErrorCode::Conflict,
            format!("{p} is not registered, but the name is already in use"),
        )
        .with_hint("remove what refers to it first"));
    }
    let made = sqlx::query(
        "insert into service_accounts (name, created_by) values ($1, $2) on conflict do nothing",
    )
    .bind(p.to_string())
    .bind(caller.principal.to_string())
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;
    let resource = Resource::svc(&p)?;
    for m in managers {
        let g = Grant {
            principal: m.clone(),
            verb: Verb::Manage,
            resource: resource.clone(),
        };
        grants::add_kept(&mut tx, &g, WRITER).await?;
    }
    grants::remove_kept(&mut tx, Verb::Manage, &resource, WRITER, managers).await?;
    let account = load(&mut tx, &p)
        .await?
        .ok_or_else(|| Error::internal("a service account just written is missing"))?;
    let status = if made {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    tx.commit_with(status, &account).await
}

/// `GET /service-accounts`: every one for an admin, else those the caller
/// manages.
pub(super) async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<ServiceAccounts>> {
    let mut conn = ctx.conn().await?;
    let names: Vec<String> = sqlx::query_scalar("select name from service_accounts order by name")
        .fetch_all(&mut *conn)
        .await?;
    let mut accounts = vec![];
    for n in names {
        let p = stored(&n)?;
        if manages(&caller, &p)
            && let Some(a) = load(&mut conn, &p).await?
        {
            accounts.push(a);
        }
    }
    Ok(Json(ServiceAccounts { accounts }))
}

/// `GET /service-accounts/{name}`.
pub(super) async fn get(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(n): Path<String>,
) -> Result<Json<ServiceAccount>> {
    let p = name(&n)?;
    let mut conn = ctx.conn().await?;
    load(&mut conn, &p)
        .await?
        .filter(|_| manages(&caller, &p))
        .map(Json)
        .ok_or_else(|| Error::not_found(format!("no service account {p}")))
}

/// `DELETE /service-accounts/{name}`: an admin removes it. Everything given
/// to the name ends with it, and so do its sessions; agents it owned stay,
/// with nobody to claim for them until they are applied under another
/// account.
pub(super) async fn delete(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(n): Path<String>,
) -> Result<Response> {
    caller.require_admin()?;
    let p = name(&n)?;
    let policies = crate::policies::channel();
    let mut tx = ctx.begin_for([&p], [&policies]).await?;
    let gone = sqlx::query("delete from service_accounts where name = $1")
        .bind(p.to_string())
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if gone == 0 {
        return Err(Error::not_found(format!("no service account {p}")));
    }
    crate::sessions::end_account(&mut tx, &p).await?;
    names::release(&mut tx, &caller.actor(), &p).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
