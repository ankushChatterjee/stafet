//! HTTP handlers for channels, messages, threads and labels. Each checks
//! access, then calls `store`. What a caller cannot read is 404.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use stafet_kernel::{Caller, Ctx, Error, Path, Query, Result, Write};
use stafet_proto::{
    ChannelPath, Id, IdKind, Message, Resource, Verb,
    api::log::{
        ChannelSummary, Channels, ChannelsQuery, CloseChannel, JoinRequest, LabelRequest, Members,
        Messages, MessagesQuery, PostMessage, PutChannelSettings, Thread, ThreadQuery,
    },
};

use super::store::{self, LabelChange, NewMessage};
use crate::{
    policies::{self, kept},
    resources,
};

/// `/channels/{path}/{action}`: the last segment is the action, so a
/// channel may itself be named `messages`.
fn split(rest: &str, want: &str) -> Result<ChannelPath> {
    match rest.rsplit_once('/') {
        Some((path, action)) if action == want => Ok(path.parse()?),
        _ => Err(Error::not_found("no such route")),
    }
}

fn action(rest: &str) -> &str {
    rest.rsplit_once('/').map_or("", |(_, a)| a)
}

pub(super) async fn channels(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<ChannelsQuery>,
) -> Result<Json<Channels>> {
    let mut conn = ctx.conn().await?;
    let heads = stafet_kernel::log::heads(&mut conn, q.under.as_ref()).await?;
    let closed = store::all_closed(&mut conn, q.under.as_ref()).await?;
    let is_closed = |c: &ChannelPath| {
        !closed.is_empty() && c.ancestors_and_self().any(|c| closed.contains(c.as_str()))
    };
    let channels = heads
        .into_iter()
        .filter(|h| is_closed(&h.channel) == q.closed)
        .filter(|h| caller.can_on_channel(Verb::Read, &h.channel))
        .map(|h| ChannelSummary {
            channel: h.channel,
            last_seq: u64::try_from(h.seq).unwrap_or(0),
            last_at: Some(h.last_at),
            opener: h.opener,
            opened_at: h.opened_at,
        })
        .collect();
    Ok(Json(Channels { channels }))
}

pub(super) async fn channel_get(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(rest): Path<String>,
    q: axum::extract::RawQuery,
) -> Result<Response> {
    let query = q.0.unwrap_or_default();
    match action(&rest) {
        "messages" => {
            let channel = split(&rest, "messages")?;
            caller.require_on_channel(Verb::Read, &channel)?;
            let q: MessagesQuery = serde_urlencoded_query(&query)?;
            let limit = q.limit.unwrap_or(50).clamp(1, 200);
            let mut conn = ctx.conn().await?;
            let mut messages = store::roots(&mut conn, &channel, q.before, limit).await?;
            store::present(&mut conn, &caller, &mut messages).await?;
            Ok(Json(Messages { messages }).into_response())
        }
        "settings" => {
            let channel = split(&rest, "settings")?;
            caller.require_on_channel(Verb::Read, &channel)?;
            let mut conn = ctx.conn().await?;
            Ok(Json(store::settings(&mut conn, &channel).await?).into_response())
        }
        "resources" => resources::get(&ctx, &caller, &split(&rest, "resources")?).await,
        "members" => {
            let channel = split(&rest, "members")?;
            caller.require_on_channel(Verb::Read, &channel)?;
            let mut conn = ctx.conn().await?;
            let members = kept::joined(&mut conn, &channel).await?;
            Ok(Json(Members { members }).into_response())
        }
        _ => Err(Error::not_found("no such route")),
    }
}

fn serde_urlencoded_query<T: serde::de::DeserializeOwned>(q: &str) -> Result<T> {
    serde_urlencoded::from_str(q)
        .map_err(|e| Error::invalid(format!("the query is not valid: {e}")))
}

pub(super) async fn channel_post(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(rest): Path<String>,
    w: Write<serde_json::Value>,
) -> Result<Response> {
    if action(&rest) == "join" {
        let channel = split(&rest, "join")?;
        return join(
            ctx,
            caller,
            channel,
            Write {
                body: body(w.body)?,
                idempotency: w.idempotency,
            },
        )
        .await;
    }
    if action(&rest) == "resources" {
        let channel = split(&rest, "resources")?;
        return resources::post(&ctx, &caller, &channel, &body(w.body)?).await;
    }
    if action(&rest) == "close" {
        let channel = split(&rest, "close")?;
        caller.require_on_channel(Verb::Manage, &channel)?;
        let b: CloseChannel = body(w.body)?;
        if b.under && !caller.can_on_tree(Verb::Manage, &channel) {
            return Err(Error::forbidden(format!(
                "{} may not manage every channel under {channel}",
                caller.principal
            ))
            .with_hint(format!("that takes manage on channel:{channel}/* too")));
        }
        let mut tx = ctx.begin([&channel]).await?;
        if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
            return Ok(r);
        }
        let c = store::close(&mut tx, &channel, b.under, &caller.actor()).await?;
        return tx.commit_with(StatusCode::OK, &c).await;
    }
    let channel = split(&rest, "messages")?;
    let b: PostMessage = body(w.body)?;
    if !replies_to_own_task(&ctx, &caller, &channel, b.thread).await? {
        caller.require_on_channel(Verb::Post, &channel)?;
    }
    let mut tx = ctx.begin([&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let m = NewMessage {
        text: b.text,
        data: b.data,
        files: b.files,
        labels: b.labels,
        thread: b.thread,
    };
    let msg = store::post_message(&mut tx, &caller.actor(), &channel, m).await?;
    tx.commit_with(StatusCode::CREATED, &msg).await
}

pub(super) async fn channel_put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(rest): Path<String>,
    w: Write<PutChannelSettings>,
) -> Result<Response> {
    let channel = split(&rest, "settings")?;
    caller.require_on_channel(Verb::Manage, &channel)?;
    let mut tx = ctx.begin([&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    store::put_settings(&mut tx, &channel, &w.body, &caller.actor()).await?;
    let now = store::settings(&mut tx, &channel).await?;
    tx.commit_with(StatusCode::OK, &now).await
}

/// `POST /channels/{path}/join`: shorthand for the policy that lets the
/// agent take any task under the path. It is the owner's to write, so the
/// rule for writing policies says who may call this: the agent's owner, or
/// whoever manages the service account that owns it, and no agent. It gives
/// nobody any right on the channel. Joining again changes nothing.
async fn join(
    ctx: Ctx,
    caller: Caller,
    channel: ChannelPath,
    w: Write<JoinRequest>,
) -> Result<Response> {
    if !caller.principal.is_account() || caller.attempt.is_some() {
        return Err(
            Error::forbidden("an agent joins no channel, not even itself")
                .with_hint(format!("its owner does: `stafet join {channel} <agent>`")),
        );
    }
    // Who may not read the channel learns nothing about it.
    if !caller.can_on_channel(Verb::Read, &channel)
        && !caller.can(Verb::Read, &Resource::Below(channel.clone()))
    {
        return Err(Error::not_found(format!("no channel {channel}")));
    }
    let agent = w.body.agent;
    let source =
        stafet_policy::join_policy(&agent, &channel).map_err(|e| Error::invalid(e.to_string()))?;
    let policies = policies::channel();
    let mut tx = ctx.begin_for([&agent], [&policies]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let owner = crate::directory::owners(&mut tx, std::slice::from_ref(&agent))
        .await?
        .remove(&agent)
        .ok_or_else(|| Error::not_found(format!("no agent {agent}")))?;
    let p = kept::keep(
        &mut tx,
        &caller.actor(),
        &kept::join_key(&channel, &agent),
        &source,
        |v| {
            policies::check_may_write(&caller, v, Some(&owner)).map_err(|_| {
                Error::forbidden(format!("{} may not join {agent}", caller.principal)).with_hint(
                    format!("its owner joins it: {owner}, or whoever manages it"),
                )
            })
        },
    )
    .await?;
    let m = kept::member(&kept::join_prefix(&channel), &p)
        .ok_or_else(|| Error::internal("a join just written is not one"))?;
    tx.commit_with(StatusCode::OK, &m).await
}

fn body<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| Error::invalid(format!("the body is not valid: {e}")))
}

fn message_id(s: &str) -> Result<Id> {
    Ok(Id::parse_as(IdKind::Message, s)?)
}

/// Whether the caller replies in its own task's thread, which it may
/// whatever its grants: with the attempt token of its claim, or as the
/// agent that holds the task or ended its last attempt
/// ([`stafet_core::may_write_in_thread`]).
async fn replies_to_own_task(
    ctx: &Ctx,
    caller: &Caller,
    channel: &ChannelPath,
    thread: Option<Id>,
) -> Result<bool> {
    let Some(t) = thread else {
        return Ok(false);
    };
    let mut conn = ctx.conn().await?;
    let Some(m) = store::message(&mut conn, t).await? else {
        return Ok(false);
    };
    if m.channel != *channel {
        return Ok(false);
    }
    if let Some(a) = &caller.attempt {
        return Ok(m.thread == a.task);
    }
    let Some(task) = crate::tasks::load(&mut conn, m.thread).await? else {
        return Ok(false);
    };
    let now: time::OffsetDateTime = sqlx::query_scalar("select now()")
        .fetch_one(&mut *conn)
        .await?;
    let now = stafet_proto::Timestamp::new(now);
    Ok(stafet_core::may_write_in_thread(
        &task,
        &caller.principal,
        now,
    ))
}

/// The message, if the caller may read its channel or it is in the
/// thread of the caller's own attempt; else 404 as if absent.
async fn readable(conn: &mut sqlx::PgConnection, caller: &Caller, id: Id) -> Result<Message> {
    let own = |m: &Message| caller.attempt.as_ref().is_some_and(|a| a.task == m.thread);
    match store::message(conn, id).await? {
        Some(m) if caller.can_on_channel(Verb::Read, &m.channel) || own(&m) => Ok(m),
        _ => Err(Error::not_found(format!("no message {id}"))),
    }
}

pub(super) async fn get_message(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<Message>> {
    let id = message_id(&id)?;
    let mut conn = ctx.conn().await?;
    let mut m = [readable(&mut conn, &caller, id).await?];
    store::present(&mut conn, &caller, &mut m).await?;
    let [m] = m;
    Ok(Json(m))
}

pub(super) async fn get_thread(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
    Query(q): Query<ThreadQuery>,
) -> Result<Json<Thread>> {
    let id = message_id(&id)?;
    let mut conn = ctx.conn().await?;
    let root = readable(&mut conn, &caller, id).await?;
    let max = stafet_proto::api::log::MAX_THREAD_PAGE;
    let limit = q.limit.unwrap_or(max).clamp(1, max);
    let (mut messages, next) =
        store::thread(&mut conn, root.thread, q.after_seq.unwrap_or(0), limit).await?;
    store::present(&mut conn, &caller, &mut messages).await?;
    Ok(Json(Thread { messages, next }))
}

pub(super) async fn labels(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
    w: Write<LabelRequest>,
) -> Result<Response> {
    let id = message_id(&id)?;
    let channel = {
        let mut conn = ctx.conn().await?;
        readable(&mut conn, &caller, id).await?.channel
    };
    caller.require_on_channel(Verb::Label, &channel)?;
    let mut tx = ctx.begin([&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let b = w.body;
    let change = LabelChange {
        set: b.set,
        remove: b.remove,
        if_absent: b.if_absent,
    };
    store::set_labels(&mut tx, &caller.actor(), id, change).await?;
    // The message as it now is, as the clients and docs/02 expect.
    let gone = || Error::not_found(format!("no message {id}"));
    let mut m = [store::message(&mut tx, id).await?.ok_or_else(gone)?];
    store::present(&mut tx, &caller, &mut m).await?;
    let [m] = m;
    tx.commit_with(StatusCode::OK, &m).await
}
