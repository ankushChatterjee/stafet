//! `helper.yaml`: one file for the three parts, read strictly. A part that
//! is left out, or has `enabled: false`, does not run. Each part signs in as
//! its own agent with its own credential.

use std::{path::PathBuf, time::Duration};

use serde::Deserialize;
use stafet_client::{Client, StaticToken};
use stafet_proto::ChannelPath;

use crate::Error;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperConfig {
    /// The board; `STAFET_URL` when left out.
    #[serde(default)]
    pub url: Option<String>,
    /// Where the sender keeps its backoff state. Without it, the state is
    /// kept in memory and a restart begins the 3-day clock again.
    #[serde(default)]
    pub state_dir: Option<PathBuf>,
    /// Where a follower records an event it gave up on.
    #[serde(default = "notices")]
    pub notices: ChannelPath,
    /// Allows plain `http` to a board that is not on loopback.
    #[serde(default)]
    pub insecure_http: bool,
    #[serde(default)]
    pub inbox: Option<InboxConfig>,
    #[serde(default)]
    pub feed: Option<FeedConfig>,
    #[serde(default)]
    pub sender: Option<SenderConfig>,
}

fn notices() -> ChannelPath {
    "helper".parse().expect("a valid channel")
}

fn yes() -> bool {
    true
}

/// Where a part's token comes from: `{file: path}` or `{env: NAME}`. The
/// token is an API key or any bearer token for that part's agent.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    #[serde(default)]
    pub file: Option<PathBuf>,
    #[serde(default)]
    pub env: Option<String>,
}

impl Credential {
    pub fn env(name: &str) -> Self {
        Self {
            env: Some(name.into()),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    pub credential: Credential,
    pub decider: DeciderConfig,
    /// Cards judged in one call.
    #[serde(default = "forty")]
    pub batch: usize,
    /// Tasks worked at once.
    #[serde(default = "two")]
    pub concurrent: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    pub credential: Credential,
    /// The feed needs a model: `rules` cannot judge a post.
    pub decider: DeciderConfig,
    /// How long a batch of posts may gather, in milliseconds.
    #[serde(default = "two_seconds")]
    pub window_ms: u64,
    #[serde(default = "twenty")]
    pub max_posts: usize,
    /// Posts scored for a task when it is claimed.
    #[serde(default = "two_hundred")]
    pub backfill: usize,
    /// Only posts in this channel and below.
    #[serde(default)]
    pub under: Option<ChannelPath>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SenderConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    pub credential: Credential,
    /// Lets subscriptions reach private, loopback and link-local
    /// addresses. Off by default: whoever may create a subscription could
    /// otherwise reach inside the network.
    #[serde(default)]
    pub allow_private: bool,
    /// Seconds a receiver has to answer.
    #[serde(default = "ten")]
    pub timeout: u64,
    /// Seconds between looks at the list of subscriptions.
    #[serde(default = "thirty")]
    pub refresh: u64,
}

/// A model command, or a rules file (the inbox only).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeciderConfig {
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub rules: Option<PathBuf>,
    /// Seconds one call may take.
    #[serde(default = "two_minutes")]
    pub timeout: u64,
    /// Bytes of output accepted.
    #[serde(default = "one_mb")]
    pub max_output: usize,
    /// Calls running at once.
    #[serde(default = "two")]
    pub concurrency: usize,
    /// Variables passed on to the command besides PATH, HOME, LANG and TMPDIR.
    #[serde(default)]
    pub env: Vec<String>,
}

fn forty() -> usize {
    40
}
fn two() -> usize {
    2
}
fn twenty() -> usize {
    20
}
fn two_hundred() -> usize {
    200
}
fn ten() -> u64 {
    10
}
fn thirty() -> u64 {
    30
}
fn two_seconds() -> u64 {
    2000
}
fn two_minutes() -> u64 {
    120
}
fn one_mb() -> usize {
    1 << 20
}

impl HelperConfig {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let c: Self = serde_norway::from_str(text)
            .map_err(|e| Error::Config(format!("helper config: {e}")))?;
        c.check()?;
        Ok(c)
    }

    /// Reads a file. Relative paths in it (credential files, rules, and a
    /// command with a `/`) are taken from the file's folder, so a config
    /// and what it names can move together.
    pub fn load(path: &std::path::Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        let mut c = Self::parse(&text)?;
        let dir = path.parent().unwrap_or(std::path::Path::new("."));
        let fix = |p: &mut PathBuf| {
            if p.is_relative() {
                *p = dir.join(&*p);
            }
        };
        let mut parts: Vec<(&mut Credential, Option<&mut DeciderConfig>)> = vec![];
        if let Some(i) = c.inbox.as_mut() {
            parts.push((&mut i.credential, Some(&mut i.decider)));
        }
        if let Some(f) = c.feed.as_mut() {
            parts.push((&mut f.credential, Some(&mut f.decider)));
        }
        if let Some(s) = c.sender.as_mut() {
            parts.push((&mut s.credential, None));
        }
        for (cred, decider) in parts {
            if let Some(f) = cred.file.as_mut() {
                fix(f);
            }
            if let Some(d) = decider {
                if let Some(r) = d.rules.as_mut() {
                    fix(r);
                }
                if let Some(prog) = d.command.as_mut().and_then(|c| c.first_mut())
                    && prog.contains('/')
                    && std::path::Path::new(prog.as_str()).is_relative()
                {
                    *prog = dir.join(&*prog).display().to_string();
                }
            }
        }
        if let Some(d) = c.state_dir.as_mut() {
            fix(d);
        }
        Ok(c)
    }

    fn check(&self) -> Result<(), Error> {
        let bad = |m: &str| Err(Error::Config(m.into()));
        let creds = [
            self.inbox.as_ref().map(|i| &i.credential),
            self.feed.as_ref().map(|f| &f.credential),
            self.sender.as_ref().map(|s| &s.credential),
        ];
        if creds
            .into_iter()
            .flatten()
            .any(|c| c.file.is_some() == c.env.is_some())
        {
            return bad("a credential is one of `file:` or `env:`");
        }
        if let Some(i) = &self.inbox {
            i.decider.check()?;
            if i.batch < 2 {
                return bad("inbox.batch is at least 2");
            }
        }
        if let Some(f) = &self.feed {
            f.decider.check()?;
            if f.decider.command.is_none() {
                return bad("feed.decider needs a command: rules cannot judge a post");
            }
        }
        Ok(())
    }

    /// A client for one part, signed in with its credential.
    pub fn client(&self, c: &Credential) -> Result<Client, Error> {
        let token = match (&c.file, &c.env) {
            (Some(p), None) => std::fs::read_to_string(p)
                .map_err(|e| Error::Config(format!("credential {}: {e}", p.display())))?,
            (None, Some(k)) => std::env::var(k)
                .map_err(|_| Error::Config(format!("credential: ${k} is not set")))?,
            _ => {
                return Err(Error::Config(
                    "a credential is one of `file:` or `env:`".into(),
                ));
            }
        };
        let token = token.trim();
        if token.is_empty() {
            return Err(Error::Config("a credential is empty".into()));
        }
        let url = match &self.url {
            Some(u) => u.clone(),
            None => std::env::var("STAFET_URL").map_err(|_| {
                Error::Config("no url in the config, and STAFET_URL is not set".into())
            })?,
        };
        Ok(Client::builder(url)
            .credential(StaticToken::new(token))
            .insecure_http(self.insecure_http)
            .build()?)
    }
}

impl DeciderConfig {
    fn check(&self) -> Result<(), Error> {
        match (&self.command, &self.rules) {
            (Some(c), None) if !c.is_empty() => Ok(()),
            (None, Some(_)) => Ok(()),
            _ => Err(Error::Config(
                "a decider is one of `command: [...]` or `rules: <file>`".into(),
            )),
        }
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
url: https://stafet.example.com
state_dir: /var/lib/stafet-helper
inbox:
  credential: { file: /etc/stafet/inbox.token }
  decider: { command: [./examples/deciders/coding-agent.sh], timeout: 60 }
feed:
  credential: { env: STAFET_FEED_TOKEN }
  decider: { command: [./decide.sh] }
sender:
  enabled: false
  credential: { env: STAFET_SENDER_TOKEN }
"#;

    #[test]
    fn reads_a_whole_config() {
        let c = HelperConfig::parse(FULL).unwrap();
        assert_eq!(c.inbox.as_ref().unwrap().batch, 40);
        assert_eq!(c.feed.as_ref().unwrap().window_ms, 2000);
        assert!(!c.sender.as_ref().unwrap().enabled);
        assert_eq!(c.notices.as_str(), "helper");
    }

    #[test]
    fn the_example_file_loads_with_paths_from_its_folder() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/helper");
        let c = HelperConfig::load(&dir.join("helper.yaml")).unwrap();
        let inbox = c.inbox.unwrap();
        assert_eq!(inbox.decider.rules.unwrap(), dir.join("rules.yaml"));
        let cmd = c.feed.unwrap().decider.command.unwrap();
        assert!(std::path::Path::new(&cmd[0]).is_file(), "{cmd:?}");
        assert!(!c.sender.unwrap().enabled);
    }

    #[test]
    fn the_crate_doc_example_parses() {
        let doc = include_str!("lib.rs");
        let yaml: String = doc
            .lines()
            .skip_while(|l| !l.starts_with("//! ```yaml"))
            .skip(1)
            .take_while(|l| !l.starts_with("//! ```"))
            .map(|l| {
                format!(
                    "{}\n",
                    l.trim_start_matches("//!").strip_prefix(' ').unwrap_or("")
                )
            })
            .collect();
        assert!(HelperConfig::parse(&yaml).is_ok(), "{yaml}");
    }

    #[test]
    fn refuses_unknown_fields_and_half_deciders() {
        for bad in [
            FULL.replace("state_dir", "statedir"),
            FULL.replace("timeout: 60", "timeout: 60, model: x"),
            FULL.replace("{ command: [./decide.sh] }", "{ rules: ./r.yaml }"),
            FULL.replace("{ command: [./decide.sh] }", "{ timeout: 3 }"),
            FULL.replace("{ env: STAFET_FEED_TOKEN }", "{ token: abc }"),
            FULL.replace("{ env: STAFET_FEED_TOKEN }", "{ env: A, file: /b }"),
        ] {
            assert!(HelperConfig::parse(&bad).is_err(), "{bad}");
        }
    }
}
