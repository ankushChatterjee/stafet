//! The credential proxy against a real TLS upstream on loopback: it adds
//! the credential, refuses what its limits do not allow, returns redirects
//! unfollowed, scrubs the value from what comes back, serves only while its
//! claim is live, and reports every request it saw.

mod common;

use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::upstream::{SECRET, Seen, upstream};
use stafet_client::proto::{
    Id, IdKind, Principal,
    api::{Redacted, credentials::ReportedUse},
    credentials::Limits,
};
use stafet_runner::proxy::{Gate, Kept, MASK, Proxy, Serves};

type Reported = Arc<Mutex<Vec<ReportedUse>>>;

fn limits() -> Limits {
    Limits {
        hosts: vec!["api.example.com".into()],
        methods: vec!["GET".into()],
        paths: vec!["/repos/acme".into()],
    }
}

fn fixer() -> Principal {
    "agent:web/fixer".parse().unwrap()
}

/// What a proxy for `fixer` on claim `task` at epoch 3 needs, and what it
/// reported, as the runner's audit would be handed it.
fn serves(gate: Gate, task: Id) -> (Serves, Reported) {
    let reported = Reported::default();
    let sink = reported.clone();
    let s = Serves {
        agent: fixer(),
        task,
        epoch: 3,
        gate,
        sink: Arc::new(move |u| sink.lock().unwrap().push(u)),
    };
    (s, reported)
}

fn open_gate() -> Gate {
    Gate::open_until(Instant::now() + Duration::from_secs(300))
}

async fn proxy_with(kept: Kept, gate: Gate) -> (Proxy, String, Seen, Reported) {
    log();
    let (addr, cert, seen) = upstream();
    let up = stafet_runner::upstream_client(&[cert], &[("api.example.com".into(), addr)]).unwrap();
    let (serves, reported) = serves(gate, Id::new(IdKind::Message));
    let p = Proxy::start(vec![kept], up, serves).await.unwrap();
    let env = p.env();
    assert_eq!(env[0].0, "STAFET_PROXY_GH");
    let base = env[0].1.clone();
    (p, base, seen, reported)
}

async fn proxy() -> (Proxy, String, Seen) {
    let kept = Kept::bearer("GH", Redacted::new(SECRET), limits());
    let (p, base, seen, _) = proxy_with(kept, open_gate()).await;
    (p, base, seen)
}

/// Plain HTTP, as an agent would talk to its proxy.
fn agent_http() -> reqwest::Client {
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(rustls::RootCertStore::empty())
    .with_no_client_auth();
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

#[tokio::test]
async fn adds_the_credential_and_scrubs_it_from_the_answer() {
    let kept = Kept::bearer("GH", Redacted::new(SECRET), limits());
    let (_p, base, seen, reported) = proxy_with(kept, open_gate()).await;
    let r = agent_http()
        .get(format!("{base}/api.example.com/repos/acme/echo?x=1"))
        .header("authorization", "Bearer the-agents-own")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let echo = r.headers()["x-echo"].to_str().unwrap().to_owned();
    let body = r.text().await.unwrap();
    assert!(
        !echo.contains(SECRET) && echo.contains("redacted"),
        "{echo}"
    );
    assert!(!body.contains(SECRET), "{body}");
    let mask = String::from_utf8_lossy(MASK);
    assert_eq!(body, format!("start {mask} middle {mask}{mask} end"));

    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 1);
    let h = &heads[0];
    assert!(h.starts_with("GET /repos/acme/echo?x=1 HTTP/1.1"), "{h}");
    assert_eq!(h.matches("authorization:").count(), 1, "{h}");
    assert!(h.contains(&format!("authorization: Bearer {SECRET}")));
    assert!(!h.contains("the-agents-own"));
    assert!(h.contains("accept-encoding: identity"));

    let uses = reported.lock().unwrap().clone();
    assert_eq!(uses.len(), 1);
    let u = &uses[0];
    assert_eq!(
        (
            u.credential.as_str(),
            u.method.as_str(),
            u.host.as_str(),
            u.path.as_str(),
            u.allowed,
            u.epoch
        ),
        ("GH", "GET", "api.example.com", "/repos/acme/echo", true, 3)
    );
    assert_eq!(u.agent, fixer());
    // The value is nowhere in what is reported.
    assert!(!format!("{u:?}").contains(SECRET));
}

/// A request that names the credential but is not allowed is reported too,
/// as refused and why; it never reaches the upstream.
#[tokio::test]
async fn a_refused_request_is_reported_as_refused() {
    let kept = Kept::bearer("GH", Redacted::new(SECRET), limits());
    let (_p, base, seen, reported) = proxy_with(kept, open_gate()).await;
    for path in [
        "/evil.example.com/repos/acme/x",
        "/api.example.com/repos/acmevil/x",
    ] {
        let r = agent_http()
            .get(format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
    }
    let r = agent_http()
        .post(format!("{base}/api.example.com/repos/acme/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(seen.lock().unwrap().is_empty());
    let uses = reported.lock().unwrap().clone();
    let got: Vec<_> = uses
        .iter()
        .map(|u| (u.allowed, u.reason.clone().unwrap_or_default()))
        .collect();
    assert_eq!(
        got,
        [
            (false, "host not allowed".to_owned()),
            (false, "path not allowed".to_owned()),
            (false, "method not allowed".to_owned()),
        ]
    );
    // One that names no credential is nobody's use.
    let r = agent_http()
        .get(format!(
            "{}/nope/api.example.com/repos/acme/x",
            base.rsplit_once('/').unwrap().0
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(reported.lock().unwrap().len(), 3);
}

/// The proxy serves while its claim is live and not a request after: shut
/// when the claim ends or is lost, and lapsed a lease after the last
/// renewal the runner saw answered.
#[tokio::test]
async fn it_serves_only_while_the_claim_is_live() {
    let gate = open_gate();
    let kept = Kept::bearer("GH", Redacted::new(SECRET), limits());
    let (_p, base, seen, reported) = proxy_with(kept, gate.clone()).await;
    let url = format!("{base}/api.example.com/repos/acme/echo");
    assert_eq!(agent_http().get(&url).send().await.unwrap().status(), 200);

    gate.shut();
    let r = agent_http().get(&url).send().await.unwrap();
    assert_eq!(r.status(), 403);
    assert!(r.text().await.unwrap().contains("claim has ended"));
    // A renewal that arrives late does not reopen it.
    gate.extend(Instant::now() + Duration::from_secs(300));
    assert_eq!(agent_http().get(&url).send().await.unwrap().status(), 403);
    assert_eq!(seen.lock().unwrap().len(), 1, "only the first reached out");
    let got: Vec<_> = reported.lock().unwrap().iter().map(|u| u.allowed).collect();
    assert_eq!(got, [true, false, false]);

    // Left without a renewal, it lapses by itself.
    let gate = open_gate();
    let kept = Kept::bearer("GH", Redacted::new(SECRET), limits());
    let (_p, base, _seen, _) = proxy_with(kept, gate.clone()).await;
    let url = format!("{base}/api.example.com/repos/acme/echo");
    gate.extend(Instant::now() + Duration::from_secs(2));
    assert_eq!(agent_http().get(&url).send().await.unwrap().status(), 200);
    gate.extend(Instant::now() + Duration::from_millis(300));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(agent_http().get(&url).send().await.unwrap().status(), 403);
    gate.extend(Instant::now() + Duration::from_secs(60));
    assert_eq!(agent_http().get(&url).send().await.unwrap().status(), 200);
}

/// A credential entry names the agents it serves; one it does not serve
/// gets nothing, though the proxy runs for it.
#[tokio::test]
async fn a_credential_is_served_only_to_the_agents_it_names() {
    let mut kept = Kept::bearer("GH", Redacted::new(SECRET), limits());
    kept.agents = Some(vec!["agent:web/other".parse().unwrap()]);
    let (_p, base, seen, reported) = proxy_with(kept, open_gate()).await;
    let r = agent_http()
        .get(format!("{base}/api.example.com/repos/acme/echo"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    assert!(seen.lock().unwrap().is_empty());
    assert_eq!(
        reported.lock().unwrap()[0].reason.as_deref(),
        Some("agent not allowed")
    );
}

#[tokio::test]
async fn a_redirect_comes_back_unfollowed_and_scrubbed() {
    let (_p, base, seen) = proxy().await;
    let r = agent_http()
        .get(format!("{base}/api.example.com/repos/acme/redirect"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 302);
    let loc = r.headers()["location"].to_str().unwrap();
    assert!(
        loc.starts_with("https://evil.example.com/") && !loc.contains(SECRET),
        "{loc}"
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// Sends `raw` as is and answers the status line.
fn raw(addr: SocketAddr, raw: &str) -> String {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let raw = raw.replacen("\r\n", "\r\nConnection: close\r\n", 1);
    s.write_all(raw.as_bytes()).unwrap();
    let mut out = vec![];
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out)
        .lines()
        .next()
        .unwrap_or("")
        .to_owned()
}

// Many threads: the raw requests below block theirs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bypasses_on_the_wire_never_reach_the_upstream() {
    let (p, base, seen) = proxy().await;
    let addr = p.addr;
    let pw = base.rsplit('/').next().unwrap().to_owned();
    let host = addr.to_string();
    let ok = format!("/{pw}/api.example.com/repos/acme/echo");
    let cases = [
        format!("GET http://api.example.com/repos/acme/echo HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET http://{host}{ok} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!("GET {ok} HTTP/1.1\r\nHost: api.example.com\r\n\r\n"),
        format!("GET {ok} HTTP/1.1\r\nHost: {host}\r\nHost: api.example.com\r\n\r\n"),
        format!("GET {ok} HTTP/1.1\r\n\r\n"),
        format!(
            "POST {ok} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd"
        ),
        format!(
            "GET /{pw}/api.example.com/repos/acme%2F..%2Fother HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!(
            "GET /{pw}/api.example.com/repos/acme/../../other HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!(
            "GET /{pw}/user:pw@api.example.com/repos/acme/echo HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!(
            "GET /{pw}/API.EXAMPLE.COM.evil.com/repos/acme/echo HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
        format!("DELETE {ok} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
        format!(
            "GET /not-the-password/api.example.com/repos/acme/echo HTTP/1.1\r\nHost: {host}\r\n\r\n"
        ),
    ];
    for c in &cases {
        let status = raw(addr, c);
        assert!(
            status.starts_with("HTTP/1.1 4"),
            "{c:?} answered {status:?}"
        );
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    // The same connection setup, done right, goes through.
    let status = raw(addr, &format!("GET {ok} HTTP/1.1\r\nHost: {host}\r\n\r\n"));
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
}

#[tokio::test]
async fn the_value_is_never_in_debug_or_the_log() {
    let log = log();
    let (p, base, _seen) = proxy().await;
    let http = agent_http();
    for path in [
        "/api.example.com/repos/acme/echo",
        "/api.example.com/repos/other",
        "/nowhere.example.com/x",
    ] {
        let _ = http
            .get(format!("{base}{path}"))
            .send()
            .await
            .unwrap()
            .text()
            .await;
    }
    assert!(!format!("{p:?}").contains(SECRET));
    let got = stafet_runner::credentials::Held {
        name: "GH".into(),
        variable: "GH".into(),
        value: Redacted::new(SECRET),
        expose: false,
        limits: limits(),
        agents: None,
        allow_unisolated: false,
    };
    assert!(!format!("{got:?}").contains(SECRET));
    let text = String::from_utf8_lossy(&log.lock().unwrap()).into_owned();
    assert!(
        text.contains("proxy refused"),
        "the log was captured: {text}"
    );
    assert!(!text.contains(SECRET), "{text}");
}

/// Everything this file's tests log, through one global subscriber: a
/// scoped one misses events whose callsite another test thread saw first.
fn log() -> Arc<Mutex<Vec<u8>>> {
    static LOG: std::sync::OnceLock<Arc<Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || Writer(sink.clone()))
            .init();
        log
    })
    .clone()
}

struct Writer(Arc<Mutex<Vec<u8>>>);

impl Write for Writer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A compressed answer would carry the value in a form the scrubber cannot
/// see, so it is refused, even when the upstream ignores `identity`.
#[tokio::test]
async fn a_compressed_answer_is_refused() {
    let (_p, base, seen) = proxy().await;
    let r = agent_http()
        .get(format!("{base}/api.example.com/repos/acme/gzip"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    assert!(!r.text().await.unwrap().contains(SECRET));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

/// hyper reads a request with both a length and chunked encoding by its
/// chunks and drops the length, so the proxy's own check never sees both
/// (E6 found the case above passing only because POST was not granted).
/// What matters holds: the proxy frames what it sends, so nothing written
/// after the chunks reaches the upstream as a request of its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_length_beside_chunked_smuggles_nothing() {
    let (addr, cert, seen) = upstream();
    let up = stafet_runner::upstream_client(&[cert], &[("api.example.com".into(), addr)]).unwrap();
    let any_method = Limits {
        methods: vec![],
        ..limits()
    };
    let (serves, _) = serves(open_gate(), Id::new(IdKind::Message));
    let p = Proxy::start(
        vec![Kept::bearer("GH", Redacted::new(SECRET), any_method)],
        up,
        serves,
    )
    .await
    .unwrap();
    let pw = p.env()[0].1.rsplit('/').next().unwrap().to_owned();
    let host = p.addr.to_string();
    let hidden =
        format!("GET /{pw}/api.example.com/repos/acme/smuggled HTTP/1.1\r\nHost: {host}\r\n\r\n");
    let req = format!(
        "POST /{pw}/api.example.com/repos/acme/echo HTTP/1.1\r\nHost: {host}\r\nContent-Length: {}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n{hidden}",
        5 + hidden.len()
    );
    let status = raw(p.addr, &req);
    assert!(status.starts_with("HTTP/1.1 200"), "{status}");
    let heads = seen.lock().unwrap().clone();
    assert_eq!(heads.len(), 1, "{heads:?}");
    assert!(heads[0].starts_with("POST /repos/acme/echo"), "{heads:?}");
}
