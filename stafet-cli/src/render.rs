//! How the board's objects read in plain text.

use stafet_proto::{Event, Message, Ran, Task, TaskState};

use crate::out::{ago, first_line, pairs, rel, span};

/// One row of a task list: id, state, who has it, age, title. Who has it
/// is the holder while one holds it, else who it is for.
pub fn task_row(t: &Task) -> Vec<String> {
    let who = match &t.holder {
        Some(h) => format!("held by {}", h.agent),
        None => format!("for {}", t.assignee),
    };
    vec![
        t.id.to_string(),
        t.state.as_str().to_owned(),
        who,
        ago(t.updated_at),
        first_line(&t.title, 40),
    ]
}

/// A task, field by field; empty fields are left out.
/// `claude-code, sonnet`, with a note when the model is only declared.
fn ran(r: &Ran) -> String {
    let model = match &r.model {
        Some(m) if r.reported => m.clone(),
        Some(m) => format!("{m} (declared)"),
        None => "model not said".into(),
    };
    match &r.harness {
        Some(h) => format!("{h}, {model}"),
        None => model,
    }
}

pub fn task(t: &Task) {
    let mut rows: Vec<(&str, String)> = vec![
        ("task", t.id.to_string()),
        ("title", t.title.clone()),
        ("channel", t.channel.to_string()),
        ("state", state(t)),
        ("assignee", t.assignee.to_string()),
        ("owner", t.owner.to_string()),
        ("attempts", format!("{} of {}", t.attempts, t.max_attempts)),
    ];
    if let Some(h) = &t.holder {
        let lease = h
            .lease_until
            .map(|l| format!(", lease ends {}", ago(l)))
            .unwrap_or_default();
        let via = h
            .via
            .as_ref()
            .map(|v| format!(" via {v}"))
            .unwrap_or_default();
        rows.push(("holder", format!("{}{via}{lease}", h.agent)));
    }
    let outcome = t.outcome.as_ref().and_then(|o| o.ran.as_ref());
    if let Some(r) = t.holder.as_ref().map_or(outcome, |h| h.ran.as_ref()) {
        rows.push(("ran by", ran(r)));
    }
    if !t.tried.is_empty() {
        rows.push(("tried", join(&t.tried)));
    }
    if !t.needs.is_empty() {
        rows.push(("needs", join(&t.needs)));
    }
    if let Some(d) = t.deadline {
        rows.push(("deadline", ago(d)));
    }
    if let Some(due) = &t.due {
        rows.push(("due", format!("{} {}", due.kind.as_str(), ago(due.at))));
    }
    if let Some(b) = t.budget_usd {
        rows.push(("budget", format!("${:.2} of ${b:.2} spent", t.spent_usd)));
    }
    for a in &t.approvals {
        let asked = a.asked.lines().next().unwrap_or_default();
        rows.push(("approved", format!("by {}: {asked}", a.by)));
    }
    if let Some(h) = &t.hold {
        rows.push(("hold", format!("{}: {}", kind_word(h.kind), h.text)));
    }
    if let Some(o) = &t.outcome {
        rows.push(("outcome", first_line(&o.text, 60)));
        rows.push(("by", format!("{}, {}", o.by, ago(o.at))));
    }
    rows.push(("created", ago(t.created_at)));
    rows.push(("updated", ago(t.updated_at)));
    pairs(&rows);
}

fn kind_word(k: stafet_proto::HoldKind) -> String {
    serde_json::to_value(k)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn state(t: &Task) -> String {
    match (t.state, &t.holder) {
        (TaskState::Claimed, Some(h)) => format!("claimed by {}", h.agent),
        (s, _) => s.as_str().to_owned(),
    }
}

fn join(v: &[impl ToString]) -> String {
    v.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// One row of a channel's roots: id, author, age, text, and the task's
/// state when it is one.
pub fn message_row(m: &Message) -> Vec<String> {
    let task = m
        .task
        .as_ref()
        .map(|t| format!("task {}", t.state.as_str()))
        .unwrap_or_default();
    vec![
        m.id.to_string(),
        m.author.to_string(),
        ago(m.at),
        first_line(&m.text, 40),
        task,
    ]
}

/// A message in a thread: who, when, and its text indented under it.
pub fn message(m: &Message) {
    let via = m
        .via
        .as_ref()
        .map(|v| format!(" via {v}"))
        .unwrap_or_default();
    let mark = match m.trusted {
        Some(false) => "  (data)",
        _ => "",
    };
    println!("{}{via}  {}  {}{mark}", m.author, ago(m.at), m.id);
    for line in m.text.lines() {
        println!("  {line}");
    }
}

/// One line of `tail`: kind, channel, subject, actor, and a short note.
pub fn event_row(e: &Event) -> Vec<String> {
    let d = &e.data;
    let note = match e.kind.as_str() {
        k if k.starts_with("task.") => {
            let mut n = d["state"].as_str().unwrap_or("").to_owned();
            if let Some(r) = d["reason"].as_str().or(d["outcome"]["text"].as_str()) {
                n = format!("{n}: {}", first_line(r, 40));
            }
            n
        }
        _ => String::new(),
    };
    vec![
        e.kind.as_str().to_owned(),
        e.channel.to_string(),
        e.subject.clone(),
        e.actor.to_string(),
        note,
    ]
}

/// Seconds from now until `t`, in words, for leases.
pub fn until(t: stafet_proto::Timestamp) -> String {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let s = t.unix_seconds() - now;
    if s > 0 { span(s as u64) } else { rel(s) }
}
