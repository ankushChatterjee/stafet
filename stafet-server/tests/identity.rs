//! Signing in: ID tokens from a fake provider on HTTPS, workload tokens
//! through trust rules, keys over single-use nonces, invites, refresh
//! rotation, API keys and runners.

mod support;

use serde_json::{Value, json};
use stafet_proto::Verb;
use stafet_testkit::TestServer;
use support::{FakeIssuer, Signer, TestKey, anon, jwt, now, open_session, token};

const CLIENT: &str = "stafet-cli";

async fn with_issuer(device: bool) -> (TestServer, FakeIssuer) {
    let iss = FakeIssuer::start(device).await;
    let (url, ca) = (iss.url.clone(), iss.ca_file.clone());
    let s = TestServer::start_with(move |c| {
        c.oidc_issuer = Some(url);
        c.oidc_client_id = Some(CLIENT.into());
        c.ca_file = Some(ca);
    })
    .await;
    (s, iss)
}

async fn login_nonce(s: &TestServer) -> String {
    let r = anon(s).post("/auth/challenge", &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body["nonce"].as_str().unwrap().to_owned()
}

fn claims(iss: &FakeIssuer, now: i64, nonce: &str, sub: &str, email: &str) -> Value {
    json!({
        "iss": iss.url, "aud": CLIENT, "sub": sub, "nonce": nonce,
        "iat": now, "exp": now + 300, "email": email, "email_verified": true,
    })
}

async fn id_token(s: &TestServer, t: &str) -> stafet_testkit::Resp {
    token(s, &json!({"grant": "id_token", "id_token": t})).await
}

#[tokio::test]
async fn an_id_token_signs_a_person_in_and_bad_ones_do_not() {
    let (s, iss) = with_issuer(true).await;
    let wk: Value = s
        .http()
        .get(format!("{}/.well-known/stafet", s.url))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let oidc = &wk["login"][0];
    assert_eq!(
        (
            oidc["kind"].as_str(),
            oidc["issuer"].as_str(),
            oidc["client_id"].as_str()
        ),
        (Some("oidc"), Some(iss.url.as_str()), Some(CLIENT))
    );
    assert_eq!(oidc["device"], json!(true));
    assert_eq!(oidc["scopes"], json!(["openid", "email", "profile"]));

    let t0 = now(&s).await;
    let nonce = login_nonce(&s).await;
    let good = iss.token("k1", &claims(&iss, t0, &nonce, "sub-ada", "Ada@acme.com"));
    let r = id_token(&s, &good).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["principal"], json!("user:ada@acme.com"));
    assert!(
        r.body["refresh_token"]
            .as_str()
            .unwrap()
            .starts_with("stf_r")
    );
    let ada = s.caller_with_token(
        "user:ada@acme.com".parse().unwrap(),
        r.body["access_token"].as_str().unwrap().into(),
    );
    assert_eq!(ada.get("/auth/whoami").await.status, 200);
    // The same token again: its nonce is used up.
    assert_eq!(id_token(&s, &good).await.status, 401, "replayed");

    // Each bad token differs from a good one in one way, and has a nonce
    // of its own, so the flaw is the only reason to refuse it.
    let mut nonces = vec![];
    for _ in 0..11 {
        nonces.push(login_nonce(&s).await);
    }
    let base = |i: usize| claims(&iss, t0, &nonces[i], "sub-ada", "ada@acme.com");
    let with = |i: usize, f: &dyn Fn(&mut Value)| {
        let mut v = base(i);
        f(&mut v);
        v
    };
    let signed = |v: Value| iss.token("k1", &v);
    let header = |alg: &str, kid: &str| json!({"alg": alg, "kid": kid});
    let k1 = iss.signer("k1");
    let stranger = Signer::es256();
    let hs256 = |m: &[u8]| {
        let key = aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &k1.public_bytes());
        aws_lc_rs::hmac::sign(&key, m).as_ref().to_vec()
    };
    let bad = [
        ("alg none", jwt(&header("none", "k1"), &base(0), |_| vec![])),
        (
            "HS256 keyed with the public key",
            jwt(&header("HS256", "k1"), &base(1), hs256),
        ),
        (
            "wrong audience",
            signed(with(2, &|v| v["aud"] = json!("someone-else"))),
        ),
        (
            "wrong issuer",
            signed(with(3, &|v| v["iss"] = json!(format!("{}/", iss.url)))),
        ),
        ("expired", signed(with(4, &|v| v["exp"] = json!(t0 - 120)))),
        (
            "unknown kid",
            jwt(&header("ES256", "k9"), &base(5), |m| stranger.sign(m)),
        ),
        (
            "a stranger's key, a known kid",
            jwt(&header("ES256", "k1"), &base(6), |m| stranger.sign(m)),
        ),
        (
            "no nonce",
            signed(with(7, &|v| {
                v.as_object_mut().unwrap().remove("nonce");
            })),
        ),
        (
            "a nonce never given",
            signed(with(8, &|v| {
                v["nonce"] = json!(format!("stf_n{}", "A".repeat(43)))
            })),
        ),
        (
            "not valid yet",
            signed(with(9, &|v| v["nbf"] = json!(t0 + 600))),
        ),
        (
            "no expiry",
            signed(with(10, &|v| {
                v.as_object_mut().unwrap().remove("exp");
            })),
        ),
    ];
    for (why, t) in &bad {
        let r = id_token(&s, t).await;
        assert_eq!(
            (r.status, r.code()),
            (401, "unauthenticated"),
            "{why}: {:?}",
            r.body
        );
    }
}

#[tokio::test]
async fn a_name_is_never_taken_by_another_subject() {
    let (s, iss) = with_issuer(false).await;
    let t0 = now(&s).await;
    let first = iss.token(
        "k1",
        &claims(&iss, t0, &login_nonce(&s).await, "sub-1", "ada@acme.com"),
    );
    assert_eq!(id_token(&s, &first).await.status, 200);
    let other = iss.token(
        "k1",
        &claims(&iss, t0, &login_nonce(&s).await, "sub-2", "ada@acme.com"),
    );
    let r = id_token(&s, &other).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let mut unverified = claims(&iss, t0, &login_nonce(&s).await, "sub-3", "bob@acme.com");
    unverified["email_verified"] = json!(false);
    assert_eq!(
        id_token(&s, &iss.token("k1", &unverified)).await.status,
        403
    );
    let again = iss.token(
        "k1",
        &claims(&iss, t0, &login_nonce(&s).await, "sub-1", "new@acme.com"),
    );
    let r = id_token(&s, &again).await;
    assert_eq!(
        r.body["principal"],
        json!("user:ada@acme.com"),
        "the subject keeps its name"
    );
}

#[tokio::test]
async fn provider_groups_set_team_membership() {
    let (s, iss) = with_issuer(false).await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/teams/web",
            &json!({"members": [], "idp_group": "web-eng"}),
        )
        .await;
    assert_eq!(r.status, 200);
    let t0 = now(&s).await;
    let mut c = claims(&iss, t0, &login_nonce(&s).await, "sub-ada", "ada@acme.com");
    c["groups"] = json!(["web-eng"]);
    assert_eq!(id_token(&s, &iss.token("k1", &c)).await.status, 200);
    assert_eq!(
        admin.get("/teams/web").await.body["members"],
        json!(["user:ada@acme.com"])
    );
    let mut c = claims(&iss, t0, &login_nonce(&s).await, "sub-ada", "ada@acme.com");
    c["groups"] = json!([]);
    assert_eq!(id_token(&s, &iss.token("k1", &c)).await.status, 200);
    assert_eq!(admin.get("/teams/web").await.body["members"], json!([]));
}

/// The cache refetches for an unknown key at most once a minute, so this
/// test waits a minute.
#[tokio::test]
async fn a_rotated_key_is_fetched_once_a_minute_at_most() {
    let (s, iss) = with_issuer(false).await;
    let t0 = now(&s).await;
    let ok = iss.token(
        "k1",
        &claims(&iss, t0, &login_nonce(&s).await, "s", "a@acme.com"),
    );
    assert_eq!(id_token(&s, &ok).await.status, 200);
    assert_eq!(iss.fetched(), 1);
    iss.rotate("k2", Signer::rs256());
    let new = |n: &str| iss.token("k2", &claims(&iss, t0, n, "s", "a@acme.com"));
    let r = id_token(&s, &new(&login_nonce(&s).await)).await;
    assert_eq!(
        r.status, 401,
        "within the minute the new key is not fetched"
    );
    let r = id_token(&s, &new(&login_nonce(&s).await)).await;
    assert_eq!(r.status, 401);
    assert_eq!(
        iss.fetched(),
        1,
        "an unknown kid does not refetch every time"
    );
    tokio::time::sleep(std::time::Duration::from_secs(61)).await;
    let r = id_token(&s, &new(&login_nonce(&s).await)).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(iss.fetched(), 2);
}

async fn invite(s: &TestServer, principal: &str) -> String {
    let r = s
        .admin()
        .await
        .post("/invites", &json!({"principal": principal, "ttl": 600}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["token"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn refresh_rotates_and_a_reuse_ends_the_sign_in() {
    let s = TestServer::start().await;
    let inv = invite(&s, "user:bob").await;
    let r = token(&s, &json!({"grant": "invite", "invite": inv})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r1 = r.body["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(
        token(&s, &json!({"grant": "invite", "invite": inv}))
            .await
            .status,
        401
    );

    let r = token(&s, &json!({"grant": "refresh", "refresh_token": r1})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r2 = r.body["refresh_token"].as_str().unwrap().to_owned();
    let bob = s.caller_with_token(
        "user:bob".parse().unwrap(),
        r.body["access_token"].as_str().unwrap().into(),
    );
    assert_eq!(bob.get("/auth/whoami").await.status, 200);

    // Someone replays the first refresh token: the whole sign-in ends.
    let r = token(&s, &json!({"grant": "refresh", "refresh_token": r1})).await;
    assert_eq!(r.status, 401);
    assert_eq!(
        bob.get("/auth/whoami").await.status,
        401,
        "the newest access token too"
    );
    let r = token(&s, &json!({"grant": "refresh", "refresh_token": r2})).await;
    assert_eq!(r.status, 401, "and the newest refresh token");
}

#[tokio::test]
async fn signing_out_ends_the_refresh_token_too() {
    let s = TestServer::start().await;
    let inv = invite(&s, "user:bob").await;
    let r = token(&s, &json!({"grant": "invite", "invite": inv})).await;
    let bob = s.caller_with_token(
        "user:bob".parse().unwrap(),
        r.body["access_token"].as_str().unwrap().into(),
    );
    let refresh = r.body["refresh_token"].as_str().unwrap().to_owned();
    assert_eq!(bob.post("/auth/revoke", &json!({})).await.status, 204);
    let r = token(&s, &json!({"grant": "refresh", "refresh_token": refresh})).await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn a_key_signs_in_once_per_nonce() {
    let s = TestServer::start().await;
    let runner = TestKey::new("svc:ci");
    runner.register(&s, &["user:ada"]).await;
    let me = runner.sign_in(&s).await;
    let who = me.get("/auth/whoami").await;
    assert_eq!(who.body["principal"], json!("svc:ci"));

    let p = runner.principal();
    let key = |nonce: &str, sig: String| json!({"grant": "key", "principal": p, "nonce": nonce, "signature": sig});
    let nonce = runner.nonce(&s).await;
    let sig = runner.sign("stafet-auth-v1", &[&s.url, &p, &nonce]);
    assert_eq!(token(&s, &key(&nonce, sig.clone())).await.status, 200);
    assert_eq!(
        token(&s, &key(&nonce, sig)).await.status,
        401,
        "a nonce works once"
    );

    let nonce = runner.nonce(&s).await;
    let other_server = runner.sign("stafet-auth-v1", &["https://elsewhere", &p, &nonce]);
    assert_eq!(
        token(&s, &key(&nonce, other_server)).await.status,
        401,
        "audience"
    );
    let impostor = TestKey::new("svc:ci");
    let forged = impostor.sign("stafet-auth-v1", &[&s.url, &p, &nonce]);
    assert_eq!(
        token(&s, &key(&nonce, forged)).await.status,
        401,
        "another key"
    );
    let for_other: String = anon(&s)
        .post("/auth/challenge", &json!({"principal": "svc:other"}))
        .await
        .body["nonce"]
        .as_str()
        .unwrap()
        .into();
    let sig = runner.sign("stafet-auth-v1", &[&s.url, &p, &for_other]);
    assert_eq!(
        token(&s, &key(&for_other, sig)).await.status,
        401,
        "another's nonce"
    );
    let sig = runner.sign("stafet-auth-v1", &[&s.url, &p, &nonce]);
    assert_eq!(
        token(&s, &key(&nonce, sig)).await.status,
        200,
        "the nonce was not spent"
    );
}

#[tokio::test]
async fn a_manager_runs_a_service_account_and_removing_it_ends_its_tokens() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let key = TestKey::new("svc:ci");
    // Only an admin makes one.
    let r = ada
        .put("/service-accounts/ci", &json!({"managers": ["user:ada"]}))
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    key.register(&s, &["user:ada"]).await;
    let list = ada.get("/service-accounts").await;
    assert_eq!(list.body["accounts"][0]["name"], json!("svc:ci"));
    assert_eq!(list.body["accounts"][0]["managers"], json!(["user:ada"]));
    assert_eq!(list.body["accounts"][0]["has_key"], json!(true));
    assert_eq!(
        bob.get("/service-accounts").await.body["accounts"],
        json!([])
    );
    assert_eq!(bob.get("/service-accounts/ci").await.status, 404);
    // A manager makes its keys and invites; a stranger does not.
    let r = bob
        .post("/invites", &json!({"principal": "svc:ci", "ttl": 60}))
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let r = ada
        .post(
            "/api-keys",
            &json!({"principal": "svc:ci", "ttl": 3600, "name": "pipeline"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let api = s.caller_with_token(
        "svc:ci".parse().unwrap(),
        r.body["token"].as_str().unwrap().into(),
    );
    assert_eq!(
        api.get("/auth/whoami").await.body["principal"],
        json!("svc:ci")
    );
    // Managers change with a second put; it stays one account.
    let r = admin
        .put("/service-accounts/ci", &json!({"managers": ["user:bob"]}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        ada.post("/invites", &json!({"principal": "svc:ci", "ttl": 60}))
            .await
            .status,
        403,
        "ada no longer manages it"
    );
    let me = key.sign_in(&s).await;
    assert_eq!(me.get("/auth/whoami").await.status, 200);
    assert_eq!(
        bob.delete("/service-accounts/ci", &json!({})).await.status,
        403
    );
    assert_eq!(
        admin
            .delete("/service-accounts/ci", &json!({}))
            .await
            .status,
        204
    );
    assert_eq!(me.get("/auth/whoami").await.status, 401);
    assert_eq!(api.get("/auth/whoami").await.status, 401);
    assert_eq!(admin.get("/service-accounts/ci").await.status, 404);
}

#[tokio::test]
async fn a_trust_rule_maps_a_workload_token_to_a_service_account_only() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let rule = |p: &str| {
        json!({"issuer": "https://issuer.example", "audience": "stafet",
               "subject": "repo:acme/web:*", "claims": {}, "principal": p})
    };
    // An agent is not an account: the rule is refused.
    let r = admin.put("/trust-rules/ci", &rule("agent:web/ci")).await;
    assert_eq!(r.status, 400, "{:?}", r.body);
    // Nor is a service account that does not exist.
    let r = admin.put("/trust-rules/ci", &rule("svc:ci")).await;
    assert_eq!(r.status, 404, "{:?}", r.body);
    admin
        .put("/service-accounts/ci", &json!({"managers": []}))
        .await;
    let r = admin.put("/trust-rules/ci", &rule("svc:ci")).await;
    assert!(r.status == 200 || r.status == 201, "{:?}", r.body);
}

#[tokio::test]
async fn invites_register_an_agents_key_once() {
    let s = TestServer::start().await;
    let bot = TestKey::new("agent:bot");
    let inv = invite(&s, "agent:bot").await;
    let r = token(&s, &json!({"grant": "invite", "invite": inv})).await;
    assert_eq!(r.status, 400, "an agent's invite needs a key");
    let r = token(
        &s,
        &json!({"grant": "invite", "invite": inv, "public_key": bot.jwk()}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["principal"], json!("agent:bot"));
    let r = s
        .admin()
        .await
        .post("/invites", &json!({"principal": "agent:bot", "ttl": 600}))
        .await;
    assert_eq!(r.status, 409, "it has a key now");
    let nonce: String = anon(&s)
        .post("/auth/challenge", &json!({"principal": "agent:bot"}))
        .await
        .body["nonce"]
        .as_str()
        .unwrap()
        .into();
    let sig = bot.sign("stafet-auth-v1", &[&s.url, "agent:bot", &nonce]);
    let r = token(
        &s,
        &json!({"grant": "key", "principal": "agent:bot", "nonce": nonce, "signature": sig}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let ada = s.caller("user:ada").await;
    let r = ada
        .post("/invites", &json!({"principal": "agent:other", "ttl": 600}))
        .await;
    assert_eq!(r.status, 403);
}

#[tokio::test]
async fn trust_rules_map_workload_tokens_and_refuse_tricks() {
    let iss = FakeIssuer::start(false).await;
    let ca = iss.ca_file.clone();
    let s = TestServer::start_with(move |c| c.ca_file = Some(ca)).await;
    let admin = s.admin().await;
    let rule = |subject: &str| {
        json!({"issuer": iss.url, "audience": "stafet", "subject": subject,
               "claims": {"repository_owner": "acme", "run_attempt": 1}, "principal": "svc:ci"})
    };
    let r = admin
        .put("/service-accounts/ci", &json!({"managers": []}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    for bad in ["*", "repo:acme/web*", "", "repo:*:x"] {
        let r = admin.put("/trust-rules/ci", &rule(bad)).await;
        assert_eq!(r.status, 400, "subject {bad:?}");
    }
    let mut no_aud = rule("repo:acme/web:*");
    no_aud["audience"] = json!("");
    assert_eq!(admin.put("/trust-rules/ci", &no_aud).await.status, 400);
    let ada = s.caller("user:ada").await;
    assert_eq!(
        ada.put("/trust-rules/ci", &rule("repo:acme/web:*"))
            .await
            .status,
        403
    );
    let r = admin.put("/trust-rules/ci", &rule("repo:acme/web:*")).await;
    assert_eq!(r.status, 200, "{:?}", r.body);

    let t0 = now(&s).await;
    let good = || {
        json!({"iss": iss.url, "aud": "stafet", "sub": "repo:acme/web:ref:refs/heads/main",
               "repository_owner": "acme", "run_attempt": 1, "iat": t0, "exp": t0 + 300})
    };
    let workload = |c: Value| {
        let t = iss.token("k1", &c);
        let s = &s;
        async move { token(s, &json!({"grant": "workload", "token": t})).await }
    };
    let r = workload(good()).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["principal"], json!("svc:ci"));
    assert!(r.body["refresh_token"].is_null());

    type Trick = Box<dyn Fn(&mut Value)>;
    let tricks: Vec<(&str, Trick)> = vec![
        (
            "a sibling repo by prefix",
            Box::new(|v| v["sub"] = json!("repo:acme/web-evil:ref:x")),
        ),
        (
            "the bare prefix",
            Box::new(|v| v["sub"] = json!("repo:acme/web:")),
        ),
        ("another audience", Box::new(|v| v["aud"] = json!("other"))),
        (
            "a claim as text, not a number",
            Box::new(|v| v["run_attempt"] = json!("1")),
        ),
        (
            "a claim with a space",
            Box::new(|v| v["repository_owner"] = json!("acme ")),
        ),
        (
            "a claim missing",
            Box::new(|v| {
                v.as_object_mut().unwrap().remove("repository_owner");
            }),
        ),
    ];
    for (why, f) in tricks {
        let mut c = good();
        f(&mut c);
        assert_eq!(workload(c).await.status, 401, "{why}");
    }
    // An issuer that only starts like the rule's has no rules at all.
    let mut c = good();
    c["iss"] = json!(format!("{}.evil.example", iss.url));
    assert_eq!(workload(c).await.status, 401);
}

#[tokio::test]
async fn failed_sign_ins_are_limited_per_address() {
    let s = TestServer::start().await;
    let inv = invite(&s, "user:bob").await;
    for _ in 0..20 {
        let r = token(
            &s,
            &json!({"grant": "refresh", "refresh_token": "stf_rnope"}),
        )
        .await;
        assert_eq!(r.status, 401);
    }
    let r = token(&s, &json!({"grant": "invite", "invite": inv})).await;
    assert_eq!(r.status, 429, "even a good invite waits");
    assert!(r.headers.get("retry-after").is_some());
}

#[tokio::test]
async fn api_keys_are_shown_once_listed_and_revoked() {
    let s = TestServer::start().await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let r = ada
        .post(
            "/api-keys",
            &json!({"principal": "user:ada", "ttl": 3600, "name": "laptop"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["key"]["id"].as_str().unwrap().to_owned();
    let key = s.caller_with_token(
        "user:ada".parse().unwrap(),
        r.body["token"].as_str().unwrap().into(),
    );
    assert_eq!(
        key.get("/auth/whoami").await.body["principal"],
        json!("user:ada")
    );
    let list = ada.get("/api-keys").await;
    assert_eq!(list.body["keys"][0]["name"], json!("laptop"));
    assert!(list.body["keys"][0].get("token").is_none());
    let r = bob
        .post(
            "/api-keys",
            &json!({"principal": "user:ada", "ttl": 3600, "name": "x"}),
        )
        .await;
    assert_eq!(r.status, 403);
    assert_eq!(
        bob.delete(&format!("/api-keys/{id}"), &json!({}))
            .await
            .status,
        404
    );
    assert_eq!(
        ada.delete(&format!("/api-keys/{id}"), &json!({}))
            .await
            .status,
        204
    );
    assert_eq!(key.get("/auth/whoami").await.status, 401);
}

#[tokio::test]
async fn a_session_claims_only_for_agents_its_account_owns() {
    let s = TestServer::start().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = s.caller("user:ada").await;
    for (agent, owner) in [("ada-bot", "user:ada"), ("bob-bot", "user:bob")] {
        let d = json!({"owner": owner, "card": {"description": "x"}, "takes_from": ["user:ada"],
            "run": {"command": ["x"]}});
        let by = s.caller(owner).await;
        assert_eq!(by.put(&format!("/agents/{agent}"), &d).await.status, 200);
        let t = json!({"channel": "web", "text": "x", "for": format!("agent:{agent}")});
        assert_eq!(ada.post("/tasks", &t).await.status, 201);
    }
    let session = open_session(&ada, &["agent:ada-bot", "agent:bob-bot"]).await;
    let claim = async |agent: &str| {
        ada.post(
            "/tasks/claim",
            &json!({"agents": [agent], "session": session}),
        )
        .await
    };
    let r = claim("agent:ada-bot").await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        r.body["task"]["holder"]["via"],
        json!(session),
        "its account's agent"
    );
    assert_eq!(r.body["task"]["holder"]["account"], json!("user:ada"));
    assert_eq!(
        claim("agent:bob-bot").await.status,
        403,
        "someone else's agent"
    );
    // Without a session a person claims only for themselves.
    let r = ada
        .post("/tasks/claim", &json!({"agents": ["agent:ada-bot"]}))
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
}
