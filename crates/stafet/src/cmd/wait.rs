//! `task wait`: follows the task's channel until the task is finished.
//! The cursor is taken before the task is read, so a change between the
//! read and the first poll is never missed.

use std::time::{Duration, Instant};

use stafet_proto::{Id, TaskState, api::log::EventsQuery};

use crate::{
    ctx::Ctx,
    fail::{Doing, Exit, Fail, Result},
    render,
};

/// Exit code when the wait ran out, as `timeout(1)` uses.
pub const TIMED_OUT: u8 = 124;

pub async fn wait(ctx: &Ctx, id: Id, timeout: Option<u64>) -> Result<()> {
    let c = ctx.holder_or_self(&id)?;
    let first = c.tasks().get(&id).await.doing("read the task")?;
    let mut q = EventsQuery {
        under: Some(first.channel.clone()),
        kinds: Some(TASK_KINDS.join(",")),
        wait: Some(0),
        ..Default::default()
    };
    q.cursor = Some(c.events().poll(&q).await.doing("follow the task")?.cursor);
    let end = timeout.map(|s| Instant::now() + Duration::from_secs(s));
    let mut task = c.tasks().get(&id).await.doing("read the task")?;
    loop {
        if task.state.is_terminal() {
            return finished(ctx, &task);
        }
        let left = end.map(|e| e.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            let f = Fail::new(
                Exit::Code(TIMED_OUT),
                "timed_out",
                format!("{id} is still {} after the timeout", task.state.as_str()),
            );
            return Err(f);
        }
        q.wait = Some(left.map_or(30, |l| l.as_secs().clamp(1, 30)));
        let events = c.events();
        let page = tokio::select! {
            r = events.poll(&q) => r,
            _ = tokio::signal::ctrl_c() => return Err(Fail::interrupted()),
        };
        match page {
            Ok(p) => {
                q.cursor = Some(p.cursor);
                if p.events.iter().any(|e| e.subject == id.to_string()) {
                    task = c.tasks().get(&id).await.doing("read the task")?;
                }
            }
            Err(e) if e.is_transient() => tokio::time::sleep(Duration::from_secs(1)).await,
            Err(e) => return Err(Fail::client("follow the task", e)),
        }
    }
}

fn finished(ctx: &Ctx, t: &stafet_proto::Task) -> Result<()> {
    if ctx.out.json {
        ctx.out.doc(t);
    } else {
        render::task(t);
    }
    match t.state {
        TaskState::Completed => Ok(()),
        s => {
            let why = t
                .outcome
                .as_ref()
                .map(|o| format!(": {}", crate::out::first_line(&o.text, 60)))
                .unwrap_or_default();
            Err(Fail::error(
                s.as_str(),
                format!("{} {}{why}", t.id, s.as_str()),
            ))
        }
    }
}

const TASK_KINDS: [&str; 13] = [
    "task.ready",
    "task.claimed",
    "task.released",
    "task.passed",
    "task.assigned",
    "task.blocked",
    "task.unblocked",
    "task.completed",
    "task.failed",
    "task.reopened",
    "task.canceled",
    "task.needs_set",
    "task.expired",
];
