//! `POST /tasks/{id}/{action}`: every change to one task. Each is the
//! same: find the task, lock its channel, load it again, ask
//! `stafet_core::apply`, store what it answers and append its events.

use std::collections::BTreeSet;

use axum::{
    Extension,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use stafet_core::{self as core, Command};
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write, locks};
use stafet_proto::{
    ApiError, ErrorCode, Hold, Id, IdKind, Task, TaskState, Verb,
    api::{
        Reason,
        tasks::{
            AmendRequest, ApproveRequest, AssignRequest, AssignTo, BlockRequest, CompleteRequest,
            Completed, FailRequest, NeedsRequest, PassRequest, PreemptRequest, RenewRequest,
            RenewResponse, UnblockRequest,
        },
    },
};

use super::{Shared, store};
use crate::{
    access::tokens,
    log::store::{NewMessage, post_message},
    policies::gate::{self, Ask},
};

/// Seconds an attempt token outlives its lease, so a renewal sent just
/// before the lease ends still gets through to the fence.
pub(super) const TOKEN_GRACE: u64 = 60;

/// Who may see a task at all: readers of its channel, its own attempt,
/// and the person it is assigned to.
pub fn visible(caller: &Caller, t: &Task) -> bool {
    caller.can_on_channel(Verb::Read, &t.channel)
        || caller.attempt.as_ref().is_some_and(|a| a.task == t.id)
        || (caller.principal.is_user() && caller.principal == t.assignee)
}

/// The caller as the rules see it. An attempt token counts as the holder
/// only for its own task, and manages nothing.
fn actor(caller: &Caller, t: &Task) -> core::Actor {
    let attempt = caller
        .attempt
        .as_ref()
        .filter(|a| a.task == t.id)
        .map(|a| a.epoch);
    let manages = caller.attempt.is_none()
        && (caller.principal == t.owner
            || caller.teams().contains(&t.owner)
            || caller.can_on_channel(Verb::Manage, &t.channel));
    core::Actor {
        principal: caller.principal.clone(),
        account: None,
        via: caller.via,
        attempt,
        manages,
    }
}

fn body<T: DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| Error::invalid(format!("the body is not valid: {e}")))
}

/// What was said with an action: its `text`, or its `reason`. It is also
/// posted in the thread, because the thread is all the next attempt reads:
/// a question, its answer, why the last attempt failed or was passed on.
fn words(body: &Value) -> Option<String> {
    let s = body.get("text").or_else(|| body.get("reason"))?.as_str()?;
    (!s.trim().is_empty()).then(|| s.to_owned())
}

/// The action's command, from its body.
fn command(action: &str, v: Value) -> Result<Command> {
    Ok(match action {
        "renew" => {
            let r: RenewRequest = body(v)?;
            Command::Renew {
                spent_usd: r.spent_usd,
                harness: r.harness,
                model: r.model,
            }
        }
        "complete" => {
            let r: CompleteRequest = body(v)?;
            Command::Complete {
                text: r.text,
                data: r.data,
                check: r.check,
            }
        }
        "fail" => {
            let r: FailRequest = body(v)?;
            Command::Fail {
                text: r.text,
                retry: r.retry,
                kind: r.kind,
            }
        }
        "release" => Command::Release {
            reason: body::<Reason>(v)?.reason,
        },
        "pass" => Command::Pass {
            reason: body::<PassRequest>(v)?.reason,
        },
        "block" => {
            let r: BlockRequest = body(v)?;
            Command::Block {
                hold: Hold {
                    kind: r.kind,
                    text: r.text,
                    request: r.request,
                },
            }
        }
        "unblock" => Command::Unblock {
            text: body::<UnblockRequest>(v)?.text,
        },
        "approve" => {
            body::<ApproveRequest>(v)?;
            Command::Approve
        }
        "assign" => {
            let r: AssignRequest = body(v)?;
            Command::Assign {
                to: r.to,
                reason: r.reason,
            }
        }
        "needs" => {
            let mut needs = body::<NeedsRequest>(v)?.needs;
            needs.sort();
            needs.dedup();
            Command::SetNeeds { needs }
        }
        "preempt" => Command::Preempt {
            reason: body::<PreemptRequest>(v)?.reason,
        },
        "cancel" => Command::Cancel {
            reason: body::<Reason>(v)?.reason,
        },
        "reopen" => Command::Reopen {
            reason: body::<Reason>(v)?.reason,
        },
        "amend" => {
            let r: AmendRequest = body(v)?;
            Command::Amend {
                text: r.text,
                data: r.data,
            }
        }
        _ => return Err(Error::not_found("no such route")),
    })
}

pub(super) async fn act(
    State(ctx): State<Ctx>,
    Extension(shared): Extension<std::sync::Arc<Shared>>,
    caller: Caller,
    Path((id, action)): Path<(String, String)>,
    w: Write<Value>,
) -> Result<Response> {
    let id = Id::parse_as(IdKind::Message, &id)?;
    let words = words(&w.body);
    let completing = action == "complete";
    let if_read = completing && w.body.get("if_read").and_then(Value::as_bool) != Some(false);
    let cmd = command(&action, w.body)?;
    let hidden = || Error::not_found(format!("no task {id}"));
    let new_needs = match &cmd {
        Command::SetNeeds { needs } => Some(needs.clone()),
        _ => None,
    };
    // Unlocked, to learn what to lock. The channel never changes.
    let mut chans = BTreeSet::new();
    {
        let mut conn = ctx.conn().await?;
        let t = store::load(&mut conn, id).await?.ok_or_else(hidden)?;
        if !visible(&caller, &t) {
            return Err(hidden());
        }
        chans.insert(t.channel);
        for (n, c) in store::channels_of(&mut conn, new_needs.as_deref().unwrap_or(&[])).await? {
            if !caller.can_on_channel(Verb::Read, &c) {
                return Err(Error::not_found(format!("no task {n}")));
            }
            chans.insert(c);
        }
    }
    let mut tx = ctx.begin(&chans).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    if let Some(needs) = &new_needs {
        // Cycles can close through tasks in channels this write does not
        // lock; one lock for every change to the graph keeps the check true.
        sqlx::query("select pg_advisory_xact_lock($1, $2)")
            .bind(locks::KERNEL)
            .bind(locks::TASK_NEEDS)
            .execute(&mut *tx)
            .await?;
        let graph = store::needs_graph(&mut tx, needs).await?;
        let edges = |x: &Id| graph.get(x).cloned().unwrap_or_default();
        if core::creates_cycle(&id, needs, edges) {
            return Err(Error::invalid("these needs would make a cycle"));
        }
    }
    let before = store::load(&mut tx, id).await?.ok_or_else(hidden)?;
    if matches!(cmd, Command::Reopen { .. }) {
        crate::log::store::refuse_closed(&mut tx, &before.channel).await?;
    }
    let mut c = store::rule_ctx(
        &mut tx,
        &before,
        Some(actor(&caller, &before)),
        shared.settings.lease_secs,
        new_needs.as_deref(),
        None,
    )
    .await?;
    if let Command::Assign { to, .. } = &cmd {
        let to = match to {
            AssignTo::Principal(p) => Some(p),
            AssignTo::Person => c.channel.person.as_ref(),
        };
        if let Some(a) = to.filter(|a| a.is_named_agent()) {
            let d = gate::may_take(&mut tx, a, &Ask::task(&before)).await?;
            if !d.allowed() {
                return Err(gate::refusal(a, &d));
            }
        }
    }
    let renew = matches!(cmd, Command::Renew { .. });
    // Asked again at every renewal, so a policy written or retired while an
    // agent works takes effect within a lease.
    if renew && let Some(h) = before.holder.as_ref().filter(|h| h.agent.is_agent()) {
        c.refused = gate::refused(&mut tx, &h.agent, &before).await?;
    }
    // The posts about this task the holder's feed got during the attempt.
    // A completion answers them, so a correction that came while the work
    // was done is in front of the agent as it finishes.
    let posts = match before.holder.as_ref().filter(|_| completing) {
        Some(h) => crate::route::about_task(&mut tx, &h.agent, id, h.since).await?,
        None => vec![],
    };
    let unread = posts
        .iter()
        .filter(|p| p.state == stafet_proto::api::route::ItemState::Unread)
        .count();
    if if_read && unread > 0 {
        // The refusal delivers them whole, so they are read now: the
        // agent decides, and completing again goes through. Outside the
        // write's transaction, which the refusal rolls back.
        let ids: Vec<i64> = posts
            .iter()
            .filter(|p| p.state == stafet_proto::api::route::ItemState::Unread)
            .map(|p| p.id)
            .collect();
        drop(tx);
        let mut conn = ctx.conn().await?;
        sqlx::query(
            "update feed_items set state = 'read', read_at = now()
             where id = any($1) and state = 'unread'",
        )
        .bind(&ids)
        .execute(&mut *conn)
        .await?;
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "{unread} post(s) about this task came while you worked on it; not completed yet"
            ),
        )
        .with_hint(
            "read them; change the work for a post from whoever gives you work, reply in the task's thread about any other, then complete again",
        )
        .with_data(json!({ "posts": posts }))
        .into());
    }
    let tr = core::apply(&before, cmd, &c).map_err(store::refused)?;
    let t = tr.task;
    store::save(&mut tx, &t).await?;
    if let Some(needs) = &new_needs {
        store::set_needs(&mut tx, id, needs).await?;
    }
    store::append(&mut tx, &caller.actor(), &t, &tr.events).await?;
    if let Some(text) = words {
        let m = NewMessage {
            text,
            data: Some(json!({ "action": action })),
            thread: Some(id),
            ..Default::default()
        };
        post_message(&mut tx, &caller.actor(), &t.channel, m).await?;
    }
    store::after(&mut tx, &before, &t, c.now).await?;
    if completing {
        return tx
            .commit_with(StatusCode::OK, &Completed { task: t, posts })
            .await;
    }
    if !renew {
        return tx.commit_with(StatusCode::OK, &t).await;
    }
    // A renewal that ended the claim (over budget, or refused by a policy)
    // is answered like any refused renewal: 409 `stale_claim` is the one
    // signal to stop.
    match t.holder.as_ref().filter(|_| t.state == TaskState::Claimed) {
        Some(h) => {
            let lease_until = h.lease_until;
            let secs = shared.settings.lease_secs + TOKEN_GRACE;
            tokens::extend(&mut tx, caller.token_id, secs).await?;
            // A renewal is a sighting of the session it runs through.
            if let Some(session) = caller.via {
                crate::sessions::touch(&mut tx, session).await?;
            }
            tx.commit_with(StatusCode::OK, &RenewResponse { lease_until })
                .await
        }
        None => {
            let ended = tr
                .events
                .iter()
                .map(|e| &e.data)
                .find(|d| d.ended.is_some());
            let e = ApiError::new(ErrorCode::StaleClaim, "this renewal ended the claim")
                .with_hint("stop work on the task")
                .with_data(json!({
                    "state": t.state, "hold": t.hold,
                    "ended": ended.and_then(|e| e.ended),
                    "reason": ended.and_then(|e| e.reason.as_ref()),
                }));
            let status = StatusCode::from_u16(e.status()).unwrap_or(StatusCode::CONFLICT);
            let r = tx
                .commit_with(status, &stafet_proto::ErrorBody::from(e))
                .await?;
            Ok(r.into_response())
        }
    }
}
