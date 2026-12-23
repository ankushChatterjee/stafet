//! The runner: a number of slots, each claiming a task for one of its
//! agents with a long-poll and running it to its end.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use stafet_client::{Client, Retry};
use stafet_proto::{
    ErrorCode, Id,
    api::{
        Reason,
        identity::OpenSession,
        tasks::{ClaimRequest, ClaimResponse},
    },
};
use tokio::sync::watch;

use crate::{
    attempt::{self, Ended},
    audit::Audit,
    config::{Agents, RunnerConfig},
    credentials::{self, ValueSource},
    error::{Error, Result},
    isolation::{self, Isolation},
    orphans::Records,
    package::{self, PackageSource},
    spend::{Spend, SpendFile},
};

/// How long a stopping slot waits for a claim answer already on its way.
const LATE_CLAIM: Duration = Duration::from_millis(300);

/// The pluggable parts, each one trait. [`Parts::from_config`] picks them
/// as `runner.yaml` says; tests put their own.
pub struct Parts {
    pub packages: Box<dyn PackageSource>,
    pub isolation: Box<dyn Isolation>,
    /// Where each credential's value comes from, by name.
    pub sources: BTreeMap<String, Box<dyn ValueSource>>,
    pub spend: Box<dyn Spend>,
    /// Sends the secret proxy's requests. Must not follow redirects.
    pub upstream: reqwest::Client,
}

impl Parts {
    pub fn from_config(c: &RunnerConfig) -> Result<Self> {
        Ok(Self {
            packages: package::from_config(&c.packages),
            isolation: isolation::from_config(&c.isolation, stafet_bin(c)?)?,
            sources: credentials::sources(&c.credentials),
            spend: Box::new(SpendFile),
            upstream: upstream_client(&ca_files(&c.proxy.ca_files)?, &resolve(c))?,
        })
    }
}

fn stafet_bin(c: &RunnerConfig) -> Result<PathBuf> {
    Ok(match &c.stafet_bin {
        Some(p) => p.clone(),
        None => std::env::current_exe()?,
    })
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
    /// Signed in as the account the runner runs as: a person, or a
    /// service account.
    pub(crate) board: Client,
    pub(crate) parts: Parts,
    pub(crate) records: Records,
    /// Reports of credential use, queued for the board.
    pub(crate) audit: Arc<Audit>,
    pub(crate) stafet_bin: PathBuf,
    /// The open session. Replaced if the board ends it while the runner
    /// still runs (see [`Runner::reopen`]).
    session: tokio::sync::Mutex<Option<Id>>,
}

impl Runner {
    /// A runner for the account `board` is signed in as.
    pub fn new(cfg: RunnerConfig, board: Client, parts: Parts) -> Result<Arc<Self>> {
        let stafet_bin = stafet_bin(&cfg)?;
        std::fs::create_dir_all(&cfg.work_dir)?;
        std::fs::create_dir_all(&cfg.state_dir)?;
        Ok(Arc::new(Self {
            records: Records::new(&cfg.state_dir),
            audit: Audit::new(board.clone()),
            cfg,
            board,
            parts,
            stafet_bin,
            session: tokio::sync::Mutex::new(None),
        }))
    }

    /// From `runner.yaml`: the parts it names, on the account's client.
    pub fn from_config(cfg: RunnerConfig, board: Client) -> Result<Arc<Self>> {
        let parts = Parts::from_config(&cfg)?;
        Self::new(cfg, board, parts)
    }

    pub fn client(&self) -> &Client {
        &self.board
    }

    /// The open session's ID, once the runner has started.
    pub async fn session(&self) -> Option<Id> {
        *self.session.lock().await
    }

    /// Whether this runner takes credentials from the store: only where the
    /// agent cannot reach the runner that holds them.
    pub(crate) fn fetches(&self) -> bool {
        self.parts.isolation.kind().is_isolated()
    }

    /// Refuses to start for an agent whose declared credentials this config
    /// does not hold for it: the board would never give the session a task
    /// of that agent, and saying so now beats an idle runner. An agent not
    /// applied yet is passed; the board checks again at every claim.
    async fn check_agents(&self) -> Result<()> {
        for agent in self.cfg.agents.named() {
            let decl = match self.board.agents().get(agent).await {
                Ok(a) => a,
                Err(e) if e.code() == Some(ErrorCode::NotFound) => continue,
                Err(e) => return Err(e.into()),
            };
            let wanted = decl.run.map(|r| r.secrets).unwrap_or_default();
            let mut missing = credentials::unfilled(&self.cfg.credentials, agent, &wanted);
            if !missing.is_empty() && self.fetches() {
                let stored = self.board.credentials().list().await?.credentials;
                missing.retain(|m| {
                    !stored
                        .iter()
                        .any(|c| c.name == *m && c.used_by.contains(agent))
                });
            }
            if !missing.is_empty() {
                return Err(Error::config(format!(
                    "{agent} needs the credentials {}, which neither runner.yaml nor the \
                     board's store gives it (two shared ones of the same name count as none); add them with `stafet credentials set` (the \
                     runner needs an `isolation` other than none to use those), or under \
                     `credentials:`, or take it out of `agents:`",
                    missing.join(", ")
                )));
            }
        }
        Ok(())
    }

    /// Opens a session: the agents, slots and labels it runs with. This
    /// machine's name is the `host` label unless the config sets one.
    async fn open_session(&self) -> Result<Id> {
        let mut labels = self.cfg.labels.clone();
        labels
            .entry("host".into())
            .or_insert_with(|| hostname().unwrap_or_else(|| "unknown".into()));
        let req = OpenSession {
            agents: self.cfg.agents.named().to_vec(),
            all_agents: self.cfg.agents == Agents::All,
            slots: self.cfg.slots,
            labels,
            credentials: credentials::stated(&self.cfg),
            fetches: self.fetches(),
        };
        let s = self.board.sessions().open(&req).await?;
        Ok(s.id)
    }

    /// Opens a new session if the one the board ended is still the
    /// current one; another slot may have done it already. Answers the
    /// session to use.
    async fn reopen(&self, ended: Id) -> Result<Id> {
        let mut cur = self.session.lock().await;
        if *cur == Some(ended) || cur.is_none() {
            let id = self.open_session().await?;
            tracing::warn!(%id, "the board ended the session; opened another");
            *cur = Some(id);
        }
        cur.ok_or_else(|| Error::Start("no session".into()))
    }

    /// Stops what an earlier run left behind, opens the session, and runs
    /// every slot until `stop` turns true and the running attempts have
    /// drained. Then ends the session.
    pub async fn run(self: Arc<Self>, stop: watch::Receiver<bool>) -> Result<()> {
        self.records.clean_up(self.cfg.timing.kill_grace()).await;
        self.check_agents().await?;
        let id = self.open_session().await?;
        *self.session.lock().await = Some(id);
        let (done, audit_stop) = watch::channel(false);
        let audit = tokio::spawn(self.audit.clone().run(audit_stop));
        let slots: Vec<_> = (0..self.cfg.slots)
            .map(|_| tokio::spawn(self.clone().slot(stop.clone())))
            .collect();
        let mut failed = None;
        for s in slots {
            if let Err(e) = s.await {
                failed = Some(Error::Start(format!("a slot failed: {e}")));
            }
        }
        // What the attempts reported goes before the session ends.
        let _ = done.send(true);
        let _ = audit.await;
        // Last, so what ran was held through a live session to its end.
        if let Some(id) = self.session().await
            && let Err(e) = self.board.sessions().end(&id).await
        {
            tracing::warn!(error = %e, "could not end the session; the board will in time");
        }
        failed.map_or(Ok(()), Err)
    }

    async fn slot(self: Arc<Self>, stop: watch::Receiver<bool>) {
        let backoff = Retry::default();
        let mut failures = 0;
        while !*stop.borrow() {
            let Some(session) = self.session().await else {
                break;
            };
            let req = ClaimRequest {
                agents: self.cfg.agents.named().to_vec(),
                session: Some(session),
                wait: Some(self.cfg.timing.claim_wait),
                ..Default::default()
            };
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
                    channel,
                    // The thread it reads marks each message with this.
                    words: _,
                }) => {
                    failures = 0;
                    if *stop.borrow() {
                        self.give_back(&task.id, token).await;
                        break;
                    }
                    attempt::run(self.clone(), task, token, agent, channel, stop.clone()).await;
                }
                Ok(_) => failures = 0,
                Err(_) if *stop.borrow() => break,
                Err(e) if e.code() == Some(ErrorCode::SessionEnded) => {
                    // Ended by someone, or not seen for a while and then
                    // ended on purpose: a new one carries on.
                    if let Err(e) = self.reopen(session).await {
                        failures += 1;
                        tracing::warn!(error = %e, "could not open a new session");
                        tokio::time::sleep(backoff.delay(failures)).await;
                    }
                }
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
            channel,
            words: _,
        } => Some(attempt::run(rt, t, k, a, channel, rx).await),
        _ => None,
    }
}

/// This machine's name, if it says.
fn hostname() -> Option<String> {
    let name = nix::unistd::gethostname()
        .ok()?
        .to_string_lossy()
        .trim()
        .to_owned();
    (!name.is_empty()).then_some(name)
}
