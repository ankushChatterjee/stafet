//! What a copy of the server is told at start. Every copy of one install
//! gets the same values, except `listen`.

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub listen: SocketAddr,
    /// The URL clients use, as served at `/.well-known/stafet`.
    pub public_url: String,
    /// Most connections this copy holds. Waiting requests hold none, so
    /// this bounds concurrent work, not concurrent clients.
    pub pool_size: u32,
    /// How long a request waits for a connection before it gets 429 `busy`.
    pub pool_wait: Duration,
    /// Requests a second one ID may send this copy, and how many it may
    /// save up; past that it gets 429. 0 is no limit.
    pub rate: u32,
    pub rate_burst: u32,
    /// How often the waker looks for new events when nothing kicks it.
    pub poll_every: Duration,
    /// How often each sweep runs when nothing kicks it.
    pub sweep_every: Duration,
    /// Largest request body, unless a route says otherwise.
    pub body_limit: usize,
    /// On first start, the principal the bootstrap invite is for.
    pub bootstrap_admin: String,
    /// Where the bootstrap invite is written, readable only by its owner.
    /// It is never logged.
    pub bootstrap_file: PathBuf,
    /// The master keys that seal secrets, one per line; none means no
    /// secrets, hooks or subscriptions. Never in the database.
    pub master_key_file: Option<PathBuf>,
    /// For a developer's machine: a missing master key file is made.
    pub dev: bool,
    /// PEM certificate chain and key. With both, the API speaks only TLS
    /// 1.3 with the hybrid exchange; without, plain HTTP.
    pub tls_cert_file: Option<PathBuf>,
    pub tls_key_file: Option<PathBuf>,
    /// A second address that serves only hook deliveries, the one place
    /// classical TLS is allowed.
    pub hooks_listen: Option<SocketAddr>,
    /// The identity provider people sign in with, and the client the CLI
    /// is registered as there. Its ID tokens' audience is the client ID.
    pub oidc_issuer: Option<String>,
    pub oidc_client_id: Option<String>,
    pub oidc_scopes: Vec<String>,
    /// Extra CA certificates (PEM) to trust when fetching signing keys,
    /// for a private identity provider.
    pub ca_file: Option<PathBuf>,
    /// Where files are kept: a folder, or `s3://bucket/prefix`.
    pub files: String,
    /// Where runners and the CLI reach the credential store (OpenBao). Set,
    /// this copy also starts and sets up that store.
    pub vault_url: Option<String>,
    /// The `bao` program.
    pub vault_bin: PathBuf,
}

impl Config {
    /// Defaults for everything but the database.
    pub fn new(database_url: impl Into<String>) -> Self {
        Self {
            database_url: database_url.into(),
            listen: SocketAddr::from(([127, 0, 0, 1], 7171)),
            public_url: "http://127.0.0.1:7171".into(),
            pool_size: 20,
            pool_wait: Duration::from_secs(5),
            rate: 200,
            rate_burst: 1000,
            poll_every: Duration::from_millis(200),
            sweep_every: Duration::from_millis(500),
            body_limit: 1 << 20,
            bootstrap_admin: "user:admin".into(),
            bootstrap_file: PathBuf::from("stafet-bootstrap-invite"),
            master_key_file: None,
            dev: false,
            tls_cert_file: None,
            tls_key_file: None,
            hooks_listen: None,
            oidc_issuer: None,
            oidc_client_id: None,
            oidc_scopes: ["openid", "email", "profile"].map(String::from).to_vec(),
            ca_file: None,
            files: "stafet-files".into(),
            vault_url: None,
            vault_bin: "bao".into(),
        }
    }

    /// From `STAFET_*` environment variables; `STAFET_DATABASE_URL` is required.
    pub fn from_env() -> Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let url = var("STAFET_DATABASE_URL")
            .ok_or_else(|| Error::invalid("STAFET_DATABASE_URL is not set"))?;
        let mut c = Self::new(url);
        if let Some(v) = var("STAFET_LISTEN") {
            c.listen = v
                .parse()
                .map_err(|e| Error::invalid(format!("STAFET_LISTEN {v:?}: {e}")))?;
            c.public_url = format!("http://{}", c.listen);
        }
        if let Some(v) = var("STAFET_PUBLIC_URL") {
            c.public_url = v;
        }
        if let Some(v) = var("STAFET_POOL_SIZE") {
            c.pool_size = v
                .parse()
                .map_err(|e| Error::invalid(format!("STAFET_POOL_SIZE {v:?}: {e}")))?;
        }
        if let Some(v) = var("STAFET_RATE") {
            c.rate = v
                .parse()
                .map_err(|e| Error::invalid(format!("STAFET_RATE {v:?}: {e}")))?;
            c.rate_burst = c.rate.saturating_mul(5);
        }
        if let Some(v) = var("STAFET_RATE_BURST") {
            c.rate_burst = v
                .parse()
                .map_err(|e| Error::invalid(format!("STAFET_RATE_BURST {v:?}: {e}")))?;
        }
        if let Some(v) = var("STAFET_BOOTSTRAP_ADMIN") {
            c.bootstrap_admin = v;
        }
        if let Some(v) = var("STAFET_BOOTSTRAP_FILE") {
            c.bootstrap_file = v.into();
        }
        c.master_key_file = var("STAFET_MASTER_KEY_FILE").map(PathBuf::from);
        c.dev = var("STAFET_DEV").is_some_and(|v| v != "0");
        c.tls_cert_file = var("STAFET_TLS_CERT_FILE").map(PathBuf::from);
        c.tls_key_file = var("STAFET_TLS_KEY_FILE").map(PathBuf::from);
        if let Some(v) = var("STAFET_HOOKS_LISTEN") {
            let addr = v.parse();
            c.hooks_listen =
                Some(addr.map_err(|e| Error::invalid(format!("STAFET_HOOKS_LISTEN {v:?}: {e}")))?);
        }
        c.oidc_issuer = var("STAFET_OIDC_ISSUER");
        c.oidc_client_id = var("STAFET_OIDC_CLIENT_ID");
        if let Some(v) = var("STAFET_OIDC_SCOPES") {
            c.oidc_scopes = v.split_whitespace().map(String::from).collect();
        }
        c.ca_file = var("STAFET_CA_FILE").map(PathBuf::from);
        if let Some(v) = var("STAFET_FILES") {
            c.files = v;
        }
        c.vault_url = var("STAFET_VAULT_URL").map(|u| u.trim_end_matches('/').to_owned());
        if let Some(v) = var("STAFET_VAULT_BIN") {
            c.vault_bin = v.into();
        }
        Ok(c)
    }
}
