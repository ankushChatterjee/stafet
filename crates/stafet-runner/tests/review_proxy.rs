//! Review: docs/07 lets a grant name hosts as `*.name`; the proxy must
//! send to the hosts such a grant allows.

use hyper::{HeaderMap, Method, Uri, header, header::HeaderValue};
use stafet_proto::api::access::Conditions;
use stafet_runner::proxy::{Route, check};

#[test]
fn a_wildcard_host_in_the_grant_allows_its_subdomains() {
    let limits = Conditions {
        hosts: vec!["*.githubusercontent.com".into()],
        ..Default::default()
    };
    let routes = [Route {
        password: "pw",
        limits: &limits,
    }];
    let own = "127.0.0.1:4000".to_owned();
    let mut h = HeaderMap::new();
    h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:4000"));
    let uri: Uri = "/pw/raw.githubusercontent.com/acme/web/main/README.md"
        .parse()
        .unwrap();
    let r = check(&Method::GET, &uri, &h, std::slice::from_ref(&own), &routes);
    assert!(r.is_ok(), "refused: {r:?}");
    // And never the bare suffix or a lookalike.
    for bad in [
        "/pw/githubusercontent.com/x",
        "/pw/evilgithubusercontent.com/x",
    ] {
        let uri: Uri = bad.parse().unwrap();
        assert!(
            check(&Method::GET, &uri, &h, std::slice::from_ref(&own), &routes).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_dot_segment_with_parameters_is_refused() {
    let limits = Conditions {
        hosts: vec!["api.example.com".into()],
        paths: vec!["/repos/acme".into()],
        ..Default::default()
    };
    let routes = [Route {
        password: "pw",
        limits: &limits,
    }];
    let own = "127.0.0.1:4000".to_owned();
    let mut h = HeaderMap::new();
    h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:4000"));
    for bad in [
        "/pw/api.example.com/repos/acme/..;/admin",
        "/pw/api.example.com/repos/acme/.;x/y",
        "/pw/api.example.com/repos/acme/..;jsessionid=1/admin",
    ] {
        let uri: Uri = bad.parse().unwrap();
        assert!(
            check(&Method::GET, &uri, &h, std::slice::from_ref(&own), &routes).is_err(),
            "{bad}"
        );
    }
    let ok: Uri = "/pw/api.example.com/repos/acme/a;b/c".parse().unwrap();
    assert!(check(&Method::GET, &ok, &h, &[own], &routes).is_ok());
}
