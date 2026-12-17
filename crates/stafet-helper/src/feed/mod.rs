//! `agent:feed`: links a new root post to the agents whose open tasks it
//! changes, by posting an entry in `feed/<agent>`. See `docs/12_feed.md`.
//!
//! No loops: it never scores its own entries (they are in `feed/`), nor
//! posts by the inbox or the sender, nor a task's own root.

mod score;
mod tasks;

use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};

use futures::future::BoxFuture;
use serde_json::json;
use stafet_client::Client;
use stafet_proto::{
    ChannelPath, Event, EventKind, Id, Message, Principal, Resource, Verb,
    api::log::{ChannelsQuery, MessagesQuery, PostMessage},
};
use tokio::sync::Mutex as AsyncMutex;

pub use score::{Link, Links, Post, Scoring};
pub use tasks::{OpenTask, is_helper};

use crate::{
    Error, board,
    config::FeedConfig,
    decider::Decider,
    follower::{Failure, Follower, Start},
};

const CAN_TTL: Duration = Duration::from_secs(60);
/// Longest reason kept in an entry.
const MAX_REASON: usize = 300;

pub struct Feed {
    client: Client,
    decider: Decider,
    window: Duration,
    max_posts: usize,
    backfill: usize,
    under: Option<ChannelPath>,
    tasks: AsyncMutex<tasks::Tasks>,
    can: Mutex<HashMap<(Principal, ChannelPath), (bool, Instant)>>,
}

/// The channel an agent's entries go to.
pub fn channel(agent: &Principal) -> Option<ChannelPath> {
    format!("feed/{}", agent.name()).parse().ok()
}

fn in_feed(c: &ChannelPath) -> bool {
    c.as_str() == "feed" || c.as_str().starts_with("feed/")
}

/// Whether a post is one the feed scores at all: a root that is not a
/// task, by someone other than the helper, outside `feed/`.
pub fn scored(m: &Message) -> bool {
    m.thread == m.id && m.task.is_none() && !is_helper(&m.author) && !in_feed(&m.channel)
}

impl Feed {
    pub fn new(client: Client, c: &FeedConfig) -> Result<Self, Error> {
        let decider = Decider::new(&c.decider)
            .ok_or_else(|| Error::Config("the feed needs a decider command".into()))?;
        Ok(Self {
            client,
            decider,
            window: Duration::from_millis(c.window_ms),
            max_posts: c.max_posts.max(1),
            backfill: c.backfill,
            under: c.under.clone(),
            tasks: AsyncMutex::default(),
            can: Mutex::default(),
        })
    }

    async fn may_read(&self, agent: &Principal, ch: &ChannelPath) -> Result<bool, Failure> {
        let key = (agent.clone(), ch.clone());
        if let Some((yes, at)) = self.lock_can().get(&key)
            && at.elapsed() < CAN_TTL
        {
            return Ok(*yes);
        }
        let yes = board::may(
            &self.client,
            agent,
            Verb::Read,
            &Resource::Channel(ch.clone()),
        )
        .await
        .map_err(|e| Failure::from_client("asking what an agent may read", &e))?;
        self.lock_can().insert(key, (yes, Instant::now()));
        Ok(yes)
    }

    fn lock_can(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<(Principal, ChannelPath), (bool, Instant)>> {
        self.can.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Scores `posts` against `open`, and writes an entry for each link the
    /// agent may read. Safe to repeat: each entry is keyed by post and task.
    async fn score(&self, posts: &[Message], open: &[OpenTask]) -> Result<(), Failure> {
        if posts.is_empty() || open.is_empty() {
            return Ok(());
        }
        let scoring = Scoring {
            posts: posts.iter().map(Post::from).collect(),
            tasks: open.to_vec(),
        };
        let links: Links = self
            .decider
            .decide(score::PROMPT, &scoring)
            .await
            .map_err(|e| Failure::Failed(e.to_string()))?;
        for l in links.links {
            let (Some(post), Some(task)) = (
                posts.iter().find(|p| p.id.to_string() == l.post),
                open.iter().find(|t| t.id.to_string() == l.task),
            ) else {
                continue;
            };
            if post.thread == task.id || !self.may_read(&task.agent, &post.channel).await? {
                continue;
            }
            self.write(post, task, &l.reason).await?;
        }
        Ok(())
    }

    async fn write(&self, post: &Message, task: &OpenTask, reason: &str) -> Result<(), Failure> {
        let Some(ch) = channel(&task.agent) else {
            return Ok(());
        };
        let reason: String = reason.chars().take(MAX_REASON).collect();
        let m = PostMessage {
            text: format!(
                "{} in {} may change your task {}: {reason}",
                post.id, post.channel, task.id
            ),
            data: Some(json!({"post": post.id, "task": task.id, "reason": reason})),
            ..PostMessage::default()
        };
        let key = format!("feed/{}/{}", post.id, task.id);
        board::post_once(&self.client, &ch, &m, &key)
            .await
            .map_err(|e| Failure::from_client("writing an entry", &e))?;
        Ok(())
    }

    /// Posts from before a task was claimed: the newest the agent may read.
    async fn backfill(&self, task: &OpenTask) -> Result<(), Failure> {
        if self.backfill == 0 {
            return Ok(());
        }
        let err = |e: stafet_client::Error| Failure::from_client("backfilling", &e);
        let q = ChannelsQuery {
            under: self.under.clone(),
        };
        let channels = self.client.log().channels(&q).await.map_err(err)?.channels;
        let mut posts = vec![];
        for c in channels.into_iter().map(|c| c.channel) {
            if in_feed(&c) || !self.may_read(&task.agent, &c).await? {
                continue;
            }
            let q = MessagesQuery {
                before: None,
                limit: Some(u32::try_from(self.backfill).unwrap_or(u32::MAX)),
            };
            let ms = self.client.log().messages(&c, &q).await.map_err(err)?;
            posts.extend(
                ms.messages
                    .into_iter()
                    .filter(|m| scored(m) && m.id != task.id),
            );
        }
        posts.sort_by_key(|m| std::cmp::Reverse(m.at));
        posts.truncate(self.backfill);
        for chunk in posts.chunks(self.max_posts) {
            self.score(chunk, std::slice::from_ref(task)).await?;
        }
        Ok(())
    }
}

impl Follower for Feed {
    fn name(&self) -> String {
        "feed".into()
    }
    fn under(&self) -> Option<ChannelPath> {
        self.under.clone()
    }
    fn kinds(&self) -> Vec<EventKind> {
        EventKind::ALL
            .into_iter()
            .filter(|k| *k == EventKind::MessagePosted || k.as_str().starts_with("task."))
            .collect()
    }
    fn batch(&self) -> (usize, Duration) {
        (self.max_posts, self.window)
    }
    fn start(&self) -> Start {
        Start::End
    }

    fn handle<'a>(&'a self, events: &'a [Event]) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            let err = |e: stafet_client::Error| Failure::from_client("reading tasks", &e);
            let mut cache = self.tasks.lock().await;
            cache
                .load(&self.client, self.under.as_ref())
                .await
                .map_err(err)?;
            let mut claimed = vec![];
            let mut roots_of_tasks = HashSet::new();
            for ev in events.iter().filter(|e| e.kind != EventKind::MessagePosted) {
                roots_of_tasks.insert(ev.subject.clone());
                cache.apply(&self.client, ev).await.map_err(err)?;
                if ev.kind == EventKind::TaskClaimed
                    && let Ok(id) = ev.subject.parse::<Id>()
                    && let Some(t) = cache.get(&id)
                {
                    claimed.push(t.clone());
                }
            }
            let open = cache.all();
            drop(cache);
            let mut posts = vec![];
            for ev in events.iter().filter(|e| e.kind == EventKind::MessagePosted) {
                let root = ev.data.get("thread").and_then(|t| t.as_str()) == Some(&ev.subject);
                if !root
                    || is_helper(&ev.actor)
                    || in_feed(&ev.channel)
                    || roots_of_tasks.contains(&ev.subject)
                    || open.iter().any(|t| t.id.to_string() == ev.subject)
                {
                    continue;
                }
                let Ok(id) = ev.subject.parse::<Id>() else {
                    continue;
                };
                match self.client.log().message(&id).await {
                    Ok(m) if scored(&m) => posts.push(m),
                    Ok(_) => {}
                    Err(e) if e.code() == Some(stafet_proto::ErrorCode::NotFound) => {}
                    Err(e) => return Err(Failure::from_client("reading a post", &e)),
                }
            }
            for chunk in posts.chunks(self.max_posts) {
                self.score(chunk, &open).await?;
            }
            for t in &claimed {
                self.backfill(t).await?;
            }
            Ok(())
        })
    }
}
