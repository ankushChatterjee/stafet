//! The log's rows, as functions other features call inside their own
//! transactions: a task's root is posted with `post_message`, a claim
//! label is set with `set_labels`, and a task reads its channel's person
//! with `settings`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Actor, Caller, Error, NewEvent, Policy, Result, Tx};
use stafet_proto::{
    ChannelPath, ErrorCode, EventKind, Id, IdKind, Labels, Message, Principal, Timestamp,
    api::log::{ChannelSettings, Closed, JoinPolicy, MAX_DESCRIPTION, PutChannelSettings},
    credentials::Need,
};
use time::OffsetDateTime;

use crate::policies::gate::{Ask, Gate};

/// A message to post. With `thread`, a reply in that thread.
#[derive(Debug, Clone, Default)]
pub struct NewMessage {
    pub text: String,
    pub data: Option<Value>,
    pub files: Vec<Id>,
    pub labels: Labels,
    pub thread: Option<Id>,
}

/// Labels to set and remove on one message, all or nothing.
#[derive(Debug, Clone, Default)]
pub struct LabelChange {
    pub set: Labels,
    pub remove: Vec<String>,
    /// Refuse with 409 `conflict` if any key in `set` is already there.
    pub if_absent: bool,
}

const MAX_TEXT: usize = 256 * 1024;
const MAX_LABELS: usize = 64;
const MAX_LABEL_KEY: usize = 100;
const MAX_LABEL_VALUE: usize = 1000;

fn check_labels<'a>(
    keys: impl IntoIterator<Item = &'a String>,
    values: impl IntoIterator<Item = &'a String>,
) -> Result<()> {
    let mut n = 0;
    for k in keys {
        n += 1;
        if k.is_empty() || k.len() > MAX_LABEL_KEY || k.chars().any(char::is_control) {
            return Err(Error::invalid(format!(
                "label key {k:?} is not valid: 1 to {MAX_LABEL_KEY} characters, no control characters"
            )));
        }
    }
    if n > MAX_LABELS {
        return Err(Error::invalid(format!(
            "at most {MAX_LABELS} labels at once"
        )));
    }
    if values.into_iter().any(|v| v.len() > MAX_LABEL_VALUE) {
        return Err(Error::invalid(format!(
            "a label value is at most {MAX_LABEL_VALUE} bytes"
        )));
    }
    Ok(())
}

/// Posts in `channel`, which `tx` must hold, and appends `message.posted`.
pub async fn post_message(
    tx: &mut Tx,
    actor: &Actor,
    channel: &ChannelPath,
    m: NewMessage,
) -> Result<Message> {
    if m.text.len() > MAX_TEXT {
        return Err(Error::too_large(format!(
            "text is at most {MAX_TEXT} bytes"
        )));
    }
    check_labels(m.labels.keys(), m.labels.values())?;
    // The board still says what became of the tasks it cancels there.
    if actor.principal != Actor::system().principal {
        refuse_closed(tx, channel).await?;
    }
    let id = Id::new(IdKind::Message);
    if m.thread.is_none() {
        may_start_thread(tx, actor, channel).await?;
    }
    let thread = match m.thread {
        None => id,
        Some(t) => {
            let row = sqlx::query("select thread, channel from messages where id = $1")
                .bind(t.uuid())
                .fetch_optional(&mut **tx)
                .await?
                .ok_or_else(|| Error::not_found(format!("no message {t}")))?;
            if row.get::<String, _>("channel") != channel.as_str() {
                return Err(Error::invalid(format!("{t} is not in {channel}"))
                    .with_hint("reply in the thread's own channel"));
            }
            Id::from_uuid(IdKind::Message, row.get("thread"))?
        }
    };
    let event = tx
        .append(NewEvent {
            channel,
            kind: EventKind::MessagePosted,
            subject: id.to_string(),
            actor,
            data: json!({ "thread": thread.to_string(), "labels": &m.labels }),
        })
        .await?;
    sqlx::query(
        "insert into messages (id, channel, seq, thread, author, via, text, data, at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(id.uuid())
    .bind(channel.as_str())
    .bind(event.seq)
    .bind(thread.uuid())
    .bind(actor.principal.to_string())
    .bind(actor.via.as_ref().map(ToString::to_string))
    .bind(&m.text)
    .bind(&m.data)
    .bind(event.at.get())
    .execute(&mut **tx)
    .await?;
    write_labels(tx, id, &m.labels).await?;
    crate::files::attach(tx, actor, channel, id, &m.files).await?;
    Ok(Message {
        id,
        channel: channel.clone(),
        seq: u64::try_from(event.seq).unwrap_or(0),
        thread,
        author: actor.principal.clone(),
        via: actor.via,
        text: m.text,
        data: m.data,
        files: m.files,
        labels: m.labels,
        at: event.at,
        trusted: None,
        task: None,
    })
}

async fn write_labels(conn: &mut PgConnection, id: Id, set: &Labels) -> Result<()> {
    if set.is_empty() {
        return Ok(());
    }
    let (keys, values): (Vec<&String>, Vec<&String>) = set.iter().unzip();
    sqlx::query(
        "insert into message_labels (message, key, value)
         select $1, k, v from unnest($2::text[], $3::text[]) as l(k, v)
         on conflict (message, key) do update set value = excluded.value",
    )
    .bind(id.uuid())
    .bind(keys)
    .bind(values)
    .execute(conn)
    .await?;
    Ok(())
}

/// Changes a message's labels and appends `label.set` and `label.removed`
/// for what changed. `tx` must hold the message's channel, which is what
/// makes `if_absent` a safe claim: two such writes cannot both see the key
/// missing. Answers the labels afterwards.
pub async fn set_labels(tx: &mut Tx, actor: &Actor, id: Id, c: LabelChange) -> Result<Labels> {
    check_labels(c.set.keys().chain(&c.remove), c.set.values())?;
    let channel: ChannelPath =
        sqlx::query_scalar::<_, String>("select channel from messages where id = $1")
            .bind(id.uuid())
            .fetch_optional(&mut **tx)
            .await?
            .ok_or_else(|| Error::not_found(format!("no message {id}")))?
            .parse()?;
    if !tx.holds(&channel) {
        return Err(Error::internal(format!(
            "set_labels on {channel} without its lock"
        )));
    }
    let before = labels_of(tx, id).await?;
    if c.if_absent {
        let taken: Vec<&String> = c.set.keys().filter(|k| before.contains_key(*k)).collect();
        if !taken.is_empty() {
            return Err(
                Error::conflict(ErrorCode::Conflict, "a label is already set")
                    .with_data(json!({ "keys": taken, "labels": &before })),
            );
        }
    }
    let set: Labels = c
        .set
        .into_iter()
        .filter(|(k, v)| before.get(k) != Some(v))
        .collect();
    let removed: Vec<String> = c
        .remove
        .into_iter()
        .filter(|k| before.contains_key(k) && !set.contains_key(k))
        .collect();
    write_labels(tx, id, &set).await?;
    if !removed.is_empty() {
        sqlx::query("delete from message_labels where message = $1 and key = any($2)")
            .bind(id.uuid())
            .bind(&removed)
            .execute(&mut **tx)
            .await?;
    }
    let subject = id.to_string();
    if !set.is_empty() {
        let data = json!({ "set": &set });
        tx.append(NewEvent {
            channel: &channel,
            kind: EventKind::LabelSet,
            subject: subject.clone(),
            actor,
            data,
        })
        .await?;
    }
    if !removed.is_empty() {
        let data = json!({ "keys": &removed });
        tx.append(NewEvent {
            channel: &channel,
            kind: EventKind::LabelRemoved,
            subject,
            actor,
            data,
        })
        .await?;
    }
    let mut after = before;
    after.extend(set);
    for k in &removed {
        after.remove(k);
    }
    Ok(after)
}

async fn labels_of(conn: &mut PgConnection, id: Id) -> Result<Labels> {
    let rows = sqlx::query("select key, value from message_labels where message = $1")
        .bind(id.uuid())
        .fetch_all(conn)
        .await?;
    Ok(rows
        .iter()
        .map(|r| (r.get("key"), r.get("value")))
        .collect())
}

macro_rules! select_messages {
    ($rest:literal) => {
        concat!(
            "select m.id, m.channel, m.seq, m.thread, m.author, m.via, m.text, m.data, m.at,
                coalesce((select jsonb_object_agg(key, value) from message_labels l
                          where l.message = m.id), '{}') as labels,
                array(select f.file from message_files f
                      where f.message = m.id order by f.position) as files
             from messages m ",
            $rest
        )
    };
}

fn message_from(r: &PgRow) -> Result<Message> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored message: {e}"));
    let via: Option<String> = r.get("via");
    Ok(Message {
        id: Id::from_uuid(IdKind::Message, r.get("id")).map_err(bad)?,
        channel: r.get::<String, _>("channel").parse().map_err(bad)?,
        seq: u64::try_from(r.get::<i64, _>("seq")).unwrap_or(0),
        thread: Id::from_uuid(IdKind::Message, r.get("thread")).map_err(bad)?,
        author: r.get::<String, _>("author").parse().map_err(bad)?,
        via: via.map(|v| v.parse()).transpose().map_err(bad)?,
        text: r.get("text"),
        data: r.get("data"),
        files: r
            .get::<Vec<uuid::Uuid>, _>("files")
            .into_iter()
            .map(|f| Id::from_uuid(IdKind::File, f))
            .collect::<Result<_, _>>()
            .map_err(bad)?,
        labels: serde_json::from_value(r.get("labels"))?,
        at: Timestamp::new(r.get::<OffsetDateTime, _>("at")),
        trusted: None,
        task: None,
    })
}

/// One message, whoever may read it.
pub async fn message(conn: &mut PgConnection, id: Id) -> Result<Option<Message>> {
    let row = sqlx::query(select_messages!("where m.id = $1"))
        .bind(id.uuid())
        .fetch_optional(conn)
        .await?;
    row.as_ref().map(message_from).transpose()
}

/// A thread, root first, then replies by `seq`, after `after_seq`.
pub async fn thread(
    conn: &mut PgConnection,
    root: Id,
    after_seq: u64,
    limit: u32,
) -> Result<(Vec<Message>, Option<u64>)> {
    let rows = sqlx::query(select_messages!(
        "where m.thread = $1 and m.seq > $2 order by m.seq limit $3"
    ))
    .bind(root.uuid())
    .bind(i64::try_from(after_seq).unwrap_or(i64::MAX))
    .bind(i64::from(limit) + 1)
    .fetch_all(conn)
    .await?;
    let mut page = Vec::new();
    let mut bytes = 0;
    for r in &rows {
        let full = page.len() == limit as usize
            || (!page.is_empty() && bytes >= stafet_proto::api::log::MAX_THREAD_PAGE_BYTES);
        if full {
            let next = page.last().map(|m: &Message| m.seq);
            return Ok((page, next));
        }
        let m = message_from(r)?;
        bytes += m.text.len() + m.data.as_ref().map_or(0, |d| d.to_string().len());
        page.push(m);
    }
    Ok((page, None))
}

/// A channel's roots, newest first, before `seq`.
pub async fn roots(
    conn: &mut PgConnection,
    channel: &ChannelPath,
    before: Option<u64>,
    limit: u32,
) -> Result<Vec<Message>> {
    let rows = sqlx::query(select_messages!(
        "where m.channel = $1 and m.thread = m.id and m.seq < $2 order by m.seq desc limit $3"
    ))
    .bind(channel.as_str())
    .bind(before.map_or(i64::MAX, |b| i64::try_from(b).unwrap_or(i64::MAX)))
    .bind(i64::from(limit))
    .fetch_all(conn)
    .await?;
    rows.iter().map(message_from).collect()
}

/// Fills each root's `task`, and what depends on who reads: `trusted`, for
/// an agent, is whether the words are instructions to it
/// ([`Gate::trusted`]): a task's as the policies decide that task, any other
/// message's as they would decide a task its author made of it. Two
/// queries, however many messages.
pub async fn present(conn: &mut PgConnection, reader: &Caller, msgs: &mut [Message]) -> Result<()> {
    crate::tasks::attach(conn, msgs).await?;
    if !reader.principal.is_agent() {
        return Ok(());
    }
    fn ask(m: &Message) -> Ask<'_> {
        match &m.task {
            Some(t) => Ask::task(t),
            None => Ask::message(m.id, &m.channel, &m.author),
        }
    }
    let reader = &reader.principal;
    let asks: Vec<Ask<'_>> = msgs.iter().map(ask).collect();
    let gate = Gate::load(conn, [reader], &asks).await?;
    // Outside tasks the answer turns on the author and the channel alone.
    let mut plain: HashMap<(Principal, ChannelPath), Option<bool>> = HashMap::new();
    for m in msgs.iter_mut() {
        m.trusted = if m.task.is_some() {
            gate.trusted(reader, &ask(m))?
        } else {
            let key = (m.author.clone(), m.channel.clone());
            match plain.get(&key) {
                Some(t) => *t,
                None => {
                    let t = gate.trusted(reader, &ask(m))?;
                    plain.insert(key, t);
                    t
                }
            }
        };
    }
    Ok(())
}

/// A channel's settings: each field from the nearest channel up the tree
/// that sets it, else the default.
pub async fn settings(conn: &mut PgConnection, channel: &ChannelPath) -> Result<ChannelSettings> {
    let paths: Vec<String> = channel
        .ancestors_and_self()
        .map(|c| c.to_string())
        .collect();
    let rows = sqlx::query(
        "select channel, person, start_deadline, posters, description, join_policy, wave1_max, needs
         from channel_settings where channel = any($1)",
    )
    .bind(&paths)
    .fetch_all(conn)
    .await?;
    let by_path: BTreeMap<String, &PgRow> = rows.iter().map(|r| (r.get("channel"), r)).collect();
    let mut s = ChannelSettings::default();
    let (mut person, mut deadline) = (None, None);
    let (mut posters, mut description, mut join) = (None, None, None);
    let mut wave1_max = None;
    // Needs add up from the root down; the rest come from the nearest.
    let mut own_needs: Vec<Vec<Need>> = vec![];
    for p in &paths {
        if let Some(r) = by_path.get(p)
            && let Some(v) = r.get::<Option<serde_json::Value>, _>("needs")
        {
            own_needs.push(serde_json::from_value(v)?);
        }
    }
    s.needs = stafet_proto::credentials::merge_needs(
        &own_needs.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    );
    for p in paths.iter().rev() {
        let Some(r) = by_path.get(p) else { continue };
        person = person.or(r.get::<Option<String>, _>("person"));
        deadline = deadline.or(r.get::<Option<i64>, _>("start_deadline"));
        posters = posters.or(r.get::<Option<Vec<String>>, _>("posters"));
        description = description.or(r.get::<Option<String>, _>("description"));
        join = join.or(r.get::<Option<String>, _>("join_policy"));
        wave1_max = wave1_max.or(r.get::<Option<i32>, _>("wave1_max"));
    }
    s.person = person.map(|p| p.parse()).transpose()?;
    if let Some(d) = deadline {
        s.start_deadline = u64::try_from(d).unwrap_or(s.start_deadline);
    }
    s.posters = posters
        .unwrap_or_default()
        .iter()
        .map(|p| p.parse())
        .collect::<std::result::Result<_, _>>()?;
    s.description = description;
    s.join = match join.as_deref() {
        Some("open") => JoinPolicy::Open,
        _ => JoinPolicy::Closed,
    };
    s.wave1_max = match wave1_max {
        Some(n) => u32::try_from(n).unwrap_or(s.wave1_max),
        // Nothing set in the tree: the process's default (`STAFET_ROUTE_WAVE1_MAX`).
        None => u32::try_from(crate::route::timing().wave1_max).unwrap_or(s.wave1_max),
    };
    Ok(s)
}

/// Refuses a new thread or task in `channel` from anyone but its posters.
async fn may_start_thread(tx: &mut Tx, actor: &Actor, channel: &ChannelPath) -> Result<()> {
    let s = settings(tx, channel).await?;
    if s.posters.is_empty() {
        return Ok(());
    }
    let teams = Policy::load_own(tx, &actor.principal)
        .await?
        .teams()
        .to_vec();
    if stafet_core::may_start_thread(&s.posters, &actor.principal, &teams) {
        return Ok(());
    }
    let who: Vec<String> = s.posters.iter().map(ToString::to_string).collect();
    Err(Error::forbidden(format!(
        "only {} may start threads and tasks in {channel}",
        who.join(", ")
    ))
    .with_hint("reply in a thread instead"))
}

/// The nearest closed channel among `channel` and those above it.
pub async fn closed(conn: &mut PgConnection, channel: &ChannelPath) -> Result<Option<ChannelPath>> {
    let paths: Vec<String> = channel
        .ancestors_and_self()
        .map(|c| c.to_string())
        .collect();
    let c: Option<String> = sqlx::query_scalar(
        "select channel from channel_closed where channel = any($1)
         order by length(channel) desc limit 1",
    )
    .bind(&paths)
    .fetch_optional(conn)
    .await?;
    Ok(c.map(|c| c.parse()).transpose()?)
}

/// Refuses anything new in a closed channel.
pub async fn refuse_closed(conn: &mut PgConnection, channel: &ChannelPath) -> Result<()> {
    let Some(c) = closed(conn, channel).await? else {
        return Ok(());
    };
    Err(
        Error::conflict(ErrorCode::Conflict, format!("{c} is closed")).with_hint(format!(
            "whoever manages it opens it with `stafet channel set {c}`"
        )),
    )
}

/// Every closed channel that `under`, or anything below it, is in.
pub async fn all_closed(
    conn: &mut PgConnection,
    under: Option<&ChannelPath>,
) -> Result<HashSet<String>> {
    let above: Vec<String> = under
        .map(|u| u.ancestors_and_self().map(|c| c.to_string()).collect())
        .unwrap_or_default();
    let c: Vec<String> = sqlx::query_scalar(
        "select channel from channel_closed
         where $1::text is null or channel = any($2) or starts_with(channel, $1 || '/')",
    )
    .bind(under.map(ChannelPath::as_str))
    .bind(&above)
    .fetch_all(conn)
    .await?;
    Ok(c.into_iter().collect())
}

/// Closes `channel`, which `tx` holds. Only it is marked, however many are
/// under it; the tasks' sweep cancels what is open there. Again is fine.
pub async fn close(tx: &mut Tx, channel: &ChannelPath, under: bool, by: &Actor) -> Result<Closed> {
    let below = stafet_kernel::log::heads(tx, Some(channel)).await?;
    let gone = all_closed(tx, Some(channel)).await?;
    let open = |h: &&stafet_kernel::log::Head| {
        h.channel != *channel
            && !h
                .channel
                .ancestors_and_self()
                .any(|c| gone.contains(c.as_str()))
    };
    let n = below.iter().filter(open).count();
    if n > 0 && !under {
        return Err(Error::conflict(
            ErrorCode::Conflict,
            format!("{channel} has {n} open channel(s) under it"),
        )
        .with_hint("close them one by one, or all of them with `--under`"));
    }
    let made = sqlx::query(
        "insert into channel_closed (channel, closed_by) values ($1, $2) on conflict do nothing",
    )
    .bind(channel.as_str())
    .bind(by.principal.to_string())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    let canceling: i64 = sqlx::query_scalar(
        "select count(*) from tasks where state in ('waiting', 'ready', 'claimed', 'blocked')
             and (channel = $1 or starts_with(channel, $1 || '/'))",
    )
    .bind(channel.as_str())
    .fetch_one(&mut **tx)
    .await?;
    if made == 1 {
        tx.append(NewEvent {
            channel,
            kind: EventKind::ChannelClosed,
            subject: channel.to_string(),
            actor: by,
            data: json!({ "canceling": canceling }),
        })
        .await?;
        tx.kick_sweeps();
    }
    let r = sqlx::query("select closed_by, closed_at from channel_closed where channel = $1")
        .bind(channel.as_str())
        .fetch_one(&mut **tx)
        .await?;
    Ok(Closed {
        channel: channel.clone(),
        by: r.get::<String, _>("closed_by").parse()?,
        at: Timestamp::new(r.get("closed_at")),
        canceling: u64::try_from(canceling).unwrap_or(0),
    })
}

/// Replaces `channel`'s own settings; it is open again if it was closed.
/// a field left out is inherited.
pub async fn put_settings(
    tx: &mut Tx,
    channel: &ChannelPath,
    s: &PutChannelSettings,
    by: &Actor,
) -> Result<()> {
    if !tx.holds(channel) {
        return Err(Error::internal(format!(
            "put_settings on {channel} without its lock"
        )));
    }
    sqlx::query("delete from channel_closed where channel = $1")
        .bind(channel.as_str())
        .execute(&mut **tx)
        .await?;
    refuse_closed(tx, channel).await?;
    if s.dispatch.is_some() {
        return Err(Error::invalid(
            "dispatch is gone: every channel offers its open tasks to the agents that fit them",
        )
        .with_hint(
            "for interchangeable workers, run one agent with many sessions (docs/06_handoff.md)",
        ));
    }
    if s.join.is_some() {
        return Err(Error::invalid(
            "join is gone: an agent's owner says what it takes, and a channel is not opened or closed to it",
        )
        .with_hint(
            "grant the owner read and post on the channel, and it joins its agent with `stafet join` (docs/09_access.md)",
        ));
    }
    // No policy is asked about the person a task goes to, so it must be one.
    if let Some(p) = s.person.as_ref().filter(|p| !p.is_user()) {
        return Err(Error::invalid(format!("person is a user, not {p}")));
    }
    if s.start_deadline == Some(0) {
        return Err(Error::invalid("start_deadline is at least 1 second"));
    }
    if s.description
        .as_ref()
        .is_some_and(|d| d.len() > MAX_DESCRIPTION)
    {
        return Err(Error::too_large(format!(
            "description is at most {MAX_DESCRIPTION} bytes"
        )));
    }
    if let Some(p) = s.posters.iter().flatten().find(|p| {
        !(p.is_account() || p.is_named_agent() || p.kind() == stafet_proto::PrincipalKind::Team)
    }) {
        return Err(Error::invalid(format!(
            "a poster is a user, a service account, an agent or a team, not {p}"
        )));
    }
    if let Some(n) = s.wave1_max
        && !(1..=stafet_proto::api::log::MAX_WAVE1_MAX).contains(&n)
    {
        return Err(Error::invalid(format!(
            "wave1_max is 1 to {}, not {n}",
            stafet_proto::api::log::MAX_WAVE1_MAX
        )));
    }
    if let Some(n) = &s.needs {
        stafet_proto::credentials::check_needs(n)?;
    }
    // `posters`, `description`, `wave1_max` and `needs` left out keep their own value;
    // empty clears it. `join_policy` is unused, and left as it is.
    let posters: Option<Vec<String>> = s
        .posters
        .as_ref()
        .map(|p| p.iter().map(ToString::to_string).collect());
    let row = sqlx::query(
        "insert into channel_settings
             (channel, person, start_deadline, posters, description, updated_by, wave1_max, needs)
         values ($1, $2, $3, $4, $5, $6, $9, $12)
         on conflict (channel) do update set person = excluded.person,
             start_deadline = excluded.start_deadline,
             posters = case when $7 then excluded.posters else channel_settings.posters end,
             description = case when $8 then excluded.description
                                else channel_settings.description end,
             wave1_max = case when $10 then excluded.wave1_max else channel_settings.wave1_max end,
             needs = case when $11 then excluded.needs else channel_settings.needs end,
             updated_by = excluded.updated_by, updated_at = now()
         returning person, start_deadline, posters, description, wave1_max, needs",
    )
    .bind(channel.as_str())
    .bind(s.person.as_ref().map(ToString::to_string))
    .bind(
        s.start_deadline
            .map(|d| i64::try_from(d).unwrap_or(i64::MAX)),
    )
    .bind(posters.as_ref().filter(|p| !p.is_empty()))
    .bind(s.description.as_ref().filter(|d| !d.is_empty()))
    .bind(by.principal.to_string())
    .bind(s.posters.is_some())
    .bind(s.description.is_some())
    .bind(s.wave1_max.map(|n| i32::try_from(n).unwrap_or(i32::MAX)))
    .bind(s.wave1_max.is_some())
    .bind(s.needs.is_some())
    .bind(
        s.needs
            .as_ref()
            .filter(|n| !n.is_empty())
            .map(serde_json::to_value)
            .transpose()?,
    )
    .fetch_one(&mut **tx)
    .await?;
    tx.append(NewEvent {
        channel,
        kind: EventKind::ChannelSettingsSet,
        subject: channel.to_string(),
        actor: by,
        data: json!({
            "person": row.get::<Option<String>, _>("person"),
            "start_deadline": row.get::<Option<i64>, _>("start_deadline"),
            "posters": row.get::<Option<Vec<String>>, _>("posters"),
            "description": row.get::<Option<String>, _>("description"),
            "wave1_max": row.get::<Option<i32>, _>("wave1_max"),
            "needs": row.get::<Option<serde_json::Value>, _>("needs"),
        }),
    })
    .await?;
    Ok(())
}
