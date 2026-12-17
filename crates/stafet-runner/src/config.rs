//! The runner's own file, `runner.yaml`. Unknown fields are refused, so a
//! typo is an error and not a silently ignored safety setting.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use stafet_proto::{Labels, Principal};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerConfig {
    /// `runner:<name>`, as enrolled.
    pub name: Principal,
    /// The board's URL.
    pub url: String,
    /// The agents this runner claims for.
    pub agents: Vec<Principal>,
    /// The runner's key, and records of what it started. Never visible to
    /// an isolated agent.
    pub state_dir: PathBuf,
    /// Workspaces, temporary homes and fetched packages.
    pub work_dir: PathBuf,
    #[serde(default = "defaults::slots")]
    pub slots: u32,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub isolation: IsolationConfig,
    #[serde(default)]
    pub packages: PackagesConfig,
    #[serde(default)]
    pub workspaces: WorkspacesConfig,
    /// Where values come from when they are not the board's: by secret name.
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretConfig>,
    /// Where the secret proxy may send, beyond what DNS and the system's
    /// CAs say.
    #[serde(default)]
    pub proxy: ProxyConfig,
    /// Names of the runner's own variables an agent gets as well.
    #[serde(default)]
    pub env: Vec<String>,
    /// The `stafet` binary that `harness:` runs; this process's by default.
    #[serde(default)]
    pub stafet_bin: Option<PathBuf>,
    /// Harnesses `stafet acp` may run besides its own table, by name: the
    /// command that speaks ACP. One here replaces a built-in of that name.
    #[serde(default)]
    pub harnesses: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub timing: Timing,
    #[serde(default)]
    pub insecure_http: bool,
}

/// Every interval the runner keeps, in seconds. Tests make them short.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timing {
    /// How long one claim long-poll waits.
    #[serde(default = "defaults::claim_wait")]
    pub claim_wait: u64,
    /// Seconds with no progress before an attempt fails as `stalled`.
    #[serde(default = "defaults::stall")]
    pub stall: f64,
    /// Between TERM and KILL.
    #[serde(default = "defaults::kill_grace")]
    pub kill_grace: f64,
    /// What running attempts get to finish on stop.
    #[serde(default = "defaults::drain")]
    pub drain: f64,
    /// How often the workspace is looked at for progress.
    #[serde(default = "defaults::progress_every")]
    pub progress_every: f64,
    /// Bytes of standard output kept; the end is the result.
    #[serde(default = "defaults::output_bytes")]
    pub output_bytes: usize,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            claim_wait: defaults::claim_wait(),
            stall: defaults::stall(),
            kill_grace: defaults::kill_grace(),
            drain: defaults::drain(),
            progress_every: defaults::progress_every(),
            output_bytes: defaults::output_bytes(),
        }
    }
}

impl Timing {
    pub fn stall(&self) -> Duration {
        Duration::from_secs_f64(self.stall)
    }
    pub fn kill_grace(&self) -> Duration {
        Duration::from_secs_f64(self.kill_grace)
    }
    pub fn drain(&self) -> Duration {
        Duration::from_secs_f64(self.drain)
    }
    pub fn progress_every(&self) -> Duration {
        Duration::from_secs_f64(self.progress_every)
    }
}

mod defaults {
    pub fn slots() -> u32 {
        1
    }
    pub fn claim_wait() -> u64 {
        30
    }
    pub fn stall() -> f64 {
        900.0
    }
    pub fn kill_grace() -> f64 {
        10.0
    }
    pub fn drain() -> f64 {
        60.0
    }
    pub fn progress_every() -> f64 {
        10.0
    }
    pub fn output_bytes() -> usize {
        16 * 1024
    }
}

/// What an agent can reach on the machine.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "lowercase")]
pub enum IsolationConfig {
    #[default]
    None,
    Sandbox {
        #[serde(default)]
        network: Network,
        /// Further paths it may read, beyond the system's.
        #[serde(default)]
        read: Vec<PathBuf>,
        /// Further paths it may write, beyond its workspace and home.
        #[serde(default)]
        write: Vec<PathBuf>,
    },
    Container {
        /// `docker` or `podman`, or a path to either.
        #[serde(default = "docker")]
        engine: String,
        image: String,
        #[serde(default)]
        network: Network,
    },
}

fn docker() -> String {
    "docker".into()
}

/// Where an isolated agent may connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// Its secret proxy and the board, nothing else.
    #[default]
    Board,
    /// Anywhere.
    Open,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackagesConfig {
    /// A local folder per repo, instead of a clone: `acme/web: ~/src/web`.
    #[serde(default)]
    pub dirs: BTreeMap<String, PathBuf>,
    /// Put in front of a repo that is not a URL or a path, such as
    /// `https://github.com/`.
    #[serde(default)]
    pub git_base: Option<String>,
}

/// For an API on a private network or a private CA, and for tests.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyConfig {
    /// PEM files of further CAs to trust for upstream hosts.
    #[serde(default)]
    pub ca_files: Vec<PathBuf>,
    /// Fixed addresses for host names, as `curl --resolve` does:
    /// `api.internal: 10.0.0.5:443`. The grant still decides the host.
    #[serde(default)]
    pub resolve: BTreeMap<String, std::net::SocketAddr>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacesConfig {
    /// The local clone a `worktree` workspace is made from, per repo.
    #[serde(default)]
    pub repos: BTreeMap<String, PathBuf>,
    /// The folder a `dir` workspace is.
    #[serde(default)]
    pub dir: Option<PathBuf>,
}

/// A value the runner gets itself. The board still checks and records the
/// release; this replaces only where the value comes from.
/// Written `{ env: NAME }`, `{ file: PATH }` or `{ command: [...] }`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum SecretConfig {
    /// One of the runner's environment variables.
    Env {
        env: String,
    },
    File {
        file: PathBuf,
    },
    /// A command whose standard output is the value: `[vault, kv, get, …]`.
    Command {
        command: Vec<String>,
    },
}

impl RunnerConfig {
    pub fn parse(yaml: &str) -> Result<Self> {
        let c: Self =
            serde_norway::from_str(yaml).map_err(|e| Error::config(format!("runner.yaml: {e}")))?;
        c.check()?;
        Ok(c)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::config(format!("{}: {e}", path.display())))?;
        Self::parse(&text)
    }

    fn check(&self) -> Result<()> {
        if self.name.kind() != stafet_proto::PrincipalKind::Runner {
            return Err(Error::config(format!("name {} is not a runner", self.name)));
        }
        if self.agents.is_empty() || self.agents.iter().any(|a| !a.is_agent()) {
            return Err(Error::config("agents lists the agents to claim for"));
        }
        if self.slots == 0 {
            return Err(Error::config("slots is at least 1"));
        }
        // An isolated agent may write its workspace; it must not reach the state.
        if self.work_dir.starts_with(&self.state_dir) || self.state_dir.starts_with(&self.work_dir)
        {
            return Err(Error::config(
                "state_dir and work_dir must not contain each other",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
name: runner:ada-mbp
url: https://board.example.com
agents: [agent:web/fixer]
state_dir: /var/lib/stafet/runner
work_dir: /var/tmp/stafet-work
slots: 2
isolation: { kind: sandbox, network: board }
secrets:
  GITHUB_TOKEN: { command: [vault, kv, get, -field=token, secret/gh] }
timing: { stall: 600 }
proxy: { resolve: { api.internal: "10.0.0.5:8443" } }
"#;

    #[test]
    fn parses_and_checks() {
        let c = RunnerConfig::parse(SAMPLE).unwrap();
        assert_eq!(c.slots, 2);
        assert_eq!(c.timing.stall(), Duration::from_secs(600));
        assert_eq!(c.timing.kill_grace(), Duration::from_secs(10));
        assert!(matches!(
            c.isolation,
            IsolationConfig::Sandbox {
                network: Network::Board,
                ..
            }
        ));
        assert!(matches!(
            c.secrets["GITHUB_TOKEN"],
            SecretConfig::Command { .. }
        ));
        assert_eq!(c.proxy.resolve["api.internal"].port(), 8443);
    }

    #[test]
    fn refuses_typos_and_overlaps() {
        assert!(RunnerConfig::parse(&SAMPLE.replace("slots", "slot")).is_err());
        assert!(RunnerConfig::parse(&SAMPLE.replace("network: board", "netwrok: board")).is_err());
        let nested = SAMPLE.replace("/var/tmp/stafet-work", "/var/lib/stafet/runner/work");
        assert!(RunnerConfig::parse(&nested).is_err());
        assert!(RunnerConfig::parse(&SAMPLE.replace("runner:ada-mbp", "user:ada")).is_err());
    }
}
