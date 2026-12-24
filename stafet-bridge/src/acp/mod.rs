//! `stafet acp <harness>`: the client side of the Agent Client Protocol
//! (protocol version 1). It starts the harness as an ACP agent, gives it the
//! task, and maps how the turn ends onto the runner's run contract, so the
//! runner knows nothing of ACP.

pub(crate) mod deliver;
mod env;
mod fs;
mod model;
mod policy;
mod session;
mod terminal;

use std::{collections::BTreeMap, path::PathBuf, process::Stdio, sync::Arc, time::Duration};

use serde_json::{Value, json};
use stafet_client::Client;
use stafet_proto::{ApprovalRequest, HoldKind, Id, Message, Principal, api::tasks::BlockRequest};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub use env::{from_env, harnesses_from_env, main, policy_from_env};
pub use fs::Workspace;
pub use policy::{Policy, Rule};
use session::{Calls, Session, lock};

use crate::{
    marking,
    rpc::{self, CallError, Peer},
};

/// The ACP major version spoken.
pub const PROTOCOL_VERSION: u64 = 1;

/// Exit codes of the run contract (`docs/02_protocol.md`).
pub const EXIT_COMPLETE: i32 = 0;
pub const EXIT_FAIL: i32 = 1;
pub const EXIT_RELEASE: i32 = 75;

/// Harness name to the command that speaks ACP. The runner's configuration
/// may add to it. None of these is run by Stafet's tests.
pub fn harnesses() -> BTreeMap<String, Vec<String>> {
    let t: [(&str, &[&str]); 4] = [
        ("opencode", &["opencode", "acp"]),
        ("gemini", &["gemini", "--experimental-acp"]),
        ("claude-code", &["claude-agent-acp"]),
        ("codex", &["codex-acp"]),
    ];
    t.into_iter()
        .map(|(k, v)| (k.to_owned(), v.iter().map(|s| (*s).to_owned()).collect()))
        .collect()
}

/// The board side of a run: who, which task, and a client with the
/// attempt token.
#[derive(Clone)]
pub struct BoardSide {
    pub client: Client,
    pub task: Id,
    pub agent: Principal,
}

/// The MCP server the harness is given: normally `stafet mcp`.
#[derive(Debug, Clone)]
pub struct McpCommand {
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// For `initialize` and `session/new`.
    pub start: Duration,
    /// Silence from the harness during a turn before it is stopped.
    pub idle: Duration,
    /// After `session/cancel`, how long the turn may take to end.
    pub grace: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(60),
            idle: Duration::from_secs(600),
            grace: Duration::from_secs(10),
        }
    }
}

pub struct AcpConfig {
    /// The harness's name, as the board is told it.
    pub harness: String,
    /// The model the agent declares, set when the harness lets it be.
    pub model: Option<String>,
    /// The harness's command line.
    pub command: Vec<String>,
    pub workspace: PathBuf,
    pub policy: Policy,
    /// Absent outside a run: then nothing is delivered or blocked.
    pub board: Option<BoardSide>,
    /// The first prompt when there is no board to read the thread from.
    pub brief: String,
    pub mcp: Option<McpCommand>,
    pub timing: Timing,
    /// Turns after the first, for deliveries, before it settles anyway.
    pub max_turns: u32,
}

/// How the run ends, by the run contract: an exit code, standard output
/// (the result on completion) and, for anything else, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub code: i32,
    pub output: String,
    pub reason: String,
}

impl Outcome {
    fn fail(reason: impl Into<String>) -> Self {
        Self {
            code: EXIT_FAIL,
            output: String::new(),
            reason: reason.into(),
        }
    }

    fn released(reason: &str) -> Self {
        Self {
            code: EXIT_RELEASE,
            output: String::new(),
            reason: reason.into(),
        }
    }
}

/// How one prompt turn ended.
enum Turn {
    Stop(String),
    Asked(ApprovalRequest),
    Stopped,
    Hung,
    Broken(String),
}

/// Runs the harness until the task is settled or `stop` fires.
pub async fn run(cfg: AcpConfig, stop: CancellationToken) -> Outcome {
    let Some((program, args)) = cfg.command.split_first() else {
        return Outcome::fail("no harness command");
    };
    let ws = match Workspace::new(&cfg.workspace) {
        Ok(w) => w,
        Err(e) => return Outcome::fail(format!("the workspace: {e}")),
    };
    let mut child = match Command::new(program)
        .args(args)
        .current_dir(ws.root())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return Outcome::fail(format!("cannot start {program}: {e}")),
    };
    let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
        return Outcome::fail("the harness has no pipes");
    };
    let session = Session::new(ws, cfg.policy.clone(), approvals(cfg.board.as_ref()).await);
    let conn = rpc::connect(
        output,
        input,
        Arc::new(Calls(session.clone())),
        rpc::Limits::default(),
    );
    let out = drive(&cfg, &conn.peer, &session, &stop).await;
    session.terminals.stop_all();
    // Its own process group, so whatever it started goes with it.
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        let pg = nix::unistd::Pid::from_raw(pid);
        let _ = nix::sys::signal::killpg(pg, nix::sys::signal::Signal::SIGTERM);
        if tokio::time::timeout(cfg.timing.grace, child.wait())
            .await
            .is_err()
        {
            let _ = nix::sys::signal::killpg(pg, nix::sys::signal::Signal::SIGKILL);
        }
    }
    let _ = child.wait().await;
    out
}

async fn drive(
    cfg: &AcpConfig,
    peer: &Peer,
    s: &Arc<Session>,
    stop: &CancellationToken,
) -> Outcome {
    let init = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": {"fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true},
        "clientInfo": {"name": "stafet", "title": "Stafet", "version": env!("CARGO_PKG_VERSION")},
    });
    let r = match peer
        .request_timeout("initialize", init, cfg.timing.start)
        .await
    {
        Ok(r) => r,
        Err(e) => return Outcome::fail(format!("initialize: {e}")),
    };
    if r["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
        return Outcome::fail(format!(
            "the harness speaks ACP {}, not {PROTOCOL_VERSION}",
            r["protocolVersion"]
        ));
    }
    let new = json!({"cwd": s.ws.root(), "mcpServers": mcp_servers(cfg.mcp.as_ref())});
    let (sid, options) = match peer
        .request_timeout("session/new", new, cfg.timing.start)
        .await
    {
        Ok(r) => match r["sessionId"].as_str() {
            Some(id) => (id.to_owned(), r["configOptions"].clone()),
            None => return Outcome::fail("session/new answered no sessionId"),
        },
        Err(e) => return Outcome::fail(format!("session/new: {e}")),
    };
    match model::choose(peer, &sid, &options, cfg.model.as_deref(), cfg.timing).await {
        Ok(m) => s.runs(m),
        Err(e) => return Outcome::fail(e),
    }
    let reporter = cfg
        .board
        .clone()
        .map(|b| model::Reporter::start(b, cfg.harness.clone(), s.model.subscribe()));
    let out = turns(cfg, peer, s, &sid, stop).await;
    if let Some(r) = reporter {
        r.finish().await;
    }
    out
}

/// The first prompt and those after it, until the task is settled.
async fn turns(
    cfg: &AcpConfig,
    peer: &Peer,
    s: &Arc<Session>,
    sid: &str,
    stop: &CancellationToken,
) -> Outcome {
    let (mut deliveries, mut text) = match &cfg.board {
        Some(b) => {
            match deliver::Deliveries::start(b.client.clone(), b.task, b.agent.clone()).await {
                Ok((d, thread)) => {
                    let text = first_prompt(b, &thread, d.omitted);
                    (Some(d), text)
                }
                Err(e) => return Outcome::fail(format!("reading the task's thread: {e}")),
            }
        }
        None => (None, cfg.brief.clone()),
    };
    for turn in 0..=cfg.max_turns {
        s.seen().new_turn();
        match prompt(peer, s, sid, &text, cfg.timing, stop).await {
            Turn::Stop(r) if r == "end_turn" => {}
            Turn::Stop(r) if r == "cancelled" => {
                return Outcome::released("the harness cancelled the turn");
            }
            Turn::Stop(r) => return Outcome::fail(format!("the harness stopped: {r}")),
            Turn::Asked(request) => return block(cfg.board.as_ref(), request).await,
            Turn::Stopped => return Outcome::released("stopped"),
            Turn::Hung => return Outcome::fail("the harness stopped answering"),
            Turn::Broken(why) => return Outcome::fail(why),
        }
        let new = match deliveries.as_mut() {
            Some(d) if turn < cfg.max_turns => d.next().await.unwrap_or_else(|e| {
                tracing::warn!(error = %e, "looking for new replies");
                deliver::New::default()
            }),
            _ => deliver::New::default(),
        };
        if new.is_empty() {
            break;
        }
        let me = cfg.board.as_ref().map(|b| &b.agent);
        let mut body = marking::thread(&new.replies, me);
        if !new.feed.is_empty() {
            body.push_str(
                "\nFrom your feed: posts that may change this task. Read one with the read \
                 tool if you may.\n",
            );
            body.push_str(&deliver::feed_text(&new.feed));
        }
        text = format!(
            "New on the board since your last turn. Take it into account, then end your turn \
             with the task's result as before.\n\n{body}"
        );
    }
    Outcome {
        code: EXIT_COMPLETE,
        output: s.seen().message.clone(),
        reason: String::new(),
    }
}

fn mcp_servers(m: Option<&McpCommand>) -> Value {
    match m {
        None => json!([]),
        Some(m) => {
            let env: Vec<_> = m
                .env
                .iter()
                .map(|(k, v)| json!({"name": k, "value": v}))
                .collect();
            json!([{"name": "stafet", "command": m.command, "args": m.args, "env": env}])
        }
    }
}

fn first_prompt(b: &BoardSide, thread: &[Message], omitted: (usize, u64)) -> String {
    let mut thread = marking::thread(thread, Some(&b.agent));
    if omitted.0 > 0 {
        thread.push_str(&format!(
            "({} earlier replies are left out, up to seq {}: read them with the read tool's after_seq.)\n",
            omitted.0, omitted.1
        ));
    }
    format!(
        "You are {agent}, working on task {task}. Its thread is below. Use the stafet tools to \
         reply with progress or to read more. If the task is not yours to do, pass it with \
         task_pass and say why. When you are done, end your turn with the result: your last \
         message becomes the task's outcome.\n\n{thread}",
        agent = b.agent,
        task = b.task,
    )
}

/// One `session/prompt`, watched: a stop, an `ask`, or silence past
/// `idle` cancels it, and a turn that does not end within `grace` of the
/// cancel is given up.
async fn prompt(
    peer: &Peer,
    s: &Arc<Session>,
    sid: &str,
    text: &str,
    t: Timing,
    stop: &CancellationToken,
) -> Turn {
    let params = json!({"sessionId": sid, "prompt": [{"type": "text", "text": text}]});
    let call = peer.request("session/prompt", params);
    tokio::pin!(call);
    *lock(&s.active) = std::time::Instant::now();
    let mut ending: Option<(Turn, tokio::time::Instant)> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        let why = tokio::select! {
            r = &mut call => {
                if let Some((end, _)) = ending {
                    return end;
                }
                return match r {
                    Ok(v) => match v["stopReason"].as_str() {
                        Some(r) => Turn::Stop(r.to_owned()),
                        None => Turn::Broken("session/prompt answered no stopReason".into()),
                    },
                    Err(CallError::Closed) => Turn::Broken("the harness exited".into()),
                    Err(e) => Turn::Broken(format!("session/prompt: {e}")),
                };
            }
            () = stop.cancelled(), if ending.is_none() => Turn::Stopped,
            () = s.asked.notified(), if ending.is_none() => {
                match s.seen().asked.clone() {
                    Some(r) => Turn::Asked(r),
                    None => Turn::Broken("asked for approval of nothing".into()),
                }
            }
            _ = tick.tick() => {
                if let Some((_, by)) = &ending {
                    if tokio::time::Instant::now() >= *by {
                        return ending.map_or(Turn::Hung, |(e, _)| e);
                    }
                    continue;
                }
                if lock(&s.active).elapsed() < t.idle {
                    continue;
                }
                Turn::Hung
            }
        };
        let _ = peer
            .notify("session/cancel", json!({"sessionId": sid}))
            .await;
        ending = Some((why, tokio::time::Instant::now() + t.grace));
    }
}

/// What people approved on the task. A board that does not answer grants
/// nothing: the harness then asks again.
async fn approvals(board: Option<&BoardSide>) -> Vec<ApprovalRequest> {
    let Some(b) = board else { return vec![] };
    match b.client.tasks().get(&b.task).await {
        Ok(t) => {
            // Approved twice is still good once a run.
            let mut approved: Vec<ApprovalRequest> = vec![];
            for r in t.approvals.into_iter().filter_map(|a| a.request) {
                if !approved.contains(&r) {
                    approved.push(r);
                }
            }
            approved
        }
        Err(e) => {
            tracing::warn!(error = %e, "reading the task's approvals");
            vec![]
        }
    }
}

async fn block(board: Option<&BoardSide>, request: ApprovalRequest) -> Outcome {
    let title = request.title.clone();
    let Some(b) = board else {
        return Outcome::fail(format!("needs approval, and there is no board: {title}"));
    };
    let req = BlockRequest {
        kind: HoldKind::Approval,
        text: format!("{} asks to: {title}", b.agent),
        request: Some(request),
    };
    match b.client.tasks().block(&b.task, &req).await {
        Ok(_) => Outcome {
            code: EXIT_COMPLETE,
            output: format!("blocked for approval: {title}"),
            reason: String::new(),
        },
        Err(e) => Outcome::fail(format!("blocking for approval: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The binary of the npm package `@agentclientprotocol/claude-agent-acp`,
    /// not the name agents write.
    #[test]
    fn claude_code_runs_the_command_its_adapter_installs() {
        assert_eq!(harnesses()["claude-code"], ["claude-agent-acp"]);
    }
}
