//! TLS settings. Everything Stafet controls speaks TLS 1.3 with the hybrid
//! X25519MLKEM768 key exchange only, so traffic recorded today stays
//! private if either half holds. Inbound webhooks get their own listener
//! that also allows classical exchanges, since we do not control senders.

use std::sync::Arc;

use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig,
    SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, aws_lc_rs, verify_tls13_signature},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    version::{TLS12, TLS13},
};

/// aws-lc-rs with only the hybrid key exchange.
pub fn strict_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: vec![aws_lc_rs::kx_group::X25519MLKEM768],
        ..aws_lc_rs::default_provider()
    }
}

/// For the CLI, the runner and the helpers. `roots` are the CAs to trust.
pub fn client_config(roots: RootCertStore) -> Result<ClientConfig, rustls::Error> {
    Ok(
        ClientConfig::builder_with_provider(Arc::new(strict_provider()))
            .with_protocol_versions(&[&TLS13])?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// For a program that serves with our own certificate on this machine.
/// Only `cert` is accepted, whatever its name or issuer.
pub fn own_client_config(cert: CertificateDer<'static>) -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(strict_provider());
    Ok(ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Only { cert, provider }))
        .with_no_client_auth())
}

#[derive(Debug)]
struct Only {
    cert: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Only {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if *end_entity == self.cert {
            return Ok(ServerCertVerified::assertion());
        }
        Err(CertificateError::ApplicationVerificationFailure.into())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }

    // Without this anyone who has seen the certificate could show it.
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, known)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// For the webhook sender only: receivers are anyone's servers, so it
/// prefers the hybrid exchange, and also takes classical ones and TLS 1.2.
pub fn webhook_client_config(roots: RootCertStore) -> Result<ClientConfig, rustls::Error> {
    Ok(
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_protocol_versions(&[&TLS13, &TLS12])?
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

/// For the API. A client that cannot do X25519MLKEM768 is refused.
pub fn server_config(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<ServerConfig, rustls::Error> {
    ServerConfig::builder_with_provider(Arc::new(strict_provider()))
        .with_protocol_versions(&[&TLS13])?
        .with_no_client_auth()
        .with_single_cert(chain, key)
}

/// For the hooks listener only: prefers the hybrid exchange, and also
/// takes X25519 and the NIST curves, and TLS 1.2.
pub fn hooks_server_config(
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<ServerConfig, rustls::Error> {
    ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_protocol_versions(&[&TLS13, &TLS12])?
        .with_no_client_auth()
        .with_single_cert(chain, key)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        thread,
    };

    use rustls::{
        ClientConnection, NamedGroup, ServerConnection, StreamOwned, pki_types::ServerName,
    };

    use super::*;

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

    fn key(p: &Pki) -> PrivateKeyDer<'static> {
        PrivateKeyDer::try_from(p.key.clone()).unwrap()
    }

    fn roots(p: &Pki) -> RootCertStore {
        let mut r = RootCertStore::empty();
        r.add(p.cert.clone()).unwrap();
        r
    }

    /// A client that offers only X25519, as a classical-only peer would.
    fn classical_client(p: &Pki) -> ClientConfig {
        let provider = CryptoProvider {
            kx_groups: vec![aws_lc_rs::kx_group::X25519],
            ..aws_lc_rs::default_provider()
        };
        ClientConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .with_root_certificates(roots(p))
            .with_no_client_auth()
    }

    /// One real handshake over loopback TCP, and one byte each way.
    /// Answers the group the client negotiated, or the client's error.
    fn handshake(server: ServerConfig, client: ClientConfig) -> Result<NamedGroup, String> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let conn = ServerConnection::new(Arc::new(server)).unwrap();
            let mut s = StreamOwned::new(conn, sock);
            let mut b = [0u8; 1];
            if s.read_exact(&mut b).is_ok() {
                let _ = s.write_all(&b);
                let _ = s.flush();
            }
        });
        let name = ServerName::try_from("localhost").unwrap();
        let conn = ClientConnection::new(Arc::new(client), name).unwrap();
        let mut c = StreamOwned::new(conn, TcpStream::connect(addr).unwrap());
        let result = c
            .write_all(b"x")
            .and_then(|()| c.flush())
            .and_then(|()| {
                let mut b = [0u8; 1];
                c.read_exact(&mut b)
            })
            .map_err(|e| e.to_string())
            .and_then(|()| {
                c.conn
                    .negotiated_key_exchange_group()
                    .map(|g| g.name())
                    .ok_or_else(|| "no group".into())
            });
        drop(c);
        srv.join().unwrap();
        result
    }

    #[test]
    fn hybrid_client_is_accepted_by_both() {
        let p = pki();
        let strict = server_config(vec![p.cert.clone()], key(&p)).unwrap();
        let g = handshake(strict, client_config(roots(&p)).unwrap()).unwrap();
        assert_eq!(g, NamedGroup::X25519MLKEM768);
        let hooks = hooks_server_config(vec![p.cert.clone()], key(&p)).unwrap();
        let g = handshake(hooks, client_config(roots(&p)).unwrap()).unwrap();
        assert_eq!(g, NamedGroup::X25519MLKEM768);
    }

    #[test]
    fn our_own_certificate_is_taken_under_any_name_and_no_other_is() {
        let (ours, other) = (pki(), pki());
        let serve = |p: &Pki| server_config(vec![p.cert.clone()], key(p)).unwrap();
        let client = || own_client_config(ours.cert.clone()).unwrap();
        assert!(handshake(serve(&ours), client()).is_ok());
        assert!(handshake(serve(&other), client()).is_err());
        // The right certificate, shown by one that has another key.
        let c = rustls::sign::CertifiedKey::new(
            vec![ours.cert.clone()],
            aws_lc_rs::sign::any_supported_type(&key(&other)).unwrap(),
        );
        let thief = ServerConfig::builder_with_provider(Arc::new(strict_provider()))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(c)));
        assert!(handshake(thief, client()).is_err());
    }

    #[test]
    fn classical_client_is_refused_by_strict_and_taken_by_hooks() {
        let p = pki();
        let strict = server_config(vec![p.cert.clone()], key(&p)).unwrap();
        let err = handshake(strict, classical_client(&p)).unwrap_err();
        assert!(err.contains("HandshakeFailure"), "{err}");
        let hooks = hooks_server_config(vec![p.cert.clone()], key(&p)).unwrap();
        assert_eq!(
            handshake(hooks, classical_client(&p)).unwrap(),
            NamedGroup::X25519
        );
    }

    #[test]
    fn the_strict_client_offers_nothing_classical() {
        let p = pki();
        let hooks_only_classical = {
            let provider = CryptoProvider {
                kx_groups: vec![aws_lc_rs::kx_group::X25519],
                ..aws_lc_rs::default_provider()
            };
            ServerConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[&TLS13])
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![p.cert.clone()], key(&p))
                .unwrap()
        };
        assert!(handshake(hooks_only_classical, client_config(roots(&p)).unwrap()).is_err());
    }
}
