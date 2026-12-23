//! The runner's own file, `runner.yaml`. Unknown fields are refused, so a
//! typo is an error and not a silently ignored safety setting.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use stafet_proto::{
    AgentPattern, Labels,
    credentials::{Limits, check_limits, check_name},
};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunnerConfig {
    /// The agents this runner claims for, by name or by pattern
    /// (`agent:web/*`): those of its account's own, whichever they are at
    /// the moment.
    pub agents: Vec<AgentPattern>,
    /// Records of what it started. Never visible to an isolated agent.
    pub state_dir: PathBuf,
    /// Workspaces, temporary homes and fetched packages.
    pub work_dir: PathBuf,
    #[serde(default = "defaults::slots")]
    pub slots: u32,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub isolation: IsolationConfig,
    /// The credentials this runner holds, by name. The board stores no value
    /// and releases none: the values come from here, and only to an attempt
    /// of an agent that names the credential and that the entry serves.
    #[serde(default)]
    pub credentials: BTreeMap<String, CredentialConfig>,
    /// Where the credential proxy may send, beyond what DNS and the
    /// system's CAs say.
    #[serde(default)]
    pub proxy: ProxyConfig,
    /// Names of the runner's own variables an agent gets as well.
    #[serde(default)]
    pub env: Vec<String>,
    /// The `stafet` binary that `harness:` runs, and that is first in a
    /// Linux sandbox; this process's by default.
    #[serde(default)]
    pub stafet_bin: Option<PathBuf>,
    /// Harnesses `stafet acp` may run besides its own table, by name: the
    /// command that speaks ACP. One here replaces a built-in of that name.
    #[serde(default)]
    pub harnesses: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub timing: Timing,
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

/// One credential the runner holds: where its value comes from, which
/// agents may use it, and what the proxy lets a request do with it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialConfig {
    pub source: CredentialSource,
    /// The agents that may use it, by name or pattern; left out, every agent of `agents`.
    #[serde(default)]
    pub agents: Option<Vec<AgentPattern>>,
    /// Whether the agent's process gets the value itself, as an environment
    /// variable of the credential's name. Default no: the agent gets only
    /// a proxy that adds the value to requests it allows.
    #[serde(default)]
    pub expose: bool,
    /// What the proxy sends the value to. A proxied credential needs
    /// `hosts`; the rest are limits within them (see `docs/07_secrets.md`).
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub methods: Vec<String>,
    /// Path prefixes, matched on whole segments: `/v1/foo` covers
    /// `/v1/foo/bar` and not `/v1/foobar`.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Lets a proxied credential go to an agent that is not isolated (the
    /// isolation is `none`): any process of the same user can then reach
    /// what the runner holds.
    #[serde(default)]
    pub allow_unisolated: bool,
}

impl CredentialConfig {
    pub fn limits(&self) -> Limits {
        Limits {
            hosts: self.hosts.clone(),
            methods: self.methods.clone(),
            paths: self.paths.clone(),
        }
    }
}

/// Where a value comes from. Written `{ env: NAME }`, `{ file: PATH }` or
/// `{ command: [...] }`: exactly one.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "RawSource")]
pub enum CredentialSource {
    /// One of the runner's environment variables.
    Env(String),
    File(PathBuf),
    /// A command whose standard output is the value: `[vault, kv, get, …]`.
    Command(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    env: Option<String>,
    file: Option<PathBuf>,
    command: Option<Vec<String>>,
}

impl TryFrom<RawSource> for CredentialSource {
    type Error = String;

    fn try_from(r: RawSource) -> std::result::Result<Self, String> {
        match (r.env, r.file, r.command) {
            (Some(e), None, None) => Ok(Self::Env(e)),
            (None, Some(f), None) => Ok(Self::File(f)),
            (None, None, Some(c)) if !c.is_empty() => Ok(Self::Command(c)),
            _ => Err("a source is exactly one of env, file or command".into()),
        }
    }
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
        if self.agents.is_empty() {
            return Err(Error::config("agents names at least one, or a pattern"));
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
        for (name, c) in &self.credentials {
            let bad = |m: &str| Error::config(format!("credential {name}: {m}"));
            check_name(name).map_err(|e| bad(&e.0))?;
            check_limits(&c.limits()).map_err(|e| bad(&e.0))?;
            if let Some(a) = c.agents.as_ref().and_then(|l| {
                l.iter()
                    .find(|a| !self.agents.iter().any(|b| b.overlaps(a)))
            }) {
                return Err(bad(&format!("{a} is not one of the runner's agents")));
            }
            if c.expose {
                continue;
            }
            if c.hosts.is_empty() {
                return Err(bad(
                    "name the hosts its proxy may send it to, or set expose: true",
                ));
            }
            if matches!(self.isolation, IsolationConfig::None) && !c.allow_unisolated {
                return Err(bad(
                    "its proxy holds it beside an agent that is not isolated; set isolation \
                     to sandbox or container, or allow_unisolated: true",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_are_names_and_patterns_and_a_credential_stays_within_them() {
        let y = |agents: &str, cred: &str| {
            format!(
                "agents: {agents}\nstate_dir: /s\nwork_dir: /w\ncredentials:\n  \
                 K: {{ source: {{ env: K }}, expose: true{cred} }}\n"
            )
        };
        let web = "[agent:web/*, agent:*/reviewer]";
        for ok in ["", ", agents: [agent:web/fixer]", ", agents: [agent:ops/*]"] {
            RunnerConfig::parse(&y(web, ok)).expect(ok);
        }
        assert!(RunnerConfig::parse(&y(web, ", agents: [agent:ops/fixer]")).is_err());
        let c = RunnerConfig::parse(&y("['agent:*']", ", agents: [agent:web/*]")).unwrap();
        let stated = crate::credentials::stated(&c);
        assert_eq!(
            stated.keys().map(ToString::to_string).collect::<Vec<_>>(),
            ["agent:web/*"]
        );
        for bad in ["all", "[]", "[user:ada]", "[agent:web*]"] {
            assert!(RunnerConfig::parse(&y(bad, "")).is_err(), "{bad}");
        }
    }

    const SAMPLE: &str = r#"
agents: [agent:web/fixer]
state_dir: /var/lib/stafet/runner
work_dir: /var/tmp/stafet-work
slots: 2
isolation: { kind: sandbox, network: board }
credentials:
  GITHUB_TOKEN:
    source: { command: [vault, kv, get, -field=token, secret/gh] }
    hosts: [api.github.com]
    paths: [/repos]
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
            c.credentials["GITHUB_TOKEN"].source,
            CredentialSource::Command(_)
        ));
        assert!(!c.credentials["GITHUB_TOKEN"].expose);
        assert_eq!(c.proxy.resolve["api.internal"].port(), 8443);
    }

    #[test]
    fn refuses_typos_and_overlaps() {
        assert!(RunnerConfig::parse(&SAMPLE.replace("slots", "slot")).is_err());
        assert!(RunnerConfig::parse(&SAMPLE.replace("network: board", "netwrok: board")).is_err());
        let nested = SAMPLE.replace("/var/tmp/stafet-work", "/var/lib/stafet/runner/work");
        assert!(RunnerConfig::parse(&nested).is_err());
        let yaml = |extra: &str| {
            SAMPLE.replace(
                "    paths: [/repos]",
                &format!("    paths: [/repos]\n{extra}"),
            )
        };
        assert!(RunnerConfig::parse(&yaml("    hostz: [x.com]")).is_err());
        // A proxied credential names its hosts, and is not left beside an
        // agent that is not isolated unless the entry says so.
        assert!(RunnerConfig::parse(&SAMPLE.replace("hosts: [api.github.com]", "")).is_err());
        let open = SAMPLE.replace("isolation: { kind: sandbox, network: board }", "");
        assert!(RunnerConfig::parse(&open).is_err());
        assert!(
            RunnerConfig::parse(&open.replace(
                "    paths: [/repos]",
                "    paths: [/repos]\n    allow_unisolated: true"
            ))
            .is_ok()
        );
        assert!(RunnerConfig::parse(&yaml("    agents: [agent:other/x]")).is_err());
        // A runner is no principal: the old `name` and `url` are refused.
        assert!(RunnerConfig::parse(&format!("name: runner:ada-mbp\n{SAMPLE}")).is_err());
        assert!(RunnerConfig::parse(&format!("url: https://x.example\n{SAMPLE}")).is_err());
    }
}
