//! Passes to the credential store beside the board (`docs/07_secrets.md`).
//! The board signs them; the CLI and the runner take one to the store and
//! move the value themselves, so it never comes through here.

use std::collections::BTreeSet;

use axum::{Json, extract::State, http::StatusCode};
use stafet_kernel::{Caller, Ctx, Error, Result};
use stafet_proto::{
    ErrorCode, Principal, TaskState,
    api::credentials::{AskPasses, Pass, Passes, ReadPass},
    credentials::{Limits, missing},
    resources::{is_exposed, limits},
};
use uuid::Uuid;

use crate::{
    resources, tasks,
    vault::{self, Op},
};

/// Where the store is, on a server that runs one.
pub(crate) fn store(ctx: &Ctx) -> Result<String> {
    ctx.config().vault_url.clone().ok_or_else(|| {
        Error::not_found("this server runs no credential store")
            .with_hint("start it with STAFET_VAULT_URL, or keep the value in runner.yaml")
    })
}

/// Leave to do `op` with the value at `id`, for a minute.
pub(crate) fn pass(
    ctx: &Ctx,
    op: Op,
    name: &str,
    id: Uuid,
    who: &Principal,
    task: &str,
) -> Result<Pass> {
    let url = store(ctx)?;
    Ok(Pass {
        credential: name.to_owned(),
        id: id.to_string(),
        url,
        pass: vault::pass(ctx.keyring()?.current(), op, id, who, task)?,
    })
}

/// `POST /credentials/passes`: for a live claim held through a session of
/// the caller's, a pass for each of the secrets named
/// that the task's channel shares.
pub(super) async fn passes(
    State(ctx): State<Ctx>,
    caller: Caller,
    stafet_kernel::Json(q): stafet_kernel::Json<AskPasses>,
) -> Result<(StatusCode, Json<Passes>)> {
    // An agent has an attempt token, or a key of its own, and gets none.
    if !caller.principal.is_account() || caller.attempt.is_some() {
        return Err(Error::forbidden(
            "only the account of a runner session takes a credential",
        ));
    }
    let mut conn = ctx.conn().await?;
    let own: bool =
        sqlx::query_scalar("select exists (select from sessions where id = $1 and account = $2)")
            .bind(q.session.uuid())
            .bind(caller.principal.to_string())
            .fetch_one(&mut *conn)
            .await?;
    if !own {
        return Err(Error::not_found(format!("no session {}", q.session)));
    }
    let gone = || {
        Error::api(
            ErrorCode::StaleClaim,
            format!(
                "{} is not held at epoch {} by this session",
                q.task, q.epoch
            ),
        )
    };
    let t = tasks::load(&mut conn, q.task).await?.ok_or_else(gone)?;
    let h = t.holder.as_ref().ok_or_else(gone)?;
    let live: bool = sqlx::query_scalar(
        "select exists (select from tasks where id = $1 and state = 'claimed' and epoch = $2
                            and lease_until > now())",
    )
    .bind(q.task.uuid())
    .bind(i64::try_from(q.epoch).unwrap_or(i64::MAX))
    .fetch_one(&mut *conn)
    .await?;
    if !live
        || t.state != TaskState::Claimed
        || h.via != Some(q.session)
        || h.account.as_ref() != Some(&caller.principal)
    {
        return Err(gone());
    }
    let mut may = resources::secrets(&mut conn, &t.channel).await?;
    let have: BTreeSet<String> = may.keys().cloned().collect();
    let refused = missing(q.names.iter().map(String::as_str), &have);
    if !refused.is_empty() {
        return Err(Error::forbidden(format!(
            "{} shares no secret {}",
            t.channel,
            refused.join(", ")
        )));
    }
    let mut out = vec![];
    for name in q.names.iter().collect::<BTreeSet<_>>() {
        let Some((object, id)) = may.remove(name) else {
            continue;
        };
        let expose = is_exposed(&object);
        out.push(ReadPass {
            pass: pass(&ctx, Op::Read, name, id, &h.agent, &t.id.to_string())?,
            limits: if expose {
                Limits::default()
            } else {
                limits(&object)?
            },
            expose,
        });
    }
    Ok((StatusCode::OK, Json(Passes { passes: out })))
}
