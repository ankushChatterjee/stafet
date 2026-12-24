//! `stafet serve` with a certificate: the API takes only TLS 1.3 with the
//! hybrid exchange, while the hooks listener also takes classical TLS and
//! serves deliveries alone.

mod support;

use std::{net::SocketAddr, sync::Arc, time::Duration};

use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{ServerName, pem::PemObject},
};
use stafet_server::Config;
use stafet_testkit::TestDb;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

fn free_port() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn roots(p: &support::Pki) -> RootCertStore {
    let mut roots = RootCertStore::empty();
    let ca = rustls::pki_types::CertificateDer::from_pem_slice(p.ca_pem.as_bytes()).unwrap();
    roots.add(ca).unwrap();
    roots
}

/// A client that offers X25519 alone, as many webhook senders do.
fn classical(p: &support::Pki) -> ClientConfig {
    let provider = rustls::crypto::CryptoProvider {
        kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519],
        ..rustls::crypto::aws_lc_rs::default_provider()
    };
    ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots(p))
        .with_no_client_auth()
}

/// One HTTP/1.1 request over TLS; the status line, or the handshake's error.
async fn get(config: ClientConfig, addr: SocketAddr, req: &str) -> Result<String, String> {
    let tcp = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let name = ServerName::try_from("127.0.0.1").unwrap();
    let mut tls = TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .map_err(|e| e.to_string())?;
    tls.write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut out = vec![];
    let _ = tls.read_to_end(&mut out).await;
    let text = String::from_utf8_lossy(&out);
    Ok(text.lines().next().unwrap_or("").to_owned())
}

#[tokio::test]
async fn the_api_is_strict_and_the_hooks_listener_is_not() {
    let p = support::pki();
    let db = TestDb::new().await;
    let (main, hooks) = (free_port(), free_port());
    let mut config = Config::new(db.url());
    config.listen = main;
    config.hooks_listen = Some(hooks);
    config.public_url = format!("https://{main}");
    config.tls_cert_file = Some(support::Pki::file(&p.cert_pem, "pem"));
    config.tls_key_file = Some(support::Pki::file(&p.key_pem, "pem"));
    config.master_key_file = Some(support::master_key_file());
    config.bootstrap_file = std::env::temp_dir().join(format!("{}.invite", db.name()));
    let server = tokio::spawn(stafet_server::serve(config, None));

    let strict = stafet_crypto::tls::client_config(roots(&p)).unwrap();
    let health = "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    let mut up = Err(String::new());
    for _ in 0..100 {
        up = get(strict.clone(), main, health).await;
        if up.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        up.as_deref(),
        Ok("HTTP/1.1 200 OK"),
        "the hybrid client reaches the API"
    );
    let r = get(classical(&p), main, health).await;
    assert!(r.is_err(), "the API refuses a classical handshake: {r:?}");

    let deliver = format!(
        "POST /v1/hooks/stf_h{}/deliver HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
        "A".repeat(43)
    );
    let r = get(classical(&p), hooks, &deliver).await;
    assert_eq!(
        r.as_deref(),
        Ok("HTTP/1.1 401 Unauthorized"),
        "deliveries come in classically"
    );
    let r = get(strict.clone(), hooks, &deliver).await;
    assert_eq!(
        r.as_deref(),
        Ok("HTTP/1.1 401 Unauthorized"),
        "and with the hybrid exchange"
    );
    let whoami = "GET /v1/auth/whoami HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    let r = get(classical(&p), hooks, whoami).await;
    assert_eq!(
        r.as_deref(),
        Ok("HTTP/1.1 404 Not Found"),
        "the API is not on the hooks listener"
    );
    server.abort();
}
