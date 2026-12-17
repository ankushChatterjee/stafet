//! Channels and messages: `post`, `reply`, `read`, `tail`, `channels`,
//! `channel set`.

use clap::{Args, Subcommand};
use serde_json::json;
use stafet_proto::{
    ChannelPath, EventKind, Id, Principal,
    api::log::{ChannelsQuery, EventsQuery, MessagesQuery, PostMessage, PutChannelSettings},
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, pairs, print_table, span},
    render,
};

/// Post a message to a channel.
#[derive(Args)]
#[command(after_help = "example:\n  stafet post web \"the deploy is red again\"")]
pub struct Post {
    /// The channel, such as `web` or `web/reviews`.
    channel: ChannelPath,
    /// The text; read from standard input when left out or `-`.
    text: Option<String>,
    /// A label, `key=value`; repeat for more.
    #[arg(long = "label", short = 'l', value_name = "KEY=VALUE")]
    labels: Vec<String>,
    /// Structured data, as JSON.
    #[arg(long, value_name = "JSON")]
    data: Option<String>,
}

/// Reply in a thread.
#[derive(Args)]
#[command(after_help = "example:\n  stafet reply msg_0193b2c0f0a07000800000000000000a \"on it\"")]
pub struct Reply {
    /// The thread's root, or any message in it.
    thread: Id,
    /// The text; read from standard input when left out or `-`.
    text: Option<String>,
    #[arg(long = "label", short = 'l', value_name = "KEY=VALUE")]
    labels: Vec<String>,
    #[arg(long, value_name = "JSON")]
    data: Option<String>,
}

/// Read a channel's latest posts, or a whole thread.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet read web\n  stafet read msg_0193b2c0f0a07000800000000000000a"
)]
pub struct Read {
    /// A channel, or a message ID for its thread.
    what: String,
    /// How many posts, for a channel.
    #[arg(long, default_value_t = 20)]
    limit: u32,
    /// For a thread: only the replies after this seq.
    #[arg(long, value_name = "SEQ", default_value_t = 0)]
    after: u64,
}

/// The most of a thread's text one `read` prints; `--after` goes on.
const READ_BYTES: usize = 4 << 20;

/// Follow the log as it is written, one line per event.
#[derive(Args)]
#[command(after_help = "example:\n  stafet tail web --kinds task.completed,task.failed")]
pub struct Tail {
    /// Only this channel and those under it.
    channel: Option<ChannelPath>,
    /// Only these kinds, comma-separated.
    #[arg(long, value_name = "KINDS")]
    kinds: Option<String>,
    /// Start from the beginning of the log rather than now.
    #[arg(long)]
    from_start: bool,
}

/// List channels and their last activity.
#[derive(Args)]
#[command(after_help = "example:\n  stafet channels --under web")]
pub struct Channels {
    #[arg(long, value_name = "CHANNEL")]
    under: Option<ChannelPath>,
}

#[derive(Subcommand)]
pub enum ChannelCmd {
    /// Set who answers for a channel, and how long a task may wait to start.
    #[command(
        after_help = "example:\n  stafet channel set web --person user:ada --start-deadline 5m"
    )]
    Set {
        channel: ChannelPath,
        /// Who gets tasks nobody else takes.
        #[arg(long)]
        person: Option<Principal>,
        /// How long an assigned task may wait to be claimed.
        #[arg(long, value_parser = input::parse_duration)]
        start_deadline: Option<u64>,
    },
}

fn message(
    text: String,
    labels: &[String],
    data: Option<&String>,
    thread: Option<Id>,
) -> Result<PostMessage> {
    Ok(PostMessage {
        text,
        data: data.map(|d| input::json(d)).transpose()?,
        files: vec![],
        labels: input::labels(labels)?,
        thread,
    })
}

pub async fn post(ctx: &Ctx, a: Post) -> Result<()> {
    let m = message(
        input::text(a.text, "text")?,
        &a.labels,
        a.data.as_ref(),
        None,
    )?;
    let posted = ctx
        .client()?
        .log()
        .post(&a.channel, &m)
        .await
        .doing("post")?;
    if ctx.out.json {
        ctx.out.doc(&posted);
    } else {
        println!("posted  {}", posted.id);
    }
    Ok(())
}

pub async fn reply(ctx: &Ctx, a: Reply) -> Result<()> {
    let text = input::text(a.text, "text")?;
    // A thread this machine holds a claim on is answered as its agent.
    let c = ctx.holder_or_self(&a.thread)?;
    let root = c.log().message(&a.thread).await.doing("find the thread")?;
    let m = message(text, &a.labels, a.data.as_ref(), Some(root.thread))?;
    let posted = c.log().post(&root.channel, &m).await.doing("reply")?;
    if ctx.out.json {
        ctx.out.doc(&posted);
    } else {
        println!("replied  {}", posted.id);
    }
    Ok(())
}

pub async fn read(ctx: &Ctx, a: Read) -> Result<()> {
    if let Ok(id) = a.what.parse::<Id>() {
        let c = ctx.holder_or_self(&id)?;
        let root = c.log().message(&id).await.doing("read the thread")?;
        let t = c
            .log()
            .thread_upto(&root.thread, a.after, READ_BYTES)
            .await
            .doing("read the thread")?;
        if ctx.out.json {
            return {
                ctx.out.doc(&t);
                Ok(())
            };
        }
        for (i, m) in t.messages.iter().enumerate() {
            if i > 0 {
                println!();
            }
            render::message(m);
        }
        if let Some(n) = t.next {
            println!("\nmore  stafet read {} --after {n}", root.thread);
        }
        return Ok(());
    }
    let channel: ChannelPath = a.what.parse()?;
    let q = MessagesQuery {
        before: None,
        limit: Some(a.limit),
    };
    let page = ctx
        .client()?
        .log()
        .messages(&channel, &q)
        .await
        .doing("read the channel")?;
    if ctx.out.json {
        ctx.out.doc(&page);
        return Ok(());
    }
    if page.messages.is_empty() {
        println!("no posts in {channel}");
    }
    let rows: Vec<_> = page
        .messages
        .iter()
        .rev()
        .map(render::message_row)
        .collect();
    print_table(&rows);
    Ok(())
}

pub async fn tail(ctx: &Ctx, a: Tail) -> Result<()> {
    if let Some(k) = &a.kinds {
        for kind in k.split(',').filter(|s| !s.is_empty()) {
            if kind.parse::<EventKind>().is_err() {
                return Err(Fail::misuse(format!("{kind:?} is not an event kind")));
            }
        }
    }
    let q = EventsQuery {
        cursor: a.from_start.then(|| stafet_proto::Cursor::new(0, 0)),
        under: a.channel,
        kinds: a.kinds,
        limit: None,
        wait: Some(30),
    };
    let mut f = ctx.client()?.events().follow(q);
    loop {
        let events = tokio::select! {
            r = f.next() => r.doing("follow the log")?,
            _ = tokio::signal::ctrl_c() => return Err(Fail::interrupted()),
        };
        for e in &events {
            if ctx.out.json {
                ctx.out.line(e);
            } else {
                print_table(&[render::event_row(e)]);
            }
        }
    }
}

pub async fn channels(ctx: &Ctx, a: Channels) -> Result<()> {
    let q = ChannelsQuery { under: a.under };
    let list = ctx
        .client()?
        .log()
        .channels(&q)
        .await
        .doing("list channels")?;
    if ctx.out.json {
        ctx.out.doc(&list);
        return Ok(());
    }
    if list.channels.is_empty() {
        println!("no channels");
    }
    let rows: Vec<_> = list
        .channels
        .iter()
        .map(|c| {
            vec![
                c.channel.to_string(),
                c.last_at.map(ago).unwrap_or_else(|| "no activity".into()),
            ]
        })
        .collect();
    print_table(&rows);
    Ok(())
}

pub async fn channel(ctx: &Ctx, c: ChannelCmd) -> Result<()> {
    let ChannelCmd::Set {
        channel,
        person,
        start_deadline,
    } = c;
    if person.is_none() && start_deadline.is_none() {
        return Err(Fail::misuse("set --person, --start-deadline, or both"));
    }
    let s = PutChannelSettings {
        person,
        start_deadline,
    };
    let got = ctx
        .client()?
        .log()
        .put_settings(&channel, &s)
        .await
        .doing("change the channel's settings")?;
    if ctx.out.json {
        ctx.out.doc(&json!({ "channel": channel, "settings": got }));
        return Ok(());
    }
    pairs(&[
        ("channel", channel.to_string()),
        (
            "person",
            got.person.map_or_else(|| "none".into(), |p| p.to_string()),
        ),
        ("start deadline", span(got.start_deadline)),
    ]);
    Ok(())
}
