//! Checking tokens signed by identity providers and workload platforms:
//! the server's one outbound call. Signing keys are fetched over HTTPS
//! from the issuer's discovery document, with size and time limits, and
//! cached per issuer for the life of the process. A key ID not seen causes
//! one refetch, at most once a minute.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Map, Value};
use stafet_crypto::jws::{self, Alg, Compact, Key};
use stafet_kernel::{Config, Error, Result};

/// Claims, as the token has them.
pub type Claims = Map<String, Value>;

/// Seconds of clock difference allowed for `exp`, `nbf` and `iat`.
const LEEWAY: i64 = 60;
/// Keys are fetched again after this, even when every key ID is known.
const FRESH: Duration = Duration::from_secs(3600);
/// At most one refetch for an unknown key ID per issuer in this time.
const REFETCH: Duration = Duration::from_secs(60);
const MAX_DISCOVERY: usize = 64 * 1024;
const MAX_JWKS: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

fn refused(why: &str) -> Error {
    Error::unauthenticated(format!("the token was refused: {why}"))
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default)]
    crit: Option<Value>,
}

/// The issuer a token claims, read before its signature is checked, to
/// pick the trust rules that could apply. Nothing else is trusted from it.
pub fn peek_issuer(token: &str) -> Result<String> {
    let c = Compact::parse(token).map_err(|_| refused("it is not a signed JWT"))?;
    let claims: Claims =
        serde_json::from_slice(&c.payload).map_err(|_| refused("its claims are not JSON"))?;
    match claims.get("iss") {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(refused("it names no issuer")),
    }
}

/// Checks a token from `issuer`: the signature by one of its current keys,
/// under an accepted algorithm; the issuer; and expiry, not-before and
/// issued-at against `now` (the database's clock, in Unix seconds). The
/// audience and nonce are the caller's to check.
pub async fn verify(config: &Config, issuer: &str, token: &str, now: i64) -> Result<Claims> {
    let c = Compact::parse(token).map_err(|_| refused("it is not a signed JWT"))?;
    let h: Header =
        serde_json::from_slice(&c.header).map_err(|_| refused("its header is not JSON"))?;
    if h.crit.is_some() {
        return Err(refused("it has critical extensions"));
    }
    let alg: Alg = h
        .alg
        .parse()
        .map_err(|_| refused("its algorithm is not accepted"))?;
    let keys = keys(config, issuer, h.kid.as_deref()).await?;
    let signed = keys.iter().any(|k| {
        (h.kid.is_none() || k.kid == h.kid)
            && k.alg.as_deref().is_none_or(|a| a == alg.as_str())
            && jws::verify(alg, &k.key, &c.signing_input, &c.signature).is_ok()
    });
    if !signed {
        return Err(refused("no key of its issuer signed it"));
    }
    let claims: Claims =
        serde_json::from_slice(&c.payload).map_err(|_| refused("its claims are not JSON"))?;
    if claims.get("iss").and_then(Value::as_str) != Some(issuer) {
        return Err(refused("it is from another issuer"));
    }
    let time = |k: &str| claims.get(k).and_then(Value::as_i64);
    match time("exp") {
        Some(exp) if exp + LEEWAY > now => {}
        Some(_) => return Err(refused("it has expired")),
        None => return Err(refused("it has no expiry")),
    }
    if time("nbf").is_some_and(|nbf| nbf - LEEWAY > now) {
        return Err(refused("it is not valid yet"));
    }
    if time("iat").is_some_and(|iat| iat - LEEWAY > now) {
        return Err(refused("it was issued in the future"));
    }
    Ok(claims)
}

/// Whether `aud` is or contains `audience`. With several audiences, the
/// authorized party, if named, must be this audience too.
pub fn audience_ok(claims: &Claims, audience: &str) -> bool {
    match claims.get("aud") {
        Some(Value::String(a)) => a == audience,
        Some(Value::Array(all)) => {
            all.iter().any(|a| a.as_str() == Some(audience))
                && (all.len() == 1
                    || claims
                        .get("azp")
                        .is_none_or(|azp| azp.as_str() == Some(audience)))
        }
        _ => false,
    }
}

/// What the CLI needs to know about the configured provider.
pub struct Provider {
    pub device: bool,
    /// Where the web page trades its code for tokens, if it is https.
    pub token_endpoint: Option<String>,
}

/// The provider's discovery document, fetched once and kept.
pub async fn provider(config: &Config, issuer: &str) -> Result<Provider> {
    let entry = REGISTRY.issuer(issuer);
    let mut e = entry.lock().await;
    if e.discovery.is_none() {
        e.discovery = Some(discover(&REGISTRY.client(config)?, issuer).await?);
    }
    Ok(Provider {
        device: e.discovery.as_ref().is_some_and(|d| d.device),
        token_endpoint: e.discovery.as_ref().and_then(|d| d.token_endpoint.clone()),
    })
}

struct Jwk {
    kid: Option<String>,
    alg: Option<String>,
    key: Key,
}

struct Discovery {
    jwks_uri: String,
    device: bool,
    token_endpoint: Option<String>,
}

#[derive(Default)]
struct IssuerKeys {
    discovery: Option<Discovery>,
    keys: Arc<Vec<Jwk>>,
    fetched: Option<Instant>,
}

/// Every issuer's keys in this process. Keys are a property of the issuer,
/// not of a server, so one cache serves every copy in the process.
struct Registry {
    issuers: Mutex<HashMap<String, Arc<tokio::sync::Mutex<IssuerKeys>>>>,
    clients: Mutex<HashMap<Option<PathBuf>, reqwest::Client>>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| Registry {
    issuers: Mutex::new(HashMap::new()),
    clients: Mutex::new(HashMap::new()),
});

impl Registry {
    fn issuer(&self, issuer: &str) -> Arc<tokio::sync::Mutex<IssuerKeys>> {
        let mut all = self.issuers.lock().unwrap_or_else(|e| e.into_inner());
        all.entry(issuer.to_owned()).or_default().clone()
    }

    /// HTTPS only, no redirects, short timeouts, and the operator's extra
    /// CAs. Classical TLS is allowed: providers choose their own.
    fn client(&self, config: &Config) -> Result<reqwest::Client> {
        let mut all = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = all.get(&config.ca_file) {
            return Ok(c.clone());
        }
        let mut b = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .connect_timeout(TIMEOUT)
            .user_agent(concat!("stafet/", env!("CARGO_PKG_VERSION")));
        if let Some(path) = &config.ca_file {
            let pem = std::fs::read(path)
                .map_err(|e| Error::internal(format!("read {}: {e}", path.display())))?;
            let certs = reqwest::Certificate::from_pem_bundle(&pem)
                .map_err(|e| Error::internal(format!("{}: {e}", path.display())))?;
            b = b.tls_certs_merge(certs);
        }
        let c = b
            .build()
            .map_err(|e| Error::internal(format!("http client: {e}")))?;
        all.insert(config.ca_file.clone(), c.clone());
        Ok(c)
    }
}

/// The issuer's current keys, fetched if they are stale or if `kid` is
/// unknown and the last fetch was over a minute ago.
async fn keys(config: &Config, issuer: &str, kid: Option<&str>) -> Result<Arc<Vec<Jwk>>> {
    if !issuer.starts_with("https://") {
        return Err(refused("its issuer is not an https URL"));
    }
    let entry = REGISTRY.issuer(issuer);
    let mut e = entry.lock().await;
    let age = e.fetched.map(|t| t.elapsed());
    let known = kid.is_none_or(|kid| e.keys.iter().any(|k| k.kid.as_deref() == Some(kid)));
    let stale = age.is_none_or(|a| a >= FRESH);
    let may_refetch = age.is_none_or(|a| a >= REFETCH);
    if stale || (!known && may_refetch) {
        let client = REGISTRY.client(config)?;
        if e.discovery.is_none() {
            e.discovery = Some(discover(&client, issuer).await?);
        }
        let uri = e.discovery.as_ref().map(|d| d.jwks_uri.clone());
        e.fetched = Some(Instant::now());
        match fetch_keys(&client, &uri.unwrap_or_default()).await {
            Ok(keys) => e.keys = Arc::new(keys),
            // Keep the old keys: a provider's blip should not sign everyone out.
            Err(err) if !e.keys.is_empty() => {
                tracing::warn!(issuer, error = %err, "could not refetch signing keys");
            }
            Err(err) => return Err(err),
        }
    }
    Ok(e.keys.clone())
}

async fn discover(client: &reqwest::Client, issuer: &str) -> Result<Discovery> {
    let url = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    let doc = get_json(client, &url, MAX_DISCOVERY).await?;
    if doc.get("issuer").and_then(Value::as_str) != Some(issuer) {
        return Err(unreachable(
            issuer,
            "its discovery document names another issuer",
        ));
    }
    let jwks_uri = doc
        .get("jwks_uri")
        .and_then(Value::as_str)
        .filter(|u| u.starts_with("https://"))
        .ok_or_else(|| unreachable(issuer, "it has no https jwks_uri"))?
        .to_owned();
    Ok(Discovery {
        jwks_uri,
        device: doc.get("device_authorization_endpoint").is_some(),
        token_endpoint: doc
            .get("token_endpoint")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://"))
            .map(str::to_owned),
    })
}

fn unreachable(issuer: &str, why: &str) -> Error {
    tracing::warn!(issuer, why, "identity provider");
    Error::unauthenticated(format!(
        "the token was refused: its issuer's keys could not be read ({why})"
    ))
}

async fn fetch_keys(client: &reqwest::Client, uri: &str) -> Result<Vec<Jwk>> {
    let doc = get_json(client, uri, MAX_JWKS).await?;
    let keys = doc
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| unreachable(uri, "the key set has no keys"))?;
    // Keys of kinds we do not accept, or for encryption, are skipped.
    Ok(keys
        .iter()
        .filter(|k| {
            k.get("use")
                .and_then(Value::as_str)
                .is_none_or(|u| u == "sig")
        })
        .filter_map(|k| {
            let get = |name: &str| k.get(name).and_then(Value::as_str);
            Some(Jwk {
                kid: get("kid").map(String::from),
                alg: get("alg").map(String::from),
                key: Key::from_jwk(get).ok()?,
            })
        })
        .collect())
}

/// GETs JSON, refusing anything but a 200 of at most `max` bytes.
async fn get_json(client: &reqwest::Client, url: &str, max: usize) -> Result<Value> {
    let fail = |why: String| unreachable(url, &why);
    let mut res = client
        .get(url)
        .send()
        .await
        .map_err(|e| fail(format!("fetch: {e}")))?;
    if res.status() != reqwest::StatusCode::OK {
        return Err(fail(format!("status {}", res.status())));
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| fail(format!("read: {e}")))? {
        if body.len() + chunk.len() > max {
            return Err(fail(format!("larger than {max} bytes")));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| fail("not JSON".into()))
}
