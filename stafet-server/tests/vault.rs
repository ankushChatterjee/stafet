//! The credential store itself: a real OpenBao, run by the server's own
//! supervisor on the test's database (docs/07_secrets.md). Without `bao` on
//! PATH these pass without running, and say so; under CI they fail.

use std::{
    net::TcpListener,
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use sqlx::PgPool;
use stafet_crypto::keyring::Keyring;
use stafet_kernel::{App, Config, Stopper};
use stafet_server::vault::{self, Op};
use stafet_testkit::TestDb;
use uuid::Uuid;

fn bao() -> Option<PathBuf> {
    let found = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("bao"))
            .find(|f| f.is_file())
    });
    if found.is_none() {
        assert!(std::env::var_os("CI").is_none(), "CI needs bao on PATH");
        eprintln!("SKIPPED: bao is not on PATH");
    }
    found
}

fn key() -> String {
    Keyring::generate_text().unwrap().to_string()
}

/// A port whose next one is free too: the store takes both.
fn port() -> u16 {
    loop {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = a.local_addr().unwrap().port();
        if p < u16::MAX && TcpListener::bind(("127.0.0.1", p + 1)).is_ok() {
            return p;
        }
    }
}

struct Install {
    db: TestDb,
    dir: tempfile::TempDir,
    pool: PgPool,
    port: u16,
    bao: PathBuf,
    /// The first master key, and the one that replaces it.
    old: String,
    new: String,
}

/// One copy of the server, as far as the store goes.
struct Copy {
    app: App,
    stopper: Stopper,
    store: tokio::task::JoinHandle<()>,
}

impl Copy {
    async fn stop(self) {
        self.stopper.stop();
        self.store.await.unwrap();
    }
}

impl Install {
    async fn new() -> Option<Self> {
        let bao = bao()?;
        let db = TestDb::new().await;
        let pool = db.pool(2).await;
        let me = Self {
            db,
            dir: tempfile::tempdir().unwrap(),
            pool,
            port: port(),
            bao,
            old: key(),
            new: key(),
        };
        me.keys(&[&me.old]);
        Some(me)
    }

    /// Writes the master key file: these keys, the current one first.
    fn keys(&self, all: &[&str]) {
        use std::os::unix::fs::PermissionsExt;
        let f = self.dir.path().join("master.key");
        std::fs::write(&f, all.join("\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    async fn start(&self) -> Copy {
        self.start_with(|_| {}).await
    }

    async fn start_with(&self, tweak: impl FnOnce(&mut Config)) -> Copy {
        let mut c = Config::new(self.db.url());
        c.pool_size = 5;
        c.master_key_file = Some(self.dir.path().join("master.key"));
        c.bootstrap_file = self.dir.path().join("invite");
        c.vault_url = Some(self.url());
        c.vault_bin = self.bao.clone();
        tweak(&mut c);
        let app = App::start(c, stafet_server::features()).await.unwrap();
        let store = tokio::spawn(vault::supervise(app.ctx().clone()));
        Copy {
            stopper: app.stopper(),
            store,
            app,
        }
    }

    async fn set_up(&self) -> bool {
        sqlx::query_scalar("select exists (select from credential_store)")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// One request for `path`, with a pass for `id` to do `op`. Its status,
    /// and the value in the answer.
    async fn ask(
        &self,
        copy: &Copy,
        (op, role, id): (Op, &str, Uuid),
        path: Uuid,
        value: Option<&str>,
    ) -> Option<(u16, Option<String>)> {
        let ring = copy.app.ctx().keyring().unwrap();
        let who = "user:ada".parse().unwrap();
        let pass = vault::pass(ring.current(), op, id, &who, "").unwrap();
        let http = reqwest::Client::new();
        let login = http
            .post(format!("{}/v1/auth/stafet/login", self.url()))
            .json(&json!({"role": role, "jwt": pass.expose()}))
            .send()
            .await
            .ok()?;
        if !login.status().is_success() {
            return Some((login.status().as_u16(), None));
        }
        let v: Value = login.json().await.ok()?;
        let at = format!("{}/v1/credentials/data/{path}", self.url());
        let r = match value {
            Some(v) => http.post(at).json(&json!({"data": {"value": v}})),
            None => http.get(at),
        }
        .header("X-Vault-Token", v["auth"]["client_token"].as_str()?)
        .send()
        .await
        .ok()?;
        let status = r.status().as_u16();
        let v: Value = r.json().await.unwrap_or_default();
        let value = v["data"]["data"]["value"].as_str().map(str::to_owned);
        Some((status, value))
    }

    async fn write(&self, copy: &Copy, id: Uuid, value: &str) {
        let w = (Op::Write, "write", id);
        until("a write", async || {
            matches!(self.ask(copy, w, id, Some(value)).await, Some((200, _)))
        })
        .await;
    }

    /// Waits until the store reads `want` back.
    async fn reads(&self, copy: &Copy, id: Uuid, want: (u16, Option<&str>)) {
        let r = (Op::Read, "read", id);
        let want = (want.0, want.1.map(str::to_owned));
        until("the read", async || {
            self.ask(copy, r, id, None).await.as_ref() == Some(&want)
        })
        .await;
    }
}

/// Long enough for a dead copy's lock on the store to lapse.
async fn until(what: &str, mut ready: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !ready().await {
        assert!(Instant::now() < end, "still waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_pass_opens_one_credential_for_one_thing() {
    let Some(i) = Install::new().await else {
        return;
    };
    let c = i.start().await;
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    i.write(&c, a, "fake-a").await;
    i.write(&c, b, "fake-b").await;
    i.reads(&c, a, (200, Some("fake-a"))).await;
    let refused = |r: Option<(u16, Option<String>)>| matches!(r, Some((400 | 403, None)));
    let read = (Op::Read, "read", a);
    let write = (Op::Write, "write", a);
    assert!(refused(i.ask(&c, read, b, None).await));
    assert!(refused(i.ask(&c, read, a, Some("x")).await));
    assert!(refused(i.ask(&c, write, a, None).await));
    assert!(refused(i.ask(&c, write, b, Some("x")).await));
    assert!(refused(
        i.ask(&c, (Op::Read, "write", a), a, Some("x")).await
    ));
    assert!(refused(i.ask(&c, (Op::Write, "setup", a), a, None).await));
    // A value whose credential was removed goes too.
    sqlx::query("insert into removed_credentials values ($1, now() - interval '1 hour')")
        .bind(a)
        .execute(&i.pool)
        .await
        .unwrap();
    i.reads(&c, a, (404, None)).await;
    i.reads(&c, b, (200, Some("fake-b"))).await;
    c.stop().await;
}

#[tokio::test]
async fn a_first_start_cut_short_is_started_over() {
    let Some(i) = Install::new().await else {
        return;
    };
    let c = i.start().await;
    until("the store's first rows", async || {
        sqlx::query_scalar::<_, i64>("select count(*) from openbao_kv_store")
            .fetch_one(&i.pool)
            .await
            .is_ok_and(|n| n > 0)
    })
    .await;
    // As a power cut would: the supervisor and the store go at once.
    c.store.abort();
    let _ = c.store.await;
    assert!(
        !i.set_up().await,
        "it was cut short too late to test anything"
    );
    c.stopper.stop();
    let c = i.start().await;
    until("the store", async || i.set_up().await).await;
    let id = Uuid::new_v4();
    i.write(&c, id, "fake").await;
    c.stop().await;
}

#[tokio::test]
async fn values_outlive_a_killed_store_and_a_new_master_key() {
    let Some(i) = Install::new().await else {
        return;
    };
    let id = Uuid::new_v4();
    let c = i.start().await;
    i.write(&c, id, "fake").await;
    let mine = format!("stafet-store-{}-{}/", std::process::id(), i.port);
    let killed = std::process::Command::new("pkill")
        .args(["-9", "-f", &mine])
        .status()
        .unwrap();
    assert!(killed.success());
    i.reads(&c, id, (200, Some("fake"))).await;
    c.stop().await;

    // The new key first with the old one below it, then the new one alone.
    for keys in [&[&*i.new, &*i.old][..], &[&*i.new]] {
        i.keys(keys);
        let c = i.start().await;
        i.reads(&c, id, (200, Some("fake"))).await;
        // The store has been told of the keys by the time it is ready.
        until("the keys", async || {
            i.ask(&c, (Op::Write, "write", id), id, Some("fake"))
                .await
                .is_some_and(|r| r.0 == 200)
        })
        .await;
        c.stop().await;
    }
}

/// In Docker the public address is a forwarded port, which answers before the
/// store runs, or nothing there answers at all. The certificate may also be
/// from an authority this machine does not know.
#[tokio::test]
async fn a_store_with_tls_starts_whatever_is_at_its_public_address() {
    let Some(i) = Install::new().await else {
        return;
    };
    let made = rcgen::generate_simple_self_signed(vec!["board.invalid".into()]).unwrap();
    let (cert, key) = (i.dir.path().join("cert.pem"), i.dir.path().join("key.pem"));
    std::fs::write(&cert, made.cert.pem()).unwrap();
    std::fs::write(&key, made.signing_key.serialize_pem()).unwrap();
    let c = i
        .start_with(|c| {
            c.vault_url = Some(format!("https://board.invalid:{}", i.port));
            c.tls_cert_file = Some(cert);
            c.tls_key_file = Some(key);
        })
        .await;
    until("the store", async || i.set_up().await).await;
    c.stop().await;
}
