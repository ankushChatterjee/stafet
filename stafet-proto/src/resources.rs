//! What a channel shares: a map from a name to a JSON object, such as
//! `repo: {"url": "https://github.com/acme/shop"}`. The board reads three
//! fields of an object, `url`, `secret` and what bounds the secret
//! (`methods`, `expose`); the rest is for whoever works there. These rules
//! are pure, and here because the runner applies them too.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    ChannelPath, Invalid, Principal, Timestamp,
    api::credentials::Pass,
    credentials::{Limits, check_limits, check_name},
};

/// What one name stands for.
pub type Object = Map<String, Value>;
/// Everything shared in a channel, by name.
pub type Resources = BTreeMap<String, Object>;

/// Most resources one channel sets itself.
pub const MAX_RESOURCES: usize = 100;
/// Most bytes of one, as JSON.
pub const MAX_OBJECT: usize = 4 * 1024;

/// `GET /channels/{path}/resources`, and what a change answers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Shared {
    /// What applies in the channel: its own, and those of the channels
    /// above it whose names it does not set.
    pub resources: Resources,
    pub from: BTreeMap<String, SetBy>,
    /// After a change that gives secrets: leave to write each value in the
    /// store.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passes: Vec<Pass>,
}

/// Where a resource is set, and who last changed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetBy {
    pub channel: ChannelPath,
    pub by: Principal,
    pub at: Timestamp,
}

/// `POST /channels/{path}/resources`: a JSON merge patch (RFC 7396) of the
/// channel's own map. An object is merged into what the name has, a field
/// that is null goes, and a name that is null is removed.
pub type Patch = BTreeMap<String, Option<Object>>;

/// Merges `patch` into `into`, by RFC 7396.
pub fn merge(into: &mut Object, patch: &Object) {
    for (k, v) in patch {
        match v {
            Value::Null => {
                into.remove(k);
            }
            Value::Object(p) => {
                let at = into.entry(k.clone()).or_insert_with(|| Map::new().into());
                if !at.is_object() {
                    *at = Map::new().into();
                }
                if let Value::Object(o) = at {
                    merge(o, p);
                }
            }
            v => {
                into.insert(k.clone(), v.clone());
            }
        }
    }
}

/// A name as the end of an environment variable: upper case, and `_` for
/// what a variable cannot have.
pub fn variable(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Whether it carries a secret, whose value is in the store.
pub fn has_secret(o: &Object) -> bool {
    o.get("secret") == Some(&Value::Bool(true))
}

/// Whether the agent is given the secret's value itself.
pub fn is_exposed(o: &Object) -> bool {
    o.get("expose") == Some(&Value::Bool(true))
}

/// Refuses an object the board or a runner could not act on. No message
/// quotes a value: one may have been a secret, put here by mistake.
pub fn check(name: &str, o: &Object) -> Result<(), Invalid> {
    check_name(name)?;
    let bad = |m: &str| Err(Invalid::new(format!("resource {name}: {m}")));
    if o.is_empty() {
        return bad("it has no field");
    }
    if serde_json::to_string(o).map_or(usize::MAX, |s| s.len()) > MAX_OBJECT {
        return bad(&format!("it is over {MAX_OBJECT} bytes"));
    }
    if o.get("secret").is_some_and(|v| *v != Value::Bool(true)) {
        return bad("secret is true, and its value goes to the store, never here");
    }
    if o.get("expose").is_some_and(|v| !v.is_boolean()) {
        return bad("expose is true or false");
    }
    match o.get("url") {
        None => {}
        Some(Value::String(u)) => {
            if holds_password(u) {
                return bad("its url holds a password; share that as its secret");
            }
        }
        Some(_) => return bad("url is a string"),
    }
    if has_secret(o) && !is_exposed(o) {
        limits(o).map_err(|e| Invalid::new(format!("resource {name}: {}", e.0)))?;
    }
    Ok(())
}

/// `scheme://user:password@host`.
fn holds_password(url: &str) -> bool {
    url.split_once("://").is_some_and(|(_, rest)| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority
            .rsplit_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
    })
}

/// Where the secret of `o` may be sent: its `url` and all below it, with
/// its `methods` if it lists any. A git repository is served with and
/// without `.git`, so both are its URL.
pub fn limits(o: &Object) -> Result<Limits, Invalid> {
    let bad = |m: &str| Err(Invalid::new(m));
    let url = o.get("url").and_then(Value::as_str).unwrap_or_default();
    let Some(rest) = url.strip_prefix("https://") else {
        return bad(
            "a secret needs an https url to be sent to, or expose: true to give the agent the value",
        );
    };
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let methods = match o.get("methods") {
        None => vec![],
        Some(m) => match serde_json::from_value::<Vec<String>>(m.clone()) {
            Ok(m) if !m.is_empty() => m,
            _ => return bad("methods is a list such as [\"GET\"]"),
        },
    };
    let l = Limits {
        hosts: vec![host.to_ascii_lowercase()],
        methods,
        paths: if path.is_empty() {
            vec![]
        } else {
            vec![format!("/{path}"), format!("/{path}.git")]
        },
    };
    // Its own words would quote the url.
    if check_limits(&l).is_err() {
        return bad(
            "the url of a secret is https://HOST/PATH without a query, and its methods are such as GET",
        );
    }
    Ok(l)
}

/// Whether the secret of `new` could go anywhere that of `old` could not,
/// or be shown to the agent: then it has to be given again.
pub fn moves_secret(old: &Object, new: &Object) -> bool {
    ["url", "methods", "expose"]
        .iter()
        .any(|k| old.get(*k) != new.get(*k))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;
    use crate::credentials::{Request, may_use};

    fn o(v: Value) -> Object {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn a_patch_merges_as_the_rfc_says() {
        // From RFC 7396, appendix A.
        for (was, patch, now) in [
            (json!({"a": "b"}), json!({"a": "c"}), json!({"a": "c"})),
            (
                json!({"a": "b"}),
                json!({"b": "c"}),
                json!({"a": "b", "b": "c"}),
            ),
            (json!({"a": "b"}), json!({"a": null}), json!({})),
            (json!({"a": ["b"]}), json!({"a": "c"}), json!({"a": "c"})),
            (json!({"a": "c"}), json!({"a": ["b"]}), json!({"a": ["b"]})),
            (
                json!({"a": {"b": "c"}}),
                json!({"a": {"b": "d", "c": null}}),
                json!({"a": {"b": "d"}}),
            ),
            (
                json!({"e": null}),
                json!({"a": 1}),
                json!({"e": null, "a": 1}),
            ),
            (
                json!({}),
                json!({"a": {"bb": {"ccc": null}}}),
                json!({"a": {"bb": {}}}),
            ),
        ] {
            let mut got = o(was);
            merge(&mut got, &o(patch));
            assert_eq!(got, o(now));
        }
    }

    #[test]
    fn an_object_is_checked_and_a_refusal_never_quotes_it() {
        for v in [
            json!({"about": "anything", "n": [1, {"x": null}]}),
            json!({"url": "https://github.com/acme/shop", "secret": true}),
            json!({"url": "git@github.com:acme/shop"}),
            json!({"url": "ssh://git@github.com/acme/shop"}),
            json!({"url": "postgres://db.acme.com/shop", "secret": true, "expose": true}),
            json!({"secret": true, "expose": true}),
        ] {
            assert!(check("repo", &o(v.clone())).is_ok(), "{v}");
        }
        for v in [
            json!({}),
            json!({"secret": "hunter2", "expose": true}),
            json!({"secret": false}),
            json!({"url": "postgres://app:hunter2@db.acme.com/shop"}),
            json!({"url": 5}),
            json!({"secret": true}),
            json!({"url": "http://api.acme.com", "secret": true, "x": "hunter2"}),
            json!({"url": "https://", "secret": true}),
            json!({"url": "https://api.acme.com/v1?key=hunter2", "secret": true}),
            json!({"url": "https://api.acme.com", "secret": true, "methods": []}),
            json!({"url": "https://api.acme.com", "secret": true, "methods": ["get"]}),
            json!({"about": "x".repeat(MAX_OBJECT)}),
        ] {
            let e = check("repo", &o(v.clone())).unwrap_err();
            assert!(!e.0.contains("hunter2"), "{v}: a refusal quotes it");
        }
        assert!(check("a b", &o(json!({"x": 1}))).is_err());
    }

    #[test]
    fn a_secret_goes_to_its_url_and_below() {
        let r = o(json!({"url": "https://GitHub.com/acme/shop.git/", "secret": true}));
        let l = limits(&r).unwrap();
        let me: Principal = "agent:a".parse().unwrap();
        let ok = |host, path| {
            let q = Request {
                host,
                method: "POST",
                path,
            };
            may_use(None, &l, &me, &q).is_ok()
        };
        assert!(ok("github.com", "/acme/shop/info/refs"));
        assert!(ok("github.com", "/acme/shop.git/info/refs"));
        assert!(!ok("github.com", "/acme/shopping/info/refs"));
        assert!(!ok("github.com", "/acme"));
        assert!(!ok("api.github.com", "/acme/shop"));
    }

    #[test]
    fn a_secret_moves_with_its_url_methods_or_expose() {
        let was = o(json!({"url": "https://a.com", "secret": true}));
        let with = |v: Value| {
            let mut n = was.clone();
            merge(&mut n, &o(v));
            moves_secret(&was, &n)
        };
        assert!(!with(json!({"about": "x"})));
        assert!(with(json!({"url": "https://b.com"})));
        assert!(with(json!({"expose": true})));
        assert!(with(json!({"methods": ["GET"]})));
    }

    fn json_value() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![Just(json!(1)), Just(json!("s")), Just(json!([1]))];
        leaf.prop_recursive(3, 12, 3, |inner| {
            proptest::collection::btree_map("[a-c]", inner, 0..3)
                .prop_map(|m| Value::Object(m.into_iter().collect()))
        })
    }

    fn object() -> impl Strategy<Value = Object> {
        proptest::collection::btree_map("[a-c]", json_value(), 0..4)
            .prop_map(|m| m.into_iter().collect())
    }

    proptest! {
        // A patch sent twice, as a client that lost the answer does, is one.
        #[test]
        fn merging_twice_is_merging_once(was in object(), patch in object()) {
            let mut once = was;
            merge(&mut once, &patch);
            let mut twice = once.clone();
            merge(&mut twice, &patch);
            prop_assert_eq!(once, twice);
        }

        // Whatever the url, no other host is ever sent the secret.
        #[test]
        fn a_secret_never_leaves_its_host(url in "https://[a-z]{1,5}\\.com(/[a-z.]{0,5}){0,3}", host in "[a-z]{1,5}\\.(com|org)") {
            let r = o(json!({"url": url, "secret": true}));
            if let Ok(l) = limits(&r) {
                let q = Request { host: &host, method: "GET", path: "/" };
                let me = "agent:a".parse().unwrap();
                let named = url[8..].split('/').next() == Some(host.as_str());
                prop_assert!(named || may_use(None, &l, &me, &q).is_err());
            }
        }
    }
}
