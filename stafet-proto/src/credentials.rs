//! Credentials and channel needs: the rules both sides of the wire share.
//! A credential's value lives only in a runner's config; the board knows
//! its name. These functions say whether a name is well formed, which
//! needs a channel has, whether a session fills an agent's names, and
//! whether one request may use a credential. They are pure and
//! property-tested here, in `stafet-proto`, because the runner uses them
//! and a client crate never depends on `stafet-core`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{AgentPattern, Invalid, Principal};

/// Longest credential or need name.
pub const MAX_NAME: usize = 64;
/// Longest one-line description of a need.
pub const MAX_NEED_DESCRIPTION: usize = 200;
/// Most needs one channel sets itself.
pub const MAX_NEEDS: usize = 50;

/// A credential's name, or a need's: letters, digits, `_`, `-` and `.`, as
/// an environment variable or a vault path would allow.
pub fn check_name(name: &str) -> Result<(), Invalid> {
    if name.is_empty() || name.len() > MAX_NAME {
        return Err(Invalid::new(format!(
            "a credential name is 1 to {MAX_NAME} characters"
        )));
    }
    if let Some(c) = name
        .chars()
        .find(|&c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        return Err(Invalid::new(format!(
            "credential name {name:?} has {c:?}; names use letters, digits, '_', '-' and '.'"
        )));
    }
    Ok(())
}

/// What a channel's tasks need the runner to hold: a credential's name and
/// a line saying what it is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    pub name: String,
    pub description: String,
}

/// A channel's own list: well-formed names, none twice, one-line
/// descriptions of bounded length.
pub fn check_needs(needs: &[Need]) -> Result<(), Invalid> {
    if needs.len() > MAX_NEEDS {
        return Err(Invalid::new(format!(
            "a channel sets at most {MAX_NEEDS} needs"
        )));
    }
    let mut seen = BTreeSet::new();
    for n in needs {
        check_name(&n.name)?;
        if !seen.insert(n.name.as_str()) {
            return Err(Invalid::new(format!("need {:?} is listed twice", n.name)));
        }
        let d = &n.description;
        if d.trim().is_empty() || d.chars().count() > MAX_NEED_DESCRIPTION {
            return Err(Invalid::new(format!(
                "the description of need {:?} is 1 to {MAX_NEED_DESCRIPTION} characters",
                n.name
            )));
        }
        if d.chars().any(char::is_control) {
            return Err(Invalid::new(format!(
                "the description of need {:?} is one line",
                n.name
            )));
        }
    }
    Ok(())
}

/// The needs that apply to a channel: each channel's own list from the
/// root down to it. A child adds to its ancestors'; one that lists a name
/// again replaces its description, keeping the name's place. A channel that
/// sets nothing adds nothing.
pub fn merge_needs(root_first: &[&[Need]]) -> Vec<Need> {
    let mut out: Vec<Need> = vec![];
    for list in root_first {
        for n in *list {
            match out.iter_mut().find(|o| o.name == n.name) {
                Some(o) => o.description.clone_from(&n.description),
                None => out.push(n.clone()),
            }
        }
    }
    out
}

/// Which of `wanted` the session did not state: empty when it fills them.
/// A session fills an agent's `run.secrets`, and a channel's needs, from
/// the names its runner stated for that agent, and nothing else.
pub fn missing<'a>(
    wanted: impl IntoIterator<Item = &'a str>,
    stated: &BTreeSet<String>,
) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in wanted {
        if !stated.contains(w) && !out.iter().any(|o| o == w) {
            out.push(w.to_owned());
        }
    }
    out
}

/// What a credential's proxy allows: hosts (`api.example.com`, or
/// `*.example.com` for any name under it, never the bare name), methods
/// (empty: any) and path prefixes (empty: any). No hosts: none.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
}

/// Checks a configured set of limits, so a request never meets one it
/// cannot apply.
pub fn check_limits(c: &Limits) -> Result<(), Invalid> {
    let bad = |m: String| Err(Invalid::new(m));
    for (what, list) in [
        ("hosts", &c.hosts),
        ("methods", &c.methods),
        ("paths", &c.paths),
    ] {
        if list.len() > 100 {
            return bad(format!("{what} has at most 100 entries"));
        }
        if list.iter().any(|v| {
            v.is_empty()
                || v.len() > 255
                || v.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        }) {
            return bad(format!(
                "each of {what} is 1 to 255 characters, without spaces"
            ));
        }
    }
    for h in &c.hosts {
        let name = h.strip_prefix("*.").unwrap_or(h);
        let ok = name.contains('.') || name == "localhost";
        let chars = name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
        if !ok || !chars || name.contains('*') || h != &h.to_ascii_lowercase() {
            return bad(format!(
                "{h:?} is not a host: a lowercase name, or `*.` and a name"
            ));
        }
    }
    for m in &c.methods {
        if !m.bytes().all(|b| b.is_ascii_uppercase()) {
            return bad(format!("{m:?} is not a method: GET, POST and so on"));
        }
    }
    for p in &c.paths {
        if !p.starts_with('/') || p.contains("..") || p.contains('?') || p.contains('#') {
            return bad(format!(
                "{p:?} is not a path prefix: it starts with '/', without '..', '?' or '#'"
            ));
        }
    }
    Ok(())
}

/// The request a credential would be used for. `host` is as the agent
/// wrote it; `path` has no query.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub host: &'a str,
    pub method: &'a str,
    pub path: &'a str,
}

/// Why a credential was refused for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Agent,
    Host,
    Method,
    Path,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Agent => "agent not allowed",
            Self::Host => "host not allowed",
            Self::Method => "method not allowed",
            Self::Path => "path not allowed",
        }
    }
}

/// Whether `agent` is one the credential serves: `agents` lists them, or
/// is `None` for every agent the runner serves.
pub fn serves(agents: Option<&[AgentPattern]>, agent: &Principal) -> bool {
    agents.is_none_or(|l| l.iter().any(|p| p.matches(agent)))
}

/// Whether `host` (any case) is one of `allowed`, by the rules of
/// [`Limits`].
pub fn host_allowed(host: &str, allowed: &[String]) -> bool {
    let host = host.to_ascii_lowercase();
    allowed.iter().any(|a| match a.strip_prefix("*.") {
        Some(suffix) => host
            .strip_suffix(&suffix.to_ascii_lowercase())
            .and_then(|l| l.strip_suffix('.'))
            .is_some_and(|l| !l.is_empty() && !l.ends_with('.')),
        None => a.eq_ignore_ascii_case(&host),
    })
}

/// `path` is `prefix` or below it, on a whole segment: `/v1/foo` covers
/// `/v1/foo` and `/v1/foo/bar`, not `/v1/foobar`.
pub fn path_under(path: &str, prefix: &str) -> bool {
    path == prefix
        || (path.starts_with(prefix)
            && (prefix.ends_with('/') || path.as_bytes().get(prefix.len()) == Some(&b'/')))
}

/// May this agent, for this request, use this credential? The one rule
/// the proxy applies to every request it is asked to make.
pub fn may_use(
    agents: Option<&[AgentPattern]>,
    limits: &Limits,
    agent: &Principal,
    req: &Request<'_>,
) -> Result<(), Refusal> {
    if !serves(agents, agent) {
        return Err(Refusal::Agent);
    }
    if !host_allowed(req.host, &limits.hosts) {
        return Err(Refusal::Host);
    }
    if !limits.methods.is_empty() && !limits.methods.iter().any(|m| m == req.method) {
        return Err(Refusal::Method);
    }
    if !limits.paths.is_empty() && !limits.paths.iter().any(|p| path_under(req.path, p)) {
        return Err(Refusal::Path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn p(s: &str) -> Principal {
        s.parse().unwrap()
    }

    fn need(n: &str, d: &str) -> Need {
        Need {
            name: n.into(),
            description: d.into(),
        }
    }

    #[test]
    fn a_path_prefix_covers_whole_segments() {
        assert!(path_under("/v1/foo", "/v1/foo"));
        assert!(path_under("/v1/foo/bar", "/v1/foo"));
        assert!(path_under("/v1/foo/", "/v1/foo"));
        assert!(!path_under("/v1/foobar", "/v1/foo"));
        assert!(!path_under("/v1", "/v1/foo"));
        assert!(path_under("/v1/foo", "/"));
        assert!(path_under("/v1/foo", "/v1/"));
    }

    #[test]
    fn a_host_wildcard_is_a_name_under_never_the_name() {
        let a = vec!["*.example.com".to_owned(), "api.github.com".to_owned()];
        assert!(host_allowed("x.example.com", &a));
        assert!(host_allowed("X.Example.COM", &a));
        assert!(host_allowed("API.github.com", &a));
        assert!(!host_allowed("example.com", &a));
        assert!(!host_allowed("evilexample.com", &a));
        assert!(!host_allowed("a..example.com", &a));
        assert!(!host_allowed("anything.com", &[]));
    }

    #[test]
    fn may_use_checks_agent_host_method_and_path() {
        let l = Limits {
            hosts: vec!["api.github.com".into()],
            methods: vec!["GET".into()],
            paths: vec!["/repos".into()],
        };
        let me = p("agent:fixer");
        let ok = Request {
            host: "api.github.com",
            method: "GET",
            path: "/repos/x",
        };
        assert_eq!(may_use(None, &l, &me, &ok), Ok(()));
        assert_eq!(
            may_use(Some(&["agent:other/*".parse().unwrap()]), &l, &me, &ok),
            Err(Refusal::Agent)
        );
        let bad = |r: Request<'_>| may_use(Some(&["agent:*".parse().unwrap()]), &l, &me, &r);
        assert_eq!(
            bad(Request {
                host: "evil.com",
                ..ok
            }),
            Err(Refusal::Host)
        );
        assert_eq!(
            bad(Request {
                method: "POST",
                ..ok
            }),
            Err(Refusal::Method)
        );
        assert_eq!(
            bad(Request {
                path: "/reposx",
                ..ok
            }),
            Err(Refusal::Path)
        );
        assert_eq!(bad(ok), Ok(()));
    }

    #[test]
    fn limits_are_checked() {
        let ok = Limits {
            hosts: vec!["api.github.com".into(), "*.example.com".into()],
            methods: vec!["GET".into()],
            paths: vec!["/repos/".into()],
        };
        assert!(check_limits(&ok).is_ok());
        for hosts in [
            vec!["*"],
            vec!["evil.com/x"],
            vec!["API.github.com"],
            vec!["a.*.com"],
        ] {
            let l = Limits {
                hosts: hosts.iter().map(|s| (*s).to_owned()).collect(),
                ..Limits::default()
            };
            assert!(check_limits(&l).is_err(), "{hosts:?}");
        }
        for (methods, paths) in [
            (vec!["get"], vec![]),
            (vec![], vec!["repos"]),
            (vec![], vec!["/a/../b"]),
        ] {
            let l = Limits {
                methods: methods.iter().map(|s| (*s).to_owned()).collect(),
                paths: paths.iter().map(|s| (*s).to_owned()).collect(),
                ..ok.clone()
            };
            assert!(check_limits(&l).is_err(), "{methods:?} {paths:?}");
        }
    }

    #[test]
    fn needs_are_checked() {
        assert!(check_needs(&[need("GITHUB_TOKEN", "to push branches")]).is_ok());
        assert!(check_needs(&[need("a", "x"), need("a", "y")]).is_err());
        assert!(check_needs(&[need("a b", "x")]).is_err());
        assert!(check_needs(&[need("a", "two\nlines")]).is_err());
        assert!(check_needs(&[need("a", " ")]).is_err());
        assert!(check_needs(&[need("a", &"x".repeat(MAX_NEED_DESCRIPTION + 1))]).is_err());
    }

    #[test]
    fn a_child_adds_and_a_restated_name_replaces_the_description() {
        let root = [need("A", "root a"), need("B", "root b")];
        let mid: [Need; 0] = [];
        let leaf = [need("C", "leaf c"), need("A", "leaf a")];
        let got = merge_needs(&[&root, &mid, &leaf]);
        assert_eq!(
            got,
            [
                need("A", "leaf a"),
                need("B", "root b"),
                need("C", "leaf c")
            ]
        );
    }

    fn names() -> impl Strategy<Value = String> {
        "[A-D]".prop_map(String::from)
    }

    fn lists() -> impl Strategy<Value = Vec<Need>> {
        proptest::collection::vec((names(), "[a-z]{1,5}"), 0..4).prop_map(|v| {
            let mut seen = BTreeSet::new();
            v.into_iter()
                .filter(|(n, _)| seen.insert(n.clone()))
                .map(|(name, description)| Need { name, description })
                .collect()
        })
    }

    proptest! {
        // The merged list names exactly the union of the names, once each,
        // and the deepest channel that lists a name has the last word.
        #[test]
        fn merging_unions_names_and_the_deepest_wins(chain in proptest::collection::vec(lists(), 0..5)) {
            let refs: Vec<&[Need]> = chain.iter().map(Vec::as_slice).collect();
            let got = merge_needs(&refs);
            let all: BTreeSet<&str> = chain.iter().flatten().map(|n| n.name.as_str()).collect();
            let named: BTreeSet<&str> = got.iter().map(|n| n.name.as_str()).collect();
            prop_assert_eq!(&all, &named);
            prop_assert_eq!(got.len(), named.len());
            for n in &got {
                let last = chain.iter().flatten().rev().find(|m| m.name == n.name).unwrap();
                prop_assert_eq!(&last.description, &n.description);
            }
        }

        // A session fills a list exactly when none of its names is missing.
        #[test]
        fn a_session_fills_what_it_stated(wanted in proptest::collection::vec(names(), 0..6),
                                          stated in proptest::collection::btree_set(names(), 0..5)) {
            let m = missing(wanted.iter().map(String::as_str), &stated);
            prop_assert_eq!(m.is_empty(), wanted.iter().all(|w| stated.contains(w)));
            prop_assert!(m.iter().all(|x| !stated.contains(x) && wanted.contains(x)));
        }

        // `a` covers `a` and what is below it, and never a longer sibling.
        #[test]
        fn a_prefix_never_covers_a_sibling_that_extends_its_last_segment(
            segs in proptest::collection::vec("[a-z]{1,4}", 1..4), extra in "[a-z]{1,3}") {
            let prefix = format!("/{}", segs.join("/"));
            let below = format!("{prefix}/{extra}");
            let sibling = format!("{prefix}{extra}");
            prop_assert!(path_under(&prefix, &prefix));
            prop_assert!(path_under(&below, &prefix));
            prop_assert!(!path_under(&sibling, &prefix));
        }

        // Whatever the limits, a request outside every listed host is refused.
        #[test]
        fn an_unlisted_host_is_always_refused(h in "[a-z]{1,6}\\.com", other in "[a-z]{1,6}\\.org") {
            let l = Limits { hosts: vec![h], ..Limits::default() };
            let r = Request { host: &other, method: "GET", path: "/" };
            prop_assert_eq!(may_use(None, &l, &p("agent:a"), &r), Err(Refusal::Host));
        }
    }
}
