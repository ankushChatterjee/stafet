//! The open tasks the feed scores against, with their text, kept from the
//! task events it follows so a batch reads no task twice.

use std::collections::HashMap;

use serde::Serialize;
use stafet_client::Client;
use stafet_proto::{
    ChannelPath, Event, Id, Principal, Task, TaskEventData,
    api::tasks::{StateFilter, TasksQuery},
};

/// Agents whose tasks and posts the feed never scores: the helper's own.
pub fn is_helper(p: &Principal) -> bool {
    p.is_agent() && matches!(p.name(), "inbox" | "feed" | "sender")
}

/// An open task assigned to an agent, as the decider sees it.
#[derive(Debug, Clone, Serialize)]
pub struct OpenTask {
    pub id: Id,
    pub agent: Principal,
    pub channel: ChannelPath,
    pub title: String,
    pub text: String,
}

#[derive(Default)]
pub struct Tasks {
    open: HashMap<Id, OpenTask>,
    loaded: bool,
}

fn wanted(t: &Task) -> bool {
    t.state.is_open() && t.assignee.is_agent() && !is_helper(&t.assignee)
}

impl Tasks {
    pub fn all(&self) -> Vec<OpenTask> {
        let mut v: Vec<_> = self.open.values().cloned().collect();
        v.sort_by_key(|t| t.id.to_string());
        v
    }

    pub fn get(&self, id: &Id) -> Option<&OpenTask> {
        self.open.get(id)
    }

    /// Lists every open task once, the first time it is needed.
    pub async fn load(
        &mut self,
        c: &Client,
        under: Option<&ChannelPath>,
    ) -> stafet_client::Result<()> {
        if self.loaded {
            return Ok(());
        }
        let mut after = None;
        loop {
            let q = TasksQuery {
                under: under.cloned(),
                state: Some(StateFilter::Open),
                after: after.take(),
                limit: Some(100),
                ..TasksQuery::default()
            };
            let page = c.tasks().list(&q).await?;
            for t in page.tasks.into_iter().filter(wanted) {
                self.insert(c, t).await?;
            }
            match page.next {
                Some(n) => after = Some(n),
                None => break,
            }
        }
        self.loaded = true;
        Ok(())
    }

    async fn insert(&mut self, c: &Client, t: Task) -> stafet_client::Result<()> {
        let text = c.log().message(&t.id).await?.text;
        self.open.insert(
            t.id,
            OpenTask {
                id: t.id,
                agent: t.assignee,
                channel: t.channel,
                title: t.title,
                text,
            },
        );
        Ok(())
    }

    /// Brings the cache up to a task event. The event's own data is enough
    /// unless the task is new to it.
    pub async fn apply(&mut self, c: &Client, ev: &Event) -> stafet_client::Result<()> {
        let Ok(id) = ev.subject.parse::<Id>() else {
            return Ok(());
        };
        let data: Option<TaskEventData> = serde_json::from_value(ev.data.clone()).ok();
        match (data, self.open.get_mut(&id)) {
            (Some(d), Some(t))
                if d.state.is_open() && d.assignee.is_agent() && !is_helper(&d.assignee) =>
            {
                t.agent = d.assignee;
            }
            (Some(d), _)
                if !d.state.is_open() || !d.assignee.is_agent() || is_helper(&d.assignee) =>
            {
                self.open.remove(&id);
            }
            _ => match c.tasks().get(&id).await {
                Ok(t) if wanted(&t) => self.insert(c, t).await?,
                Ok(_) => {
                    self.open.remove(&id);
                }
                Err(e) if e.code() == Some(stafet_proto::ErrorCode::NotFound) => {
                    self.open.remove(&id);
                }
                Err(e) => return Err(e),
            },
        }
        Ok(())
    }
}
