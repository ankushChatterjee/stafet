use std::collections::BTreeMap;

use stafet_proto::{
    ChannelPath, Id, Message, Principal,
    api::{
        Redacted,
        log::{
            ChannelSettings, Channels, ChannelsQuery, CloseChannel, Closed, Events as EventPage,
            EventsQuery, JoinRequest, LabelRequest, Member, Members, Messages, MessagesQuery,
            PostMessage, PutChannelSettings, Thread, ThreadQuery,
        },
        routes,
    },
    resources::{Patch, Shared},
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
    follow::{EventStream, Follower},
};

/// [`Log::thread_tail`]'s answer.
#[derive(Debug, Clone, Default)]
pub struct ThreadTail {
    pub root: Option<Message>,
    /// Replies left out, the oldest after the root.
    pub omitted: usize,
    /// The `seq` of the last reply left out: `after_seq` to read on from.
    pub omitted_upto: u64,
    pub newest: Vec<Message>,
}

/// Channels, messages and labels.
pub struct Log<'a>(pub(crate) &'a Client);

impl Log<'_> {
    /// A post, or a reply when `thread` is set.
    pub async fn post(&self, channel: &ChannelPath, m: &PostMessage) -> Result<Message> {
        let path = route(routes::CHANNEL_MESSAGES, &[channel.as_str()]);
        self.0.json(Call::post(path).json(m)?).await
    }

    pub async fn channels(&self, q: &ChannelsQuery) -> Result<Channels> {
        self.0.json(Call::get(routes::CHANNELS).query(q)?).await
    }

    /// Roots, newest first.
    pub async fn messages(&self, channel: &ChannelPath, q: &MessagesQuery) -> Result<Messages> {
        let path = route(routes::CHANNEL_MESSAGES, &[channel.as_str()]);
        self.0.json(Call::get(path).query(q)?).await
    }

    pub async fn settings(&self, channel: &ChannelPath) -> Result<ChannelSettings> {
        let path = route(routes::CHANNEL_SETTINGS, &[channel.as_str()]);
        self.0.json(Call::get(path)).await
    }

    pub async fn put_settings(
        &self,
        channel: &ChannelPath,
        s: &PutChannelSettings,
    ) -> Result<ChannelSettings> {
        let path = route(routes::CHANNEL_SETTINGS, &[channel.as_str()]);
        self.0.json(Call::put(path).json(s)?).await
    }

    /// What is shared in `channel`, that of the channels above it included.
    pub async fn resources(&self, channel: &ChannelPath) -> Result<Shared> {
        let path = route(routes::CHANNEL_RESOURCES, &[channel.as_str()]);
        self.0.json(Call::get(path)).await
    }

    /// Merges `patch` into what `channel` shares. Each of `secrets`, by the
    /// name of its resource, goes to the store, never to the board.
    pub async fn share(
        &self,
        channel: &ChannelPath,
        patch: &Patch,
        secrets: &BTreeMap<String, Redacted>,
    ) -> Result<Shared> {
        let mut patch = patch.clone();
        for name in secrets.keys() {
            let o = patch.entry(name.clone()).or_default();
            o.get_or_insert_default()
                .insert("secret".into(), true.into());
        }
        let path = route(routes::CHANNEL_RESOURCES, &[channel.as_str()]);
        let got: Shared = self.0.json(Call::post(path).json(&patch)?).await?;
        for pass in &got.passes {
            if let Some(value) = secrets.get(&pass.credential) {
                self.0.credentials().write(pass, value).await?;
            }
        }
        Ok(got)
    }

    /// Closes `channel` and all under it: nothing new goes in, and its open
    /// tasks are canceled. `put_settings` opens it again.
    pub async fn close(&self, channel: &ChannelPath, under: bool) -> Result<Closed> {
        let path = route(routes::CHANNEL_CLOSE, &[channel.as_str()]);
        self.0
            .json(Call::post(path).json(&CloseChannel { under })?)
            .await
    }

    /// Joins `agent` to `channel`: it reads the channel and takes work
    /// from its posters.
    pub async fn join(&self, channel: &ChannelPath, agent: &Principal) -> Result<Member> {
        let path = route(routes::CHANNEL_JOIN, &[channel.as_str()]);
        let body = JoinRequest {
            agent: agent.clone(),
        };
        self.0.json(Call::post(path).json(&body)?).await
    }

    /// The agents joined to `channel` itself.
    pub async fn members(&self, channel: &ChannelPath) -> Result<Members> {
        let path = route(routes::CHANNEL_MEMBERS, &[channel.as_str()]);
        self.0.json(Call::get(path)).await
    }

    pub async fn message(&self, id: &Id) -> Result<Message> {
        let path = route(routes::MESSAGE, &[&id.to_string()]);
        self.0.json(Call::get(path)).await
    }

    /// One page of a thread, root first; `next` says where the next starts.
    pub async fn thread(&self, id: &Id, q: &ThreadQuery) -> Result<Thread> {
        let path = route(routes::THREAD, &[&id.to_string()]);
        self.0.json(Call::get(path).query(q)?).await
    }

    /// A thread from `after_seq`, page after page, until it ends or the
    /// messages' text passes `max_bytes`. `next` is set when it stopped
    /// early: where to go on from.
    pub async fn thread_upto(&self, id: &Id, after_seq: u64, max_bytes: usize) -> Result<Thread> {
        let mut all = Thread {
            messages: vec![],
            next: Some(after_seq),
        };
        let mut bytes = 0;
        while let Some(after) = all.next {
            if bytes >= max_bytes {
                break;
            }
            let q = ThreadQuery {
                after_seq: Some(after),
                limit: None,
            };
            let page = self.thread(id, &q).await?;
            bytes += page.messages.iter().map(|m| m.text.len()).sum::<usize>();
            all.messages.extend(page.messages);
            all.next = page.next;
        }
        Ok(all)
    }

    /// A thread as one bounded read: the root whole, then the newest
    /// replies whose text fits in `max_bytes`, and how many earlier ones
    /// were left out. It pages through the whole thread but holds no more
    /// than that.
    pub async fn thread_tail(&self, id: &Id, max_bytes: usize) -> Result<ThreadTail> {
        let mut tail = ThreadTail::default();
        let mut kept = std::collections::VecDeque::new();
        let mut bytes = 0;
        let mut after = Some(0);
        while let Some(a) = after {
            let q = ThreadQuery {
                after_seq: Some(a),
                limit: None,
            };
            let page = self.thread(id, &q).await?;
            for m in page.messages {
                if tail.root.is_none() && m.id == m.thread {
                    tail.root = Some(m);
                    continue;
                }
                bytes += m.text.len();
                kept.push_back(m);
                while bytes > max_bytes {
                    let Some(old) = kept.pop_front() else { break };
                    bytes -= old.text.len();
                    tail.omitted += 1;
                    tail.omitted_upto = old.seq;
                }
            }
            after = page.next;
        }
        tail.newest = kept.into();
        Ok(tail)
    }

    /// Sets and removes labels, all or nothing.
    pub async fn label(&self, id: &Id, l: &LabelRequest) -> Result<Message> {
        let path = route(routes::MESSAGE_LABELS, &[&id.to_string()]);
        self.0.json(Call::post(path).json(l)?).await
    }
}

/// The log's events.
pub struct Events<'a>(pub(crate) &'a Client);

impl Events<'_> {
    /// One page. With `wait`, held open until there is something.
    pub async fn poll(&self, q: &EventsQuery) -> Result<EventPage> {
        let call = Call::get(routes::EVENTS).query(q)?.wait(q.wait);
        self.0.json(call).await
    }

    /// Follows the log by long-polling from `q.cursor`, picking up where it
    /// left off after a failure.
    pub fn follow(&self, q: EventsQuery) -> Follower {
        Follower::new(self.0.clone(), q)
    }

    /// The same events as server-sent events. `last_event_id` resumes.
    pub async fn stream(&self, q: &EventsQuery) -> Result<EventStream> {
        EventStream::open(self.0.clone(), q.clone()).await
    }
}
