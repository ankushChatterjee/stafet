//! Signing in: tokens, challenges, invites, API keys; service accounts and
//! runners' sessions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::Redacted;
use crate::{AgentPattern, Id, Labels, Principal, Timestamp};

/// `POST /auth/token`, by `grant`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "grant", rename_all = "snake_case", deny_unknown_fields)]
pub enum TokenRequest {
    /// A person's ID token from a configured identity provider.
    IdToken {
        id_token: Redacted,
    },
    /// A platform's token for a workload, matched by a trust rule.
    Workload {
        token: Redacted,
    },
    /// A signature over a nonce from `/auth/challenge`, by the principal's key.
    Key {
        principal: Principal,
        nonce: String,
        /// base64url ML-DSA-65 signature.
        signature: String,
    },
    Refresh {
        refresh_token: Redacted,
    },
    /// A single-use join token, and the key to register with it (an agent's
    /// or a service account's).
    Invite {
        invite: Redacted,
        #[serde(default)]
        public_key: Option<PublicJwk>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenResponse {
    pub access_token: Redacted,
    /// Seconds.
    pub expires_in: u64,
    #[serde(default)]
    pub refresh_token: Option<Redacted>,
    pub principal: Principal,
}

/// A public key in the JOSE form for ML-DSA: `{"kty": "AKP", "alg":
/// "ML-DSA-65", "pub": base64url}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicJwk {
    pub kty: String,
    pub alg: String,
    #[serde(rename = "pub")]
    pub public: String,
}

/// `POST /auth/challenge`. With a principal, a nonce for its key to sign;
/// without, a nonce for an identity provider to put in an ID token.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    #[serde(default)]
    pub principal: Option<Principal>,
}

/// The domain a key's sign-in signature is made in. The signed fields
/// follow it, newline-joined: audience, principal and nonce.
pub const AUTH_DOMAIN: &str = "stafet-auth-v1";

/// Single use: 60 seconds for a key, 10 minutes for a sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    pub nonce: String,
    pub expires_at: Timestamp,
}

/// The claim an attempt token was issued for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptInfo {
    pub task: Id,
    pub epoch: u64,
}

/// `GET /auth/whoami`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhoAmI {
    pub principal: Principal,
    #[serde(default, deserialize_with = "crate::id::lenient_session")]
    pub via: Option<Id>,
    pub attempt: Option<AttemptInfo>,
    #[serde(default)]
    pub teams: Vec<Principal>,
}

/// `POST /invites`. `ttl` in seconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InviteRequest {
    pub principal: Principal,
    pub ttl: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub token: Redacted,
    pub expires_at: Timestamp,
}

/// `POST /api-keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyRequest {
    pub principal: Principal,
    pub ttl: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: Id,
    pub principal: Principal,
    pub name: String,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

/// The key, and its token, shown once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeyCreated {
    pub key: ApiKey,
    pub token: Redacted,
}

/// `GET /api-keys?principal=`: that principal's keys, or without it the
/// caller's own and those it made.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiKeysQuery {
    #[serde(default)]
    pub principal: Option<Principal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiKeys {
    pub keys: Vec<ApiKey>,
}

/// `PUT /service-accounts/{name}`: an admin makes a service account, or
/// changes who manages it. Managers hold `manage` on `svc:NAME`: they
/// make its invites and API keys, and list and end its sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutServiceAccount {
    /// Users or teams.
    pub managers: Vec<Principal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceAccount {
    pub name: Principal,
    pub managers: Vec<Principal>,
    pub created_by: Principal,
    pub created_at: Timestamp,
    /// Whether a key is registered for it. Trust rules and API keys sign
    /// it in without one.
    pub has_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceAccounts {
    pub accounts: Vec<ServiceAccount>,
}

/// `POST /sessions`: a runner opens a session as the account it signed in
/// as. It names the agents it runs, how many tasks at once, and labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenSession {
    /// Agents, or patterns of them such as `agent:web/*`. A pattern means
    /// those the account owns at each moment, so one it registers later runs
    /// here with nothing changed on the machine.
    pub agents: Vec<AgentPattern>,
    pub slots: u32,
    #[serde(default)]
    pub labels: Labels,
    /// For each agent or pattern, the names of the credentials the runner holds for
    /// it: names only, never a value. A session claims for an agent only
    /// if its names cover the agent's `run.secrets`, and only in channels
    /// whose needs they cover.
    #[serde(default)]
    pub credentials: BTreeMap<AgentPattern, Vec<String>>,
    /// The runner can also fetch what the credential store holds for its
    /// agents: it keeps them away from its own memory and files.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fetches: bool,
}

/// A runner's session: who runs it, and whether it is still seen. It is
/// live until it is ended, or the board has not seen it for a while (a
/// claim poll or a lease renewal through it is a sighting).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: Id,
    pub account: Principal,
    /// Those it runs now: the ones it named, and the account's own that a
    /// pattern matches.
    pub agents: Vec<Principal>,
    /// The patterns it was opened with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<AgentPattern>,
    pub slots: u32,
    #[serde(default)]
    pub labels: Labels,
    /// As opened: the credential names held for each agent.
    #[serde(default)]
    pub credentials: BTreeMap<AgentPattern, Vec<String>>,
    pub started_at: Timestamp,
    pub seen_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    /// Why it ended: `stopped`, `ended by <principal>`, or `not seen`.
    #[serde(default)]
    pub ended: Option<String>,
    /// Not ended and seen recently, by the database's clock.
    pub live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sessions {
    pub sessions: Vec<Session>,
}

/// `GET /sessions`: the caller's own; `account` for a service account the
/// caller manages; `all` for an admin. Ended ones only with `ended`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionsQuery {
    #[serde(default)]
    pub account: Option<Principal>,
    #[serde(default)]
    pub all: bool,
    #[serde(default)]
    pub ended: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_request_by_grant() {
        let r: TokenRequest =
            serde_json::from_str(r#"{"grant":"refresh","refresh_token":"x"}"#).unwrap();
        assert!(matches!(r, TokenRequest::Refresh { .. }));
        assert!(
            serde_json::from_str::<TokenRequest>(
                r#"{"grant":"refresh","refresh_token":"x","y":1}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<TokenRequest>(r#"{"grant":"password"}"#).is_err());
    }
}
