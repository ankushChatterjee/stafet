//! The runner: a number of slots, each claiming a task for one of its
//! agents with a long-poll and running it to its end.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use stafet_client::{Client, KeyCredential, Retry};
use stafet_proto::api::{
    Reason,
    tasks::{ClaimRequest, ClaimResponse},
};
use tokio::sync::watch;

use crate::{
    attempt::{self, Ended},
    config::RunnerConfig,
    error::{Error, Result},
    identity,
    isolation::{self, Isolation},
    orphans::Records,
    package::{self, PackageSource},
    secrets::{self, SecretSource},
    spend::{Spend, SpendFile},
};

/// How long a stopping slot waits for a claim answer already on its way.
const LATE_CLAIM: Duration = Duration::from_millis(300);

/// The pluggable parts, each one trait. [`Parts::from_config`] picks them
/// as `runner.yaml` says; tests put their own.
pub struct Parts {
    pub packages: Box<dyn PackageSource>,
    pub isolation: Box<dyn Isolation>,
    /// Runner-local sources, by secret name. Any other secret's value is
    /// the board's.
    pub local_secrets: BTreeMap<String, Box<dyn SecretSource>>,
    pub spend: Box<dyn Spend>,
    /// Sends the secret proxy's requests. Must not follow redirects.
    pub upstream: reqwest::Client,
}

impl Parts {
    pub fn from_config(c: &RunnerConfig) -> Result<Self> {
        Ok(Self {
            packages: package::from_config(&c.packages),
            isolation: isolation::from_config(&c.isolation)?,
            local_secrets: c
                .secrets
                .iter()
                .map(|(k, v)| (k.clone(), secrets::from_config(v)))
                .collect(),
            spend: Box::new(SpendFile),
            upstream: upstream_client(&ca_files(&c.proxy.ca_files)?, &resolve(c))?,
        })
    }
}

/// The DER certificates in each PEM file.
fn ca_files(paths: &[PathBuf]) -> Result<Vec<Vec<u8>>> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    let mut out = vec![];
    for p in paths {
        let certs = CertificateDer::pem_file_iter(p)
            .and_then(|it| it.collect::<std::result::Result<Vec<_>, _>>())
            .map_err(|e| Error::config(format!("{}: {e}", p.display())))?;
        out.extend(certs.into_iter().map(|c| c.to_vec()));
    }
    Ok(out)
}

fn resolve(c: &RunnerConfig) -> Vec<(String, std::net::SocketAddr)> {
    c.proxy
        .resolve
        .iter()
        .map(|(h, a)| (h.clone(), *a))
        .collect()
}

/// HTTPS to outside APIs: the system's CAs and any `extra_roots` (DER),
/// any key exchange the far side speaks, no redirects, no decompression.
/// `resolve` pins host names to addresses, for tests.
pub fn upstream_client(
    extra_roots: &[Vec<u8>],
    resolve: &[(String, std::net::SocketAddr)],
) -> Result<reqwest::Client> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    for r in extra_roots {
        roots
            .add(r.clone().into())
            .map_err(|e| Error::config(format!("a root certificate: {e}")))?;
    }
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| Error::config(e.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let mut b = reqwest::Client::builder();
    for (host, addr) in resolve {
        b = b.resolve(host, *addr);
    }
    b.tls_backend_preconfigured(tls)
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| Error::config(format!("the proxy's HTTP client: {e}")))
}

pub struct Runner {
    pub(crate) cfg: RunnerConfig,
    /// Signed in as the runner.
    pub(crate) board: Client,
    pub(crate) key: KeyCredential,
    pub(crate) parts: Parts,
    pub(crate) records: Records,
    pub(crate) stafet_bin: PathBuf,
}

impl Runner {
    pub fn new(cfg: RunnerConfig, key: KeyCredential, parts: Parts) -> Result<Arc<Self>> {
        let board = Client::builder(&cfg.url)
            .credential(key.clone())
            .insecure_http(cfg.insecure_http)
            .build()?;
        Self::with_client(cfg, board, key, parts)
    }

    /// With a client made elsewhere, such as one that trusts a test CA.
    pub fn with_client(
        cfg: RunnerConfig,
        board: Client,
        key: KeyCredential,
        parts: Parts,
    ) -> Result<Arc<Self>> {
        let stafet_bin = match &cfg.stafet_bin {
            Some(p) => p.clone(),
            None => std::env::current_exe()?,
        };
        std::fs::create_dir_all(&cfg.work_dir)?;
        Ok(Arc::new(Self {
            records: Records::new(&cfg.state_dir),
            cfg,
            board,
            key,
            parts,
            stafet_bin,
        }))
    }

    /// From `runner.yaml`: the key in the state folder, the parts it names.
    pub fn from_config(cfg: RunnerConfig) -> Result<Arc<Self>> {
        let key = identity::load_or_create_key(&cfg.state_dir)?;
        let key = KeyCredential::new(cfg.name.clone(), key);
        let parts = Parts::from_config(&cfg)?;
        Self::new(cfg, key, parts)
    }

    pub fn client(&self) -> &Client {
        &self.board
    }

    /// Stops what an earlier run left behind, then runs every slot until
    /// `stop` turns true and the running attempts have drained.
    pub async fn run(self: Arc<Self>, stop: watch::Receiver<bool>) -> Result<()> {
        self.records.clean_up(self.cfg.timing.kill_grace()).await;
        let slots: Vec<_> = (0..self.cfg.slots)
            .map(|_| tokio::spawn(self.clone().slot(stop.clone())))
            .collect();
        for s in slots {
            s.await
                .map_err(|e| Error::Start(format!("a slot failed: {e}")))?;
        }
        Ok(())
    }

    async fn slot(self: Arc<Self>, stop: watch::Receiver<bool>) {
        let backoff = Retry::default();
        let mut failures = 0;
        let req = ClaimRequest {
            agents: self.cfg.agents.clone(),
            wait: Some(self.cfg.timing.claim_wait),
            ..Default::default()
        };
        while !*stop.borrow() {
            let tasks = self.board.tasks();
            let claim = tasks.claim(&req);
            tokio::pin!(claim);
            let mut s = stop.clone();
            let stopping = async move {
                let _ = s.wait_for(|v| *v).await;
            };
            let answer = tokio::select! {
                r = &mut claim => r,
                () = stopping => {
                    // Dropping the request ends the board's wait before it
                    // claims anything. A claim it made just before is
                    // already on its way: take it, to give it back below.
                    match tokio::time::timeout(LATE_CLAIM, &mut claim).await {
                        Ok(r) => r,
                        Err(_) => break,
                    }
                }
            };
            match answer {
                Ok(ClaimResponse {
                    task: Some(task),
                    token: Some(token),
                    agent: Some(agent),
                }) => {
                    failures = 0;
                    if *stop.borrow() {
                        self.give_back(&task.id, token).await;
                        break;
                    }
                    attempt::run(self.clone(), task, token, agent, stop.clone()).await;
                }
                Ok(_) => failures = 0,
                Err(_) if *stop.borrow() => break,
                Err(e) => {
                    failures += 1;
                    tracing::warn!(error = %e, "claim failed");
                    let mut s = stop.clone();
                    tokio::select! {
                        _ = tokio::time::sleep(backoff.delay(failures)) => {}
                        _ = s.changed() => {}
                    }
                }
            }
        }
    }

    async fn give_back(&self, id: &stafet_proto::Id, token: stafet_proto::api::Redacted) {
        let c = self
            .board
            .with_credential(Arc::new(stafet_client::StaticToken::from(token)));
        let why = Reason {
            reason: Some("the runner is stopping".into()),
        };
        if let Err(e) = c.tasks().release(id, &why).await {
            tracing::warn!(error = %e, "could not release a claim made while stopping");
        }
    }
}

/// Runs one claim; for a caller with its own loop, such as `stafet agents run`.
pub async fn run_claim(rt: Arc<Runner>, claim: ClaimResponse) -> Option<Ended> {
    let (_tx, rx) = watch::channel(false);
    match claim {
        ClaimResponse {
            task: Some(t),
            token: Some(k),
            agent: Some(a),
        } => Some(attempt::run(rt, t, k, a, rx).await),
        _ => None,
    }
}
