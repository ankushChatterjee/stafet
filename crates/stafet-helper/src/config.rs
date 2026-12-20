//! `helper.yaml`: one file for the two parts, read strictly. A part that
//! is left out, or has `enabled: false`, does not run. Each part signs in as
//! its own agent with its own credential.

use std::path::PathBuf;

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
    pub ranker: Option<RankerConfig>,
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
pub struct RankerConfig {
    #[serde(default = "yes")]
    pub enabled: bool,
    pub credential: Credential,
    /// `rules`, or `{ gemini: {...} }`.
    #[serde(default)]
    pub scorer: ScorerConfig,
    /// The least share of the scorer's answer that gives an agent a post
    /// (see `ranker::pick`).
    #[serde(default = "post_min")]
    pub post_min: f64,
    /// Events handled at once.
    #[serde(default = "eight")]
    pub concurrent: usize,
    /// A JSON line per decision, for measuring the ranker.
    #[serde(default)]
    pub log: Option<PathBuf>,
}

/// The decision model, or none: `rules` ranks by each agent's `wants`.
/// Written `rules` or `{ gemini: {...} }`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(try_from = "RawScorer")]
pub enum ScorerConfig {
    #[default]
    Rules,
    Gemini(GeminiConfig),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawScorer {
    Name(String),
    Gemini(GeminiWrap),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GeminiWrap {
    gemini: GeminiConfig,
}

impl TryFrom<RawScorer> for ScorerConfig {
    type Error = String;
    fn try_from(r: RawScorer) -> Result<Self, String> {
        match r {
            RawScorer::Name(n) if n == "rules" => Ok(Self::Rules),
            RawScorer::Name(n) => Err(format!(
                "unknown scorer `{n}`: `rules` or `{{ gemini: ... }}`"
            )),
            RawScorer::Gemini(g) => Ok(Self::Gemini(g.gemini)),
        }
    }
}

/// Gemini's Decisions API. The key is read from `key_file` on each call
/// and never written anywhere.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeminiConfig {
    pub key_file: PathBuf,
    #[serde(default = "decision_2")]
    pub model: String,
    /// Seconds one call may take before rules rank the item instead.
    #[serde(default = "ten")]
    pub timeout: u64,
    #[serde(default)]
    pub url: Option<String>,
    /// Names the thresholds' calibration in what the ranker writes.
    #[serde(default = "cal")]
    pub calibration: String,
}

fn decision_2() -> String {
    "gemini-decision-2".into()
}
fn cal() -> String {
    "cal-1".into()
}
fn post_min() -> f64 {
    0.15
}

fn eight() -> usize {
    8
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

fn ten() -> u64 {
    10
}
fn thirty() -> u64 {
    30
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
        let home = |p: &mut PathBuf| {
            if let (Ok(rest), Some(h)) = (p.strip_prefix("~"), std::env::var_os("HOME")) {
                *p = PathBuf::from(h).join(rest);
            }
        };
        if let Some(r) = c.ranker.as_mut() {
            if let Some(f) = r.credential.file.as_mut() {
                fix(f);
            }
            if let ScorerConfig::Gemini(g) = &mut r.scorer {
                home(&mut g.key_file);
                fix(&mut g.key_file);
            }
            if let Some(l) = r.log.as_mut() {
                fix(l);
            }
        }
        if let Some(f) = c.sender.as_mut().and_then(|s| s.credential.file.as_mut()) {
            fix(f);
        }
        if let Some(d) = c.state_dir.as_mut() {
            fix(d);
        }
        Ok(c)
    }

    fn check(&self) -> Result<(), Error> {
        let bad = |m: &str| Err(Error::Config(m.into()));
        let creds = [
            self.ranker.as_ref().map(|r| &r.credential),
            self.sender.as_ref().map(|s| &s.credential),
        ];
        if creds
            .into_iter()
            .flatten()
            .any(|c| c.file.is_some() == c.env.is_some())
        {
            return bad("a credential is one of `file:` or `env:`");
        }
        if let Some(r) = &self.ranker
            && !(0.0..=1.0).contains(&r.post_min)
        {
            return bad("ranker.post_min is 0 to 1");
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

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"
url: https://stafet.example.com
state_dir: /var/lib/stafet-helper
ranker:
  credential: { env: STAFET_RANKER_TOKEN }
  scorer: { gemini: { key_file: ~/.config/stafet/gemini.key } }
  log: ranker.jsonl
sender:
  enabled: false
  credential: { env: STAFET_SENDER_TOKEN }
"#;

    #[test]
    fn reads_a_whole_config() {
        let c = HelperConfig::parse(FULL).unwrap();
        let r = c.ranker.as_ref().unwrap();
        assert_eq!((r.post_min, r.concurrent), (0.15, 8));
        let ScorerConfig::Gemini(g) = &r.scorer else {
            panic!("{:?}", r.scorer)
        };
        assert_eq!(g.model, "gemini-decision-2");
        assert!(!c.sender.as_ref().unwrap().enabled);
        assert_eq!(c.notices.as_str(), "helper");
        let rules = HelperConfig::parse(&FULL.replace(
            "{ gemini: { key_file: ~/.config/stafet/gemini.key } }",
            "rules",
        ))
        .unwrap();
        assert!(matches!(rules.ranker.unwrap().scorer, ScorerConfig::Rules));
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
    fn refuses_unknown_fields() {
        for bad in [
            FULL.replace("state_dir", "statedir"),
            FULL.replace("log: ranker.jsonl", "log: ranker.jsonl\n  model: x"),
            FULL.replace("key_file:", "keyfile:"),
            FULL.replace("{ env: STAFET_RANKER_TOKEN }", "{ token: abc }"),
            FULL.replace("{ env: STAFET_RANKER_TOKEN }", "{ env: A, file: /b }"),
        ] {
            assert!(HelperConfig::parse(&bad).is_err(), "{bad}");
        }
    }
}
