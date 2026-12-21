//! `stafet serve` as an install runs it: no `--dev`, TLS with a private
//! CA, a master key, the first sign-in by invite, and two copies.

mod common;

use std::{
    path::Path,
    process::{Child, Stdio},
    time::Duration,
};

use common::Machine;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use stafet_testkit::TestDb;

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A CA and a certificate for localhost from it, as PEM files in `dir`.
fn certificates(dir: &Path) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(vec![]).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_pem = ca.self_signed(&ca_key).unwrap().pem();
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .signed_by(&key, &Issuer::new(ca, ca_key))
        .unwrap();
    std::fs::write(dir.join("ca.pem"), ca_pem).unwrap();
    std::fs::write(dir.join("cert.pem"), leaf.pem()).unwrap();
    std::fs::write(dir.join("key.pem"), key.serialize_pem()).unwrap();
}

fn port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

async fn start(m: &Machine, port: u16) -> Running {
    let mut child = m
        .command(&["serve", "--listen", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            return Running(child);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("the server did not start");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_install_with_tls_a_master_key_and_two_copies() {
    let db = TestDb::new().await;
    let dir = tempfile::tempdir().unwrap();
    let at = |f: &str| dir.path().join(f).display().to_string();
    certificates(dir.path());
    let (pa, pb) = (port(), port());
    let (a, b) = (
        format!("https://localhost:{pa}"),
        format!("https://localhost:{pb}"),
    );
    let server = Machine::new()
        .with("STAFET_DATABASE_URL", db.url())
        .with("STAFET_MASTER_KEY_FILE", &at("master.key"))
        .with("STAFET_TLS_CERT_FILE", &at("cert.pem"))
        .with("STAFET_TLS_KEY_FILE", &at("key.pem"))
        .with("STAFET_PUBLIC_URL", &a)
        .with("STAFET_FILES", &at("files"))
        .with("STAFET_BOOTSTRAP_ADMIN", "user:ada")
        .with("STAFET_BOOTSTRAP_FILE", &at("invite"));
    server.run(&["keys", "new", &at("master.key")]).await.ok();
    server.run(&["serve", "--check"]).await.ok();
    let first = start(&server, pa).await;
    let _second = start(&server, pb).await;

    // A client that does not know the CA is told what to do about it.
    let ada = Machine::new();
    let login = ["--url", &a, "login", "--invite", &at("invite")];
    let o = ada.run(&login).await;
    assert_eq!(o.code, 1);
    assert!(o.stderr.contains("SSL_CERT_FILE"), "{}", o.stderr);
    let ada = ada.with("SSL_CERT_FILE", &at("ca.pem"));
    ada.run(&login).await.ok();
    let who = ada.run(&["--json", "whoami"]).await.ok().json();
    assert_eq!(who["principal"], "user:ada");

    // A change through one copy ends a wait on the other.
    ada.run(&[
        "api-key",
        "new",
        "user:ada",
        "--name",
        "b",
        "--out",
        &at("key"),
    ])
    .await
    .ok();
    let on_b = Machine::new()
        .with("SSL_CERT_FILE", &at("ca.pem"))
        .with("STAFET_URL", &b)
        .with(
            "STAFET_TOKEN",
            std::fs::read_to_string(at("key")).unwrap().trim(),
        );
    let t = ada
        .run(&[
            "--json",
            "task",
            "new",
            "ops",
            "check the backups",
            "--for",
            "user:ada",
        ])
        .await
        .ok()
        .json();
    let id = t["id"]
        .as_str()
        .or(t["task"]["id"].as_str())
        .unwrap()
        .to_owned();
    let wait = ["task", "wait", &id, "--timeout", "20s"];
    let (waited, done) = tokio::join!(on_b.run(&wait), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        ada.run(&["task", "done", &id, "--text", "they restore"])
            .await
    });
    done.ok();
    waited.ok();

    // One copy gone, the other still serves.
    drop(first);
    on_b.run(&["post", "ops", "still here"]).await.ok();

    // The wrong master key is found before it matters.
    on_b.run(&[
        "hook",
        "set",
        "alerts",
        "--channel",
        "ops",
        "--makes",
        "post",
    ])
    .await
    .ok();
    server.run(&["serve", "--check"]).await.ok();
    server.run(&["keys", "new", &at("other.key")]).await.ok();
    let wrong = server.with("STAFET_MASTER_KEY_FILE", &at("other.key"));
    let o = wrong.run(&["serve", "--check"]).await;
    assert_eq!(o.code, 1, "{}", o.stdout);
    assert!(o.stdout.contains("need another key"), "{}", o.stdout);
}
