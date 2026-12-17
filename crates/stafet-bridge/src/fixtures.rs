//! Wire objects for tests, as a server would send them.

use serde_json::{Value, json};

pub const TASK: &str = "msg_0193b2c0f0a07000800000000000000a";
pub const REPLY: &str = "msg_0193b2c0f0a07000800000000000000b";

pub fn task(state: &str) -> Value {
    json!({
        "id": TASK, "channel": "web", "title": "fix the login", "state": state,
        "owner": "user:ada", "assignee": "agent:web/fixer", "assigned_by": "user:ada",
        "holder": null, "epoch": 2, "attempts": 1, "max_attempts": 3, "tried": [], "needs": [],
        "deadline": null, "due": null, "check": null, "budget_usd": null, "spent_usd": 0.0,
        "hold": null, "outcome": null,
        "created_at": "2026-12-17T08:00:00Z", "updated_at": "2026-12-17T08:00:00Z"
    })
}

pub fn message(id: &str, seq: u64, author: &str, trusted: Option<bool>, text: &str) -> Value {
    json!({
        "id": id, "channel": "web", "seq": seq, "thread": TASK, "author": author, "via": null,
        "text": text, "data": null, "files": [], "labels": {}, "at": "2026-12-17T08:00:00Z",
        "trusted": trusted, "task": null
    })
}
