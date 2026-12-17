//! Getting an attempt's secrets. Every one is released by the board, which
//! checks the claim and the grant and records it, over a request signed by
//! the runner's key. Where `runner.yaml` names a source of its own for a
//! secret, its value is used instead of the board's.

mod source;

use std::collections::BTreeMap;

use stafet_client::{Client, KeyCredential};
use stafet_proto::{
    Id, Principal,
    api::{
        Redacted,
        access::Conditions,
        secrets::{Isolation, RELEASE_DOMAIN, ReleaseRequest, SecretDecl, SecretMode},
    },
};

pub use source::{CommandSource, EnvSource, FileSource, SecretSource, from_config};

use crate::error::{Error, Result};

/// A secret as an attempt holds it. `Debug` never shows the value.
#[derive(Debug, Clone)]
pub struct Got {
    pub name: String,
    pub mode: SecretMode,
    pub value: Redacted,
    pub limits: Conditions,
}

/// What one release needs to know.
pub struct Ask<'a> {
    /// The runner's own client and key.
    pub runner: &'a Client,
    pub key: &'a KeyCredential,
    pub task: &'a Id,
    pub epoch: u64,
    pub agent: &'a Principal,
    pub isolation: Isolation,
}

/// Releases each of `decls` in turn; the first refusal ends the attempt.
pub async fn release_all(
    ask: &Ask<'_>,
    decls: &[SecretDecl],
    local: &BTreeMap<String, Box<dyn SecretSource>>,
) -> Result<Vec<Got>> {
    let mut out = Vec::with_capacity(decls.len());
    for d in decls {
        let released = release(ask, d).await?;
        let value = match local.get(&d.name) {
            Some(src) => src.get(&d.name).await?,
            None => released.value,
        };
        if value.expose().is_empty() {
            return Err(Error::secret(&d.name, "the value is empty"));
        }
        out.push(Got {
            name: d.name.clone(),
            mode: d.expose,
            value,
            limits: released.limits,
        });
    }
    Ok(out)
}

async fn release(ask: &Ask<'_>, d: &SecretDecl) -> Result<stafet_proto::api::secrets::Released> {
    let anon = ask.runner.anonymous();
    let audience = ask.key.audience(&anon).await?;
    let nonce = anon
        .auth()
        .challenge(Some(ask.key.principal()))
        .await?
        .nonce;
    let mode = wire(&d.expose);
    let iso = wire(&ask.isolation);
    let fields = [
        audience.as_str(),
        &ask.key.principal().to_string(),
        &d.name,
        &ask.task.to_string(),
        &ask.epoch.to_string(),
        &mode,
        &iso,
        &nonce,
    ];
    let signature = ask.key.sign(RELEASE_DOMAIN, &fields)?;
    let req = ReleaseRequest {
        task: *ask.task,
        agent: ask.agent.clone(),
        mode: d.expose,
        isolation: ask.isolation,
        nonce,
        signature,
    };
    ask.runner
        .secrets()
        .release(&d.name, &req)
        .await
        .map_err(|e| Error::secret(&d.name, e.to_string()))
}

/// A unit enum as its JSON string, as the signed fields spell it.
fn wire(v: &impl serde::Serialize) -> String {
    match serde_json::to_value(v) {
        Ok(serde_json::Value::String(s)) => s,
        _ => String::new(),
    }
}
