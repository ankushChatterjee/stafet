//! What the identity, secrets and hooks tests share: a CA and a TLS server
//! on loopback, a fake identity provider whose keys rotate, and a key that signs in with a real ML-DSA key.
#![allow(dead_code)]

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{self, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, RsaKeyPair},
};
use axum::{Json, Router, extract::State, routing::get};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use stafet_crypto::mldsa::{Payload, SigningKey};
use stafet_testkit::{TestCaller, TestServer};

/// A CA, and a certificate it signed for 127.0.0.1.
pub struct Pki {
    pub ca_pem: String,
    pub cert_pem: String,
    pub key_pem: String,
    pub chain: Vec<rustls::pki_types::CertificateDer<'static>>,
    pub key_der: Vec<u8>,
}

pub fn pki() -> Pki {
    use rcgen::{
        BasicConstraints, CertificateParams, CertifiedIssuer, ExtendedKeyUsagePurpose, IsCa,
        KeyPair as RcKey, KeyUsagePurpose,
    };
    let now = time::OffsetDateTime::now_utc();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.not_before = now - time::Duration::days(1);
    ca.not_after = now + time::Duration::days(30);
    ca.distinguished_name
        .push(rcgen::DnType::CommonName, "stafet test CA");
    let ca = CertifiedIssuer::self_signed(ca, RcKey::generate().unwrap()).unwrap();
    let mut leaf = CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.not_before = now - time::Duration::days(1);
    leaf.not_after = now + time::Duration::days(30);
    let leaf_key = RcKey::generate().unwrap();
    let cert = leaf.signed_by(&leaf_key, &ca).unwrap();
    Pki {
        ca_pem: ca.pem(),
        cert_pem: cert.pem(),
        key_pem: leaf_key.serialize_pem(),
        chain: vec![cert.der().clone()],
        key_der: leaf_key.serialize_der(),
    }
}

impl Pki {
    /// Writes `contents` to a fresh file under the temporary folder.
    pub fn file(contents: &str, ext: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("stafet-{}.{ext}", uuid::Uuid::now_v7()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    pub fn key(&self) -> rustls::pki_types::PrivateKeyDer<'static> {
        rustls::pki_types::PrivateKeyDer::try_from(self.key_der.clone()).unwrap()
    }
}

pub fn b64(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

/// A key the fake provider signs with.
pub enum Signer {
    Es256(EcdsaKeyPair),
    Rs256(RsaKeyPair),
}

impl Signer {
    pub fn es256() -> Self {
        Self::Es256(EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap())
    }

    pub fn rs256() -> Self {
        Self::Rs256(RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap())
    }

    pub fn alg(&self) -> &'static str {
        match self {
            Self::Es256(_) => "ES256",
            Self::Rs256(_) => "RS256",
        }
    }

    pub fn jwk(&self, kid: &str) -> Value {
        match self {
            Self::Es256(k) => {
                let p = k.public_key().as_ref();
                json!({"kty": "EC", "crv": "P-256", "kid": kid, "use": "sig", "alg": "ES256",
                       "x": b64(&p[1..33]), "y": b64(&p[33..])})
            }
            Self::Rs256(k) => {
                let c = signature::RsaPublicKeyComponents::<Vec<u8>>::from(k.public_key());
                json!({"kty": "RSA", "kid": kid, "use": "sig", "alg": "RS256",
                       "n": b64(&c.n), "e": b64(&c.e)})
            }
        }
    }

    /// The public key's bytes, as anyone can read them from the key set.
    pub fn public_bytes(&self) -> Vec<u8> {
        match self {
            Self::Es256(k) => k.public_key().as_ref().to_vec(),
            Self::Rs256(k) => k.public_key().as_ref().to_vec(),
        }
    }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        let rng = SystemRandom::new();
        match self {
            Self::Es256(k) => k.sign(&rng, msg).unwrap().as_ref().to_vec(),
            Self::Rs256(k) => {
                let mut s = vec![0; k.public_modulus_len()];
                k.sign(&signature::RSA_PKCS1_SHA256, &rng, msg, &mut s)
                    .unwrap();
                s
            }
        }
    }
}

/// A compact JWS with this header and these claims, signed by `sign`.
pub fn jwt(header: &Value, claims: &Value, sign: impl Fn(&[u8]) -> Vec<u8>) -> String {
    let input = format!(
        "{}.{}",
        b64(header.to_string().as_bytes()),
        b64(claims.to_string().as_bytes())
    );
    let sig = sign(input.as_bytes());
    format!("{input}.{}", b64(&sig))
}

type Shared = (Arc<Mutex<IssuerState>>, Arc<AtomicUsize>);

struct IssuerState {
    url: String,
    keys: Vec<(String, Arc<Signer>)>,
    device: bool,
}

/// A fake OpenID provider on HTTPS: discovery, and a key set that can be
/// rotated. It counts how often its keys are fetched.
#[derive(Clone)]
pub struct FakeIssuer {
    pub url: String,
    pub ca_file: PathBuf,
    state: Arc<Mutex<IssuerState>>,
    pub fetches: Arc<AtomicUsize>,
}

impl FakeIssuer {
    pub async fn start(device: bool) -> Self {
        let pki = pki();
        let state = Arc::new(Mutex::new(IssuerState {
            url: String::new(),
            keys: vec![("k1".into(), Arc::new(Signer::es256()))],
            device,
        }));
        let fetches = Arc::new(AtomicUsize::new(0));
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .with_state((state.clone(), fetches.clone()));
        // Classical TLS, as most providers speak today.
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(pki.chain.clone(), pki.key())
        .unwrap();
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let listener = stafet_server::listen::TlsListener::new(tcp, config).unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let url = format!("https://{addr}");
        state.lock().unwrap().url = url.clone();
        Self {
            url,
            ca_file: Pki::file(&pki.ca_pem, "pem"),
            state,
            fetches,
        }
    }

    /// Replaces the key set with one new key, `kid`.
    pub fn rotate(&self, kid: &str, signer: Signer) {
        self.state.lock().unwrap().keys = vec![(kid.into(), Arc::new(signer))];
    }

    pub fn signer(&self, kid: &str) -> Arc<Signer> {
        let s = self.state.lock().unwrap();
        s.keys.iter().find(|(k, _)| k == kid).unwrap().1.clone()
    }

    pub fn fetched(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }

    /// A token signed by key `kid`, with these claims.
    pub fn token(&self, kid: &str, claims: &Value) -> String {
        let signer = self.signer(kid);
        jwt(
            &json!({"alg": signer.alg(), "kid": kid, "typ": "JWT"}),
            claims,
            |m| signer.sign(m),
        )
    }
}

async fn discovery(State((s, _)): State<Shared>) -> Json<Value> {
    let s = s.lock().unwrap();
    let mut doc = json!({
        "issuer": s.url,
        "jwks_uri": format!("{}/jwks", s.url),
        "authorization_endpoint": format!("{}/authorize", s.url),
        "token_endpoint": format!("{}/token", s.url),
    });
    if s.device {
        doc["device_authorization_endpoint"] = json!(format!("{}/device", s.url));
    }
    Json(doc)
}

async fn jwks(State((s, n)): State<Shared>) -> Json<Value> {
    n.fetch_add(1, Ordering::SeqCst);
    let s = s.lock().unwrap();
    let keys: Vec<Value> = s.keys.iter().map(|(kid, k)| k.jwk(kid)).collect();
    Json(json!({ "keys": keys }))
}

/// The database's clock now, in Unix seconds.
pub async fn now(s: &TestServer) -> i64 {
    sqlx::query_scalar("select extract(epoch from now())::bigint")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap()
}

/// Calls `/auth/token` without a bearer token.
pub async fn token(s: &TestServer, body: &Value) -> stafet_testkit::Resp {
    anon(s).post("/auth/token", body).await
}

/// A caller with no token, for the routes anyone may call.
pub fn anon(s: &TestServer) -> TestCaller {
    s.caller_with_token("user:nobody".parse().unwrap(), String::new())
}

/// A key for an account that signs in by key: a service account's, or an
/// agent's.
pub struct TestKey {
    pub principal: String,
    pub key: SigningKey,
}

impl TestKey {
    pub fn new(principal: &str) -> Self {
        Self {
            principal: principal.into(),
            key: SigningKey::generate().unwrap(),
        }
    }

    pub fn principal(&self) -> String {
        self.principal.clone()
    }

    pub fn jwk(&self) -> Value {
        json!({"kty": "AKP", "alg": "ML-DSA-65", "pub": self.key.public_key().to_base64url()})
    }

    /// Makes the service account (when `self` is one) with `managers`, then
    /// registers this key for it through an invite.
    pub async fn register(&self, s: &TestServer, managers: &[&str]) {
        let admin = s.admin().await;
        if let Some(name) = self.principal.strip_prefix("svc:") {
            let r = admin
                .put(
                    &format!("/service-accounts/{name}"),
                    &json!({"managers": managers}),
                )
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
        }
        let r = admin
            .post(
                "/invites",
                &json!({"principal": self.principal, "ttl": 600}),
            )
            .await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        let r = token(
            s,
            &json!({"grant": "invite", "invite": r.body["token"], "public_key": self.jwk()}),
        )
        .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
    }

    pub fn sign(&self, domain: &str, fields: &[&str]) -> String {
        b64(&self
            .key
            .sign(&Payload::of(domain, fields).unwrap())
            .unwrap())
    }

    pub async fn nonce(&self, s: &TestServer) -> String {
        let r = anon(s)
            .post("/auth/challenge", &json!({"principal": self.principal()}))
            .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        r.body["nonce"].as_str().unwrap().to_owned()
    }

    /// Signs in with the key and answers a caller with its token.
    pub async fn sign_in(&self, s: &TestServer) -> TestCaller {
        let nonce = self.nonce(s).await;
        let sig = self.sign("stafet-auth-v1", &[&s.url, &self.principal(), &nonce]);
        let r = token(
            s,
            &json!({"grant": "key", "principal": self.principal(), "nonce": nonce, "signature": sig}),
        )
        .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        s.caller_with_token(
            self.principal().parse().unwrap(),
            r.body["access_token"].as_str().unwrap().to_owned(),
        )
    }
}

/// Opens a session for `who`, for `agents`, and answers its id.
pub async fn open_session(who: &TestCaller, agents: &[&str]) -> String {
    let r = who
        .post(
            "/sessions",
            &json!({"agents": agents, "slots": 1, "labels": {"host": "test"}}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

/// A fresh master key file, readable only by its owner.
pub fn master_key_file() -> PathBuf {
    let path = std::env::temp_dir().join(format!("stafet-master-{}", uuid::Uuid::now_v7()));
    stafet_kernel::keyring::generate(&path).unwrap();
    path
}

/// A server that keeps secrets, with its master key file.
pub async fn with_keyring() -> (TestServer, PathBuf) {
    let key = master_key_file();
    let k = key.clone();
    let s = TestServer::start_with(move |c| c.master_key_file = Some(k)).await;
    (s, key)
}
