//! The credentials a runner holds, and which of them an attempt gets. The
//! board stores no value and releases none: `runner.yaml` names each
//! credential and where its value comes from, which agents may use it, and
//! what its proxy allows. The runner tells the board only the names it
//! holds for each agent, when it opens a session.

mod source;

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use stafet_client::{Client, Retry};
use stafet_proto::{
    Principal, Task,
    api::{Redacted, credentials::AskPasses},
    credentials::{Limits, missing, serves},
};

pub use source::{CommandSource, EnvSource, FileSource, ValueSource, from_config};

use crate::{
    config::{CredentialConfig, RunnerConfig},
    error::{Error, Result},
};

/// A credential as an attempt holds it. `Debug` never shows the value.
#[derive(Debug, Clone)]
pub struct Held {
    pub name: String,
    pub value: Redacted,
    /// Whether the agent gets the value (an environment variable of this
    /// name) instead of a proxy.
    pub expose: bool,
    pub limits: Limits,
    pub agents: Option<Vec<Principal>>,
    /// May sit beside an agent that is not isolated, when proxied.
    pub allow_unisolated: bool,
}

/// Where each credential's value comes from, by name.
pub fn sources(all: &BTreeMap<String, CredentialConfig>) -> BTreeMap<String, Box<dyn ValueSource>> {
    all.iter()
        .map(|(k, v)| (k.clone(), from_config(&v.source)))
        .collect()
}

/// The names `cfg` holds for each of its agents: what a session states
/// when it opens.
pub fn stated(cfg: &RunnerConfig) -> BTreeMap<Principal, Vec<String>> {
    // With `agents: all` a credential names its agents, so they are known.
    let named = cfg.credentials.values().filter_map(|c| c.agents.as_ref());
    cfg.agents
        .named()
        .iter()
        .chain(named.flatten())
        .map(|a| (a.clone(), names_for(&cfg.credentials, a)))
        .collect()
}

/// The credentials in `all` that serve `agent`, by name.
pub fn names_for(all: &BTreeMap<String, CredentialConfig>, agent: &Principal) -> Vec<String> {
    all.iter()
        .filter(|(_, c)| serves(c.agents.as_deref(), agent))
        .map(|(n, _)| n.clone())
        .collect()
}

/// Which of the agent's declared names the runner does not hold for it.
/// A session whose config cannot fill them does not claim for the agent.
pub fn unfilled(
    all: &BTreeMap<String, CredentialConfig>,
    agent: &Principal,
    wanted: &[String],
) -> Vec<String> {
    let held: BTreeSet<String> = names_for(all, agent).into_iter().collect();
    missing(wanted.iter().map(String::as_str), &held)
}

/// How long an attempt waits for a store that is away, before it gives the
/// task back without counting the attempt.
const AWAY: Duration = Duration::from_secs(60);

/// The values of `names` from the credential store, each with a pass the
/// board signs for this claim.
pub async fn fetch(board: &Client, task: &Task, names: Vec<String>) -> Result<Vec<Held>> {
    if names.is_empty() {
        return Ok(vec![]);
    }
    let held = task.holder.as_ref();
    let Some((session, epoch)) = held.and_then(|h| Some((h.via?, h.epoch))) else {
        return Err(Error::credential(&names[0], "the claim has no session"));
    };
    let ask = AskPasses {
        session,
        task: task.id,
        epoch,
        names,
    };
    let until = Instant::now() + AWAY;
    let backoff = Retry::default();
    let mut tries = 0;
    loop {
        match read_all(board, &ask).await {
            Err(Error::Board(e)) if e.is_transient() => {
                if Instant::now() > until {
                    return Err(Error::Away(e));
                }
                tries += 1;
                tokio::time::sleep(backoff.delay(tries)).await;
            }
            r => return r,
        }
    }
}

async fn read_all(board: &Client, ask: &AskPasses) -> Result<Vec<Held>> {
    let mut out = vec![];
    for p in board.credentials().passes(ask).await?.passes {
        let name = p.pass.credential.clone();
        let value = match board.credentials().read(&p.pass).await {
            Ok(v) => v,
            Err(e) if e.is_transient() => return Err(e.into()),
            Err(e) => return Err(Error::credential(&name, e.to_string())),
        };
        out.push(Held {
            name,
            value,
            expose: p.expose,
            limits: p.limits,
            agents: None,
            allow_unisolated: false,
        });
    }
    Ok(out)
}

/// Reads the value of each of `wanted` for an attempt of `agent`. Refuses
/// a name the config does not hold for it, or whose value is empty. A
/// source that fails is named in the error and its output never is.
pub async fn load(
    all: &BTreeMap<String, CredentialConfig>,
    sources: &BTreeMap<String, Box<dyn ValueSource>>,
    agent: &Principal,
    wanted: &[String],
) -> Result<Vec<Held>> {
    let mut out = Vec::with_capacity(wanted.len());
    for name in wanted {
        let (Some(c), Some(src)) = (all.get(name), sources.get(name)) else {
            return Err(Error::credential(name, "the runner does not hold it"));
        };
        if !serves(c.agents.as_deref(), agent) {
            return Err(Error::credential(
                name,
                format!("the runner does not hold it for {agent}"),
            ));
        }
        let value = src.get(name).await?;
        if value.expose().is_empty() {
            return Err(Error::credential(name, "the value is empty"));
        }
        out.push(Held {
            name: name.clone(),
            value,
            expose: c.expose,
            limits: c.limits(),
            agents: c.agents.clone(),
            allow_unisolated: c.allow_unisolated,
        });
    }
    Ok(out)
}
