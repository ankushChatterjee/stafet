//! `stafet acp` as the runner starts it: everything from the run
//! contract's environment, and the exit code and output it expects.

use std::collections::BTreeMap;

use stafet_client::{Client, env as vars};
use tokio_util::sync::CancellationToken;

use super::{AcpConfig, BoardSide, McpCommand, Outcome, Policy, Timing, harnesses};

/// Variables passed on to `stafet mcp`, so its tools act as this attempt.
const PASSED: [&str; 4] = [vars::URL, vars::TOKEN, "STAFET_TASK", "STAFET_AGENT"];

/// The agent's permissions, as the runner passes them in
/// `STAFET_ACP_POLICY`; the default policy without it.
pub fn policy_from_env() -> Result<Policy, String> {
    match std::env::var("STAFET_ACP_POLICY")
        .ok()
        .filter(|v| !v.is_empty())
    {
        None => Ok(Policy::default()),
        Some(v) => serde_json::from_str::<BTreeMap<String, super::policy::Rule>>(&v)
            .map(|r| Policy::with_rules(&r))
            .map_err(|e| format!("STAFET_ACP_POLICY: {e}")),
    }
}

/// The runner's extra harnesses, from `STAFET_ACP_HARNESSES`.
pub fn harnesses_from_env() -> Result<BTreeMap<String, Vec<String>>, String> {
    match std::env::var("STAFET_ACP_HARNESSES")
        .ok()
        .filter(|v| !v.is_empty())
    {
        None => Ok(BTreeMap::new()),
        Some(v) => serde_json::from_str::<BTreeMap<String, Vec<String>>>(&v)
            .map_err(|e| format!("STAFET_ACP_HARNESSES: {e}"))
            .and_then(|t| match t.iter().find(|(_, c)| c.is_empty()) {
                Some((k, _)) => Err(format!("STAFET_ACP_HARNESSES: {k} has no command")),
                None => Ok(t),
            }),
    }
}

/// The config for `harness` from the run contract's variables. `extra`
/// adds to or replaces the built-in harness table.
pub fn from_env(
    harness: &str,
    extra: &BTreeMap<String, Vec<String>>,
    policy: Policy,
) -> Result<AcpConfig, String> {
    let command = extra
        .get(harness)
        .cloned()
        .or_else(|| harnesses().remove(harness))
        .ok_or_else(|| {
            let mut known: Vec<_> = harnesses()
                .into_keys()
                .chain(extra.keys().cloned())
                .collect();
            known.sort();
            known.dedup();
            format!("no harness {harness:?}; known: {}", known.join(", "))
        })?;
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let board = match (var("STAFET_TASK"), var("STAFET_AGENT")) {
        (Some(task), Some(agent)) => Some(BoardSide {
            client: Client::from_env().map_err(|e| e.to_string())?,
            task: task.parse().map_err(|e| format!("STAFET_TASK: {e}"))?,
            agent: agent.parse().map_err(|e| format!("STAFET_AGENT: {e}"))?,
        }),
        _ => None,
    };
    let brief = match var("STAFET_BRIEF") {
        Some(p) => std::fs::read_to_string(&p).map_err(|e| format!("STAFET_BRIEF {p}: {e}"))?,
        None => String::new(),
    };
    let mcp = std::env::current_exe().ok().map(|exe| McpCommand {
        command: exe,
        args: vec!["mcp".into()],
        env: PASSED
            .iter()
            .filter_map(|k| var(k).map(|v| ((*k).to_owned(), v)))
            .collect(),
    });
    Ok(AcpConfig {
        harness: harness.to_owned(),
        model: var("STAFET_MODEL"),
        command,
        workspace: std::env::current_dir().map_err(|e| e.to_string())?,
        policy,
        board,
        brief,
        mcp,
        timing: Timing::default(),
        max_turns: 20,
    })
}

/// Runs to the end, with Ctrl-C and TERM as a stop, prints the result on
/// standard output and why on standard error, and answers the exit code.
pub async fn main(cfg: AcpConfig) -> i32 {
    let stop = CancellationToken::new();
    let s = stop.clone();
    tokio::spawn(async move {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            return;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        s.cancel();
    });
    let Outcome {
        code,
        output,
        reason,
    } = super::run(cfg, stop).await;
    if !output.is_empty() {
        println!("{output}");
    }
    if !reason.is_empty() {
        eprintln!("stafet acp: {reason}");
    }
    code
}
