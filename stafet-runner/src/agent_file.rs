//! `agent.yaml`, the declaration a team checks in, and the `PUT /agents`
//! body it becomes, with the pin that says which folder a runner fetches.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use stafet_proto::{
    AgentCard, AgentRun, AgentSource, Limits, PERMISSION_KINDS, Permission, Principal,
    PrincipalKind, RunsOn, Want, api::directory::PutAgent,
};

use crate::error::{Error, Result};

/// The file's name inside an agent's folder.
pub const FILE_NAME: &str = "agent.yaml";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentFile {
    /// `web-fixer` or `agent:web/web-fixer`.
    pub name: String,
    /// The account that owns the agent. Left out, it is the account that
    /// applies the file.
    #[serde(default)]
    pub owner: Option<Principal>,
    pub card: AgentCard,
    #[serde(default)]
    pub takes_from: Vec<Principal>,
    #[serde(default)]
    pub wants: Vec<Want>,
    #[serde(default)]
    pub limits: FileLimits,
    #[serde(default)]
    pub run: Option<FileRun>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileLimits {
    #[serde(default)]
    pub concurrent: Option<u32>,
    /// Seconds, or a duration such as `45m`.
    #[serde(default)]
    pub attempt: Option<Duration>,
    #[serde(default)]
    pub budget_usd: Option<f64>,
}

/// `30`, `90s`, `45m`, `2h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Duration(pub u64);

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Secs(u64),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Secs(s) => Ok(Self(s)),
            Raw::Text(t) => parse_duration(&t)
                .map(Self)
                .map_err(serde::de::Error::custom),
        }
    }
}

fn parse_duration(t: &str) -> std::result::Result<u64, String> {
    let t = t.trim();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (n, unit) = t.split_at(split);
    let n: u64 = n.parse().map_err(|_| format!("{t:?} is not a duration"))?;
    let mult = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err(format!("{t:?}: use s, m or h")),
    };
    Ok(n * mult)
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileRun {
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    /// One file or several.
    #[serde(default)]
    pub tools: Option<OneOrMany>,
    #[serde(default)]
    pub workspace: Option<FileWorkspace>,
    /// Names of the credentials the agent needs. The runner that runs it
    /// holds the values (`credentials:` in `runner.yaml`).
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub runs_on: Option<RunsOn>,
    /// With `harness`: `allow`, `deny` or `ask` by ACP tool kind, or `default`.
    #[serde(default)]
    pub permissions: BTreeMap<String, Permission>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

/// `worktree`, or `{ mode: worktree, repo: acme/web }`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum FileWorkspace {
    Mode(String),
    Full {
        mode: String,
        #[serde(default)]
        repo: Option<String>,
    },
}

impl AgentFile {
    pub fn parse(yaml: &str) -> Result<Self> {
        serde_norway::from_str(yaml).map_err(|e| Error::config(format!("{FILE_NAME}: {e}")))
    }

    /// Reads `agent.yaml` in `dir`.
    pub fn load(dir: &Path) -> Result<Self> {
        let p = dir.join(FILE_NAME);
        let text = std::fs::read_to_string(&p)
            .map_err(|e| Error::config(format!("{}: {e}", p.display())))?;
        Self::parse(&text)
    }

    /// The agent's principal: a bare name is put under its owner's team,
    /// so `web-fixer` owned by `team:web` is `agent:web/web-fixer`. Any other
    /// bare name is `agent:NAME`.
    pub fn principal(&self) -> Result<Principal> {
        let name = if self.name.contains(':') {
            self.name.clone()
        } else if let Some(team) = self
            .owner
            .as_ref()
            .filter(|o| o.kind() == PrincipalKind::Team)
        {
            format!("agent:{}/{}", team.name(), self.name)
        } else {
            format!("agent:{}", self.name)
        };
        let p: Principal = name
            .parse()
            .map_err(|e| Error::config(format!("name {:?}: {e}", self.name)))?;
        if !p.is_agent() {
            return Err(Error::config(format!("{p} is not an agent")));
        }
        Ok(p)
    }

    /// The `PUT /agents/{name}` body, pinned to `source` when it has one;
    /// `applier` owns the agent when the file names no owner.
    pub fn to_put(
        &self,
        source: Option<AgentSource>,
        applier: &Principal,
    ) -> Result<(Principal, PutAgent)> {
        let mut limits = Limits::default();
        limits.concurrent = self.limits.concurrent;
        limits.attempt = self.limits.attempt.map(|d| d.0);
        limits.budget_usd = self.limits.budget_usd;
        let run = self.run.as_ref().map(FileRun::to_run).transpose()?;
        let put = PutAgent {
            owner: self.owner.clone().unwrap_or_else(|| applier.clone()),
            card: self.card.clone(),
            takes_from: self.takes_from.clone(),
            wants: self.wants.clone(),
            limits,
            run,
            source,
        };
        Ok((self.principal()?, put))
    }
}

impl FileRun {
    fn to_run(&self) -> Result<AgentRun> {
        if self.command.is_some() == self.harness.is_some() {
            return Err(Error::config("run needs one of command or harness"));
        }
        if !self.permissions.is_empty() && self.harness.is_none() {
            return Err(Error::config(
                "permissions are for a harness; a command answers its own",
            ));
        }
        if let Some(k) = self
            .permissions
            .keys()
            .find(|k| !PERMISSION_KINDS.contains(&k.as_str()))
        {
            return Err(Error::config(format!(
                "permissions: {k:?} is not one of {}",
                PERMISSION_KINDS.join(", ")
            )));
        }
        let mut runs_on = self.runs_on.clone();
        let workspace = match &self.workspace {
            None => None,
            Some(FileWorkspace::Mode(m)) => Some(m.clone()),
            Some(FileWorkspace::Full { mode, repo }) => {
                if let Some(r) = repo {
                    runs_on.get_or_insert_with(RunsOn::default).repo = Some(r.clone());
                }
                Some(mode.clone())
            }
        };
        Ok(AgentRun {
            command: self.command.clone(),
            harness: self.harness.clone(),
            model: self.model.clone(),
            instructions: self.instructions.clone(),
            tools: match &self.tools {
                None => vec![],
                Some(OneOrMany::One(t)) => vec![t.clone()],
                Some(OneOrMany::Many(ts)) => ts.clone(),
            },
            workspace,
            secrets: self.secrets.clone(),
            runs_on,
            permissions: self.permissions.clone(),
        })
    }
}

/// The pin for an agent folder in a git checkout: its remote, the commit
/// checked out, its path in the repo, and the SHA-256 of its contents.
/// Refuses a folder with uncommitted changes, which the commit would not
/// describe.
pub fn pin_from_git(dir: &Path) -> Result<AgentSource> {
    let git = |args: &[&str]| -> Result<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .map_err(|e| Error::Package(format!("git: {e}")))?;
        if !out.status.success() {
            return Err(Error::Package(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let commit = git(&["rev-parse", "HEAD"])?;
    let top = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?);
    let dirty = git(&["status", "--porcelain", "--", "."])?;
    if !dirty.is_empty() {
        return Err(Error::Package(format!(
            "{} has uncommitted changes",
            dir.display()
        )));
    }
    let repo = git(&["config", "--get", "remote.origin.url"])
        .unwrap_or_else(|_| top.display().to_string());
    let abs = dir.canonicalize()?;
    let path = abs
        .strip_prefix(top.canonicalize()?)
        .map_err(|_| Error::Package("the folder is not inside its repository".into()))?
        .to_string_lossy()
        .into_owned();
    let sha256 = stafet_crypto::tree::hash_tree(&abs)?;
    Ok(AgentSource {
        repo,
        commit,
        path,
        sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
name: db-expert
owner: team:data
card:
  description: Diagnoses slow queries.
  skills:
    - id: slow-query
      description: Explain why a query is slow.
      tags: [postgres]
takes_from: [team:data]
limits: { concurrent: 2, attempt: 30m, budget_usd: 5 }
run:
  harness: claude-code
  model: sonnet
  instructions: AGENT.md
  tools: .mcp.json
  workspace: { repo: acme/warehouse, mode: worktree }
  secrets: [GITHUB_TOKEN, WAREHOUSE_URL]
  runs_on: { pool: data-team }
"#;

    #[test]
    fn the_sample_becomes_a_put_body() {
        let f = AgentFile::parse(SAMPLE).unwrap();
        let (name, put) = f.to_put(None, &"user:ada".parse().unwrap()).unwrap();
        assert_eq!(name.to_string(), "agent:data/db-expert");
        assert_eq!(put.limits.concurrent, Some(2));
        assert_eq!(put.limits.attempt, Some(1800));
        let run = put.run.unwrap();
        assert_eq!(run.harness.as_deref(), Some("claude-code"));
        assert_eq!(run.tools, [".mcp.json"]);
        assert_eq!(run.workspace.as_deref(), Some("worktree"));
        let on = run.runs_on.unwrap();
        assert_eq!(on.pool.as_deref(), Some("data-team"));
        assert_eq!(on.repo.as_deref(), Some("acme/warehouse"));
        assert_eq!(run.secrets, ["GITHUB_TOKEN", "WAREHOUSE_URL"]);
    }

    #[test]
    fn a_secret_is_a_name_not_a_setting() {
        // Whether the agent holds the value is the runner's to say.
        let old = SAMPLE.replace(
            "secrets: [GITHUB_TOKEN, WAREHOUSE_URL]",
            "secrets: [{ name: GITHUB_TOKEN, expose: env }]",
        );
        assert!(AgentFile::parse(&old).is_err());
    }

    #[test]
    fn typos_are_refused() {
        let typo = SAMPLE.replace("takes_from", "takes_form");
        assert!(AgentFile::parse(&typo).is_err());
        let typo = SAMPLE.replace("model:", "modle:");
        assert!(AgentFile::parse(&typo).is_err());
        assert!(AgentFile::parse(&SAMPLE.replace("30m", "30 minutes")).is_err());
    }

    #[test]
    fn permissions_are_for_a_harness_and_name_acp_kinds() {
        let with = |p: &str| {
            SAMPLE.replace(
                "  model: sonnet\n",
                &format!("  model: sonnet\n  permissions: {p}\n"),
            )
        };
        let f = AgentFile::parse(&with("{ execute: allow, default: deny }")).unwrap();
        let run = f
            .to_put(None, &"user:ada".parse().unwrap())
            .unwrap()
            .1
            .run
            .unwrap();
        assert_eq!(run.permissions["execute"], Permission::Allow);
        assert_eq!(run.permissions["default"], Permission::Deny);
        let bad = AgentFile::parse(&with("{ shell: allow }")).unwrap();
        assert!(bad.to_put(None, &"user:ada".parse().unwrap()).is_err());
        assert!(AgentFile::parse(&with("{ execute: sometimes }")).is_err());
        let command =
            with("{ execute: allow }").replace("harness: claude-code", "command: [./run]");
        assert!(
            AgentFile::parse(&command)
                .unwrap()
                .to_put(None, &"user:ada".parse().unwrap())
                .is_err()
        );
        let plain = command.replace("  permissions: { execute: allow }\n", "");
        assert!(
            AgentFile::parse(&plain)
                .unwrap()
                .to_put(None, &"user:ada".parse().unwrap())
                .is_ok()
        );
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("45m"), Ok(2700));
        assert_eq!(parse_duration("90"), Ok(90));
        assert_eq!(parse_duration("2h"), Ok(7200));
        assert!(parse_duration("m").is_err());
    }

    #[test]
    fn a_git_folder_is_pinned_and_dirt_refused() {
        let d = tempfile::tempdir().unwrap();
        let repo = d.path();
        let agent = repo.join("agents/db");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(agent.join(FILE_NAME), SAMPLE).unwrap();
        let git = |a: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(repo)
                    .args(a)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&["-c", "user.email=a@b", "-c", "user.name=a", "add", "."]);
        git(&[
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=a",
            "commit",
            "-qm",
            "x",
        ]);
        let pin = pin_from_git(&agent).unwrap();
        assert_eq!(pin.path, "agents/db");
        assert_eq!(pin.commit.len(), 40);
        assert_eq!(pin.sha256, stafet_crypto::tree::hash_tree(&agent).unwrap());
        std::fs::write(agent.join("AGENT.md"), "new").unwrap();
        assert!(pin_from_git(&agent).is_err());
    }
}
