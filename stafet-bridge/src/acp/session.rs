//! Our side of a session, as the harness calls it: its updates, its
//! permission requests, and its file and terminal methods.

use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use futures::future::BoxFuture;
use serde_json::Value;
use stafet_proto::ApprovalRequest;
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use super::{
    fs::Workspace,
    model::current,
    policy::{Decision, Policy, cancelled, select},
    terminal::Terminals,
};
use crate::rpc::{Handler, Peer, RpcError};

/// The most of the agent's last message kept.
const MAX_MESSAGE: usize = 64 << 10;

/// What the session has seen, read by the driver between turns.
#[derive(Debug, Default)]
pub struct Seen {
    /// The agent's last message, so far.
    pub message: String,
    message_id: Option<String>,
    /// A tool call came after the text, so the next text starts a message.
    fresh: bool,
    /// What a person has to approve, once the policy said `ask`.
    pub asked: Option<ApprovalRequest>,
    /// Tool calls that have begun and not ended.
    tools: std::collections::HashSet<String>,
}

impl Seen {
    fn chunk(&mut self, id: Option<&str>, text: &str) {
        if self.fresh || id.is_some_and(|i| self.message_id.as_deref() != Some(i)) {
            self.message.clear();
            self.fresh = false;
        }
        self.message_id = id.map(str::to_owned);
        self.message.push_str(text);
        if self.message.len() > MAX_MESSAGE {
            let mut cut = self.message.len() - MAX_MESSAGE;
            while !self.message.is_char_boundary(cut) {
                cut += 1;
            }
            self.message.drain(..cut);
        }
    }

    /// A new turn begins: what the last one said was taken with [`Seen::said`].
    pub fn new_turn(&mut self) {
        self.message.clear();
        self.fresh = true;
        self.tools.clear();
    }

    /// The turn's last message, if it said anything.
    pub fn said(&self) -> Option<String> {
        let t = self.message.trim();
        (!t.is_empty()).then(|| t.to_owned())
    }

    fn tool(&mut self, u: &Value) {
        self.fresh = true;
        let Some(id) = u["toolCallId"].as_str() else {
            return;
        };
        match u["status"].as_str() {
            Some("completed" | "failed") => {
                self.tools.remove(id);
            }
            Some("pending" | "in_progress") => {
                self.tools.insert(id.to_owned());
            }
            _ => {}
        }
    }

    pub fn in_a_tool(&self) -> bool {
        !self.tools.is_empty()
    }
}

pub struct Session {
    pub ws: Workspace,
    pub policy: Policy,
    pub terminals: Terminals,
    pub seen: Mutex<Seen>,
    /// When the harness last said anything.
    pub active: Mutex<Instant>,
    /// Woken when the policy says `ask`.
    pub asked: Notify,
    /// The model the harness last said it runs.
    pub model: watch::Sender<Option<String>>,
    /// What people approved on the task, each good once in this run.
    approved: Mutex<Vec<ApprovalRequest>>,
}

impl Session {
    pub fn new(ws: Workspace, policy: Policy, approved: Vec<ApprovalRequest>) -> Arc<Self> {
        Arc::new(Self {
            ws,
            policy,
            terminals: Terminals::default(),
            seen: Mutex::default(),
            active: Mutex::new(Instant::now()),
            asked: Notify::new(),
            model: watch::Sender::new(None),
            approved: Mutex::new(approved),
        })
    }

    fn touch(&self) {
        *lock(&self.active) = Instant::now();
    }

    pub fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        lock(&self.seen)
    }

    /// Notes the model that runs now.
    pub fn runs(&self, model: Option<String>) {
        self.model.send_if_modified(|m| {
            let new = model.is_some() && *m != model;
            if new {
                *m = model;
            }
            new
        });
    }

    fn permission(&self, params: &Value) -> Value {
        match self.policy.decide(params) {
            Decision::Answer(v) => v,
            Decision::Ask(request) => {
                let mut approved = lock(&self.approved);
                if let Some(i) = approved.iter().position(|a| *a == request) {
                    approved.remove(i);
                    // Never `allow_always`: the approval was for this once.
                    return select(params, &["allow_once"]);
                }
                drop(approved);
                self.seen().asked.get_or_insert(request);
                self.asked.notify_one();
                cancelled()
            }
        }
    }
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The handler is the session, shared with the driver.
pub struct Calls(pub Arc<Session>);

impl Handler for Calls {
    fn request(
        &self,
        _peer: &Peer,
        method: &str,
        params: Value,
        _cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let s = self.0.clone();
        s.touch();
        let ready = match method {
            "session/request_permission" => Ok(s.permission(&params)),
            "fs/read_text_file" => s.ws.read(params),
            "fs/write_text_file" => s.ws.write(params),
            "terminal/create" => s.terminals.create(&s.ws, params),
            "terminal/output" => s.terminals.output(params),
            "terminal/kill" => s.terminals.kill(params),
            "terminal/release" => s.terminals.release(params),
            "terminal/wait_for_exit" => {
                return Box::pin(async move { s.terminals.wait_for_exit(params).await });
            }
            m => Err(RpcError::method_not_found(m)),
        };
        Box::pin(async move { ready })
    }

    fn notification(&self, _peer: &Peer, method: &str, params: Value) {
        self.0.touch();
        if method != "session/update" {
            return;
        }
        let u = &params["update"];
        let mut seen = self.0.seen();
        match u["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                if let Some(t) = u["content"]["text"].as_str() {
                    seen.chunk(u["messageId"].as_str(), t);
                }
            }
            Some("tool_call" | "tool_call_update") => seen.tool(u),
            Some("config_option_update") => self.0.runs(current(&u["configOptions"])),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_message_is_the_text_after_the_last_tool_call() {
        let mut s = Seen::default();
        s.chunk(None, "Looking");
        s.chunk(None, " around.");
        assert_eq!(s.message, "Looking around.");
        s.fresh = true;
        s.chunk(None, "Fixed it.");
        assert_eq!(s.message, "Fixed it.");
        s.chunk(Some("m2"), "New message");
        assert_eq!(s.message, "New message");
        s.chunk(Some("m2"), "!");
        assert_eq!(s.message, "New message!");
        s.chunk(None, &"é".repeat(MAX_MESSAGE));
        assert!(s.message.len() <= MAX_MESSAGE);
    }
}
