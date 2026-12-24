//! What each tool does, on the typed client. A tool's failure is a result
//! with `isError`, worded for the model, never a protocol error.

use std::{collections::HashMap, sync::Mutex};

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use stafet_client::{Client, StaticToken};
use stafet_proto::{
    ChannelPath, HoldKind, Id, Labels, Principal,
    api::{
        log::{MessagesQuery, PostMessage, ThreadQuery},
        tasks::{
            BlockRequest, ClaimRequest, CompleteRequest, CreateTask, PassRequest, StateFilter,
            TasksQuery,
        },
    },
};
use tokio::sync::OnceCell;

use crate::marking;

/// The board as the tools see it: the caller's client, and the attempt
/// tokens of claims made through `task_claim`, kept by task ID.
pub struct Board {
    client: Client,
    claims: Mutex<HashMap<Id, Client>>,
    me: OnceCell<Principal>,
    /// What runs the model, by the name it gave itself.
    harness: std::sync::OnceLock<String>,
}

/// A tool's answer: text only. Structured content would hand the model
/// others' words without their marks, since clients may show it instead.
pub struct Answer {
    pub text: String,
    pub error: bool,
}

impl Answer {
    fn ok(text: String) -> Self {
        Self { text, error: false }
    }

    fn err(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
        }
    }
}

type Out = Result<Answer, Answer>;

fn args<T: DeserializeOwned>(v: Value) -> Result<T, Answer> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v).map_err(|e| Answer::err(format!("invalid arguments: {e}")))
}

fn board(what: &str, e: &stafet_client::Error) -> Answer {
    let mut s = format!("could not {what}: ");
    match e.api() {
        Some(a) => {
            s.push_str(&format!("{} ({})", a.message, a.code.as_str()));
            if let Some(h) = &a.hint {
                s.push_str(&format!(". {h}"));
            }
        }
        None => s.push_str(&e.to_string()),
    }
    Answer::err(s)
}

impl Board {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            claims: Mutex::default(),
            me: OnceCell::new(),
            harness: Default::default(),
        }
    }

    /// Notes the client's name, for the claims it makes.
    pub fn client_is(&self, name: &str) {
        let _ = self.harness.set(name.chars().take(100).collect());
    }

    async fn me(&self) -> Option<&Principal> {
        self.me
            .get_or_try_init(|| async { self.client.auth().whoami().await.map(|w| w.principal) })
            .await
            .ok()
    }

    /// The client to act on `task` with: the claim's own token when one
    /// was taken here, else the caller's.
    fn on(&self, task: &Id) -> Client {
        let claims = self.claims.lock().unwrap_or_else(|p| p.into_inner());
        claims
            .get(task)
            .cloned()
            .unwrap_or_else(|| self.client.clone())
    }

    fn settled(&self, task: &Id) {
        let mut claims = self.claims.lock().unwrap_or_else(|p| p.into_inner());
        claims.remove(task);
    }

    pub async fn call(&self, name: &str, a: Value) -> Option<Answer> {
        let r = match name {
            "task_read" => self.task_read(a).await,
            "task_create" => self.task_create(a).await,
            "task_claim" => self.task_claim(a).await,
            "task_complete" => self.task_complete(a).await,
            "task_pass" => self.task_pass(a).await,
            "task_block" => self.task_block(a).await,
            "reply" => self.reply(a).await,
            "post" => self.post(a).await,
            "read" => self.read(a).await,
            "feed" => self.feed(a).await,
            _ => return None,
        };
        Some(r.unwrap_or_else(|e| e))
    }

    /// One page of a thread from `after_seq`, and how to read the next.
    async fn thread_text(&self, c: &Client, id: &Id, after_seq: u64) -> Result<String, Answer> {
        let q = ThreadQuery {
            after_seq: Some(after_seq),
            limit: None,
        };
        let t = c
            .log()
            .thread(id, &q)
            .await
            .map_err(|e| board("read the thread", &e))?;
        let me = self.me().await;
        let mut s = marking::thread(&t.messages, me);
        if let Some(n) = t.next {
            s.push_str(&format!(
                "(The thread goes on: read it with thread {id} and after_seq {n}.)\n"
            ));
        }
        Ok(s)
    }

    async fn task_read(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            id: Id,
        }
        let A { id } = args(a)?;
        let c = self.on(&id);
        let t = c
            .tasks()
            .get(&id)
            .await
            .map_err(|e| board("read the task", &e))?;
        let thread = self.thread_text(&c, &id, 0).await?;
        let text = format!("{}\n\n{thread}", marking::task_line(&t));
        Ok(Answer::ok(text))
    }

    async fn task_create(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            channel: ChannelPath,
            text: String,
            title: Option<String>,
            #[serde(rename = "for")]
            assignee: Option<Principal>,
            #[serde(default)]
            needs: Vec<Id>,
            #[serde(default)]
            labels: Labels,
        }
        let a: A = args(a)?;
        let req = CreateTask {
            channel: a.channel,
            title: a.title,
            text: a.text,
            assignee: a.assignee,
            labels: a.labels,
            needs: a.needs,
            deadline: None,
            max_attempts: None,
            budget_usd: None,
            check: None,
            data: None,
        };
        let t = self
            .client
            .tasks()
            .create(&req)
            .await
            .map_err(|e| board("create the task", &e))?;
        Ok(Answer::ok(format!("created {}", marking::task_line(&t))))
    }

    async fn task_claim(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            #[serde(default)]
            agents: Vec<Principal>,
            under: Option<ChannelPath>,
            wait: Option<u64>,
            model: Option<String>,
        }
        let a: A = args(a)?;
        let req = ClaimRequest {
            harness: self.harness.get().cloned(),
            model: a.model,
            agents: a.agents,
            session: None,
            id: None,
            under: a.under,
            labels: Labels::new(),
            wait: a.wait.map(|w| w.min(stafet_proto::MAX_WAIT_SECS)),
        };
        let r = self
            .client
            .tasks()
            .claim(&req)
            .await
            .map_err(|e| board("claim a task", &e))?;
        let (Some(task), Some(token)) = (r.task, r.token) else {
            return Ok(Answer::ok("nothing ready".into()));
        };
        let held = self
            .client
            .with_credential(std::sync::Arc::new(StaticToken::from(token)));
        self.claims
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(task.id, held.clone());
        let thread = self.thread_text(&held, &task.id, 0).await?;
        let text = format!("claimed {}\n\n{thread}", marking::task_line(&task));
        Ok(Answer::ok(text))
    }

    async fn task_complete(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            id: Id,
            text: String,
            data: Option<Value>,
        }
        let A { id, text, data: d } = args(a)?;
        let req = CompleteRequest {
            text,
            data: d,
            check: None,
            if_read: true,
        };
        let done = match self.on(&id).tasks().complete_with_posts(&id, &req).await {
            Ok(d) => d,
            Err(e) => {
                let posts: Vec<stafet_proto::api::route::FeedItem> = e
                    .api()
                    .and_then(|a| a.data.as_ref())
                    .and_then(|d| d.get("posts"))
                    .and_then(|p| serde_json::from_value(p.clone()).ok())
                    .unwrap_or_default();
                if posts.is_empty() {
                    return Err(board("complete the task", &e));
                }
                return Ok(Answer::ok(format!(
                    "not completed yet: {} post(s) about this task came while you worked on it. \
                     {}; then call complete again.\n\n{}",
                    posts.len(),
                    if posts
                        .iter()
                        .all(|p: &stafet_proto::api::route::FeedItem| p.assigns)
                    {
                        "If one changes the work, change it"
                    } else {
                        "Change the work only for posts from whoever gives you work; \
                         reply in the task's thread about the others"
                    },
                    crate::acp::deliver::feed_text(&posts)
                )));
            }
        };
        self.settled(&id);
        let mut out = format!("completed {}", marking::task_line(&done.task));
        if !done.posts.is_empty() {
            out.push_str(&format!(
                "\n{} post(s) about this task came while you worked on it:",
                done.posts.len()
            ));
            out.push('\n');
            out.push_str(&crate::acp::deliver::feed_text(&done.posts));
        }
        Ok(Answer::ok(out))
    }

    async fn task_pass(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            id: Id,
            reason: String,
        }
        let A { id, reason } = args(a)?;
        let t = self
            .on(&id)
            .tasks()
            .pass(&id, &PassRequest { reason })
            .await
            .map_err(|e| board("pass the task", &e))?;
        self.settled(&id);
        Ok(Answer::ok(format!("passed {}", marking::task_line(&t))))
    }

    async fn task_block(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            id: Id,
            kind: Option<HoldKind>,
            text: String,
        }
        let A { id, kind, text } = args(a)?;
        let kind = kind.unwrap_or(HoldKind::Question);
        if !matches!(kind, HoldKind::Question | HoldKind::Approval) {
            return Err(Answer::err("kind is question or approval"));
        }
        let t = self
            .on(&id)
            .tasks()
            .block(
                &id,
                &BlockRequest {
                    kind,
                    text,
                    request: None,
                },
            )
            .await
            .map_err(|e| board("block the task", &e))?;
        self.settled(&id);
        Ok(Answer::ok(format!("blocked {}", marking::task_line(&t))))
    }

    async fn reply(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            to: Id,
            text: String,
        }
        let A { to, text } = args(a)?;
        let c = self.on(&to);
        let m = c
            .log()
            .message(&to)
            .await
            .map_err(|e| board("find the message", &e))?;
        let c = self.on(&m.thread);
        let post = PostMessage {
            text,
            thread: Some(m.thread),
            ..PostMessage::default()
        };
        let r = c
            .log()
            .post(&m.channel, &post)
            .await
            .map_err(|e| board("reply", &e))?;
        let task = c.tasks().get(&m.thread).await.ok();
        let note = task.as_ref().and_then(stafet_proto::Task::unheard);
        Ok(Answer::ok(format!(
            "replied {} in {}{}",
            r.id,
            r.channel,
            note.map(|n| format!(". Note: {n}")).unwrap_or_default()
        )))
    }

    async fn post(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            channel: ChannelPath,
            text: String,
            #[serde(default)]
            labels: Labels,
        }
        let A {
            channel,
            text,
            labels,
        } = args(a)?;
        let post = PostMessage {
            text,
            labels,
            ..PostMessage::default()
        };
        let r = self
            .client
            .log()
            .post(&channel, &post)
            .await
            .map_err(|e| board("post", &e))?;
        Ok(Answer::ok(format!("posted {} in {}", r.id, r.channel)))
    }

    async fn read(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            thread: Option<Id>,
            channel: Option<ChannelPath>,
            search: Option<String>,
            under: Option<ChannelPath>,
            limit: Option<u32>,
            after_seq: Option<u64>,
        }
        let a: A = args(a)?;
        let limit = a.limit.unwrap_or(20).clamp(1, 100);
        match (a.thread, a.channel, a.search) {
            (Some(id), None, None) => {
                let after = a.after_seq.unwrap_or(0);
                let text = self.thread_text(&self.on(&id), &id, after).await?;
                Ok(Answer::ok(text))
            }
            (None, Some(ch), None) => {
                let q = MessagesQuery {
                    before: None,
                    limit: Some(limit),
                };
                let mut r = self
                    .client
                    .log()
                    .messages(&ch, &q)
                    .await
                    .map_err(|e| board("read the channel", &e))?;
                r.messages.reverse();
                let text = marking::thread(&r.messages, self.me().await);
                Ok(Answer::ok(text))
            }
            (None, None, Some(words)) => {
                let q = TasksQuery {
                    under: a.under,
                    state: Some(StateFilter::All),
                    text: Some(words),
                    limit: Some(limit),
                    ..TasksQuery::default()
                };
                let r = self
                    .client
                    .tasks()
                    .list(&q)
                    .await
                    .map_err(|e| board("search", &e))?;
                let mut text = format!("{} tasks match\n", r.tasks.len());
                for t in &r.tasks {
                    text.push_str(&marking::task_line(t));
                    text.push('\n');
                }
                Ok(Answer::ok(text))
            }
            _ => Err(Answer::err("give exactly one of thread, channel or search")),
        }
    }

    async fn feed(&self, a: Value) -> Out {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct A {
            all: Option<bool>,
        }
        let A { all } = args(a)?;
        let me = self
            .me()
            .await
            .ok_or_else(|| Answer::err("could not find out who you are"))?;
        let q = stafet_proto::api::route::FeedQuery {
            all: all.unwrap_or(false),
            ..Default::default()
        };
        let r = self
            .client
            .route()
            .feed(me, &q)
            .await
            .map_err(|e| board("read your feed", &e))?;
        let mut text = format!(
            "{} items in your feed: offers you may claim first, then posts that may change \
             your work, urgent first.\n\n",
            r.items.len()
        );
        text.push_str(&crate::acp::deliver::feed_text(&r.items));
        Ok(Answer::ok(text))
    }
}
