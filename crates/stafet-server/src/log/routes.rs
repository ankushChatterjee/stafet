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
    ChannelPath, Id, IdKind, Message, Verb,
    api::log::{
        ChannelSummary, Channels, ChannelsQuery, LabelRequest, Messages, MessagesQuery,
        PostMessage, PutChannelSettings, Thread, ThreadQuery,
    },
};

use super::store::{self, LabelChange, NewMessage};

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
    let channels = heads
        .into_iter()
        .filter(|h| caller.can_on_channel(Verb::Read, &h.channel))
        .map(|h| ChannelSummary {
            channel: h.channel,
            last_seq: u64::try_from(h.seq).unwrap_or(0),
            last_at: Some(h.last_at),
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
    w: Write<PostMessage>,
) -> Result<Response> {
    let channel = split(&rest, "messages")?;
    let b = w.body;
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
    store::put_settings(&mut tx, &channel, &w.body, &caller.principal).await?;
    let now = store::settings(&mut tx, &channel).await?;
    tx.commit_with(StatusCode::OK, &now).await
}

fn message_id(s: &str) -> Result<Id> {
    Ok(Id::parse_as(IdKind::Message, s)?)
}

/// Whether the caller is an attempt token replying in its own task's
/// thread, which it may whatever its agent's grants.
async fn replies_to_own_task(
    ctx: &Ctx,
    caller: &Caller,
    channel: &ChannelPath,
    thread: Option<Id>,
) -> Result<bool> {
    let (Some(a), Some(t)) = (&caller.attempt, thread) else {
        return Ok(false);
    };
    let mut conn = ctx.conn().await?;
    Ok(store::message(&mut conn, t)
        .await?
        .is_some_and(|m| m.thread == a.task && m.channel == *channel))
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
