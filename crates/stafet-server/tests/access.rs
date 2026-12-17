//! Access over HTTP: who may do what, and that what a caller cannot read
//! is 404 on every route that names it.

use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

#[tokio::test]
async fn what_a_caller_cannot_read_is_404_everywhere() {
    let s = TestServer::start().await;
    s.grant("user:owner", Verb::Manage, "channel:secret").await;
    s.grant("user:reader", Verb::Read, "channel:secret").await;
    let owner = s.caller("user:owner").await;
    let outsider = s.caller("user:outsider").await;
    let reader = s.caller("user:reader").await;
    let id = owner
        .post("/channels/secret/messages", &json!({"text": "hidden"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let gets = [
        format!("/messages/{id}"),
        format!("/threads/{id}"),
        "/channels/secret/messages".into(),
        "/channels/secret/settings".into(),
        "/channels/secret/sub/messages".into(),
    ];
    for path in &gets {
        let r = outsider.get(path).await;
        assert_eq!((r.status, r.code()), (404, "not_found"), "GET {path}");
        assert_eq!(reader.get(path).await.status, 200, "GET {path} as a reader");
    }
    let writes = [
        ("/channels/secret/messages".to_owned(), json!({"text": "x"})),
        (format!("/messages/{id}/labels"), json!({"set": {"k": "v"}})),
    ];
    for (path, body) in &writes {
        let r = outsider.post(path, body).await;
        assert_eq!(r.status, 404, "POST {path}");
        let r = reader.post(path, body).await;
        assert_eq!(
            (r.status, r.code()),
            (403, "forbidden"),
            "POST {path} as a reader"
        );
    }
    let r = outsider.put("/channels/secret/settings", &json!({})).await;
    assert_eq!(r.status, 404);
    let r = outsider
        .put(
            "/grants",
            &json!({"principal": "user:outsider", "verb": "read", "resource": "channel:secret"}),
        )
        .await;
    assert_eq!(r.status, 404);
    let r = outsider.post(&format!("/threads/{id}/x"), &json!({})).await;
    assert_eq!(r.status, 404);

    let ev = outsider.events("cursor=0").await;
    assert_eq!(ev.body["events"], json!([]));
    let ch = outsider.get("/channels").await;
    assert_eq!(ch.body["channels"], json!([]));
    assert_eq!(
        reader.events("cursor=0").await.body["events"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn every_route_needs_a_token() {
    let s = TestServer::start().await;
    let http = s.http();
    for (method, path) in [
        ("GET", "/v1/channels"),
        ("POST", "/v1/channels/web/messages"),
        ("GET", "/v1/events"),
        ("GET", "/v1/events/stream"),
        ("PUT", "/v1/grants"),
        ("POST", "/v1/can"),
        ("GET", "/v1/auth/whoami"),
        ("PUT", "/v1/teams/web"),
    ] {
        let r = http
            .request(method.parse().unwrap(), format!("{}{path}", s.url))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{method} {path}");
        let body: serde_json::Value = r.json().await.unwrap();
        assert_eq!(body["error"]["code"], "unauthenticated");
    }
    let r = http
        .get(format!("{}/v1/auth/whoami", s.url))
        .bearer_auth("stf_made_up")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = http
        .get(format!("{}/.well-known/stafet", s.url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers().contains_key("x-request-id"));
}

#[tokio::test]
async fn grants_can_teams_and_revoke() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let ada = s.caller("user:ada").await;

    let can = ada
        .post(
            "/can",
            &json!({"verb": "post", "resource": "channel:web/x"}),
        )
        .await;
    assert_eq!(can.body["allowed"], false);
    assert_eq!(
        ada.put("/teams/web", &json!({"members": ["user:ada"]}))
            .await
            .status,
        403
    );
    let r = admin
        .put("/teams/web", &json!({"members": ["user:ada", "user:bo"]}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = admin
        .put(
            "/grants",
            &json!({"principal": "team:web", "verb": "manage", "resource": "channel:web"}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);

    // Grants and teams are read with each request: a new request sees them.
    let can = ada
        .post(
            "/can",
            &json!({"verb": "post", "resource": "channel:web/x"}),
        )
        .await;
    assert_eq!(can.body["allowed"], true);
    let who = ada.get("/auth/whoami").await;
    assert_eq!(who.body["teams"], json!(["team:web"]));
    // Ada manages web through her team, so she may grant under it.
    let r = ada
        .put(
            "/grants",
            &json!({"principal": "user:cy", "verb": "read", "resource": "channel:web/x"}),
        )
        .await;
    assert_eq!(r.status, 200);
    let listed = ada.get("/grants?resource=channel:web").await;
    assert_eq!(listed.body["grants"].as_array().unwrap().len(), 2);
    assert_eq!(ada.get("/teams/web").await.status, 200);
    assert_eq!(ada.get("/teams/admin").await.status, 404);

    assert_eq!(ada.post("/auth/revoke", &json!({})).await.status, 204);
    assert_eq!(ada.get("/auth/whoami").await.status, 401);
}

#[tokio::test]
async fn first_start_writes_one_admin_invite() {
    let s = TestServer::start().await;
    let file = std::env::temp_dir().join(format!("{}.invite", s.db.name()));
    let invite = std::fs::read_to_string(&file).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let admin = s.admin().await;
    let team = admin.get("/teams/admin").await;
    assert_eq!(team.body["members"], json!(["user:admin"]));
    // An invite is not a bearer token.
    let r = s
        .http()
        .get(format!("{}/v1/auth/whoami", s.url))
        .bearer_auth(invite.trim())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let mut tx = s.ctx().begin_unlocked().await.unwrap();
    let token = stafet_proto::api::Redacted::new(invite.trim());
    let p = stafet_server::access::tokens::redeem_invite(&mut tx, &token)
        .await
        .unwrap();
    assert_eq!(p.unwrap().to_string(), "user:admin");
    assert!(
        stafet_server::access::tokens::redeem_invite(&mut tx, &token)
            .await
            .unwrap()
            .is_none(),
        "single use"
    );
}
