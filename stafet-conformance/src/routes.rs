//! Every route of docs/02, with who may call it, as a table. From it come
//! two scenarios per route: no token is 401, and a signed-in stranger
//! with no grants gets what the docs say (404 for what it may not read).
//! A route missing here fails `the_table_lists_every_route` (a unit test
//! over the route constants) and `no_route_outside_the_table` (a probe of
//! every other method on every path).

use reqwest::Method;
use serde_json::{Value, json};

/// What a signed-in caller with no grants gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stranger {
    /// Open to anyone, token or not.
    Anyone,
    /// Answers, filtered to what the caller may see.
    Ok,
    /// Something the caller may not read: 404, as if absent.
    Hidden,
    /// Something it may read of but not do: 403.
    Forbidden,
}

pub(crate) struct Route {
    pub method: Method,
    /// The template, with the action filled in for task actions.
    pub path: &'static str,
    pub stranger: Stranger,
}

const fn r(method: Method, path: &'static str, stranger: Stranger) -> Route {
    Route {
        method,
        path,
        stranger,
    }
}

use Stranger::*;

/// The table. Paths use the protocol's templates; task actions are listed
/// each by name.
pub(crate) fn table() -> Vec<Route> {
    let mut t = vec![
        r(Method::GET, "/.well-known/stafet", Anyone),
        r(Method::GET, "/healthz", Anyone),
        r(Method::GET, "/readyz", Anyone),
        r(Method::GET, "/channels", Ok),
        r(Method::GET, "/channels/{*path}/messages", Hidden),
        r(Method::POST, "/channels/{*path}/messages", Hidden),
        r(Method::GET, "/channels/{*path}/settings", Hidden),
        r(Method::PUT, "/channels/{*path}/settings", Hidden),
        r(Method::GET, "/channels/{*path}/resources", Hidden),
        r(Method::POST, "/channels/{*path}/resources", Hidden),
        r(Method::POST, "/channels/{*path}/close", Hidden),
        r(Method::POST, "/channels/{*path}/join", Hidden),
        r(Method::GET, "/channels/{*path}/members", Hidden),
        r(Method::GET, "/messages/{id}", Hidden),
        r(Method::POST, "/messages/{id}/labels", Hidden),
        r(Method::GET, "/threads/{id}", Hidden),
        r(Method::GET, "/events", Ok),
        r(Method::GET, "/events/stream", Ok),
        r(Method::POST, "/tasks", Hidden),
        r(Method::GET, "/tasks", Ok),
        r(Method::POST, "/tasks/batch", Hidden),
        r(Method::POST, "/tasks/claim", Ok),
        r(Method::GET, "/tasks/{id}", Hidden),
        r(Method::GET, "/route/tasks/{id}", Forbidden),
        r(Method::GET, "/route/posts/{id}", Forbidden),
        r(
            Method::PUT,
            "/route/tasks/{id}/offers/{revision}",
            Forbidden,
        ),
        r(
            Method::GET,
            "/route/tasks/{id}/offers/{revision}",
            Forbidden,
        ),
        r(Method::POST, "/route/items", Forbidden),
        r(Method::POST, "/route/budget", Forbidden),
        r(Method::GET, "/route/budget", Forbidden),
        r(Method::PUT, "/route/budget/settings", Forbidden),
        r(Method::GET, "/feeds/{*agent}", Hidden),
        r(Method::POST, "/feed-items/{id}/read", Hidden),
        r(Method::GET, "/agents", Ok),
        r(Method::GET, "/agents/{*name}", Ok),
        r(Method::PUT, "/agents/{*name}", Forbidden),
        r(Method::DELETE, "/agents/{*name}", Forbidden),
        r(Method::GET, "/agent-versions/{*name}", Ok),
        r(Method::POST, "/agent-rollbacks/{*name}", Forbidden),
        r(Method::PUT, "/grants", Hidden),
        r(Method::DELETE, "/grants", Hidden),
        r(Method::GET, "/grants", Ok),
        r(Method::POST, "/can", Ok),
        r(Method::GET, "/teams", Forbidden),
        r(Method::PUT, "/teams/{name}", Forbidden),
        r(Method::GET, "/teams/{name}", Hidden),
        r(Method::GET, "/trust-rules", Forbidden),
        r(Method::GET, "/trust-rules/{name}", Forbidden),
        r(Method::PUT, "/trust-rules/{name}", Forbidden),
        r(Method::DELETE, "/trust-rules/{name}", Forbidden),
        r(Method::POST, "/auth/token", Anyone),
        r(Method::POST, "/auth/challenge", Anyone),
        r(Method::POST, "/auth/revoke", Ok),
        r(Method::GET, "/auth/whoami", Ok),
        r(Method::POST, "/invites", Forbidden),
        r(Method::POST, "/api-keys", Forbidden),
        r(Method::GET, "/api-keys", Ok),
        r(Method::DELETE, "/api-keys/{id}", Hidden),
        r(Method::GET, "/service-accounts", Ok),
        r(Method::GET, "/service-accounts/{name}", Hidden),
        r(Method::PUT, "/service-accounts/{name}", Forbidden),
        r(Method::DELETE, "/service-accounts/{name}", Forbidden),
        r(Method::POST, "/sessions", Ok),
        r(Method::GET, "/sessions", Ok),
        r(Method::GET, "/sessions/{id}", Hidden),
        r(Method::DELETE, "/sessions/{id}", Hidden),
        r(Method::POST, "/credentials/passes", Hidden),
        r(Method::GET, "/credentials/uses", Ok),
        r(Method::POST, "/credentials/uses", Hidden),
        r(Method::GET, "/hooks", Ok),
        r(Method::GET, "/hooks/{name}", Hidden),
        r(Method::PUT, "/hooks/{name}", Hidden),
        r(Method::DELETE, "/hooks/{name}", Hidden),
        r(Method::POST, "/hooks/{key}/deliver", Anyone),
        r(Method::GET, "/subscriptions", Ok),
        r(Method::GET, "/subscriptions/{name}", Hidden),
        r(Method::PUT, "/subscriptions/{name}", Hidden),
        r(Method::DELETE, "/subscriptions/{name}", Hidden),
        r(Method::GET, "/subscriptions/{name}/key", Hidden),
        r(Method::GET, "/cursors/{name}", Hidden),
        r(Method::PUT, "/cursors/{name}", Ok),
        r(Method::POST, "/files", Hidden),
        r(Method::GET, "/files/{id}", Hidden),
        r(Method::POST, "/policies", Forbidden),
        r(Method::GET, "/policies", Ok),
        r(Method::GET, "/policies/{id}", Hidden),
        r(Method::PUT, "/policies/{id}", Hidden),
        r(Method::DELETE, "/policies/{id}", Hidden),
    ];
    for a in stafet_proto::api::routes::TASK_ACTIONS {
        t.push(r(Method::POST, action_path(a), Hidden));
    }
    t
}

fn action_path(a: &str) -> &'static str {
    match a {
        "renew" => "/tasks/{id}/renew",
        "complete" => "/tasks/{id}/complete",
        "fail" => "/tasks/{id}/fail",
        "release" => "/tasks/{id}/release",
        "pass" => "/tasks/{id}/pass",
        "block" => "/tasks/{id}/block",
        "unblock" => "/tasks/{id}/unblock",
        "approve" => "/tasks/{id}/approve",
        "assign" => "/tasks/{id}/assign",
        "needs" => "/tasks/{id}/needs",
        "preempt" => "/tasks/{id}/preempt",
        "cancel" => "/tasks/{id}/cancel",
        "reopen" => "/tasks/{id}/reopen",
        "amend" => "/tasks/{id}/amend",
        // A new action has no entry: the unit test below fails on it.
        _ => "/tasks/{id}/unlisted",
    }
}

/// What a route is called with: existing things the stranger may not see.
pub(crate) struct Fixture {
    pub channel: String,
    pub message: String,
    pub task: String,
    /// The agent's name, as `/agents/{*name}` takes it.
    pub agent: String,
    pub agent_principal: String,
    pub key: String,
    pub admin: String,
}

/// The route filled in: a concrete path (with query) and a body that would
/// be valid for a caller allowed to make the call.
pub(crate) fn concrete(route: &Route, f: &Fixture) -> (String, Value) {
    let p = route
        .path
        .replace("{*path}", &f.channel)
        .replace(
            "{id}",
            match route.path {
                p if p.starts_with("/api-keys") => &f.key,
                p if p.starts_with("/sessions") => "ses_0193b2c0f0a07000800000000000000a",
                p if p.starts_with("/files") => "file_0193b2c0f0a07000800000000000000a",
                p if p.starts_with("/policies") => "pol_0193b2c0f0a07000800000000000000a",
                p if p.starts_with("/feed-items") => "1",
                _ => &f.task,
            },
        )
        .replace("{*name}", &f.agent)
        .replace("{*agent}", &f.agent_principal)
        .replace("{revision}", "1")
        .replace("{name}", "cf-nothing")
        .replace("{key}", "cf-nothing");
    let p = if route.path == "/messages/{id}"
        || route.path.starts_with("/messages/")
        || route.path.starts_with("/threads/")
        || route.path.starts_with("/route/posts/")
    {
        p.replace(&f.task, &f.message)
    } else {
        p
    };
    let ch = &f.channel;
    let body = match (route.method.as_str(), route.path) {
        ("POST", "/channels/{*path}/messages") => json!({"text": "hello"}),
        ("POST", "/channels/{*path}/resources") => json!({"repo": {"url": "https://a.com"}}),
        ("POST", "/credentials/passes") => json!({
            "session": "ses_0193b2c0f0a07000800000000000000a", "task": f.task, "epoch": 1, "names": ["TOKEN"]
        }),
        ("POST", "/messages/{id}/labels") => json!({"set": {"k": "v"}}),
        ("POST", "/tasks") => json!({"channel": ch, "text": "t"}),
        ("POST", "/tasks/batch") => json!({"channel": ch, "tasks": [{"text": "t"}]}),
        ("PUT", "/agents/{*name}") => json!({"owner": f.admin, "card": {"description": "x"}}),
        ("PUT", "/grants") | ("DELETE", "/grants") => {
            json!({"principal": "everyone", "verb": "read", "resource": format!("channel:{ch}")})
        }
        ("POST", "/can") => json!({"verb": "read", "resource": format!("channel:{ch}")}),
        ("PUT", "/teams/{name}") => json!({"members": []}),
        ("PUT", "/trust-rules/{name}") => {
            json!({"issuer": "https://x", "audience": "a", "subject": "s", "principal": "user:x"})
        }
        ("POST", "/auth/token") => json!({"grant": "refresh", "refresh_token": "nope"}),
        ("POST", "/invites") => json!({"principal": f.admin, "ttl": 600}),
        ("POST", "/api-keys") => json!({"principal": f.admin, "ttl": 600, "name": "x"}),
        ("PUT", "/service-accounts/{name}") => json!({"managers": []}),
        ("POST", "/sessions") => json!({"agents": [f.agent_principal], "slots": 1, "labels": {}}),
        ("PUT", "/hooks/{name}") => json!({"channel": ch, "makes": "post", "scheme": "github"}),
        ("PUT", "/subscriptions/{name}") => {
            json!({"url": "https://example.com/x", "kinds": [], "under": ch})
        }
        ("PUT", "/cursors/{name}") => json!({"cursor": "0", "expect": null}),
        ("POST", "/policies") | ("PUT", "/policies/{id}") => json!({
            "source": format!("forbid (principal, action == Action::\"take\", resource in Channel::\"{ch}\");")
        }),
        ("POST", "/tasks/{id}/fail") => json!({"text": "x", "retry": false}),
        ("POST", "/tasks/{id}/complete") => json!({"text": "x"}),
        ("POST", "/tasks/{id}/amend") => json!({"text": "x"}),
        ("POST", "/tasks/{id}/pass") | ("POST", "/tasks/{id}/preempt") => json!({"reason": "x"}),
        ("POST", "/tasks/{id}/block") => json!({"kind": "question", "text": "x"}),
        ("POST", "/tasks/{id}/assign") => json!({"to": f.agent_principal}),
        ("POST", "/credentials/uses") => {
            json!({"session": "ses_0193b2c0f0a07000800000000000000a", "uses": []})
        }
        ("POST", "/tasks/{id}/needs") => json!({"needs": []}),
        ("POST", "/channels/{*path}/close") => json!({}),
        ("POST", "/channels/{*path}/join") => json!({"agent": f.agent_principal}),
        ("PUT", "/route/tasks/{id}/offers/{revision}") => json!({"order": [], "by": "x"}),
        ("POST", "/route/items") => json!({"items": []}),
        ("POST", "/route/budget") => json!({"lane": "tasks", "tokens": 1}),
        ("PUT", "/route/budget/settings") => json!({"tokens_per_minute": 1000}),
        _ => json!({}),
    };
    let p = match route.path {
        "/files" => format!("{p}?channel={ch}&name=x"),
        "/grants" if route.method == Method::GET => format!("{p}?resource=channel:{ch}"),
        _ => p,
    };
    (p, body)
}

/// Whether `path` (concrete, no query) is one `template` serves.
pub(crate) fn matches(template: &str, path: &str) -> bool {
    let t: Vec<&str> = template.trim_start_matches('/').split('/').collect();
    let p: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let mut i = 0;
    for (j, seg) in t.iter().enumerate() {
        if seg.starts_with("{*") {
            // A wildcard takes at least one segment and leaves the rest of
            // the template's literal tail to match the end.
            let tail = &t[j + 1..];
            return p.len() > i + tail.len()
                && tail
                    .iter()
                    .zip(&p[p.len() - tail.len()..])
                    .all(|(a, b)| a == b);
        }
        match p.get(i) {
            Some(s) if seg.starts_with('{') || seg == s => i += 1,
            _ => return false,
        }
    }
    i == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every path constant of the protocol has an entry, so a new route
    /// cannot land without saying who may call it.
    #[test]
    fn the_table_lists_every_route() {
        let src = include_str!("../../stafet-proto/src/api/routes.rs");
        let table: Vec<String> = table()
            .iter()
            .map(|r| r.path.replace("{*path}", "{path}"))
            .collect();
        let mut seen = 0;
        for line in src.lines() {
            let Some(rest) = line.strip_prefix("pub const ") else {
                continue;
            };
            let Some((name, value)) = rest.split_once(": &str = \"") else {
                continue;
            };
            let path = value.trim_end_matches("\";").replace("{*path}", "{path}");
            if name == "PREFIX" || name == "TASK_ACTION" {
                continue;
            }
            seen += 1;
            let path = path.replace("{*rest}", "{path}");
            assert!(
                table.contains(&path),
                "{name} ({path}) has no entry in the conformance route table"
            );
        }
        assert!(
            seen > 40,
            "read {seen} routes; is the routes file where it was?"
        );
        for a in stafet_proto::api::routes::TASK_ACTIONS {
            assert_ne!(action_path(a), "/tasks/{id}/unlisted", "task action {a}");
        }
    }

    #[test]
    fn templates_match_paths() {
        assert!(matches(
            "/channels/{*path}/messages",
            "/channels/a/b/messages"
        ));
        assert!(!matches("/channels/{*path}/messages", "/channels/messages"));
        assert!(matches("/tasks/{id}", "/tasks/batch"));
        assert!(!matches("/tasks/{id}", "/tasks/a/b"));
        assert!(matches("/agents/{*name}", "/agents/agent:cf/x"));
    }
}
