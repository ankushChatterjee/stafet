//! Runs the store as a child of this copy, and starts it again if it dies.

use std::{
    net::{IpAddr, SocketAddr},
    process::Stdio,
    time::Duration,
};

use reqwest::Url;
use serde_json::{Value, json};
use stafet_crypto::{keyring::Keyring, pass};
use stafet_kernel::{Config, Ctx, Error, Result};

use super::setup::{self, Store};

const PORT: u16 = 7173;
/// How long it has to answer once started.
const START: Duration = Duration::from_secs(60);
/// How long it has to stop when asked.
const STOP: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(2);
/// How often the values of removed credentials are removed.
const SWEEP: Duration = Duration::from_secs(5);

/// Where it listens, whether this copy's certificate serves it, and how
/// this copy reaches it.
fn address(c: &Config, public: &str) -> Result<(SocketAddr, bool, String)> {
    let u = Url::parse(public)
        .map_err(|e| Error::invalid(format!("STAFET_VAULT_URL {public:?}: {e}")))?;
    let tls = u.scheme() == "https" && c.tls_cert_file.is_some();
    // Behind a proxy that ends TLS, its port is the proxy's.
    let port = if u.scheme() == "https" && !tls {
        PORT
    } else {
        u.port().unwrap_or(PORT)
    };
    let listen = SocketAddr::new(c.listen.ip(), port);
    let near = if tls {
        public.to_owned()
    } else if listen.ip().is_unspecified() {
        format!("http://127.0.0.1:{port}")
    } else {
        format!("http://{listen}")
    };
    Ok((listen, tls, near))
}

/// The address other copies reach this one at. One that listens on every
/// address is known by the one it uses towards the database they share.
fn seen_as(listen: IpAddr, database: &str) -> IpAddr {
    if !listen.is_unspecified() {
        return listen;
    }
    let near = || {
        let u = Url::parse(database).ok()?;
        let host = u.host_str()?.trim_matches(['[', ']']);
        // Connecting a datagram socket sends nothing: it picks the route.
        let any = if host.contains(':') {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let s = std::net::UdpSocket::bind(any).ok()?;
        s.connect((host, u.port().unwrap_or(5432))).ok()?;
        Some(s.local_addr().ok()?.ip())
    };
    near().unwrap_or(IpAddr::from([127, 0, 0, 1]))
}

fn config(c: &Config, ring: &Keyring, public: &str) -> Result<String> {
    let (listen, tls, _) = address(c, public)?;
    let mut tcp = json!({ "address": listen.to_string(), "tls_disable": !tls });
    if let (true, Some(cert), Some(key)) = (tls, &c.tls_cert_file, &c.tls_key_file) {
        tcp["tls_cert_file"] = json!(cert);
        tcp["tls_key_file"] = json!(key);
        tcp["tls_min_version"] = json!("tls13");
    }
    let ids: Vec<&str> = ring.all().iter().map(|k| k.id()).collect();
    let mut seal = json!({ "current_key_id": ids[0], "current_key": "env://STAFET_SEAL_KEY" });
    if let Some(old) = ids.get(1) {
        seal["previous_key_id"] = json!(old);
        seal["previous_key"] = json!("env://STAFET_SEAL_KEY_OLD");
    }
    let cluster = SocketAddr::new(listen.ip(), listen.port() + 1);
    tcp["cluster_address"] = json!(cluster.to_string());
    let peers = SocketAddr::new(seen_as(listen.ip(), &c.database_url), cluster.port());
    // Two of them never write at once: one waits for the other's lock.
    Ok(format!(
        "storage \"postgresql\" {{\n ha_enabled = \"true\"\n max_parallel = \"4\"\n}}\n\
         listener \"tcp\" {}\n\
         api_addr = {}\n\
         cluster_addr = \"https://{peers}\"\n\
         seal \"static\" {}\n\
         audit \"file\" \"stdout\" {{\n options {{\n file_path = \"stdout\"\n}}\n}}\n\
         initialize \"stafet\" {{\n{}}}\n",
        hcl(&tcp),
        json!(public),
        hcl(&seal),
        setup::first_start(ring)?
            .iter()
            .map(|(name, r)| format!("request \"{name}\" {}\n", hcl(r)))
            .collect::<String>(),
    ))
}

/// A value in the store's configuration language, whose strings are JSON's.
/// Its JSON form will not do: it reads labelled blocks there wrongly.
fn hcl(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let fields: String = m
                .iter()
                .map(|(k, v)| format!("{k} = {}\n", hcl(v)))
                .collect();
            format!("{{\n{fields}}}")
        }
        Value::Array(a) => {
            format!("[{}]", a.iter().map(hcl).collect::<Vec<_>>().join(", "))
        }
        v => v.to_string(),
    }
}

/// Trusts what the CLI and the runner do (the system's CAs, or
/// `SSL_CERT_FILE`), and `STAFET_CA_FILE`.
fn tls(c: &Config) -> Result<rustls::ClientConfig> {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if let Some(p) = &c.ca_file {
        let bad = |e| Error::invalid(format!("{}: {e}", p.display()));
        let certs = CertificateDer::pem_file_iter(p)
            .and_then(Iterator::collect::<std::result::Result<Vec<_>, _>>)
            .map_err(bad)?;
        roots.add_parsable_certificates(certs);
    }
    stafet_crypto::tls::client_config(roots).map_err(|e| Error::invalid(format!("TLS: {e}")))
}

/// Keeps the store running and set up until the copy stops.
pub async fn supervise(ctx: Ctx) {
    let Some(public) = ctx.config().vault_url.clone() else {
        return;
    };
    let mut down = ctx.shutdown_signal();
    loop {
        let stopped = run(&ctx, &public).await;
        if ctx.is_shutting_down() {
            return;
        }
        match stopped {
            Ok(()) => tracing::warn!("the credential store stopped; starting it again"),
            Err(e) => tracing::error!(error = %e, "the credential store; trying again"),
        }
        tokio::select! {
            () = tokio::time::sleep(RETRY) => {}
            () = down.wait() => return,
        }
    }
}

async fn run(ctx: &Ctx, public: &str) -> Result<()> {
    let c = ctx.config();
    let ring = ctx.keyring()?;
    let (_, _, near) = address(c, public)?;
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(tls(c)?)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| Error::internal(e.to_string()))?;
    let store = Store {
        http: &http,
        url: &near,
    };
    // One a killed copy left behind still serves: use it until it goes.
    if store.up().await {
        settle(&store, ring).await?;
        let mut down = ctx.shutdown_signal();
        while !ctx.is_shutting_down() && store.up().await {
            sweep(ctx, &store, ring).await;
            tokio::select! {
                () = tokio::time::sleep(RETRY) => {}
                () = down.wait() => {}
            }
        }
        return Ok(());
    }
    let first = first_start(ctx, &near).await?;
    let dir = std::env::temp_dir().join(format!(
        "stafet-store-{}-{}",
        std::process::id(),
        address(c, public)?.0.port()
    ));
    std::fs::create_dir_all(&dir).map_err(|e| Error::internal(e.to_string()))?;
    let file = dir.join("store.hcl");
    std::fs::write(&file, config(c, ring, public)?).map_err(|e| Error::internal(e.to_string()))?;
    let seal = |k| pass::seal_key(k).map_err(|e| Error::internal(e.to_string()));
    let mut cmd = tokio::process::Command::new(&c.vault_bin);
    cmd.arg("server")
        .arg(format!("-config={}", file.display()))
        .env_clear()
        .env("BAO_PG_CONNECTION_URL", &c.database_url)
        .env("STAFET_SEAL_KEY", seal(&ring.all()[0])?.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    if let Some(old) = ring.all().get(1) {
        cmd.env("STAFET_SEAL_KEY_OLD", seal(old)?.as_str());
    }
    for k in ["PATH", "HOME", "SSL_CERT_FILE"] {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    let mut child = cmd.spawn().map_err(|e| {
        Error::internal(format!(
            "cannot start {}: {e}; install OpenBao, or name it in STAFET_VAULT_BIN",
            c.vault_bin.display()
        ))
    })?;
    let mut down = ctx.shutdown_signal();
    let out = tokio::select! {
        r = child.wait() => Err(Error::internal(match r {
            Ok(s) => format!("it stopped before it was ready: {s}"),
            Err(e) => e.to_string(),
        })),
        r = settled(&store, ring, first) => r,
        () = down.wait() => Ok(()),
    };
    if out.is_ok() && !ctx.is_shutting_down() {
        tokio::select! {
            _ = child.wait() => {}
            () = down.wait() => {}
            () = async {
                loop {
                    sweep(ctx, &store, ring).await;
                    tokio::time::sleep(SWEEP).await;
                }
            } => {}
        }
    }
    stop(&mut child).await;
    out
}

/// The store sets itself up once, and refuses for good if that was cut
/// short. So one copy at a time does it, holding a lock that dies with the
/// copy, and what an unfinished try left is cleared first. `None` once the
/// store has been set up. Nothing is cleared after that, or while a
/// credential is listed.
async fn first_start(ctx: &Ctx, near: &str) -> Result<Option<sqlx::PgConnection>> {
    let mut conn = ctx.conn().await?.detach();
    if is_set_up(&mut conn).await? {
        return Ok(None);
    }
    sqlx::query("select pg_advisory_lock(hashtextextended('stafet credential store', 0))")
        .execute(&mut conn)
        .await?;
    if is_set_up(&mut conn).await? {
        return Ok(None);
    }
    let at = near.split("://").last().unwrap_or(near);
    if tokio::net::TcpStream::connect(at).await.is_ok() {
        return Err(Error::internal(format!(
            "something at {near} is still starting, or is not the store"
        )));
    }
    let left: bool = sqlx::query_scalar(
        "select to_regclass('openbao_kv_store') is not null
            and to_regclass('openbao_ha_locks') is not null
            and not exists (select from stored_credentials)",
    )
    .fetch_one(&mut conn)
    .await?;
    if left {
        sqlx::raw_sql("truncate openbao_kv_store, openbao_ha_locks")
            .execute(&mut conn)
            .await?;
    }
    Ok(Some(conn))
}

/// Removes the values of credentials the board has forgotten. One that
/// fails is tried again next time.
async fn sweep(ctx: &Ctx, store: &Store<'_>, ring: &Keyring) {
    let gone = async {
        // Not before the last pass to write it, and what it opened, ran out.
        let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
            "select id from removed_credentials where at < now() - make_interval(secs => $1)",
        )
        .bind(2.0 * super::PASS_SECS as f64)
        .fetch_all(ctx.pool())
        .await?;
        for id in ids {
            store.forget(ring, id).await?;
            sqlx::query("delete from removed_credentials where id = $1")
                .bind(id)
                .execute(ctx.pool())
                .await?;
        }
        Ok::<_, Error>(())
    };
    if let Err(e) = gone.await {
        tracing::warn!(error = %e, "could not remove a credential's value; trying again");
    }
}

async fn is_set_up(conn: &mut sqlx::PgConnection) -> Result<bool> {
    Ok(
        sqlx::query_scalar("select exists (select from credential_store)")
            .fetch_one(conn)
            .await?,
    )
}

async fn settled(
    store: &Store<'_>,
    ring: &Keyring,
    first: Option<sqlx::PgConnection>,
) -> Result<()> {
    settle(store, ring).await?;
    if let Some(mut conn) = first {
        sqlx::query("insert into credential_store default values on conflict do nothing")
            .execute(&mut conn)
            .await?;
    }
    Ok(())
}

/// Waits until the store answers, then sets it up.
async fn settle(store: &Store<'_>, ring: &Keyring) -> Result<()> {
    let until = tokio::time::Instant::now() + START;
    loop {
        let e = match store.apply(ring).await {
            Ok(()) => {
                tracing::info!(url = store.url, "the credential store is ready");
                return Ok(());
            }
            Err(e) => e,
        };
        if tokio::time::Instant::now() > until {
            return Err(e);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Asks first, so that it gives up its lock and the next one starts at once.
async fn stop(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(pid),
            nix::sys::signal::Signal::SIGTERM,
        );
        let _ = tokio::time::timeout(STOP, child.wait()).await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_never_tells_the_others_to_look_for_it_everywhere() {
        let any: IpAddr = "0.0.0.0".parse().unwrap();
        let fixed: IpAddr = "10.1.2.3".parse().unwrap();
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let db = "postgres://stafet:pw@127.0.0.1:5432/stafet";
        assert_eq!(seen_as(any, db), local);
        assert_eq!(seen_as(any, "postgres:///stafet"), local);
        assert_eq!(seen_as(fixed, db), fixed);
    }
}
