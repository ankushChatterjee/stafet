//! What reaches the harness between turns: new replies in the task's thread
//! from someone it takes instructions from, and new entries in its feed.

use stafet_client::Client;
use stafet_proto::{ChannelPath, Id, Message, Principal, api::log::MessagesQuery};

use crate::mcp::feed_channel;

/// Feed entries read per look.
const FEED_PAGE: u32 = 20;

pub struct Deliveries {
    client: Client,
    task: Id,
    me: Principal,
    thread_seq: u64,
    feed: Option<ChannelPath>,
    feed_seq: u64,
    /// Replies the first read left out, and the seq of the last of them.
    pub omitted: (usize, u64),
}

/// The most of the thread's text the first prompt carries, as the brief.
const FIRST_PROMPT_BYTES: usize = 256 * 1024;
/// The most of new replies' text read between two turns.
const TURN_BYTES: usize = 256 * 1024;

impl Deliveries {
    /// Reads the thread as it is now, which is the first prompt, and marks
    /// it and the feed as seen.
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
        let feed = feed_channel(&me);
        let mut d = Self {
            thread_seq: messages.iter().map(|m| m.seq).max().unwrap_or(0),
            client,
            task,
            me,
            feed,
            feed_seq: 0,
            omitted,
        };
        d.feed_seq = d
            .feed_entries()
            .await
            .iter()
            .map(|m| m.seq)
            .max()
            .unwrap_or(0);
        Ok((d, messages))
    }

    async fn feed_entries(&self) -> Vec<Message> {
        let Some(ch) = &self.feed else { return vec![] };
        let q = MessagesQuery {
            before: None,
            limit: Some(FEED_PAGE),
        };
        match self.client.log().messages(ch, &q).await {
            Ok(m) => m.messages,
            // No feed channel yet, or no access to one: nothing to hand over.
            Err(e) => {
                tracing::debug!(error = %e, "reading the feed");
                vec![]
            }
        }
    }

    /// New trusted replies by others, then new feed entries, oldest first.
    pub async fn next(&mut self) -> stafet_client::Result<Vec<Message>> {
        // At most one turn's worth; what is left comes with the next turn.
        let t = self
            .client
            .log()
            .thread_upto(&self.task, self.thread_seq, TURN_BYTES)
            .await?;
        let mut out = vec![];
        for m in t.messages {
            self.thread_seq = self.thread_seq.max(m.seq);
            if m.trusted == Some(true) && m.author != self.me {
                out.push(m);
            }
        }
        let mut fresh: Vec<_> = self
            .feed_entries()
            .await
            .into_iter()
            .filter(|m| m.seq > self.feed_seq)
            .collect();
        fresh.sort_by_key(|m| m.seq);
        if let Some(last) = fresh.last() {
            self.feed_seq = last.seq;
        }
        out.extend(fresh);
        Ok(out)
    }
}
