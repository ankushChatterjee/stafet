//! Credentials against a scripted board: refresh logins that rotate their
//! token once however many threads and processes ask, key logins, and
//! workload tokens.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use stafet_client::{
    Client, Credential, KeyCredential, Profile, Profiles, RefreshLogin, Retry, WorkloadSource,
    WorkloadToken,
    credential::AUTH_DOMAIN,
    fake::{FakeBoard, Recorded, Reply},
    proto::{
        ErrorCode, Principal,
        api::{Redacted, identity::TokenRequest},
    },
};
use stafet_crypto::mldsa::{Payload, SigningKey};

/// A token endpoint whose refresh tokens rotate, and where reusing one
/// revokes the login, as the server's do.
#[derive(Default)]
struct Rotating {
    current: Mutex<String>,
    seen: Mutex<HashSet<String>>,
    refreshes: Mutex<u32>,
    revoked: Mutex<bool>,
}

impl Rotating {
    fn install(b: &FakeBoard) -> Arc<Self> {
        Self::install_slow(b, Duration::ZERO)
    }

    /// A slow answer keeps a refresh in flight while others ask.
    fn install_slow(b: &FakeBoard, slow: Duration) -> Arc<Self> {
        let r = Arc::new(Self::default());
        *r.current.lock().unwrap() = "stf_r_0".into();
        let s = r.clone();
        b.on("POST", "/auth/token", move |req| s.answer(req).after(slow));
        r
    }

    fn answer(&self, req: &Recorded) -> Reply {
        let TokenRequest::Refresh { refresh_token } = req.json() else {
            return Reply::error(ErrorCode::Invalid, "refresh only");
        };
        let mut cur = self.current.lock().unwrap();
        let t = refresh_token.expose().to_owned();
        if t != *cur || !self.seen.lock().unwrap().insert(t) {
            *self.revoked.lock().unwrap() = true;
            return Reply::error(ErrorCode::Unauthenticated, "refresh token reused");
        }
        let mut n = self.refreshes.lock().unwrap();
        *n += 1;
        *cur = format!("stf_r_{n}");
        Reply::ok(&serde_json::json!({
            "access_token": format!("stf_a_{n}"), "expires_in": 900,
            "refresh_token": *cur, "principal": "user:ada"
        }))
    }

    fn refreshes(&self) -> u32 {
        *self.refreshes.lock().unwrap()
    }

    fn revoked(&self) -> bool {
        *self.revoked.lock().unwrap()
    }
}

fn agents_ok(b: &FakeBoard) {
    b.on("GET", "/agents", |_| {
        Reply::ok(&serde_json::json!({"agents": []}))
    });
}

fn stored(url: &str, access: Option<(&str, i64)>) -> Profile {
    Profile {
        url: url.into(),
        principal: None,
        access_token: access.map(|(t, _)| Redacted::new(t)),
        access_expires_at: access.map(|(_, e)| e),
        refresh_token: Some(Redacted::new("stf_r_0")),
        key_file: None,
    }
}

#[tokio::test]
async fn many_logins_on_one_profile_refresh_once() {
    let b = FakeBoard::start().await;
    let rot = Rotating::install(&b);
    agents_ok(&b);
    let dir = tempfile::tempdir().unwrap();
    let ps = Profiles::new(dir.path());
    ps.save("default", &stored(&b.url(), Some(("stf_a_old", 0))))
        .unwrap();

    // Separate logins share nothing in memory, like separate processes.
    let mut calls = vec![];
    for _ in 0..4 {
        let c = Client::from_profile(ps.clone(), "default", None).unwrap();
        for _ in 0..8 {
            let c = c.clone();
            calls.push(tokio::spawn(async move { c.agents().list().await }));
        }
    }
    for c in calls {
        c.await.unwrap().unwrap();
    }
    assert_eq!(rot.refreshes(), 1);
    assert!(!rot.revoked());
    let tokens: HashSet<_> = b
        .requests_to("GET", "/agents")
        .iter()
        .map(|r| r.bearer().unwrap().to_owned())
        .collect();
    assert_eq!(tokens, HashSet::from(["stf_a_1".to_owned()]));
    let p = ps.load("default").unwrap().unwrap();
    assert_eq!(p.refresh_token.unwrap().expose(), "stf_r_1");
}

#[tokio::test]
async fn processes_sharing_a_profile_refresh_once() {
    let b = FakeBoard::start().await;
    let rot = Rotating::install_slow(&b, Duration::from_millis(1500));
    agents_ok(&b);
    let home = tempfile::tempdir().unwrap();
    let ps = Profiles::new(home.path().join("profiles"));
    ps.save("work", &stored(&b.url(), None)).unwrap();

    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new(&exe)
                .args(["--exact", "child_uses_the_stored_login", "--test-threads=1"])
                .env("STAFET_TEST_CHILD", "1")
                .env("STAFET_HOME", home.path())
                .env("STAFET_PROFILE", "work")
                .env_remove("STAFET_TOKEN")
                .env_remove("STAFET_URL")
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    let codes = tokio::task::spawn_blocking(move || {
        children
            .into_iter()
            .map(|mut c| c.wait().unwrap())
            .collect::<Vec<_>>()
    })
    .await
    .unwrap();
    assert!(codes.iter().all(|c| c.success()), "{codes:?}");
    assert_eq!(rot.refreshes(), 1);
    assert!(!rot.revoked());
    assert_eq!(b.requests_to("GET", "/agents").len(), 4 * 5);
}

/// Run by `processes_sharing_a_profile_refresh_once` in a child process.
#[tokio::test]
async fn child_uses_the_stored_login() {
    if std::env::var_os("STAFET_TEST_CHILD").is_none() {
        return;
    }
    let c = Client::from_env().unwrap();
    let calls: Vec<_> = (0..5)
        .map(|_| {
            let c = c.clone();
            tokio::spawn(async move { c.agents().list().await })
        })
        .collect();
    for call in calls {
        call.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn a_refused_token_is_refreshed_and_the_call_repeated() {
    let b = FakeBoard::start().await;
    let rot = Rotating::install(&b);
    b.on("GET", "/agents", |r| match r.bearer() {
        Some("stf_a_old") => Reply::error(ErrorCode::Unauthenticated, "revoked"),
        _ => Reply::ok(&serde_json::json!({"agents": []})),
    });
    let dir = tempfile::tempdir().unwrap();
    let ps = Profiles::new(dir.path());
    ps.save(
        "default",
        &stored(&b.url(), Some(("stf_a_old", i64::MAX / 4))),
    )
    .unwrap();
    let c = Client::from_profile(ps, "default", None).unwrap();
    c.agents().list().await.unwrap();
    assert_eq!(rot.refreshes(), 1);
    let bearers: Vec<_> = b
        .requests_to("GET", "/agents")
        .iter()
        .map(|r| r.bearer().unwrap().to_owned())
        .collect();
    assert_eq!(bearers, ["stf_a_old", "stf_a_1"]);
}

#[tokio::test]
async fn an_ended_login_says_so() {
    let b = FakeBoard::start().await;
    let rot = Rotating::install(&b);
    *rot.current.lock().unwrap() = "stf_r_other".into();
    agents_ok(&b);
    let dir = tempfile::tempdir().unwrap();
    let ps = Profiles::new(dir.path());
    ps.save("default", &stored(&b.url(), None)).unwrap();
    let login = RefreshLogin::new(ps, "default");
    let err = login
        .token(&Client::builder(b.url()).build().unwrap())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("sign in again"), "{err}");
}

#[tokio::test]
async fn a_key_signs_a_fresh_challenge_for_this_server() {
    let b = FakeBoard::start().await;
    let key = SigningKey::generate().unwrap();
    let public = key.public_key();
    let runner: Principal = "svc:mbp".parse().unwrap();
    b.on("POST", "/auth/challenge", |_| {
        Reply::ok(&serde_json::json!({"nonce": "stf_n_1", "expires_at": "2026-12-17T08:01:00Z"}))
    });
    let url = b.url();
    let who = runner.clone();
    b.on("POST", "/auth/token", move |req| {
        let TokenRequest::Key {
            principal,
            nonce,
            signature,
        } = req.json()
        else {
            return Reply::error(ErrorCode::Invalid, "key only");
        };
        let payload = Payload::of(AUTH_DOMAIN, &[&url, &principal.to_string(), &nonce]).unwrap();
        let sig = URL_SAFE_NO_PAD.decode(signature).unwrap();
        if principal != who || public.verify(&payload, &sig).is_err() {
            return Reply::error(ErrorCode::Unauthenticated, "bad signature");
        }
        Reply::ok(&serde_json::json!({
            "access_token": "stf_a_svc", "expires_in": 300, "principal": "svc:mbp"
        }))
    });
    agents_ok(&b);
    let c = Client::builder(b.url())
        .credential(KeyCredential::new(runner, key))
        .build()
        .unwrap();
    c.agents().list().await.unwrap();
    c.agents().list().await.unwrap();
    assert_eq!(
        b.requests_to("POST", "/auth/token").len(),
        1,
        "the token is kept"
    );
    assert!(
        b.requests_to("GET", "/agents")
            .iter()
            .all(|r| r.bearer() == Some("stf_a_svc"))
    );
}

#[tokio::test]
async fn a_workload_token_is_read_at_each_exchange() {
    let b = FakeBoard::start().await;
    b.on("POST", "/auth/token", |req| {
        let TokenRequest::Workload { token } = req.json() else {
            return Reply::error(ErrorCode::Invalid, "workload only");
        };
        Reply::ok(&serde_json::json!({
            "access_token": format!("stf_a_for_{}", token.expose()), "expires_in": 0,
            "principal": "agent:ci"
        }))
    });
    agents_ok(&b);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("token");
    std::fs::write(&file, "jwt-one\n").unwrap();
    let c = Client::builder(b.url())
        .credential(WorkloadToken::new(WorkloadSource::File(file.clone())))
        .retry(Retry::none())
        .build()
        .unwrap();
    c.agents().list().await.unwrap();
    std::fs::write(&file, "jwt-two").unwrap();
    // A token with no life left is exchanged again on the next call.
    c.agents().list().await.unwrap();
    let bearers: Vec<_> = b
        .requests_to("GET", "/agents")
        .iter()
        .map(|r| r.bearer().unwrap().to_owned())
        .collect();
    assert_eq!(bearers, ["stf_a_for_jwt-one", "stf_a_for_jwt-two"]);
}
