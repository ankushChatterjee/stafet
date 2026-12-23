use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stafet_proto::{
    Principal,
    api::{
        Redacted,
        credentials::{
            AskPasses, CredentialList, CredentialUses, Pass, Passes, PutCredential, Recorded,
            ReportUses, UsesQuery,
        },
        routes,
    },
};

use crate::{
    Client, Retry,
    client::{Call, route},
    error::{Error, Result, retryable_status, transport},
};

/// How long to wait for a store that is starting again.
const AWAY: Duration = Duration::from_secs(60);

/// Credentials: what the store beside the board keeps, and the audit of
/// use. A value goes between the caller and the store, never the board.
pub struct Credentials<'a>(pub(crate) &'a Client);

impl Credentials<'_> {
    /// The runner's report, for the account whose session ran the uses.
    pub async fn report(&self, r: &ReportUses) -> Result<Recorded> {
        self.0
            .json(Call::post(routes::CREDENTIAL_USES).json(r)?)
            .await
    }

    pub async fn uses(&self, q: &UsesQuery) -> Result<CredentialUses> {
        self.0
            .json(Call::get(routes::CREDENTIAL_USES).query(q)?)
            .await
    }

    pub async fn list(&self) -> Result<CredentialList> {
        self.0.json(Call::get(routes::CREDENTIALS)).await
    }

    /// Says what the credential is, then gives the store its value. `owner`
    /// is a service account the caller manages, or `None` for its own. A
    /// store that is away is waited for, up to a minute.
    pub async fn set(
        &self,
        owner: Option<&Principal>,
        name: &str,
        p: &PutCredential,
        value: &Redacted,
    ) -> Result<()> {
        let body = json!({ "data": { "value": value.expose() } });
        let until = Instant::now() + AWAY;
        let backoff = Retry::default();
        let mut tries = 0;
        loop {
            // Asked for again each time: a pass is good for a minute.
            let call = Call::put(route(routes::CREDENTIAL, &[name])).query(&Of { owner })?;
            let pass: Pass = self.0.json(call.json(p)?).await?;
            let post = reqwest::Method::POST;
            match self.store(&pass, "write", post, Some(body.clone())).await {
                Err(Error::Store(_)) if Instant::now() < until => {
                    tries += 1;
                    tokio::time::sleep(backoff.delay(tries)).await;
                }
                r => return r.map(drop),
            }
        }
    }

    /// Forgets it. The server has the store remove the value.
    pub async fn remove(&self, owner: Option<&Principal>, name: &str) -> Result<()> {
        let call = Call::delete(route(routes::CREDENTIAL, &[name])).query(&Of { owner })?;
        self.0.empty(call).await
    }

    pub async fn passes(&self, q: &AskPasses) -> Result<Passes> {
        self.0
            .json(Call::post(routes::CREDENTIAL_PASSES).json(q)?)
            .await
    }

    /// The value a pass opens.
    pub async fn read(&self, pass: &Pass) -> Result<Redacted> {
        let v = self.store(pass, "read", reqwest::Method::GET, None).await?;
        v["data"]["data"]["value"]
            .as_str()
            .map(Redacted::new)
            .ok_or_else(|| Error::config(format!("the store has no value for {}", pass.credential)))
    }

    /// Signs in to the store with the pass and makes one request there.
    async fn store(
        &self,
        pass: &Pass,
        role: &str,
        method: reqwest::Method,
        body: Option<Value>,
    ) -> Result<Value> {
        let base = pass.url.trim_end_matches('/');
        let login = json!({ "role": role, "jwt": pass.pass.expose() });
        let r = self.0.http().post(format!("{base}/v1/auth/stafet/login"));
        let v = answer(with(r, &login)).await?;
        let token = v["auth"]["client_token"].as_str().unwrap_or_default();
        let url = format!("{base}/v1/credentials/data/{}", pass.id);
        let mut r = self
            .0
            .http()
            .request(method, url)
            .header("X-Vault-Token", token);
        if let Some(b) = body {
            r = with(r, &b);
        }
        answer(r).await
    }
}

#[derive(serde::Serialize)]
struct Of<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<&'a Principal>,
}

fn with(r: reqwest::RequestBuilder, body: &Value) -> reqwest::RequestBuilder {
    r.header("content-type", "application/json")
        .body(body.to_string())
}

/// The store's answer. A refusal says its status and reasons, which hold
/// no value.
async fn answer(r: reqwest::RequestBuilder) -> Result<Value> {
    let r = r
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| Error::Store(transport(&e).to_string()))?;
    let status = r.status();
    let text = r
        .text()
        .await
        .map_err(|e| Error::Store(transport(&e).to_string()))?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status.is_success() {
        Ok(v)
    } else if status.is_redirection() || retryable_status(status.as_u16()) {
        // A redirect: another copy of the store is taking over.
        Err(Error::Store(status.to_string()))
    } else if status == reqwest::StatusCode::NOT_FOUND {
        // The board has its name before the store has its value: whoever is
        // setting it is about to finish, or has been told to try again.
        Err(Error::Store("it holds no value for this one yet".into()))
    } else {
        Err(Error::config(format!(
            "the credential store refused: {status} {}",
            v["errors"]
        )))
    }
}
