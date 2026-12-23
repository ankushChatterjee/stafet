//! Plain `git clone` and `git push` of a repo's usual URL, by an agent that
//! holds no credential: real git, through the proxy, to a real git server
//! (`git http-backend`) over TLS that answers nobody without the right one.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use rustls::{ServerConnection, StreamOwned, pki_types::PrivateKeyDer};
use stafet_client::proto::{
    Id, IdKind,
    api::{Redacted, credentials::ReportedUse},
    credentials::Limits,
};
use stafet_runner::proxy::{Gate, Kept, Proxy, Serves};

const HOST: &str = "git.example.com";
const VALUE: &str = "fake-git-value-0123456789";
/// `x-access-token:` and the value.
const BASIC: &str = "Basic eC1hY2Nlc3MtdG9rZW46ZmFrZS1naXQtdmFsdWUtMDEyMzQ1Njc4OQ==";

fn git(dir: &Path, env: &[(String, String)], args: &[&str]) -> Output {
    Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(env.iter().cloned())
        .output()
        .unwrap()
}

fn ok(o: &Output) -> String {
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{err}");
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

/// Serves the bare repos under `root`; its address and certificate.
fn git_server(root: PathBuf) -> (SocketAddr, Vec<u8>) {
    let c = rcgen::generate_simple_self_signed(vec![HOST.into()]).unwrap();
    let cert = c.cert.der().clone();
    let key = PrivateKeyDer::try_from(c.signing_key.serialize_der()).unwrap();
    let config =
        Arc::new(stafet_crypto::tls::hooks_server_config(vec![cert.clone()], key).unwrap());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    thread::spawn(move || {
        for sock in l.incoming().flatten() {
            let (config, root) = (config.clone(), root.clone());
            thread::spawn(move || answer(sock, config, &root));
        }
    });
    (addr, cert.to_vec())
}

/// One request, as a web server hands it to `git http-backend`.
fn answer(sock: TcpStream, config: Arc<rustls::ServerConfig>, root: &Path) -> Option<()> {
    let tls = StreamOwned::new(ServerConnection::new(config).unwrap(), sock);
    let mut r = BufReader::new(tls);
    let mut line = || {
        let mut l = String::new();
        r.read_line(&mut l).ok()?;
        Some(l.trim_end().to_owned())
    };
    let first = line()?;
    let mut heads = std::collections::BTreeMap::new();
    loop {
        let l = line()?;
        let Some((k, v)) = l.split_once(':') else {
            break;
        };
        heads.insert(k.to_ascii_lowercase(), v.trim().to_owned());
    }
    let mut body = vec![];
    if heads.contains_key("transfer-encoding") {
        loop {
            let mut size = String::new();
            r.read_line(&mut size).ok()?;
            let n = u64::from_str_radix(size.trim(), 16).ok()?;
            (&mut r).take(n).read_to_end(&mut body).ok()?;
            r.read_line(&mut size).ok()?;
            if n == 0 {
                break;
            }
        }
    } else if let Some(n) = heads.get("content-length") {
        (&mut r).take(n.parse().ok()?).read_to_end(&mut body).ok()?;
    }
    let mut w = r.into_inner();
    let h = |k: &str| heads.get(k).cloned().unwrap_or_default();
    if h("authorization") != BASIC {
        let no = b"HTTP/1.1 401 No\r\nwww-authenticate: Basic\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        w.write_all(no).ok()?;
        w.conn.send_close_notify();
        return w.flush().ok();
    }
    let mut words = first.split(' ');
    let (method, url) = (words.next()?, words.next()?);
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let mut cgi = Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("REMOTE_USER", "t")
        .env("REQUEST_METHOD", method)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("CONTENT_TYPE", h("content-type"))
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("HTTP_CONTENT_ENCODING", h("content-encoding"))
        .env("GIT_PROTOCOL", h("git-protocol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut to = cgi.stdin.take()?;
    let feed = thread::spawn(move || to.write_all(&body));
    let out = cgi.wait_with_output().ok()?.stdout;
    let _ = feed.join();
    let at = out.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&out[..at]);
    let status = head.lines().find_map(|l| l.strip_prefix("Status: "));
    let status = status.unwrap_or("200 OK");
    let n = out.len() - at - 4;
    write!(
        w,
        "HTTP/1.1 {status}\r\n{head}\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n"
    )
    .ok()?;
    w.write_all(&out[at + 4..]).ok()?;
    w.conn.send_close_notify();
    w.flush().ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_clones_and_pushes_by_the_usual_url_with_no_credential_in_hand() {
    let d = tempfile::tempdir().unwrap();
    let at = |p: &str| d.path().join(p);
    for (repo, text) in [("acme/web", "one"), ("other/api", "two")] {
        let src = at("src").join(repo);
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("README"), text).unwrap();
        // More than git sends or takes in one piece.
        let noise: Vec<u8> = (0..3_000_000).map(|_| fastrand::u8(..)).collect();
        std::fs::write(src.join("noise"), noise).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "."],
            &["commit", "-qm", "x"],
        ] {
            ok(&git(&src, &[], args));
        }
        let bare = at("host").join(format!("{repo}.git"));
        let bare = bare.to_str().unwrap();
        ok(&git(
            d.path(),
            &[],
            &["clone", "-q", "--bare", src.to_str().unwrap(), bare],
        ));
    }
    let (addr, cert) = git_server(at("host"));
    let up = stafet_runner::upstream_client(&[cert], &[(HOST.into(), addr)]).unwrap();
    let limits = Limits {
        hosts: vec![HOST.into()],
        methods: vec![],
        paths: vec!["/acme".into()],
    };
    let reported = Arc::new(Mutex::new(Vec::<ReportedUse>::new()));
    let sink = reported.clone();
    let serves = Serves {
        agent: "agent:web/fixer".parse().unwrap(),
        task: Id::new(IdKind::Message),
        epoch: 1,
        gate: Gate::open_until(Instant::now() + Duration::from_secs(300)),
        sink: Arc::new(move |u| sink.lock().unwrap().push(u)),
    };
    let kept = vec![Kept::bearer("GIT", Redacted::new(VALUE), limits)];
    let p = Proxy::start(kept, up, serves).await.unwrap();
    let env = p.env();
    assert!(!format!("{env:?}").contains(VALUE));

    let forms = [
        ("a", format!("https://{HOST}/acme/web.git")),
        ("b", format!("git@{HOST}:acme/web.git")),
        ("c", format!("ssh://git@{HOST}/acme/web.git")),
    ];
    for (to, url) in &forms {
        ok(&git(d.path(), &env, &["clone", "-q", url, to]));
        assert_eq!(
            std::fs::read_to_string(at(to).join("README")).unwrap(),
            "one"
        );
        // What it clones remembers the real address, not this attempt's.
        let origin = ok(&git(&at(to), &[], &["config", "remote.origin.url"]));
        assert_eq!(&origin, url);
    }

    let more: Vec<u8> = (0..3_000_000).map(|_| fastrand::u8(..)).collect();
    std::fs::write(at("a/more"), more).unwrap();
    for args in [
        &["checkout", "-qb", "fix"][..],
        &["add", "."],
        &["commit", "-qm", "mine"],
    ] {
        ok(&git(&at("a"), &env, args));
    }
    ok(&git(&at("a"), &env, &["push", "-q", "origin", "fix"]));
    let mine = ok(&git(&at("a"), &[], &["rev-parse", "HEAD"]));
    let there = ok(&git(&at("host/acme/web.git"), &[], &["rev-parse", "fix"]));
    assert_eq!(mine, there);

    // Outside its paths the credential is not used, asked for by its
    // address or through the proxy's own.
    let other = format!("https://{HOST}/other/api.git");
    let base = &env.iter().find(|(k, _)| k == "STAFET_PROXY_GIT").unwrap().1;
    let round = format!("{base}/{HOST}/other/api.git");
    for url in [other, round] {
        assert!(
            !git(d.path(), &env, &["clone", "-q", &url, "no"])
                .status
                .success()
        );
    }
    let uses = reported.lock().unwrap().clone();
    assert!(
        uses.iter()
            .any(|u| u.allowed && u.path.ends_with("/git-receive-pack"))
    );
    assert!(
        uses.iter()
            .any(|u| !u.allowed && u.path.starts_with("/other"))
    );
}
