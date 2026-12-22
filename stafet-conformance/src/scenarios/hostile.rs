//! Input nobody well-meaning sends: wrong types, unknown fields, deep or
//! huge bodies, odd bytes, odd names and paths. Each answers a 4xx with
//! the protocol's error body, never a 5xx, and writes nothing.

use reqwest::Method;
use serde_json::{Value, json};
use stafet_proto::api::log::MessagesQuery;

use crate::{
    Body, Scenario,
    check::{Check, Failure, eq, fail},
    world::World,
};

/// One hostile request and the status it must get.
struct Case {
    what: &'static str,
    method: Method,
    path: String,
    headers: Vec<(&'static str, String)>,
    body: Body,
    want: u16,
}

fn case(what: &'static str, method: Method, path: String, body: Body, want: u16) -> Case {
    Case {
        what,
        method,
        path,
        headers: vec![],
        body,
        want,
    }
}

/// JSON nested `depth` arrays deep, as text, since serde_json will not
/// build one that deep.
fn deep(depth: usize) -> Vec<u8> {
    let mut s = String::from(r#"{"text":"x","data":"#);
    s.push_str(&"[".repeat(depth));
    s.push_str(&"]".repeat(depth));
    s.push('}');
    s.into_bytes()
}

async fn run_cases(w: &World, cases: Vec<Case>) -> Check {
    let mut misses = vec![];
    for c in cases {
        let headers: Vec<(&str, &str)> = c.headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let r = w
            .raw()
            .send(c.method, &c.path, Some(w.admin().token()), &headers, c.body)
            .await
            .map_err(|e| fail(format!("an answer to {}", c.what), e))?;
        let error_body = r.status < 400 || !r.code().is_empty();
        if r.status != c.want || !error_body {
            misses.push(format!("{}: {} {}", c.what, r.status, r.code()));
        }
    }
    if misses.is_empty() {
        return Ok(());
    }
    Err(Failure {
        expected: "each hostile request to get its status and an error body".into(),
        got: misses.join("; "),
    })
}

async fn bad_bodies(w: World) -> Check {
    let c = w.channel("a");
    let post = format!("/channels/{c}/messages");
    let json = |v: Value| Body::Json(v);
    let bytes = |b: &[u8], ct: &'static str| Body::Bytes(b.to_vec(), ct);
    let cases = vec![
        case(
            "text as a number",
            Method::POST,
            post.clone(),
            json(json!({"text": 5})),
            400,
        ),
        case(
            "text missing",
            Method::POST,
            post.clone(),
            json(json!({})),
            400,
        ),
        case(
            "an unknown field",
            Method::POST,
            post.clone(),
            json(json!({"text": "x", "author": "user:root"})),
            400,
        ),
        case(
            "labels as a list",
            Method::POST,
            post.clone(),
            json(json!({"text": "x", "labels": ["a"]})),
            400,
        ),
        case(
            "a body that is not JSON",
            Method::POST,
            post.clone(),
            bytes(b"{text: x", "application/json"),
            400,
        ),
        case(
            "invalid UTF-8",
            Method::POST,
            post.clone(),
            bytes(b"{\"text\":\"\xff\xfe\"}", "application/json"),
            400,
        ),
        case("no body", Method::POST, post.clone(), Body::None, 400),
        case(
            "10,000 levels deep",
            Method::POST,
            post.clone(),
            bytes(&deep(10_000), "application/json"),
            400,
        ),
        case(
            "a thread that is no ID",
            Method::POST,
            post.clone(),
            json(json!({"text": "x", "thread": "../../etc"})),
            400,
        ),
        case(
            "a label key with a newline",
            Method::POST,
            post.clone(),
            json(json!({"text": "x", "labels": {"a\nb": "v"}})),
            400,
        ),
        case(
            "a task for a number",
            Method::POST,
            "/tasks".into(),
            json(json!({"channel": c, "text": "x", "for": 7})),
            400,
        ),
        case(
            "max_attempts negative",
            Method::POST,
            "/tasks".into(),
            json(json!({"channel": c, "text": "x", "max_attempts": -1})),
            400,
        ),
        case(
            "a huge cursor",
            Method::GET,
            format!("/events?cursor={}", "9".repeat(400)),
            Body::None,
            400,
        ),
        case(
            "a cursor that is words",
            Method::GET,
            "/events?cursor=drop%20table".into(),
            Body::None,
            400,
        ),
        case(
            "limit as a word",
            Method::GET,
            format!("/channels/{c}/messages?limit=lots"),
            Body::None,
            400,
        ),
    ];
    run_cases(&w, cases).await?;
    // Nothing above was written.
    let roots = w
        .admin()
        .client
        .log()
        .messages(&c, &MessagesQuery::default())
        .await;
    let n = roots.map(|r| r.messages.len()).unwrap_or(0);
    eq(n, 0, "messages written by hostile posts")
}

async fn bad_names(w: World) -> Check {
    let root = w.root();
    let post = |name: &str| format!("/channels/{root}/{name}/messages");
    let body = || Body::Json(json!({"text": "x"}));
    let cases = vec![
        case("a capital letter", Method::POST, post("Web"), body(), 400),
        case("an accent", Method::POST, post("caf%C3%A9"), body(), 400),
        case("an emoji", Method::POST, post("%F0%9F%94%A5"), body(), 400),
        case(
            "right-to-left text",
            Method::POST,
            post("%E2%80%AEevil"),
            body(),
            400,
        ),
        case("a space", Method::POST, post("a%20b"), body(), 400),
        case("a NUL", Method::POST, post("a%00b"), body(), 400),
        // Dot segments, plain or encoded, never reach a server: URL
        // libraries resolve them first.
        case(
            "an empty segment",
            Method::POST,
            format!("/channels/{root}//x/messages"),
            body(),
            400,
        ),
        case(
            "a 300-character segment",
            Method::POST,
            post(&"a".repeat(300)),
            body(),
            400,
        ),
        case(
            "a message ID with dot-dots",
            Method::GET,
            "/messages/..%2F..%2Fagents".into(),
            Body::None,
            400,
        ),
        case(
            "an agent name that climbs",
            Method::GET,
            "/agents/agent:..%2F..".into(),
            Body::None,
            404,
        ),
    ];
    run_cases(&w, cases).await?;
    let listed = w
        .admin()
        .client
        .log()
        .channels(&stafet_proto::api::log::ChannelsQuery {
            under: Some(root.clone()),
            closed: false,
        })
        .await?;
    eq(listed.channels.len(), 0, "channels made by bad names")?;
    // An encoded slash is a slash: it makes a deeper channel, still under
    // the one named.
    let r = w
        .raw()
        .send(
            Method::POST,
            &post("a%2Fb"),
            Some(w.admin().token()),
            &[],
            body(),
        )
        .await
        .map_err(|e| fail("an answer", e))?;
    eq(
        (r.status, r.body["channel"].as_str().map(str::to_owned)),
        (201, Some(format!("{}/a/b", w.root()))),
        "an encoded slash in a channel name:",
    )
}

async fn bad_headers(w: World) -> Check {
    let c = w.channel("a");
    let post = format!("/channels/{c}/messages");
    let with = |what, k: &'static str, v: String| Case {
        what,
        method: Method::POST,
        path: post.clone(),
        headers: vec![(k, v)],
        body: Body::Json(json!({"text": "x"})),
        want: 400,
    };
    let cases = vec![
        with("an empty idempotency key", "idempotency-key", String::new()),
        with(
            "a 201-character idempotency key",
            "idempotency-key",
            "k".repeat(201),
        ),
    ];
    run_cases(&w, cases).await?;
    // A token that is garbage, or huge, is 401, not a crash.
    for (what, tok) in [
        ("garbage", "not-a-token".to_owned()),
        ("huge", "A".repeat(64 * 1024)),
    ] {
        let r = w
            .raw()
            .send(Method::GET, "/auth/whoami", Some(&tok), &[], Body::None)
            .await
            .map_err(|e| fail("an answer", e))?;
        if r.status != 401 && r.status != 431 {
            return Err(fail(
                format!("401 for a {what} token"),
                r.status.to_string(),
            ));
        }
    }
    Ok(())
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "hostile_bodies",
            "docs/02 Conventions: a malformed body is 400 with an error body and writes nothing",
            &[],
            bad_bodies,
        ),
        Scenario::new(
            "hostile_names",
            "docs/03: channel names are [a-z0-9._-] segments, never . or ..; anything else is 400",
            &[],
            bad_names,
        ),
        Scenario::new(
            "hostile_headers",
            "docs/01 Idempotency: a key is 1 to 200 printable characters; a bad token is 401",
            &[],
            bad_headers,
        ),
    ]
}
