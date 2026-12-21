use stafet_proto::{
    Id, Principal,
    api::{
        identity::{
            ApiKeyCreated, ApiKeyRequest, ApiKeys as KeyList, Challenge, ChallengeRequest, Invite,
            InviteRequest, OpenSession, PutServiceAccount, ServiceAccount,
            ServiceAccounts as AccountList, Session, Sessions as SessionList, SessionsQuery,
            TokenRequest, TokenResponse, WhoAmI,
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

/// Service accounts: admins make them, their managers run them.
pub struct ServiceAccounts<'a>(pub(crate) &'a Client);

impl ServiceAccounts<'_> {
    /// Makes one, or sets who manages it. `name` is the bare name.
    pub async fn put(&self, name: &str, r: &PutServiceAccount) -> Result<ServiceAccount> {
        let path = route(routes::SERVICE_ACCOUNT, &[name]);
        self.0.json(Call::put(path).json(r)?).await
    }

    pub async fn get(&self, name: &str) -> Result<ServiceAccount> {
        let path = route(routes::SERVICE_ACCOUNT, &[name]);
        self.0.json(Call::get(path)).await
    }

    pub async fn list(&self) -> Result<AccountList> {
        self.0.json(Call::get(routes::SERVICE_ACCOUNTS)).await
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        let path = route(routes::SERVICE_ACCOUNT, &[name]);
        self.0.empty(Call::delete(path)).await
    }
}

/// A runner's sessions: opened by its account, kept alive by its claim
/// polls and renewals.
pub struct Sessions<'a>(pub(crate) &'a Client);

impl Sessions<'_> {
    pub async fn open(&self, r: &OpenSession) -> Result<Session> {
        self.0.json(Call::post(routes::SESSIONS).json(r)?).await
    }

    pub async fn list(&self, q: &SessionsQuery) -> Result<SessionList> {
        self.0.json(Call::get(routes::SESSIONS).query(q)?).await
    }

    pub async fn get(&self, id: &Id) -> Result<Session> {
        let path = route(routes::SESSION, &[&id.to_string()]);
        self.0.json(Call::get(path)).await
    }

    /// Ends it, and with it the attempt tokens held through it.
    pub async fn end(&self, id: &Id) -> Result<()> {
        let path = route(routes::SESSION, &[&id.to_string()]);
        self.0.empty(Call::delete(path)).await
    }
}
