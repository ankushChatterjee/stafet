use stafet_proto::{
    Id, Principal,
    api::{
        identity::{
            ApiKeyCreated, ApiKeyRequest, ApiKeys as KeyList, Challenge, ChallengeRequest, Invite,
            InviteRequest, Runner, RunnerRequest, Runners as RunnerList, TokenRequest,
            TokenResponse, WhoAmI,
        },
        routes,
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// Signing in and out.
pub struct Auth<'a>(pub(crate) &'a Client);

impl Auth<'_> {
    /// Exchanges a proof for a token. Never repeated once sent: a refresh
    /// token used twice revokes its login.
    pub async fn token(&self, r: &TokenRequest) -> Result<TokenResponse> {
        let call = Call::post(routes::AUTH_TOKEN).anonymous().once().json(r)?;
        self.0.json(call).await
    }

    /// A nonce: for `principal`'s key to sign, or without one, for an
    /// identity provider to put in an ID token.
    pub async fn challenge(&self, principal: Option<&Principal>) -> Result<Challenge> {
        let body = ChallengeRequest {
            principal: principal.cloned(),
        };
        let call = Call::post(routes::AUTH_CHALLENGE).anonymous().json(&body)?;
        self.0.json(call).await
    }

    /// Ends the caller's token.
    pub async fn revoke(&self) -> Result<()> {
        let call = Call::post(routes::AUTH_REVOKE).json(&serde_json::json!({}))?;
        self.0.empty(call).await
    }

    pub async fn whoami(&self) -> Result<WhoAmI> {
        self.0.json(Call::get(routes::AUTH_WHOAMI)).await
    }
}

/// Single-use join tokens.
pub struct Invites<'a>(pub(crate) &'a Client);

impl Invites<'_> {
    pub async fn create(&self, r: &InviteRequest) -> Result<Invite> {
        self.0.json(Call::post(routes::INVITES).json(r)?).await
    }
}

/// Named, expiring keys, shown once.
pub struct ApiKeys<'a>(pub(crate) &'a Client);

impl ApiKeys<'_> {
    pub async fn create(&self, r: &ApiKeyRequest) -> Result<ApiKeyCreated> {
        self.0.json(Call::post(routes::API_KEYS).json(r)?).await
    }

    pub async fn list(&self) -> Result<KeyList> {
        self.0.json(Call::get(routes::API_KEYS)).await
    }

    pub async fn delete(&self, id: &Id) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::API_KEY, &[&id.to_string()])))
            .await
    }
}

/// Machines that run agents.
pub struct Runners<'a>(pub(crate) &'a Client);

impl Runners<'_> {
    pub async fn register(&self, r: &RunnerRequest) -> Result<Runner> {
        self.0.json(Call::post(routes::RUNNERS).json(r)?).await
    }

    pub async fn list(&self) -> Result<RunnerList> {
        self.0.json(Call::get(routes::RUNNERS)).await
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::RUNNER, &[name])))
            .await
    }
}
