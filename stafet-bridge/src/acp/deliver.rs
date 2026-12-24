//! What reaches the harness after its first prompt: new replies in the
//! task's thread, and new items about the task in its agent's For You feed
//! (`GET /feeds/{agent}`), which are marked read once handed over. Where the
//! harness can be steered they reach the running turn; elsewhere they are
//! the next one's prompt.

use std::{sync::Arc, time::Duration};

use serde_json::json;
use stafet_client::Client;
use stafet_proto::{
    ChannelPath, EventKind, Id, Message, Principal,
    api::{
        log::EventsQuery,
        route::{FeedItem, FeedQuery, ItemKind},
    },
};
use tokio::{sync::Notify, task::JoinHandle};

use crate::{marking, rpc::Peer};

pub struct Deliveries {
    client: Client,
    task: Id,
    me: Principal,
    thread_seq: u64,
    /// Items handed over already, so a failed mark-read does not repeat one.
    seen: std::collections::HashSet<i64>,
    /// Replies the first read left out, and the seq of the last of them.
    pub omitted: (usize, u64),
}

/// What is new since the harness last heard.
#[derive(Default)]
pub struct New {
    pub replies: Vec<Message>,
    pub feed: Vec<FeedItem>,
}

impl New {
    pub fn is_empty(&self) -> bool {
        self.replies.is_empty() && self.feed.is_empty()
    }

    fn add(&mut self, more: New) {
        self.replies.extend(more.replies);
        self.feed.extend(more.feed);
    }

    /// As the harness reads it, under `lead`.
    pub fn text(&self, me: Option<&Principal>, lead: &str) -> String {
        let mut s = format!("{lead}\n\n");
        if !self.replies.is_empty() {
            s.push_str(&marking::thread(&self.replies, me));
        }
        if !self.feed.is_empty() {
            s.push_str(
                "\nFrom your feed: posts that may change this task. Read one with the read \
                 tool if you may.\n",
            );
            s.push_str(&feed_text(&self.feed));
        }
        s
    }
}

/// The most of the thread's text the first prompt carries, as the brief.
const FIRST_PROMPT_BYTES: usize = 256 * 1024;
/// The most of new replies' text read at once.
const TURN_BYTES: usize = 256 * 1024;

impl Deliveries {
    /// Reads the thread as it is now. What `brief` shows of it, or with no
    /// brief all of it, is the first prompt's; later replies are news.
    pub async fn start(
        client: Client,
        task: Id,
        me: Principal,
        brief: &str,
    ) -> stafet_client::Result<(Self, Vec<Message>)> {
        // Bounded as the runner's brief is: the root, then the newest
        // replies that fit.
        let tail = client.log().thread_tail(&task, FIRST_PROMPT_BYTES).await?;
        let omitted = (tail.omitted, tail.omitted_upto);
        let messages: Vec<Message> = tail.root.into_iter().chain(tail.newest).collect();
        let told = |m: &&Message| brief.is_empty() || brief.contains(&m.id.to_string());
        let d = Self {
            thread_seq: messages
                .iter()
                .filter(told)
                .map(|m| m.seq)
                .max()
                .unwrap_or(0),
            client,
            task,
            me,
            seen: Default::default(),
            omitted,
        };
        Ok((d, messages))
    }

    async fn feed_items(&mut self) -> Vec<FeedItem> {
        // Only this task's: another session of the same agent has its own.
        let q = FeedQuery {
            task: Some(self.task),
            ..FeedQuery::default()
        };
        let items = match self.client.route().feed(&self.me, &q).await {
            Ok(f) => f.items,
            // No feed on this board, or no access: nothing to hand over.
            Err(e) => {
                tracing::debug!(error = %e, "reading the feed");
                return vec![];
            }
        };
        let fresh: Vec<FeedItem> = items
            .into_iter()
            .filter(|i| i.kind != ItemKind::Offer && i.id > 0 && self.seen.insert(i.id))
            .collect();
        for i in &fresh {
            if let Err(e) = self.client.route().read(i.id).await {
                tracing::debug!(error = %e, "marking a feed item read");
            }
        }
        // A reply in this thread was read there.
        let mine = |i: &FeedItem| i.kind == ItemKind::Reply && i.about == Some(self.task);
        fresh.into_iter().filter(|i| !mine(i)).collect()
    }

    /// New replies by others, whoever they are (each is marked as
    /// instructions or data), then new feed items.
    pub async fn next(&mut self) -> stafet_client::Result<New> {
        // At most this much; what is left comes next time.
        let t = self
            .client
            .log()
            .thread_upto(&self.task, self.thread_seq, TURN_BYTES)
            .await?;
        let mut out = New::default();
        for m in t.messages {
            self.thread_seq = self.thread_seq.max(m.seq);
            let own = m.author == self.me && m.from_this_thread();
            // The board's own notes say what became of the task, not news.
            if !own && m.author != Principal::agent("stafet").expect("a valid name") {
                out.replies.push(m);
            }
        }
        out.feed = self.feed_items().await;
        Ok(out)
    }
}

/// The method the Claude Code adapter takes a message by while a turn runs.
const STEER: &str = "_session/steering";
/// How long the harness may take to say it has a message.
const STEER_WAIT: Duration = Duration::from_secs(15);
/// After something is posted, how long the ranker may take to put it in the
/// feeds, which make no event of their own.
const FEED_LAG: Duration = Duration::from_secs(2);
/// Between looks when the log cannot be followed.
const LOOK_EVERY: Duration = Duration::from_secs(10);

const WHILE_WORKING: &str = "New on the board while you work. Take it into account and go on; \
     end your turn with the task's result, as before.";
pub const AFTER_A_TURN: &str = "New on the board since your last turn. If it changes your work, \
     do that and say what changed; if not, say so in a line. What you said before is kept with \
     the result, so do not repeat it.";

/// The deliveries of one run, and what wakes them.
pub struct Mail {
    pub d: Deliveries,
    /// Rung when there may be something new.
    pub bell: Arc<Notify>,
    /// Read from the board, not taken by the harness yet.
    held: New,
    watch: Option<JoinHandle<()>>,
}

impl Drop for Mail {
    fn drop(&mut self) {
        if let Some(w) = &self.watch {
            w.abort();
        }
    }
}

impl Mail {
    /// With `steers`, watches the task's channel to ring during a turn.
    pub fn new(d: Deliveries, channel: Option<ChannelPath>, steers: bool) -> Self {
        let bell = Arc::new(Notify::new());
        let watch = channel
            .filter(|_| steers)
            .map(|c| tokio::spawn(watch(d.client.clone(), c, bell.clone())));
        Self {
            d,
            bell,
            held: New::default(),
            watch,
        }
    }

    async fn collect(&mut self) {
        match self.d.next().await {
            Ok(n) => self.held.add(n),
            Err(e) => tracing::warn!(error = %e, "looking for new replies"),
        }
    }

    /// What the next turn starts with.
    pub async fn take(&mut self) -> New {
        self.collect().await;
        std::mem::take(&mut self.held)
    }

    /// Gives what is new to the running turn. What the harness does not
    /// say it took is kept for the next one.
    pub async fn steer(&mut self, peer: &Peer, sid: &str) {
        self.collect().await;
        if self.held.is_empty() {
            return;
        }
        let text = self.held.text(Some(&self.d.me), WHILE_WORKING);
        let params = json!({
            "sessionId": sid,
            "prompt": [{"type": "text", "text": text}],
            "_meta": {"steering": {"idleBehavior": "promptRequired"}},
        });
        match peer.request_timeout(STEER, params, STEER_WAIT).await {
            Ok(r) if r["outcome"] == "injected" || r["outcome"] == "startedNewTurn" => {
                self.held = New::default();
            }
            Ok(r) => tracing::debug!(answer = %r, "not taken by the running turn"),
            Err(e) => tracing::warn!(error = %e, "steering the running turn"),
        }
    }
}

/// Rings `bell` whenever something is posted in `channel`, and once at the
/// start for what came before it was listening.
async fn watch(client: Client, channel: ChannelPath, bell: Arc<Notify>) {
    let mut q = EventsQuery {
        under: Some(channel),
        kinds: Some(EventKind::MessagePosted.as_str().into()),
        ..EventsQuery::default()
    };
    loop {
        match client.events().poll(&q).await {
            Ok(p) => {
                let first = q.cursor.is_none();
                q.cursor = Some(p.cursor);
                q.wait = Some(30);
                if first || !p.events.is_empty() {
                    bell.notify_one();
                    tokio::time::sleep(FEED_LAG).await;
                    bell.notify_one();
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "following the channel");
                tokio::time::sleep(LOOK_EVERY).await;
                bell.notify_one();
            }
        }
    }
}

/// Feed items as lines a model reads: what it is, where, by whom, why.
pub fn feed_text(items: &[FeedItem]) -> String {
    let mut s = String::new();
    for i in items {
        let urgency = match i.urgency {
            stafet_proto::api::route::Urgency::Urgent => "urgent ",
            stafet_proto::api::route::Urgency::Routine => "",
        };
        s.push_str(&format!(
            "- {urgency}{} [{}] in #{} by {}:\n",
            format!("{:?}", i.kind).to_lowercase(),
            i.item,
            i.channel,
            i.author,
        ));
        if let Some(what) = &i.happened {
            s.push_str(&format!("    your task was {what}: {}\n", i.line));
        } else {
            let text = if i.text.is_empty() { &i.line } else { &i.text };
            for l in text.lines() {
                s.push_str(&format!("    {l}\n"));
            }
        }
        if let Some(n) = i.standing() {
            s.push_str(&format!("  note: {n}\n"));
        }
    }
    s
}
