//! The credential store: OpenBao, run and set up by `stafet serve` when
//! `STAFET_VAULT_URL` is set. It keeps its data in the board's own
//! database and its keys come from the board's master key, so it adds
//! nothing to back up. The board signs passes for it and never reads a
//! value; see `docs/07_secrets.md`.

mod process;
mod setup;

use stafet_crypto::{envelope::MasterKey, pass::Signer};
use stafet_kernel::{Error, Result};
use stafet_proto::{Principal, api::Redacted};

pub use process::supervise;

/// Who the store hears from, and who a pass is for.
const ISSUER: &str = "stafet";
const AUDIENCE: &str = "stafet-credentials";
/// How long a pass is good for.
const PASS_SECS: i64 = 60;

/// What a pass lets its bearer do, with its one credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Read,
    /// Write or remove, and not read.
    Write,
    /// Set the store up. Never leaves this process.
    Setup,
}

impl Op {
    fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Setup => "setup",
        }
    }
}

/// Signs a pass for the credential `id`. The store's policy names the path
/// by the pass's own claim, so one pass opens one path.
pub fn pass(
    key: &MasterKey,
    op: Op,
    id: uuid::Uuid,
    who: &Principal,
    task: &str,
) -> Result<Redacted> {
    signed(key, op, &id.to_string(), &who.to_string(), task)
}

fn signed(key: &MasterKey, op: Op, credential: &str, who: &str, task: &str) -> Result<Redacted> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let claims = serde_json::json!({
        "iss": ISSUER, "aud": AUDIENCE, "sub": who, "credential": credential,
        "op": op.as_str(), "task": task, "iat": now, "nbf": now - 5, "exp": now + PASS_SECS,
    });
    let signer = Signer::new(key).map_err(|e| Error::internal(e.to_string()))?;
    Ok(Redacted::new(signer.sign(&claims.to_string()).to_string()))
}
