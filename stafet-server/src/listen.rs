//! Where a copy listens. The API speaks TLS 1.3 with the hybrid exchange
//! only when it is given a certificate, and plain HTTP otherwise (with a
//! warning beyond loopback, where a proxy must end TLS). Hook deliveries
//! may also have their own address, the one place classical TLS is taken,
//! since senders choose their own.

use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

use axum::serve::{Listener, ListenerExt};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use stafet_kernel::{App, Config, Error, Feature, Result};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

/// How long a client has to finish its handshake.
const HANDSHAKE: Duration = Duration::from_secs(10);

/// A listener that hands over connections once their TLS handshake is
/// done. Handshakes run side by side, so a slow client holds up no one.
pub struct TlsListener {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, config: ServerConfig) -> std::io::Result<Self> {
        let local = tcp.local_addr()?;
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                let (sock, peer) = tokio::select! {
                    r = tcp.accept() => match r {
                        Ok(c) => c,
                        Err(e) => {
                            tracing::debug!(error = %e, "accept");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                    },
                    () = tx.closed() => return,
                };
                let (acceptor, tx) = (acceptor.clone(), tx.clone());
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE, acceptor.accept(sock)).await {
                        Ok(Ok(tls)) => {
                            let _ = tx.send((tls, peer)).await;
                        }
                        Ok(Err(e)) => tracing::debug!(%peer, error = %e, "TLS handshake refused"),
                        Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
                    }
                });
            }
        });
        Ok(Self { rx, local })
    }
}

impl Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(c) => c,
            // The accept loop only ends when this listener is dropped.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.local)
    }
}

/// The certificate chain and key the configuration names, if both are set.
pub(crate) fn cert(
    config: &Config,
) -> Result<Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>> {
    let (cert, key) = match (&config.tls_cert_file, &config.tls_key_file) {
        (Some(c), Some(k)) => (c, k),
        (None, None) => return Ok(None),
        _ => {
            return Err(Error::invalid(
                "set both STAFET_TLS_CERT_FILE and STAFET_TLS_KEY_FILE, or neither",
            ));
        }
    };
    let bad = |p: &Path, e: rustls::pki_types::pem::Error| {
        Error::invalid(format!("{}: {e}", p.display()))
    };
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(|e| bad(cert, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| bad(cert, e))?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|e| bad(key, e))?;
    Ok(Some((chain, key)))
}

fn tls_error(e: rustls::Error) -> Error {
    Error::invalid(format!("TLS: {e}"))
}

/// Every waiting runner holds a connection, and Linux allows a process 1,024
/// open files unless it asks for more. Asks for all it may have.
pub fn raise_file_limit() {
    use nix::sys::resource::{Resource, getrlimit, setrlimit};
    let Ok((soft, hard)) = getrlimit(Resource::RLIMIT_NOFILE) else {
        return;
    };
    // macOS says "unlimited" and then takes no more than its own maximum.
    for n in [hard, 1 << 20, 10_240] {
        if n <= hard && n > soft && setrlimit(Resource::RLIMIT_NOFILE, n, hard).is_ok() {
            return;
        }
    }
}

/// A plain listener on a free loopback port, serving `app`'s own API to the
/// parts that run inside this process as clients (the ranker). Whoever else
/// finds it still needs a token. It closes when the copy stops.
pub async fn inner(app: &App) -> Result<SocketAddr> {
    let err = |e: std::io::Error| Error::internal(format!("the inner listener: {e}"));
    let tcp = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(err)?;
    let addr = tcp.local_addr().map_err(err)?;
    let mut down = app.ctx().shutdown_signal();
    let make = app
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        let served = axum::serve(tcp.tap_io(|_| {}), make)
            .with_graceful_shutdown(async move { down.wait().await })
            .await;
        if let Err(e) = served {
            tracing::error!(error = %e, "the inner listener stopped");
        }
    });
    Ok(addr)
}

/// What a program runs beside its copy, once the copy has started.
pub type Beside = Box<dyn FnOnce(&App, SocketAddr) + Send>;

/// Starts a copy with `features` on the configured addresses and serves
/// until Ctrl-C. `beside` is given the copy and its inner address.
pub async fn serve(
    config: Config,
    features: Vec<Box<dyn Feature>>,
    beside: Option<Beside>,
) -> Result<()> {
    raise_file_limit();
    let cert = cert(&config)?;
    let bind = |addr: SocketAddr| async move {
        TcpListener::bind(addr)
            .await
            .map_err(|e| Error::internal(format!("listen on {addr}: {e}")))
    };
    let main = bind(config.listen).await?;
    let hooks = match config.hooks_listen {
        Some(addr) => Some(bind(addr).await?),
        None => None,
    };
    if cert.is_none() && !config.listen.ip().is_loopback() {
        tracing::warn!(addr = %config.listen, "serving plain HTTP beyond loopback; end TLS in front of it");
    }
    let app = App::start(config, features).await?;
    if let Some(tcp) = hooks {
        let router = crate::hooks::listener_router(app.ctx().clone());
        let addr = tcp
            .local_addr()
            .map_err(|e| Error::internal(e.to_string()))?;
        let mut down = app.ctx().shutdown_signal();
        let make = router.into_make_service_with_connect_info::<SocketAddr>();
        let tls = match &cert {
            Some((chain, key)) => Some(
                stafet_crypto::tls::hooks_server_config(chain.clone(), key.clone_key())
                    .map_err(tls_error)?,
            ),
            None => None,
        };
        tokio::spawn(async move {
            let stop = async move { down.wait().await };
            let served = match tls {
                Some(c) => match TlsListener::new(tcp, c) {
                    Ok(l) => {
                        axum::serve(l.tap_io(|_| {}), make)
                            .with_graceful_shutdown(stop)
                            .await
                    }
                    Err(e) => Err(e),
                },
                None => {
                    axum::serve(tcp.tap_io(|_| {}), make)
                        .with_graceful_shutdown(stop)
                        .await
                }
            };
            if let Err(e) = served {
                tracing::error!(error = %e, "the hooks listener stopped");
            }
        });
        tracing::info!(%addr, "serving hook deliveries");
    }
    if let Some(b) = beside {
        b(&app, inner(&app).await?);
    }
    let store = tokio::spawn(crate::vault::supervise(app.ctx().clone()));
    let addr = main
        .local_addr()
        .map_err(|e| Error::internal(e.to_string()))?;
    let served = match cert {
        Some((chain, key)) => {
            let c = stafet_crypto::tls::server_config(chain, key).map_err(tls_error)?;
            let l = TlsListener::new(main, c).map_err(|e| Error::internal(e.to_string()))?;
            tracing::info!(%addr, "serving over TLS");
            app.serve(l).await
        }
        None => {
            tracing::info!(%addr, "serving");
            app.serve(main).await
        }
    };
    // It stops its child before it ends.
    let _ = store.await;
    served
}
