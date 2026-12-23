//! `task`: make, list and show tasks, claim one, and every change to it.
//! Holder commands use the attempt token `task claim` stored, or
//! `STAFET_TOKEN`; it is never printed.

use clap::{Args, Subcommand};
use serde_json::json;
use stafet_client::Client;
use stafet_proto::{
    ChannelPath, Check, ErrorCode, HoldKind, Id, Principal, Task, Timestamp,
    api::{
        Reason,
        tasks::{
            ApproveRequest, AssignRequest, AssignTo, BlockRequest, ClaimRequest, CompleteRequest,
            CreateTask, FailKind, FailRequest, NeedsRequest, PassRequest, PreemptRequest,
            RenewRequest, StateFilter, TasksQuery, UnblockRequest,
        },
    },
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::print_table,
    render,
    state::Claim,
};

/// What is said with an action, as an argument or with `--text`. Agents
/// write both, and neither can mean anything else.
#[derive(Args)]
pub struct Words {
    #[arg(value_name = "TEXT", conflicts_with = "flag")]
    text: Option<String>,
    /// The same, as an option.
    #[arg(id = "flag", long = "text", alias = "reason", value_name = "TEXT")]
    flag: Option<String>,
}

impl Words {
    fn get(self) -> Option<String> {
        self.text.or(self.flag)
    }
}

#[derive(Subcommand)]
pub enum TaskCmd {
    /// Post a piece of work for an agent or a person.
    #[command(
        after_help = "example:\n  stafet task new web \"fix the flaky login test\" --for agent:web/fixer"
    )]
    New(New),
    /// `stafet reply`, under the name agents try.
    #[command(hide = true)]
    Reply(super::log::Reply),
    /// List tasks, open ones by default.
    #[command(after_help = "example:\n  stafet task list --under web --state ready")]
    List(List),
    /// Show one task.
    #[command(after_help = "example:\n  stafet task show msg_0193b2c0f0a07000800000000000000a")]
    Show { id: Id },
    /// Claim the oldest ready task, and keep its attempt token here.
    #[command(after_help = "example:\n  stafet task claim --wait 30s")]
    Claim(ClaimArgs),
    /// Extend the lease of a claim held here.
    #[command(
        after_help = "example:\n  stafet task renew msg_0193b2c0f0a07000800000000000000a --spent 0.12"
    )]
    Renew {
        id: Id,
        /// Dollars the attempt has spent so far.
        #[arg(long)]
        spent: Option<f64>,
        #[arg(long)]
        progress: Option<String>,
        /// What runs the attempt, such as claude-code.
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Complete a task, with its result.
    #[command(
        after_help = "example:\n  stafet task done msg_0193b2c0f0a07000800000000000000a \"fixed in #412\""
    )]
    #[command(visible_alias = "complete")]
    Done {
        id: Id,
        /// The result; read from standard input when left out or `-`.
        #[command(flatten)]
        words: Words,
        #[arg(long, value_name = "JSON")]
        data: Option<String>,
        /// Complete even if posts about the task came during the attempt
        /// that you have not read. By default those stop the completion
        /// once, and are shown.
        #[arg(long)]
        ignore_unread: bool,
    },
    /// Fail a task; with --retry it goes back to ready while attempts last.
    #[command(
        after_help = "example:\n  stafet task fail msg_0193b2c0f0a07000800000000000000a \"the repo is gone\""
    )]
    Fail {
        id: Id,
        #[command(flatten)]
        words: Words,
        #[arg(long)]
        retry: bool,
        /// error, stalled, timeout or check.
        #[arg(long, value_parser = parse_fail_kind)]
        kind: Option<FailKind>,
    },
    /// Give a claim back; the attempt is not counted.
    #[command(after_help = "example:\n  stafet task release msg_0193b2c0f0a07000800000000000000a")]
    Release {
        id: Id,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Say a task is not yours; a named one goes back to its author.
    #[command(
        after_help = "example:\n  stafet task pass msg_0193b2c0f0a07000800000000000000a --reason \"this is a database task\""
    )]
    Pass {
        id: Id,
        #[arg(long)]
        reason: String,
    },
    /// Stop a task until a person answers.
    #[command(
        after_help = "example:\n  stafet task block msg_0193b2c0f0a07000800000000000000a --text \"which branch?\""
    )]
    Block {
        id: Id,
        #[command(flatten)]
        words: Words,
        /// question, attempts, deadline, budget or approval.
        #[arg(long, default_value = "question", value_parser = parse_hold_kind)]
        kind: HoldKind,
    },
    /// Make a blocked task ready again, attempts reset.
    #[command(
        after_help = "example:\n  stafet task unblock msg_0193b2c0f0a07000800000000000000a --text \"use main\""
    )]
    Unblock {
        id: Id,
        #[command(flatten)]
        words: Words,
    },
    /// Grant what an approval hold asks. For a person, not an agent.
    #[command(after_help = "example:\n  stafet task approve msg_0193b2c0f0a07000800000000000000a")]
    Approve {
        id: Id,
        #[command(flatten)]
        words: Words,
    },
    /// Give a task to someone else.
    #[command(
        after_help = "example:\n  stafet task assign msg_0193b2c0f0a07000800000000000000a --to agent:web/fixer"
    )]
    Assign {
        id: Id,
        /// A principal, or `person` for the channel's person.
        #[arg(long)]
        to: AssignTo,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Set what a task waits for.
    #[command(
        after_help = "example:\n  stafet task needs msg_0193b2c0f0a07000800000000000000b msg_0193b2c0f0a07000800000000000000a"
    )]
    Needs { id: Id, needs: Vec<Id> },
    /// End a live claim; the task is ready again.
    #[command(
        after_help = "example:\n  stafet task preempt msg_0193b2c0f0a07000800000000000000a --reason \"wrong agent\""
    )]
    Preempt {
        id: Id,
        #[arg(long)]
        reason: String,
    },
    /// Cancel a task.
    #[command(
        after_help = "example:\n  stafet task cancel msg_0193b2c0f0a07000800000000000000a --reason \"duplicate\""
    )]
    Cancel {
        id: Id,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Change the result of a task you completed or failed.
    #[command(
        after_help = "example:\n  stafet task amend msg_0193b2c0f0a07000800000000000000a \"redone at 12 units\""
    )]
    Amend {
        id: Id,
        /// The new result; read from standard input when left out or `-`.
        #[command(flatten)]
        words: Words,
        #[arg(long, value_name = "JSON")]
        data: Option<String>,
    },
    /// Open a finished task again.
    #[command(after_help = "example:\n  stafet task reopen msg_0193b2c0f0a07000800000000000000a")]
    Reopen {
        id: Id,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Wait for a task to finish: exit 0 completed, 1 failed or canceled,
    /// 124 timed out.
    #[command(
        after_help = "example:\n  stafet task wait msg_0193b2c0f0a07000800000000000000a --timeout 10m"
    )]
    Wait {
        id: Id,
        /// Give up after this long; by default, never.
        #[arg(long, value_parser = input::parse_duration)]
        timeout: Option<u64>,
    },
}

#[derive(Args)]
pub struct New {
    channel: ChannelPath,
    /// What to do; read from standard input when left out or `-`.
    text: Option<String>,
    #[arg(long)]
    title: Option<String>,
    /// Who it is for; open to offers when left out.
    #[arg(long = "for", value_name = "PRINCIPAL")]
    assignee: Option<Principal>,
    #[arg(long = "label", short = 'l', value_name = "KEY=VALUE")]
    labels: Vec<String>,
    /// Tasks that must complete first.
    #[arg(long = "needs", value_name = "ID")]
    needs: Vec<Id>,
    /// When it must be done: a time, or a duration from now such as 2h.
    #[arg(long)]
    deadline: Option<String>,
    #[arg(long)]
    max_attempts: Option<u32>,
    #[arg(long, value_name = "USD")]
    budget: Option<f64>,
    /// A command the runner runs before completing, such as `make test`.
    #[arg(long, value_name = "COMMAND", num_args = 1.., allow_hyphen_values = true)]
    check: Option<Vec<String>>,
    #[arg(long, value_name = "JSON")]
    data: Option<String>,
}

#[derive(Args)]
pub struct List {
    #[arg(long)]
    under: Option<ChannelPath>,
    /// open, all, or one state.
    #[arg(long)]
    state: Option<StateFilter>,
    #[arg(long = "for", value_name = "PRINCIPAL")]
    assignee: Option<Principal>,
    #[arg(long)]
    owner: Option<Principal>,
    #[arg(long, value_name = "KEY=VALUE")]
    label: Option<String>,
    /// Whole words of the title or text.
    #[arg(long)]
    text: Option<String>,
    #[arg(long)]
    limit: Option<u32>,
}

#[derive(Args)]
pub struct ClaimArgs {
    /// Claim for these agents; for yourself when left out.
    #[arg(long = "agent", value_name = "AGENT")]
    agents: Vec<Principal>,
    /// This task only.
    #[arg(long)]
    id: Option<Id>,
    #[arg(long)]
    under: Option<ChannelPath>,
    /// How long to wait for one, up to 60s.
    #[arg(long, value_parser = input::parse_duration)]
    wait: Option<u64>,
    /// What will run it, such as claude-code.
    #[arg(long)]
    harness: Option<String>,
    #[arg(long)]
    model: Option<String>,
}

fn parse_fail_kind(s: &str) -> std::result::Result<FailKind, String> {
    serde_json::from_value(json!(s)).map_err(|_| "use error, stalled, timeout or check".into())
}

fn parse_hold_kind(s: &str) -> std::result::Result<HoldKind, String> {
    serde_json::from_value(json!(s))
        .map_err(|_| "use question, attempts, deadline, budget or approval".into())
}

fn deadline(s: &str) -> Result<Timestamp> {
    if let Ok(t) = s.parse::<Timestamp>() {
        return Ok(t);
    }
    let secs = input::duration(s)?;
    // A person's "in 2h" is relative to their own clock; the board's is
    // the one that fires it.
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    Ok(Timestamp::from_unix_seconds(now + secs as i64)?)
}

pub async fn run(ctx: &Ctx, cmd: TaskCmd) -> Result<()> {
    match cmd {
        TaskCmd::New(a) => new(ctx, a).await,
        TaskCmd::Reply(a) => super::log::reply(ctx, a).await,
        TaskCmd::List(a) => list(ctx, a).await,
        TaskCmd::Show { id } => {
            let t = ctx
                .reader(&id)
                .await?
                .tasks()
                .get(&id)
                .await
                .doing("show the task")?;
            show(ctx, &t);
            Ok(())
        }
        TaskCmd::Claim(a) => claim(ctx, a).await,
        TaskCmd::Renew {
            id,
            spent,
            progress,
            harness,
            model,
        } => {
            let r = RenewRequest {
                spent_usd: spent,
                progress,
                harness,
                model,
            };
            let got = ctx.holder(&id)?.tasks().renew(&id, &r).await;
            let got = ended_if_stale(&id, got).doing("renew the claim")?;
            if ctx.out.json {
                ctx.out.doc(&got);
            } else if let Some(l) = got.lease_until {
                println!("renewed  lease ends in {}", render::until(l));
            }
            Ok(())
        }
        TaskCmd::Done {
            id,
            words,
            data,
            ignore_unread,
        } => {
            let r = CompleteRequest {
                text: input::text(words.get(), "result")?,
                data: data.as_deref().map(input::json).transpose()?,
                check: None,
                if_read: !ignore_unread,
            };
            let c = ctx.holder_or_self(&id)?;
            let got = ended_if_stale(&id, c.tasks().complete_with_posts(&id, &r).await);
            if let Err(e) = &got
                && !ctx.out.json
                && let Some(posts) = refused_posts(e)
            {
                println!(
                    "not completed: {} post(s) about this task came while you worked on it",
                    posts.len()
                );
                print_posts(&posts);
                println!("\n{}; then run task done again", act_on(&posts));
                return Err(Fail::error(
                    "unread_posts",
                    "not completed: read the posts above",
                ));
            }
            let done = got.doing("complete the task")?;
            if done.task.holder.is_none() {
                Claim::forget(&id);
            }
            if ctx.out.json {
                ctx.out.doc(&done);
                return Ok(());
            }
            println!("completed  {}  {}", done.task.id, done.task.state.as_str());
            if !done.posts.is_empty() {
                let unread = done
                    .posts
                    .iter()
                    .filter(|p| p.state == stafet_proto::api::route::ItemState::Unread)
                    .count();
                println!(
                    "\n{} post(s) about this task came while you worked on it, {unread} unread:",
                    done.posts.len()
                );
                print_posts(&done.posts);
                println!("\nif one changes the result: fix the work, then");
                println!(
                    "    stafet task amend {} \"<the new result>\"",
                    done.task.id
                );
            }
            Ok(())
        }
        TaskCmd::Amend { id, words, data } => {
            let r = stafet_proto::api::tasks::AmendRequest {
                text: input::text(words.get(), "result")?,
                data: data.as_deref().map(input::json).transpose()?,
            };
            let t = ctx
                .client()?
                .tasks()
                .amend(&id, &r)
                .await
                .doing("amend the result")?;
            if ctx.out.json {
                ctx.out.doc(&t);
            } else {
                println!("amended  {}", t.id);
            }
            Ok(())
        }
        TaskCmd::Fail {
            id,
            words,
            retry,
            kind,
        } => {
            let r = FailRequest {
                text: input::text(words.get(), "reason")?,
                retry,
                kind,
            };
            let c = ctx.holder_or_self(&id)?;
            settle(
                ctx,
                &id,
                "failed",
                c.tasks().fail(&id, &r).await,
                "fail the task",
            )
        }
        TaskCmd::Release { id, reason } => {
            let c = ctx.holder(&id)?;
            let r = c.tasks().release(&id, &Reason { reason }).await;
            settle(ctx, &id, "released", r, "release the claim")
        }
        TaskCmd::Pass { id, reason } => {
            let c = ctx.holder_or_self(&id)?;
            let r = c.tasks().pass(&id, &PassRequest { reason }).await;
            settle(ctx, &id, "passed", r, "pass the task")
        }
        TaskCmd::Block { id, words, kind } => {
            let text = input::text(words.get(), "question")?;
            let c = ctx.holder_or_self(&id)?;
            let r = c
                .tasks()
                .block(
                    &id,
                    &BlockRequest {
                        kind,
                        text,
                        request: None,
                    },
                )
                .await;
            settle(ctx, &id, "blocked", r, "block the task")
        }
        TaskCmd::Unblock { id, words } => {
            let text = words.get();
            let r = ctx
                .client()?
                .tasks()
                .unblock(&id, &UnblockRequest { text })
                .await;
            settle(ctx, &id, "unblocked", r, "unblock the task")
        }
        TaskCmd::Approve { id, words } => {
            let text = words.get();
            let r = ctx
                .client()?
                .tasks()
                .approve(&id, &ApproveRequest { text })
                .await;
            settle(ctx, &id, "approved", r, "approve the request")
        }
        TaskCmd::Assign { id, to, reason } => {
            let c = ctx.holder_or_self(&id)?;
            let r = c.tasks().assign(&id, &AssignRequest { to, reason }).await;
            settle(ctx, &id, "assigned", r, "assign the task")
        }
        TaskCmd::Needs { id, needs } => {
            let r = ctx
                .client()?
                .tasks()
                .needs(&id, &NeedsRequest { needs })
                .await;
            settle(ctx, &id, "needs set", r, "set what the task needs")
        }
        TaskCmd::Preempt { id, reason } => {
            let r = ctx
                .client()?
                .tasks()
                .preempt(&id, &PreemptRequest { reason })
                .await;
            settle(ctx, &id, "preempted", r, "preempt the claim")
        }
        TaskCmd::Cancel { id, reason } => {
            let r = ctx.client()?.tasks().cancel(&id, &Reason { reason }).await;
            settle(ctx, &id, "canceled", r, "cancel the task")
        }
        TaskCmd::Reopen { id, reason } => {
            let r = ctx.client()?.tasks().reopen(&id, &Reason { reason }).await;
            settle(ctx, &id, "reopened", r, "reopen the task")
        }
        TaskCmd::Wait { id, timeout } => super::wait::wait(ctx, id, timeout).await,
    }
}

async fn new(ctx: &Ctx, a: New) -> Result<()> {
    let t = CreateTask {
        channel: a.channel,
        title: a.title,
        text: input::text(a.text, "task's text")?,
        assignee: a.assignee,
        labels: input::labels(&a.labels)?,
        needs: a.needs,
        deadline: a.deadline.as_deref().map(deadline).transpose()?,
        max_attempts: a.max_attempts,
        budget_usd: a.budget,
        check: a.check.map(|command| Check { command }),
        data: a.data.as_deref().map(input::json).transpose()?,
    };
    let task = ctx
        .client()?
        .tasks()
        .create(&t)
        .await
        .doing("make the task")?;
    if ctx.out.json {
        ctx.out.doc(&task);
    } else {
        println!("created  {}  for {}", task.id, task.assignee);
    }
    Ok(())
}

async fn list(ctx: &Ctx, a: List) -> Result<()> {
    let q = TasksQuery {
        under: a.under,
        state: a.state,
        assignee: a.assignee,
        owner: a.owner,
        label: a.label,
        text: a.text,
        after: None,
        limit: a.limit,
    };
    let page = ctx.client()?.tasks().list(&q).await.doing("list tasks")?;
    if ctx.out.json {
        ctx.out.doc(&page);
        return Ok(());
    }
    if page.tasks.is_empty() {
        println!("no tasks");
    }
    let rows: Vec<_> = page.tasks.iter().map(render::task_row).collect();
    print_table(&rows);
    Ok(())
}

pub fn show(ctx: &Ctx, t: &Task) {
    if ctx.out.json {
        ctx.out.doc(t);
    } else {
        render::task(t);
    }
}

async fn claim(ctx: &Ctx, a: ClaimArgs) -> Result<()> {
    let c: Client = ctx.client()?;
    let r = ClaimRequest {
        agents: a.agents,
        session: None,
        id: a.id,
        under: a.under,
        labels: Default::default(),
        wait: a.wait,
        harness: a.harness,
        model: a.model,
    };
    let tasks = c.tasks();
    let got = tokio::select! {
        r = tasks.claim(&r) => r.doing("claim a task")?,
        _ = tokio::signal::ctrl_c() => return Err(Fail::interrupted()),
    };
    let (Some(task), Some(token)) = (got.task, got.token) else {
        if ctx.out.json {
            ctx.out.doc(&json!({ "task": null }));
        } else {
            println!("nothing ready");
        }
        return Ok(());
    };
    let agent = got
        .agent
        .as_ref()
        .map(|a| a.name.clone())
        .unwrap_or_else(|| task.assignee.clone());
    Claim {
        url: c.url().as_str().trim_end_matches('/').to_owned(),
        task: task.id,
        agent: agent.clone(),
        token,
    }
    .save()?;
    if ctx.out.json {
        ctx.out
            .doc(&json!({ "task": task, "agent": got.agent, "channel": got.channel, "words": got.words }));
    } else {
        println!("claimed  {}  for {agent}", task.id);
        println!("from     {}  #{}", task.owner, task.channel);
        // What the channel is for, as whoever made it wrote it, and what
        // it shares.
        if let Some(ch) = &got.channel {
            if let Some(d) = &ch.description {
                println!();
                println!("about #{}:", task.channel);
                for l in d.lines() {
                    println!("  {l}");
                }
            }
            if !ch.resources.is_empty() {
                println!();
                println!("shared there:");
                for (name, object) in &ch.resources {
                    println!("  {name}: {}", serde_json::Value::Object(object.clone()));
                }
            }
        }
        println!();
        // The root is marked like any message: a task from a hook is data.
        let root = match ctx.reader(&task.id).await {
            Ok(r) => r.log().message(&task.id).await.ok(),
            Err(_) => None,
        };
        match root {
            Some(root) => {
                println!("{}\n", stafet_bridge::marking::LEGEND);
                print!("{}", stafet_bridge::marking::message(&root, None));
            }
            None => {
                let text = if task.text.is_empty() {
                    &task.title
                } else {
                    &task.text
                };
                println!("{text}");
            }
        }
    }
    Ok(())
}

/// The posts a completion was refused for, when that is why.
fn refused_posts(e: &stafet_client::Error) -> Option<Vec<stafet_proto::api::route::FeedItem>> {
    let p = e.api()?.data.as_ref()?.get("posts")?;
    serde_json::from_value::<Vec<_>>(p.clone())
        .ok()
        .filter(|p| !p.is_empty())
}

/// Posts as a person or a model reads them: who and where, then all of it.
fn print_posts(posts: &[stafet_proto::api::route::FeedItem]) {
    for p in posts {
        println!("\n  {}  #{}  {}", p.item, p.channel, p.author);
        let text = if p.text.is_empty() { &p.line } else { &p.text };
        for l in text.lines() {
            println!("    {l}");
        }
        if let Some(s) = p.standing() {
            println!("  note: {s}");
        }
    }
}

/// What to do about posts that came while the task was worked.
fn act_on(posts: &[stafet_proto::api::route::FeedItem]) -> &'static str {
    if posts.iter().all(|p| p.assigns) {
        "if one changes the work, change it"
    } else {
        "change the work only for posts from whoever gives you work"
    }
}

/// A stale claim is over, so the stored token is no use any more. A kept
/// claim whose token the board no longer knows (its lease ran out, or the
/// token outlived it) has ended too: that is said as `stale_claim`, never
/// as a sign-in problem, since the agent's own sign-in is fine.
fn ended_if_stale<T>(id: &Id, r: stafet_client::Result<T>) -> stafet_client::Result<T> {
    let Err(e) = r else { return r };
    let held = matches!(Claim::load(id), Ok(Some(_)));
    if e.code() == Some(ErrorCode::StaleClaim) {
        Claim::forget(id);
        return Err(e);
    }
    if held && e.status() == Some(401) {
        Claim::forget(id);
        return Err(stafet_client::Error::Api {
            status: 409,
            error: stafet_proto::ApiError::new(
                ErrorCode::StaleClaim,
                format!("your claim on {id} has ended: its lease ran out or it was taken back"),
            )
            .with_hint(format!("stafet task claim --id {id}, if it is still open")),
            retry_after: None,
        });
    }
    Err(e)
}

/// Prints what a change did, and forgets the claim once it has ended.
fn settle(
    ctx: &Ctx,
    id: &Id,
    did: &str,
    r: stafet_client::Result<Task>,
    doing: &str,
) -> Result<()> {
    let t = ended_if_stale(id, r).doing(doing)?;
    if t.holder.is_none() {
        Claim::forget(id);
    }
    if ctx.out.json {
        ctx.out.doc(&t);
    } else {
        println!("{did}  {}  {}", t.id, t.state.as_str());
    }
    Ok(())
}
