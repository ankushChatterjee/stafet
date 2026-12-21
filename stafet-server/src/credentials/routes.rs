//! `POST /credentials/uses` (a runner's report) and `GET` (the audit).

use axum::{Json, extract::State, http::StatusCode, response::Response};
use sqlx::Row;
use stafet_kernel::{Caller, Ctx, Error, Query, Result, Write};
use stafet_proto::{
    Id, IdKind, Principal, PrincipalKind, Resource, Timestamp, Verb,
    api::credentials::{
        CredentialUse, CredentialUses, MAX_USES_PER_REPORT, Recorded, ReportUses, UsesQuery,
    },
    credentials::check_name,
};
use time::OffsetDateTime;

use crate::sessions;

const MAX_PAGE: u32 = 1000;
const DEFAULT_PAGE: u32 = 100;
const MAX_TEXT: usize = 2048;

fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored credential use: {e}"))
}

/// Whether `caller` may read the audit of `account`: it is that account,
/// manages that service account, or is an admin. An attempt token never.
fn may_read(caller: &Caller, account: &Principal) -> bool {
    if caller.attempt.is_some() {
        return false;
    }
    caller.principal == *account
        || caller.is_admin()
        || (account.kind() == PrincipalKind::Svc
            && Resource::svc(account).is_ok_and(|r| caller.can(Verb::Manage, &r)))
}

/// `POST /credentials/uses`: the runner of a session of the caller's
/// account says what its proxy did. The board stamps the time.
pub(super) async fn report(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<ReportUses>,
) -> Result<Response> {
    if !caller.principal.is_account() || caller.attempt.is_some() {
        return Err(Error::forbidden(
            "only the account of a runner session reports credential use",
        ));
    }
    let b = &w.body;
    if b.uses.len() > MAX_USES_PER_REPORT {
        return Err(Error::invalid(format!(
            "a report carries at most {MAX_USES_PER_REPORT} uses"
        )));
    }
    for u in &b.uses {
        check_name(&u.credential)?;
        if u.host.len() > MAX_TEXT
            || u.path.len() > MAX_TEXT
            || u.method.len() > 32
            || u.reason.as_ref().is_some_and(|r| r.len() > MAX_TEXT)
        {
            return Err(Error::invalid("a use's host, method or path is too long"));
        }
    }
    let mut tx = ctx.begin_unlocked().await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    // The session may have ended since: a report about what ran through it
    // is still the account's own. Another account's session is not.
    let Some(s) = sessions::get_session(&mut tx, b.session)
        .await?
        .filter(|s| s.account == caller.principal)
    else {
        return Err(Error::not_found(format!("no session {}", b.session)));
    };
    for u in &b.uses {
        sqlx::query(
            "insert into credential_uses
                 (credential, agent, account, session, task, epoch, host, method, path, allowed, reason)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(&u.credential)
        .bind(u.agent.to_string())
        .bind(s.account.to_string())
        .bind(s.id.uuid())
        .bind(u.task.uuid())
        .bind(i64::try_from(u.epoch).unwrap_or(i64::MAX))
        .bind(&u.host)
        .bind(&u.method)
        .bind(&u.path)
        .bind(u.allowed)
        .bind(u.reason.as_deref())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit_with(
        StatusCode::OK,
        &Recorded {
            recorded: b.uses.len() as u64,
        },
    )
    .await
}

/// `GET /credentials/uses`, newest first.
pub(super) async fn list(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<UsesQuery>,
) -> Result<Json<CredentialUses>> {
    let account = match &q.account {
        Some(a) if may_read(&caller, a) => Some(a.clone()),
        Some(a) => {
            return Err(Error::forbidden(format!(
                "{} may not read {a}'s credential audit",
                caller.principal
            ))
            .with_hint("the account itself, whoever manages it, and an admin read it"));
        }
        None if caller.attempt.is_none() && caller.is_admin() => None,
        None if caller.attempt.is_none() => Some(caller.principal.clone()),
        None => return Err(Error::forbidden("an attempt token reads no audit")),
    };
    let limit = q.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let mut conn = ctx.conn().await?;
    let rows = sqlx::query(
        "select at, credential, agent, account, session, task, epoch, host, method, path,
                allowed, reason
         from credential_uses
         where ($1::text is null or account = $1)
           and ($2::text is null or credential = $2)
           and ($3::text is null or agent = $3)
           and ($4::uuid is null or task = $4)
         order by id desc limit $5",
    )
    .bind(account.as_ref().map(ToString::to_string))
    .bind(q.credential.as_deref())
    .bind(q.agent.as_ref().map(ToString::to_string))
    .bind(q.task.map(|t| t.uuid()))
    .bind(i64::from(limit))
    .fetch_all(&mut *conn)
    .await?;
    let uses = rows
        .iter()
        .map(|r| {
            Ok(CredentialUse {
                at: Timestamp::new(r.get::<OffsetDateTime, _>("at")),
                credential: r.get("credential"),
                agent: r.get::<String, _>("agent").parse().map_err(stored)?,
                account: r.get::<String, _>("account").parse().map_err(stored)?,
                session: Id::from_uuid(IdKind::Session, r.get("session")).map_err(stored)?,
                task: Id::from_uuid(IdKind::Message, r.get("task")).map_err(stored)?,
                epoch: u64::try_from(r.get::<i64, _>("epoch")).unwrap_or(0),
                host: r.get("host"),
                method: r.get("method"),
                path: r.get("path"),
                allowed: r.get("allowed"),
                reason: r.get("reason"),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(CredentialUses { uses }))
}
