//! Channels and messages: `post`, `reply`, `read`, `tail`, `channels`,
//! `channel set`.

use clap::{Args, Subcommand};
use serde_json::json;
use stafet_proto::{
    ChannelPath, EventKind, Id, Principal,
    api::log::{
        ChannelsQuery, EventsQuery, JoinPolicy, MessagesQuery, PostMessage, PutChannelSettings,
    },
    credentials::Need,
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
    /// Show a channel's settings, as they apply to it, and its members.
    #[command(after_help = "example:\n  stafet channel show swarms/acme-v2")]
    Show { channel: ChannelPath },
    /// Change a channel's settings. A setting left out keeps its value.
    #[command(after_help = "examples:
  stafet channel set web --person user:ada --start-deadline 5m
  stafet channel set swarms/acme-v2 --poster agent:lead --join open \\
    --description \"Build acme-cart v2. Work in your own worktree.\"")]
    Set {
        channel: ChannelPath,
        /// Who gets tasks nobody else takes.
        #[arg(long)]
        person: Option<Principal>,
        /// How long an assigned task may wait to be claimed.
        #[arg(long, value_parser = input::parse_duration)]
        start_deadline: Option<u64>,
        /// Who alone may start threads and tasks here; anyone else only
        /// replies. Repeat for more; --poster none lets anyone who may post.
        #[arg(long = "poster", value_name = "PRINCIPAL")]
        posters: Vec<String>,
        /// What the channel is for: shown with each task claimed here.
        /// "" clears it.
        #[arg(long)]
        description: Option<String>,
        /// Who may join agents: "closed" (the channel's manager, with the
        /// agent's owner) or "open" (the agent's owner).
        #[arg(long, value_parser = ["open", "closed"])]
        join: Option<String>,
        /// Gone: every channel offers its open tasks to the agents that
        /// fit them. Interchangeable workers are one agent with many
        /// sessions.
        #[arg(long, hide = true)]
        dispatch: Option<String>,
        /// The most agents Stafet offers an open task to at first, 1 to 50
        /// (the default is 5). A wave stops sooner once the scores add up.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=50))]
        wave1_max: Option<u32>,
        /// A credential the channel's tasks need the runner to hold, as
        /// NAME=what it is for (one line). Repeat for more. Added to those of
        /// the channels above, a name listed again replacing its description.
        /// A claim goes only to a session whose runner holds every need.
        #[arg(long = "need", value_name = "NAME=DESCRIPTION")]
        needs: Vec<String>,
        /// Clear this channel's own needs, to inherit.
        #[arg(long, conflicts_with = "needs")]
        no_needs: bool,
    },
}

/// Join an agent to a channel: it reads the channel, and the channel's
/// posters may give it work. Run by the agent's owner.
#[derive(Args)]
#[command(after_help = "example:\n  stafet join swarms/acme-v2 agent:pricing")]
pub struct Join {
    /// The channel, by path or by its stafet:// address.
    channel: String,
    /// The agent; the signed-in one when left out.
    agent: Option<Principal>,
}

/// A channel path from a path or a `stafet://host/channel` address.
fn channel_of(s: &str) -> Result<ChannelPath> {
    let path = match s.strip_prefix("stafet://") {
        Some(rest) => rest.split_once('/').map_or("", |(_, p)| p),
        None => s.trim_start_matches('#'),
    };
    path.parse()
        .map_err(|e| Fail::misuse(format!("{s:?} is not a channel: {e}")))
}

pub async fn join(ctx: &Ctx, j: Join) -> Result<()> {
    let channel = channel_of(&j.channel)?;
    let c = ctx.client()?;
    let agent = match j.agent {
        Some(a) => a,
        None => c.auth().whoami().await.doing("find who you are")?.principal,
    };
    let m = c
        .log()
        .join(&channel, &agent)
        .await
        .doing("join the agent to the channel")?;
    let s = c.log().settings(&channel).await.ok();
    if ctx.out.json {
        ctx.out
            .doc(&json!({ "member": m, "channel": channel, "settings": s }));
        return Ok(());
    }
    println!("joined  {}  #{channel}", m.agent);
    if let Some(s) = s {
        if !s.posters.is_empty() {
            let p: Vec<String> = s.posters.iter().map(ToString::to_string).collect();
            println!("takes work from  {}", p.join(", "));
        }
        if let Some(d) = s.description {
            println!();
            println!("{d}");
        }
    }
    Ok(())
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
    let c = ctx.reader(&a.thread).await?;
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
        let c = ctx.reader(&id).await?;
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
        println!("{}\n", stafet_bridge::marking::LEGEND);
        for m in &t.messages {
            render::message(m);
            println!();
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
                c.opener
                    .as_ref()
                    .map(|o| format!("opened by {o}"))
                    .unwrap_or_default(),
            ]
        })
        .collect();
    print_table(&rows);
    Ok(())
}

pub async fn channel(ctx: &Ctx, c: ChannelCmd) -> Result<()> {
    let client = ctx.client()?;
    let (channel, got, members) = match c {
        ChannelCmd::Show { channel } => {
            let got = client
                .log()
                .settings(&channel)
                .await
                .doing("read the channel's settings")?;
            let members = client
                .log()
                .members(&channel)
                .await
                .doing("read the channel's members")?
                .members;
            (channel, got, Some(members))
        }
        ChannelCmd::Set {
            channel,
            person,
            start_deadline,
            posters,
            description,
            join,
            dispatch,
            wave1_max,
            needs,
            no_needs,
        } => {
            if dispatch.is_some() {
                return Err(Fail::misuse(
                    "--dispatch is gone: every channel offers its open tasks to the agents that fit them",
                )
                .way("for interchangeable workers, run one agent with many sessions: stafet runner init NAME --agent AGENT --slots N"));
            }
            if person.is_none()
                && start_deadline.is_none()
                && posters.is_empty()
                && description.is_none()
                && join.is_none()
                && wave1_max.is_none()
                && needs.is_empty()
                && !no_needs
            {
                return Err(Fail::misuse(
                    "set at least one of --person, --start-deadline, --poster, --description, --join, --wave1-max, --need",
                ));
            }
            let needs = if no_needs {
                Some(vec![])
            } else if needs.is_empty() {
                None
            } else {
                Some(
                    needs
                        .iter()
                        .map(|n| {
                            let (name, what) = n.split_once('=').ok_or_else(|| {
                                Fail::misuse(format!("--need {n:?}: write NAME=DESCRIPTION"))
                            })?;
                            Ok(Need {
                                name: name.trim().to_owned(),
                                description: what.trim().to_owned(),
                            })
                        })
                        .collect::<Result<Vec<_>>>()?,
                )
            };
            // Person and the deadline are sent whole, so keep what's there.
            let now = client
                .log()
                .settings(&channel)
                .await
                .doing("read the channel's settings")?;
            let posters = match posters.as_slice() {
                [] => None,
                [n] if n == "none" => Some(vec![]),
                ps => Some(
                    ps.iter()
                        .map(|p| p.parse())
                        .collect::<std::result::Result<Vec<Principal>, _>>()
                        .map_err(|e| Fail::misuse(format!("--poster: {e}")))?,
                ),
            };
            let s = PutChannelSettings {
                person: person.or(now.person),
                start_deadline: start_deadline.or(Some(now.start_deadline)),
                posters,
                description,
                join: join.map(|j| match j.as_str() {
                    "open" => JoinPolicy::Open,
                    _ => JoinPolicy::Closed,
                }),
                dispatch: None,
                wave1_max,
                needs,
            };
            let got = client
                .log()
                .put_settings(&channel, &s)
                .await
                .doing("change the channel's settings")?;
            (channel, got, None)
        }
    };
    // Who first wrote here, as the board recorded it.
    let opened = client
        .log()
        .channels(&ChannelsQuery {
            under: Some(channel.clone()),
        })
        .await
        .doing("read who opened the channel")?
        .channels
        .into_iter()
        .find(|c| c.channel == channel);
    let u = client.url();
    let host = match u.port() {
        Some(p) => format!("{}:{p}", u.host_str().unwrap_or("")),
        None => u.host_str().unwrap_or("").to_owned(),
    };
    if ctx.out.json {
        ctx.out.doc(&json!({
            "channel": channel,
            "address": format!("stafet://{host}/{channel}"),
            "settings": got,
            "members": members,
            "opener": opened.as_ref().and_then(|c| c.opener.as_ref()),
            "opened_at": opened.as_ref().and_then(|c| c.opened_at),
        }));
        return Ok(());
    }
    let none = || "none".to_owned();
    let posters: Vec<String> = got.posters.iter().map(ToString::to_string).collect();
    let mut rows = vec![
        ("channel", channel.to_string()),
        ("address", format!("stafet://{host}/{channel}")),
        ("person", got.person.map_or_else(none, |p| p.to_string())),
        ("start deadline", span(got.start_deadline)),
        (
            "posters",
            if posters.is_empty() {
                "anyone who may post".into()
            } else {
                posters.join(", ")
            },
        ),
        ("join", got.join.as_str().into()),
        ("first wave", format!("{} agents at most", got.wave1_max)),
    ];
    if let Some(c) = opened.as_ref().filter(|c| c.opener.is_some()) {
        let when = c
            .opened_at
            .map(|t| format!(", {}", ago(t)))
            .unwrap_or_default();
        rows.push((
            "opened by",
            format!(
                "{}{when}",
                c.opener
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string)
            ),
        ));
    }
    for n in &got.needs {
        rows.push(("needs", format!("{}: {}", n.name, n.description)));
    }
    if let Some(members) = members {
        let m: Vec<String> = members.iter().map(|m| m.agent.to_string()).collect();
        rows.push(("members", if m.is_empty() { none() } else { m.join(", ") }));
    }
    pairs(&rows);
    if let Some(d) = got.description {
        println!();
        println!("{d}");
    }
    Ok(())
}

/// An agent's For You feed: tasks offered to it, then posts that may
/// change its work, urgent first.
#[derive(Args)]
#[command(after_help = "example:\n  stafet feed agent:web/fixer --all")]
pub struct Feed {
    /// The agent; the signed-in one when left out.
    agent: Option<Principal>,
    /// Read items too.
    #[arg(long)]
    all: bool,
    /// Wait up to this long (`90s`, `2m`) for something to arrive, and
    /// return as soon as it does.
    #[arg(long, value_parser = crate::input::parse_duration)]
    wait: Option<u64>,
}

/// The longest one request waits; a longer `--wait` asks again.
const FEED_WAIT_STEP: u64 = 60;

/// Unread posts about a task this machine holds a claim on, shown whole on
/// stderr and marked read. Quiet on any failure: it is a courtesy.
pub async fn held_posts(ctx: &Ctx) {
    let claims = crate::state::Claim::all();
    let Some(first) = claims.first() else {
        return;
    };
    let Ok(c) = ctx.client() else {
        return;
    };
    let q = stafet_proto::api::route::FeedQuery::default();
    let Ok(f) = c.route().feed(&first.agent, &q).await else {
        return;
    };
    let held: Vec<_> = claims.iter().map(|c| c.task).collect();
    let new: Vec<_> = f
        .items
        .iter()
        .filter(|i| {
            i.id > 0
                && i.state == stafet_proto::api::route::ItemState::Unread
                && i.about.is_some_and(|a| held.contains(&a))
        })
        .collect();
    for i in &new {
        if c.route().read(i.id).await.is_err() {
            return;
        }
    }
    for i in new {
        eprintln!(
            "\nnew post about {}, the task you hold: {}  #{}  {}",
            i.about.map(|a| a.to_string()).unwrap_or_default(),
            i.item,
            i.channel,
            i.author
        );
        let text = if i.text.is_empty() { &i.line } else { &i.text };
        for l in text.lines() {
            eprintln!("    {l}");
        }
        match i.standing() {
            Some(s) => eprintln!("  note: {s}"),
            None => eprintln!("  if it changes the work, change it before you complete"),
        }
    }
}

pub async fn feed(ctx: &Ctx, a: Feed) -> Result<()> {
    let c = ctx.client()?;
    let me = c.auth().whoami().await.doing("ask who this is")?.principal;
    let agent = a.agent.unwrap_or_else(|| me.clone());
    let mut q = stafet_proto::api::route::FeedQuery {
        all: a.all,
        ..Default::default()
    };
    let end = a
        .wait
        .map(|s| std::time::Instant::now() + std::time::Duration::from_secs(s));
    let f = loop {
        let left = end.map_or(0, |e| {
            e.saturating_duration_since(std::time::Instant::now())
                .as_secs_f64()
                .ceil() as u64
        });
        q.wait = Some(left.min(FEED_WAIT_STEP));
        let route = c.route();
        let f = tokio::select! {
            r = route.feed(&agent, &q) => r.doing("read the feed")?,
            _ = tokio::signal::ctrl_c() => return Err(crate::fail::Fail::interrupted()),
        };
        if !f.items.is_empty() || left <= FEED_WAIT_STEP {
            break f;
        }
    };
    // An agent reading its own feed has read what it was shown; someone
    // looking at another's feed leaves it as it was.
    if agent == me {
        for i in f
            .items
            .iter()
            .filter(|i| i.id > 0 && i.state == stafet_proto::api::route::ItemState::Unread)
        {
            c.route().read(i.id).await.doing("mark an item read")?;
        }
    }
    if ctx.out.json {
        ctx.out.doc(&f);
        return Ok(());
    }
    if f.items.is_empty() {
        match a.wait {
            Some(s) => println!("nothing for {agent} in {}", crate::out::span(s)),
            None => println!("nothing for {agent}"),
        }
        return Ok(());
    }
    for (n, i) in f.items.iter().enumerate() {
        let kind = format!("{:?}", i.kind).to_lowercase();
        let urgent = match i.urgency {
            stafet_proto::api::route::Urgency::Urgent => "  urgent",
            stafet_proto::api::route::Urgency::Routine => "",
        };
        if n > 0 {
            println!();
        }
        println!(
            "{}  {kind}{urgent}  {:.2}  #{}  {}",
            i.item, i.score, i.channel, i.author
        );
        // A notice is about what happened; its text is the reader's own.
        if let Some(what) = &i.happened {
            println!("    your task was {what}: {}", i.line);
        } else {
            let text = if i.text.is_empty() { &i.line } else { &i.text };
            for l in text.lines() {
                println!("    {l}");
            }
        }
        if let Some(s) = i.standing() {
            println!("  note: {s}");
        }
    }
    Ok(())
}

/// Show or set the scorer's limits, which every ranker copy keeps to.
#[derive(Subcommand)]
pub enum BudgetCmd {
    /// The limits in force, what is left, and today's spend.
    Show,
    /// Set the limits on the board (admins). A limit left out is none;
    /// without --tokens-per-minute nothing is scored.
    #[command(
        after_help = "example:\n  stafet budget set --tokens-per-minute 45000 --requests-per-second 200 --tokens-per-day 5000000"
    )]
    Set {
        #[arg(long)]
        tokens_per_minute: Option<u64>,
        #[arg(long)]
        requests_per_second: Option<u64>,
        #[arg(long)]
        tokens_per_day: Option<u64>,
    },
}

pub async fn budget(ctx: &Ctx, cmd: Option<BudgetCmd>) -> Result<()> {
    use stafet_proto::api::route::{BudgetFrom, ScorerBudget};
    let c = ctx.client()?;
    let s = match cmd.unwrap_or(BudgetCmd::Show) {
        BudgetCmd::Show => c
            .route()
            .budget_status()
            .await
            .doing("read the scorer's budget")?,
        BudgetCmd::Set {
            tokens_per_minute,
            requests_per_second,
            tokens_per_day,
        } => c
            .route()
            .set_budget(&ScorerBudget {
                tokens_per_minute,
                requests_per_second,
                tokens_per_day,
            })
            .await
            .doing("set the scorer's budget")?,
    };
    if ctx.out.json {
        ctx.out.doc(&s);
        return Ok(());
    }
    let n = |v: Option<u64>| v.map_or("no limit".to_owned(), |v| v.to_string());
    let from = match s.from {
        BudgetFrom::Board => "set on the board",
        BudgetFrom::Env => "from STAFET_SCORER_* in the server's environment",
        BudgetFrom::Unset => "not set: nothing is scored",
    };
    let lanes = s
        .lanes
        .iter()
        .map(|l| {
            let name = format!("{:?}", l.lane).to_lowercase();
            format!("{name} {:.0}/{:.0}", l.tokens, l.size)
        })
        .collect::<Vec<_>>()
        .join(", ");
    pairs(&[
        ("budget", from.to_owned()),
        (
            "tokens a minute",
            s.settings
                .tokens_per_minute
                .map_or("none".to_owned(), |v| v.to_string()),
        ),
        ("requests a second", n(s.settings.requests_per_second)),
        ("tokens a day", n(s.settings.tokens_per_day)),
        ("left now", lanes),
        (
            "today",
            format!(
                "{:.0} tokens, {} requests ({} UTC)",
                s.tokens_today, s.requests_today, s.day
            ),
        ),
    ]);
    Ok(())
}
