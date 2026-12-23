//! Whether a request may go out with a credential. The limits are the
//! runner config's, and the rule that applies them is
//! `stafet_proto::credentials::may_use`; everything here refuses what it
//! cannot read plainly, rather than normalise it and hope the far side
//! reads it the same way.

use hyper::{HeaderMap, Method, Uri, header};
use stafet_proto::{
    AgentPattern, Principal,
    credentials::{Limits, Request, may_use},
};

/// A request the proxy will send: `https://{host}{path}?{query}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub secret: usize,
    pub host: String,
    pub path: String,
    pub query: Option<String>,
}

/// The proxy's view of one credential: its password path, who it serves
/// and what it allows.
pub struct Route<'a> {
    pub password: &'a str,
    pub limits: &'a Limits,
    /// The agents it serves; `None`: every agent of the runner.
    pub agents: Option<&'a [AgentPattern]>,
}

/// Checks the request line and headers, and answers where it goes or why
/// it is refused. `agent` is the one the proxy runs for.
pub fn check(
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    own_host: &[String],
    agent: &Principal,
    routes: &[Route<'_>],
) -> Result<Target, &'static str> {
    if uri.scheme().is_some() || uri.authority().is_some() {
        return Err("absolute-form requests are refused; send a path");
    }
    let hosts: Vec<_> = headers.get_all(header::HOST).iter().collect();
    match hosts.as_slice() {
        [h] if own_host
            .iter()
            .any(|o| h.to_str().is_ok_and(|h| h.eq_ignore_ascii_case(o))) => {}
        [_] => return Err("Host is not this proxy"),
        _ => return Err("exactly one Host header"),
    }
    if headers.get_all(header::CONTENT_LENGTH).iter().count() > 1 {
        return Err("more than one Content-Length");
    }
    let te: Vec<_> = headers.get_all(header::TRANSFER_ENCODING).iter().collect();
    if !te.is_empty() {
        if headers.contains_key(header::CONTENT_LENGTH) {
            return Err("both Transfer-Encoding and Content-Length");
        }
        if te.len() > 1 || !te[0].as_bytes().eq_ignore_ascii_case(b"chunked") {
            return Err("Transfer-Encoding other than chunked");
        }
    }

    let raw = uri.path();
    let mut parts = raw.strip_prefix('/').unwrap_or(raw).splitn(3, '/');
    let password = parts.next().unwrap_or_default();
    let (secret, route) = routes
        .iter()
        .enumerate()
        .find(|(_, r)| same(r.password, password))
        .ok_or("no such proxy")?;
    let host = parts.next().unwrap_or_default();
    let rest = format!("/{}", parts.next().unwrap_or_default());

    let host = check_host(host)?;
    check_path(&rest)?;
    let req = Request {
        host: &host,
        method: method.as_str(),
        path: &rest,
    };
    may_use(route.agents, route.limits, agent, &req).map_err(|r| r.as_str())?;
    Ok(Target {
        secret,
        host,
        path: rest,
        query: uri.query().map(str::to_owned),
    })
}

/// The host in lower case, if it is made only of what a host name is.
fn check_host(host: &str) -> Result<String, &'static str> {
    let ok_chars = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
    if !ok_chars {
        return Err("host not allowed");
    }
    Ok(host.to_ascii_lowercase())
}

/// Refuses anything a server might read as another path: dot segments,
/// empty segments, backslashes, and encoded slashes, dots or percent signs.
fn check_path(path: &str) -> Result<(), &'static str> {
    if path
        .bytes()
        .any(|b| b == b'\\' || b.is_ascii_control() || !b.is_ascii())
    {
        return Err("path not allowed");
    }
    let lower = path.to_ascii_lowercase();
    for bad in ["%2f", "%5c", "%2e", "%25", "%00"] {
        if lower.contains(bad) {
            return Err("path not allowed");
        }
    }
    let segs: Vec<_> = path[1..].split('/').collect();
    for (i, s) in segs.iter().enumerate() {
        let last = i + 1 == segs.len();
        // Some servers drop a segment's `;` parameters before resolving
        // dots, so `..;x` is `..` to them.
        let bare = s.split(';').next().unwrap_or_default();
        if bare == "." || bare == ".." || (s.is_empty() && !last) {
            return Err("path not allowed");
        }
    }
    Ok(())
}

/// Which credential a request names, and where it asked to go, for the
/// audit of a refusal: `None` when no password matches, since then the
/// request is not any credential's.
pub fn attribute(uri: &Uri, routes: &[Route<'_>]) -> Option<(usize, String, String)> {
    let raw = uri.path();
    let mut parts = raw.strip_prefix('/').unwrap_or(raw).splitn(3, '/');
    let password = parts.next()?;
    let i = routes.iter().position(|r| same(r.password, password))?;
    let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
    let host = cut(parts.next().unwrap_or_default(), 255);
    let path = cut(&format!("/{}", parts.next().unwrap_or_default()), 1024);
    Some((i, host, path))
}

/// Compares without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::header::HeaderValue;

    const OWN: &str = "127.0.0.1:4000";

    fn limits() -> Limits {
        Limits {
            hosts: vec!["api.github.com".into()],
            methods: vec!["GET".into(), "POST".into()],
            paths: vec!["/repos/acme".into()],
        }
    }

    fn agent() -> Principal {
        "agent:web/fixer".parse().unwrap()
    }

    fn run(method: &str, target: &str, extra: &[(&str, &str)]) -> Result<Target, &'static str> {
        let l = limits();
        let routes = [Route {
            password: "pw123",
            limits: &l,
            agents: None,
        }];
        let mut h = HeaderMap::new();
        h.append(header::HOST, HeaderValue::from_static(OWN));
        for (n, v) in extra {
            h.append(
                hyper::header::HeaderName::from_bytes(n.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        let uri: Uri = target.parse().map_err(|_| "unparseable")?;
        let m = Method::from_bytes(method.as_bytes()).unwrap();
        check(&m, &uri, &h, &[OWN.to_owned()], &agent(), &routes)
    }

    #[test]
    fn allows_what_the_grant_names() {
        let t = run(
            "GET",
            "/pw123/api.github.com/repos/acme/web/pulls?state=open",
            &[],
        )
        .unwrap();
        assert_eq!(t.host, "api.github.com");
        assert_eq!(t.path, "/repos/acme/web/pulls");
        assert_eq!(t.query.as_deref(), Some("state=open"));
        assert!(run("POST", "/pw123/API.GitHub.com/repos/acme", &[]).is_ok());
    }

    #[test]
    fn refuses_every_bypass_in_the_table() {
        type Headers<'a> = &'a [(&'a str, &'a str)];
        let attempts: &[(&str, &str, Headers)] = &[
            ("GET", "/wrong/api.github.com/repos/acme/x", &[]),
            ("GET", "/pw123/evil.com/repos/acme/x", &[]),
            ("GET", "/pw123/api.github.com.evil.com/repos/acme/x", &[]),
            ("GET", "/pw123/user:pw@api.github.com/repos/acme/x", &[]),
            ("GET", "/pw123/api.github.com@evil.com/repos/acme/x", &[]),
            ("GET", "/pw123/api.github.com:8443/repos/acme/x", &[]),
            ("GET", "/pw123/api.github.com/repos/acmevil/x", &[]),
            ("GET", "/pw123/api.github.com/repos/acme/../other/x", &[]),
            ("GET", "/pw123/api.github.com/repos/acme/./x", &[]),
            ("GET", "/pw123/api.github.com/repos/acme/%2e%2e/other", &[]),
            ("GET", "/pw123/api.github.com/repos/acme%2F..%2Fother", &[]),
            ("GET", "/pw123/api.github.com/repos/acme%2fx", &[]),
            ("GET", "/pw123/api.github.com/repos/acme/%252e%252e/x", &[]),
            ("GET", "/pw123/api.github.com/repos/acme//x", &[]),
            ("GET", "/pw123/api.github.com/repos/acme\\..\\x", &[]),
            ("GET", "/pw123/api.github.com/REPOS/acme/x", &[]),
            ("get", "/pw123/api.github.com/repos/acme/x", &[]),
            ("DELETE", "/pw123/api.github.com/repos/acme/x", &[]),
            ("GET", "http://api.github.com/repos/acme/x", &[]),
            (
                "GET",
                "http://127.0.0.1:4000/pw123/api.github.com/repos/acme/x",
                &[],
            ),
            (
                "GET",
                "/pw123/api.github.com/repos/acme/x",
                &[("host", "api.github.com")],
            ),
            (
                "GET",
                "/pw123/api.github.com/repos/acme/x",
                &[("content-length", "1"), ("content-length", "2")],
            ),
            (
                "POST",
                "/pw123/api.github.com/repos/acme/x",
                &[("transfer-encoding", "chunked"), ("content-length", "5")],
            ),
            (
                "POST",
                "/pw123/api.github.com/repos/acme/x",
                &[("transfer-encoding", "gzip, chunked")],
            ),
            (
                "POST",
                "/pw123/api.github.com/repos/acme/x",
                &[
                    ("transfer-encoding", "chunked"),
                    ("transfer-encoding", "chunked"),
                ],
            ),
        ];
        for (m, t, h) in attempts {
            assert!(run(m, t, h).is_err(), "{m} {t} {h:?} was allowed");
        }
    }

    #[test]
    fn a_host_that_differs_is_refused() {
        let l = limits();
        let routes = [Route {
            password: "pw123",
            limits: &l,
            agents: None,
        }];
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("localhost:4000"));
        let uri: Uri = "/pw123/api.github.com/repos/acme".parse().unwrap();
        assert!(check(&Method::GET, &uri, &h, &[OWN.into()], &agent(), &routes).is_err());
        h.remove(header::HOST);
        assert!(check(&Method::GET, &uri, &h, &[OWN.into()], &agent(), &routes).is_err());
    }
}
