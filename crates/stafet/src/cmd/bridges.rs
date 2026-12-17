//! `helper start`, `mcp` and `acp`: thin doors into stafet-helper and
//! stafet-bridge, which own the work. `conformance` belongs to
//! stafet-conformance.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use tokio_util::sync::CancellationToken;

use crate::{
    ctx::Ctx,
    fail::{Exit, Fail, Result},
    state,
};

#[derive(Subcommand)]
pub enum HelperCmd {
    /// Run the inbox, the feed and the webhook sender until Ctrl-C.
    #[command(after_help = "example:\n  stafet helper start --config helper.yaml")]
    Start {
        /// The helper's settings; `helper.yaml` in the state folder if left out.
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

/// Serve the board as MCP tools on standard input and output.
#[derive(Args)]
#[command(
    after_help = "example (in a harness's MCP settings):\n  {\"command\": \"stafet\", \"args\": [\"mcp\"]}"
)]
pub struct Mcp {}

/// Drive a coding harness over ACP, under the runner's run contract.
#[derive(Args)]
#[command(
    after_help = "example (what `harness: opencode` in agent.yaml runs):\n  stafet acp opencode"
)]
pub struct Acp {
    /// opencode, gemini, claude-code, codex, or one the runner adds.
    pub harness: String,
}

/// Run the conformance suite against a server, as its admin.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet conformance --url http://127.0.0.1:7171\n  stafet conformance --only claim_race,lease_expiry --json"
)]
pub struct Conformance {
    /// Only these scenarios, by name; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', value_name = "NAME")]
    pub only: Vec<String>,
    /// Scenarios at once.
    #[arg(long, default_value_t = 8)]
    pub jobs: usize,
    /// Also act as agent:inbox. Only where no helper runs the inbox.
    #[arg(long)]
    pub inbox: bool,
    /// Seconds one scenario may take.
    #[arg(long, default_value_t = 90)]
    pub timeout: u64,
}

/// Runs until Ctrl-C, then lets each part finish what it is doing.
pub async fn helper(ctx: &Ctx, cmd: HelperCmd) -> Result<()> {
    let HelperCmd::Start { config } = cmd;
    let path = match config {
        Some(p) => p,
        None => state::home()?.join("helper.yaml"),
    };
    let cfg = stafet_helper::HelperConfig::load(&path).map_err(|e| {
        Fail::misuse(format!("cannot start the helper: {e}"))
            .way("helper.yaml names the board and, for each part, its credential")
    })?;
    super::serve::logs("stafet_helper=info,warn");
    let stop = CancellationToken::new();
    let run = stafet_helper::run(cfg, stop.clone());
    tokio::pin!(run);
    ctx.out.say("helper  running\n\nstop with Ctrl-C");
    let ended = tokio::select! {
        r = &mut run => r,
        _ = tokio::signal::ctrl_c() => {
            stop.cancel();
            tokio::select! {
                r = &mut run => r,
                _ = tokio::signal::ctrl_c() => return Err(Fail::interrupted()),
            }
        }
    };
    ended.map_err(|e| Fail::error("helper", format!("the helper stopped: {e}")))
}

/// Serves until standard input closes. Acts as `STAFET_TOKEN` when the
/// runner set one, else as the login.
pub async fn mcp(ctx: &Ctx, _a: Mcp) -> Result<()> {
    let client = ctx.client()?;
    stafet_bridge::mcp::serve_stdio(client)
        .await
        .map_err(|e| Fail::error("mcp", format!("the MCP server stopped: {e}")))
}

/// Everything comes from the run contract's variables. The exit code and
/// output are the bridge's, as the runner expects them.
pub async fn acp(_ctx: &Ctx, a: Acp) -> Result<()> {
    // The agent's permissions and the runner's extra harnesses, as the
    // runner passes them; without them looking is allowed and anything
    // that changes the world asks.
    let policy = stafet_bridge::acp::policy_from_env().map_err(Fail::misuse)?;
    let extra = stafet_bridge::acp::harnesses_from_env().map_err(Fail::misuse)?;
    let cfg = stafet_bridge::acp::from_env(&a.harness, &extra, policy).map_err(Fail::misuse)?;
    match stafet_bridge::acp::main(cfg).await {
        0 => Ok(()),
        // The bridge already said why on standard error.
        code => Err(Fail::new(Exit::Code(code.clamp(1, 255) as u8), "acp", "")),
    }
}

/// One line per scenario, then the count; with `--json`, the report.
/// Exits 1 when any scenario failed.
pub async fn conformance(ctx: &Ctx, a: Conformance) -> Result<()> {
    use stafet_conformance::Outcome;
    let opts = stafet_conformance::Options {
        only: a.only,
        jobs: a.jobs.max(1),
        inbox: a.inbox,
        timeout: std::time::Duration::from_secs(a.timeout),
    };
    let report = stafet_conformance::run(ctx.client()?, stafet_conformance::scenarios(), opts)
        .await
        .map_err(|e| Fail::error("conformance", format!("cannot run the suite: {e}")))?;
    if ctx.out.json {
        ctx.out.doc(&report);
    } else {
        let rows: Vec<[String; 3]> = report
            .scenarios
            .iter()
            .map(|s| match &s.outcome {
                Outcome::Pass => ["pass".into(), s.name.clone(), String::new()],
                Outcome::Fail(f) => [
                    "fail".into(),
                    s.name.clone(),
                    format!("expected {}, got {}", f.expected, f.got),
                ],
                Outcome::Skip { reason } => ["skip".into(), s.name.clone(), reason.clone()],
            })
            .collect();
        print!("{}", crate::out::table(&rows));
        ctx.out.say(format!(
            "\n{} passed, {} failed, {} skipped",
            report.passed(),
            report.failed(),
            report.skipped()
        ));
    }
    if report.failed() > 0 {
        return Err(Fail::new(
            Exit::Error,
            "conformance_failed",
            format!("{} scenarios failed", report.failed()),
        ));
    }
    Ok(())
}
