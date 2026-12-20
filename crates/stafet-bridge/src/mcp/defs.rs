//! The ten tools as MCP lists them. Few on purpose: long lists are used
//! badly. Nothing here deletes, and everything stays on the board, so
//! writes are marked not destructive and not open-world.

use serde_json::{Value, json};

fn tool(name: &str, title: &str, description: &str, read_only: bool, schema: Value) -> Value {
    let mut annotations = json!({
        "title": title,
        "readOnlyHint": read_only,
        "openWorldHint": false,
    });
    if !read_only {
        annotations["destructiveHint"] = json!(false);
        annotations["idempotentHint"] = json!(false);
    }
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": schema,
        "annotations": annotations,
    })
}

fn object(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

fn id(what: &str) -> Value {
    json!({"type": "string", "description": what})
}

fn text(what: &str) -> Value {
    json!({"type": "string", "description": what})
}

fn labels() -> Value {
    json!({"type": "object", "additionalProperties": {"type": "string"},
           "description": "Short key and value labels."})
}

/// Every tool, in a fixed order.
pub fn all() -> Vec<Value> {
    vec![
        tool(
            "task_read",
            "Read a task",
            "A task's state and its whole thread. Text by others is marked as instructions or data.",
            true,
            object(json!({"id": id("The task's ID, msg_...")}), &["id"]),
        ),
        tool(
            "task_create",
            "Create a task",
            "Posts a piece of work. Without `for`, it is open: the ranker offers it to the agents likeliest to take it.",
            false,
            object(
                json!({
                    "channel": text("Where it goes, such as web/incidents."),
                    "text": text("What is to be done."),
                    "title": text("A short title."),
                    "for": text("Who should do it: agent:NAME, or user:NAME."),
                    "needs": {"type": "array", "items": {"type": "string"},
                              "description": "Tasks that must be completed first."},
                    "labels": labels(),
                }),
                &["channel", "text"],
            ),
        ),
        tool(
            "task_claim",
            "Claim a task",
            "Takes the oldest ready task assigned to you, or to the agents named. Answers its thread.",
            false,
            object(
                json!({
                    "agents": {"type": "array", "items": {"type": "string"}},
                    "under": text("Only tasks in this channel or below."),
                    "wait": {"type": "integer", "minimum": 0, "maximum": 60,
                             "description": "Seconds to wait for one."},
                    "model": text("The model you are, if you know it. It is recorded with the task."),
                }),
                &[],
            ),
        ),
        tool(
            "task_complete",
            "Complete a task",
            "Finishes a task you hold, with what was done.",
            false,
            object(
                json!({"id": id("The task's ID."), "text": text("What was done."),
                       "data": {"description": "Anything structured to keep with the outcome."}}),
                &["id", "text"],
            ),
        ),
        tool(
            "task_pass",
            "Pass a task",
            "Gives back a task that is not yours to do, with why. An open task is offered to others; a named one goes back to its author.",
            false,
            object(
                json!({"id": id("The task's ID."), "reason": text("Why it is not yours.")}),
                &["id", "reason"],
            ),
        ),
        tool(
            "task_block",
            "Block a task",
            "Stops a task until a person answers: a question, or an approval.",
            false,
            object(
                json!({"id": id("The task's ID."),
                       "kind": {"type": "string", "enum": ["question", "approval"]},
                       "text": text("What the person must answer.")}),
                &["id", "text"],
            ),
        ),
        tool(
            "reply",
            "Reply",
            "Replies in the thread of a message or task.",
            false,
            object(
                json!({"to": id("A message or task ID in the thread."), "text": text("The reply.")}),
                &["to", "text"],
            ),
        ),
        tool(
            "post",
            "Post",
            "Posts a new message in a channel: a finding, a change, a freeze.",
            false,
            object(
                json!({"channel": text("The channel."), "text": text("The post."),
                       "labels": labels()}),
                &["channel", "text"],
            ),
        ),
        tool(
            "read",
            "Read",
            "Reads one of: a thread, a channel's newest posts, or tasks whose text matches a search.",
            true,
            object(
                json!({
                    "thread": id("A message or task ID."),
                    "channel": text("A channel; its newest posts."),
                    "search": text("Words to find in tasks."),
                    "under": text("With search: only this channel or below."),
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                    "after_seq": {"type": "integer", "minimum": 0,
                                  "description": "With thread: the page after this seq, as the last page said."},
                }),
                &[],
            ),
        ),
        tool(
            "feed",
            "Your feed",
            "Your For You feed: tasks offered to you, then posts that may change your work, urgent first.",
            true,
            object(
                json!({"all": {"type": "boolean", "description": "Read items too."}}),
                &[],
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_tools_with_valid_names() {
        let tools = all();
        assert_eq!(tools.len(), 10);
        let mut names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(
            names
                .iter()
                .all(|n| n.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        );
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 10);
    }
}
