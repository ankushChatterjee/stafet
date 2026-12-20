//! What reaches the harness between turns: new replies in the task's thread
//! from someone it takes instructions from, and new items in its For You
//! feed (`GET /feeds/{agent}`), which are marked read once handed over.

use stafet_client::Client;
use stafet_proto::{
    Id, Message, Principal,
    api::route::{FeedItem, FeedQuery, ItemKind},
};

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

/// What is new since the last turn.
#[derive(Default)]
pub struct New {
    pub replies: Vec<Message>,
    pub feed: Vec<FeedItem>,
}

impl New {
    pub fn is_empty(&self) -> bool {
        self.replies.is_empty() && self.feed.is_empty()
    }
}

/// The most of the thread's text the first prompt carries, as the brief.
const FIRST_PROMPT_BYTES: usize = 256 * 1024;
/// The most of new replies' text read between two turns.
const TURN_BYTES: usize = 256 * 1024;

impl Deliveries {
    /// Reads the thread as it is now, which is the first prompt. Feed items
    /// unread now are handed over after the first turn.
    pub async fn start(
        client: Client,
        task: Id,
        me: Principal,
    ) -> stafet_client::Result<(Self, Vec<Message>)> {
        // Bounded as the runner's brief is: the root, then the newest
        // replies that fit.
        let tail = client.log().thread_tail(&task, FIRST_PROMPT_BYTES).await?;
        let omitted = (tail.omitted, tail.omitted_upto);
        let messages: Vec<Message> = tail.root.into_iter().chain(tail.newest).collect();
        let d = Self {
            thread_seq: messages.iter().map(|m| m.seq).max().unwrap_or(0),
            client,
            task,
            me,
            seen: Default::default(),
            omitted,
        };
        Ok((d, messages))
    }

    async fn feed_items(&mut self) -> Vec<FeedItem> {
        let q = FeedQuery::default();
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
        fresh
    }

    /// New trusted replies by others, then new feed items.
    pub async fn next(&mut self) -> stafet_client::Result<New> {
        // At most one turn's worth; what is left comes with the next turn.
        let t = self
            .client
            .log()
            .thread_upto(&self.task, self.thread_seq, TURN_BYTES)
            .await?;
        let mut out = New::default();
        for m in t.messages {
            self.thread_seq = self.thread_seq.max(m.seq);
            if m.trusted == Some(true) && m.author != self.me {
                out.replies.push(m);
            }
        }
        out.feed = self.feed_items().await;
        Ok(out)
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
