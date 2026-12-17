//! A real TLS handshake: the client speaks only TLS 1.3 with the hybrid
//! key exchange, and refuses a server that cannot.

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::Arc,
    thread,
};

use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, PrivateKeyDer},
    version::TLS13,
};
use stafet_client::{Client, Retry};

struct Pki {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

fn pki() -> Pki {
    let c = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    Pki {
        cert: c.cert.der().clone(),
        key: c.signing_key.serialize_der(),
    }
}

/// Serves one connection, answering any request with the well-known JSON.
fn serve_once(config: ServerConfig) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    thread::spawn(move || {
        let (sock, _) = l.accept().unwrap();
        let mut s = StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), sock);
        let mut buf = [0u8; 4096];
        if s.read(&mut buf).is_ok() {
            let body =
                format!(r#"{{"url":"https://localhost:{port}","version":"t","protocol":"1"}}"#);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.flush();
        }
    });
    port
}

fn client(port: u16, p: &Pki) -> Client {
    Client::builder(format!("https://localhost:{port}"))
        .native_roots(false)
        .root_certificate(p.cert.to_vec())
        .retry(Retry::none())
        .build()
        .unwrap()
}

#[tokio::test]
async fn talks_to_a_hybrid_server() {
    let p = pki();
    let key = PrivateKeyDer::try_from(p.key.clone()).unwrap();
    let port = serve_once(stafet_crypto::tls::server_config(vec![p.cert.clone()], key).unwrap());
    let wk = client(port, &p).meta().well_known().await.unwrap();
    assert_eq!(wk.url, format!("https://localhost:{port}"));
}

#[tokio::test]
async fn refuses_a_classical_only_server() {
    let p = pki();
    let key = PrivateKeyDer::try_from(p.key.clone()).unwrap();
    let classical = CryptoProvider {
        kx_groups: vec![aws_lc_rs::kx_group::X25519],
        ..aws_lc_rs::default_provider()
    };
    let config = ServerConfig::builder_with_provider(Arc::new(classical))
        .with_protocol_versions(&[&TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![p.cert.clone()], key)
        .unwrap();
    let port = serve_once(config);
    let err = client(port, &p).meta().well_known().await.unwrap_err();
    assert!(err.is_transient(), "{err}");
}

#[tokio::test]
async fn refuses_an_untrusted_certificate() {
    let p = pki();
    let other = pki();
    let key = PrivateKeyDer::try_from(p.key.clone()).unwrap();
    let port = serve_once(stafet_crypto::tls::server_config(vec![p.cert.clone()], key).unwrap());
    assert!(client(port, &other).meta().well_known().await.is_err());
}
