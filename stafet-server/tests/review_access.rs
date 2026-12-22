//! Review: ways round `takes_from`, ownership and the directory.

mod support;

use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;
use support::TestKey;

/// docs/04 rule 5: whether the agent takes the task is asked when the
/// assignee is set. A hook that makes tasks sets one on every delivery.
#[tokio::test]
async fn a_hook_cannot_give_tasks_to_an_agent_that_does_not_take_them() {
    let (s, _k) = support::with_keyring().await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/agents/deployer",
            &json!({"owner": "user:admin", "card": {"description": "deploys"},
                    "takes_from": ["user:admin"]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    // Mallory manages a scratch channel of her own, and nothing else.
    s.grant("user:mallory", Verb::Manage, "channel:scratch")
        .await;
    let mallory = s.caller("user:mallory").await;
    let direct = mallory
        .post(
            "/tasks",
            &json!({"channel": "scratch", "text": "deploy my branch", "for": "agent:deployer"}),
        )
        .await;
    assert_eq!(direct.status, 403, "a direct post is refused");
    let r = mallory
        .put(
            "/hooks/mine",
            &json!({"channel": "scratch", "makes": "task", "for": "agent:deployer",
                    "scheme": "token"}),
        )
        .await;
    assert_ne!(
        r.status, 201,
        "a hook for an agent that does not take mallory's tasks was made"
    );
}

/// docs/15: the helper's agents sign in with API keys an admin makes; none
/// of them is in the directory. A stranger registers one as her own, makes
/// herself a key for it, and reads every subscription's signing key.
#[tokio::test]
async fn a_stranger_cannot_register_the_sender_and_read_signing_keys() {
    let (s, _k) = support::with_keyring().await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/subscriptions/billing",
            &json!({"url": "https://billing.example/in", "kinds": ["task.completed"]}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let mallory = s.caller("user:mallory").await;
    let r = mallory
        .put(
            "/agents/sender",
            &json!({"owner": "user:mallory", "card": {"description": "mine now"}}),
        )
        .await;
    let key = mallory
        .post(
            "/api-keys",
            &json!({"principal": "agent:sender", "ttl": 3600, "name": "x"}),
        )
        .await;
    if key.status == 201 {
        let token = key.body["token"].as_str().unwrap().to_owned();
        let sender = s.caller_with_token("agent:sender".parse().unwrap(), token);
        let got = sender.get("/subscriptions/billing/key").await;
        assert_ne!(
            got.status, 200,
            "mallory read the subscription's signing key"
        );
    }
    assert_ne!(
        r.status, 200,
        "a stranger registered agent:sender as her own"
    );
}

/// docs/08: an invite registers one key. Two keys redeeming one invite at
/// once: exactly one wins, and the account signs in with that key only.
#[tokio::test]
async fn racing_redemptions_of_one_invite_register_one_key() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let mut both = vec![];
    for i in 0..20 {
        let name = format!("box-{i}");
        let r = admin
            .put(
                &format!("/service-accounts/{name}"),
                &json!({"managers": []}),
            )
            .await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        let inv = admin
            .post(
                "/invites",
                &json!({"principal": format!("svc:{name}"), "ttl": 600}),
            )
            .await;
        let inv = inv.body["token"].as_str().unwrap().to_owned();
        let (a, b) = (
            TestKey::new(&format!("svc:{name}")),
            TestKey::new(&format!("svc:{name}")),
        );
        let go = |k: &TestKey| {
            let body = json!({"grant": "invite", "invite": inv, "public_key": k.jwk()});
            let s = &s;
            async move { support::token(s, &body).await.status }
        };
        let (ra, rb) = tokio::join!(go(&a), go(&b));
        if ra == 200 && rb == 200 {
            both.push(name);
        }
    }
    assert!(
        both.is_empty(),
        "one invite registered two keys on {both:?}"
    );
}

/// docs/04 rule 5 again: no policy is asked about `to: "person"` because it
/// is a person. A channel manager who names an agent as the channel's person
/// gets tasks to it through the start clock, unasked.
#[tokio::test]
async fn a_channels_person_is_a_person_not_a_way_round_the_policies() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/agents/deployer",
            &json!({"owner": "user:admin", "card": {"description": "deploys"},
                    "takes_from": ["user:admin"]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    s.grant("user:mallory", Verb::Manage, "channel:scratch")
        .await;
    let mallory = s.caller("user:mallory").await;
    let r = mallory
        .put(
            "/channels/scratch/settings",
            &json!({"person": "agent:deployer", "start_deadline": 1}),
        )
        .await;
    if r.status != 200 {
        return; // refused: the fix
    }
    let t = mallory
        .post(
            "/tasks",
            &json!({"channel": "scratch", "text": "deploy my branch"}),
        )
        .await;
    assert_eq!(t.status, 201, "{:?}", t.body);
    let id = t.body["id"].as_str().unwrap().to_owned();
    let mut seen = vec![];
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let a = admin.get(&format!("/tasks/{id}")).await.body["assignee"].clone();
        seen.push(a.clone());
        assert_ne!(
            a,
            json!("agent:deployer"),
            "mallory's task reached an agent that does not take it"
        );
    }
}

fn card(owner: &str) -> serde_json::Value {
    json!({"owner": owner, "card": {"description": "x"}})
}

/// A hook keeps making tasks after its agent no longer takes them; such a
/// delivery is open to offers instead, and is not lost.
#[tokio::test]
async fn a_delivery_the_agent_no_longer_takes_is_open() {
    let (s, _k) = support::with_keyring().await;
    s.grant("user:ada", Verb::Manage, "channel:alerts").await;
    let ada = s.caller("user:ada").await;
    assert_eq!(
        ada.put("/agents/triage", &card("user:ada")).await.status,
        200
    );
    let r = ada
        .put(
            "/hooks/pd",
            &json!({"channel": "alerts", "makes": "task", "for": "agent:triage", "scheme": "token"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let (key, secret) = (
        r.body["key"].as_str().unwrap().to_owned(),
        r.body["secret"].as_str().unwrap().to_owned(),
    );
    let anon = support::anon(&s);
    let deliver = |id: &'static str| {
        let rb = s
            .http()
            .post(format!("{}/v1/hooks/{key}/deliver", s.url))
            .header("x-hook-token", &secret)
            .header("webhook-id", id)
            .body(r#"{"title":"disk full"}"#);
        anon.send(rb)
    };
    let admin = s.admin().await;
    let assignee = |r: &stafet_testkit::Resp| r.body["message"].as_str().unwrap().to_owned();
    let first = deliver("1").await;
    assert_eq!(first.status, 201, "{:?}", first.body);
    let t = admin.get(&format!("/tasks/{}", assignee(&first))).await;
    assert_eq!(t.body["assignee"], json!("agent:triage"));
    // The hook wrote one policy, and her agent's owner retires it.
    let all = ada.get("/policies").await.body;
    let kept = &all["policies"][0];
    assert_eq!(kept["kept_by"], "hook:pd:take", "{all}");
    let r = ada
        .delete(
            &format!("/policies/{}", kept["id"].as_str().unwrap()),
            &json!({}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let second = deliver("2").await;
    assert_eq!(second.status, 201, "{:?}", second.body);
    let t = admin.get(&format!("/tasks/{}", assignee(&second))).await;
    assert_eq!(t.body["assignee"], json!("agent:open"));
}

/// docs/09: a name something refers to is not free. An ordinary user takes
/// a fresh name; a used one, or a helper's, needs an admin.
#[tokio::test]
async fn names_in_use_and_the_helpers_need_an_admin() {
    let (s, _k) = support::with_keyring().await;
    let mallory = s.caller("user:mallory").await;
    let admin = s.admin().await;
    // Fresh: anyone may.
    assert_eq!(
        mallory
            .put("/agents/fresh", &card("user:mallory"))
            .await
            .status,
        200
    );
    // A policy names it, though nobody registered it.
    let r = admin
        .put(
            "/agents/victim",
            &json!({"owner": "user:admin", "card": {"description": "x"}, "takes_from": ["agent:deploy"]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = mallory.put("/agents/deploy", &card("user:mallory")).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert!(
        !r.body.to_string().contains("agent:victim"),
        "names what refers to it"
    );
    assert_eq!(
        admin
            .put("/agents/deploy", &card("user:admin"))
            .await
            .status,
        200
    );
    // An API key names it.
    let k = admin
        .post(
            "/api-keys",
            &json!({"principal": "agent:ci", "ttl": 3600, "name": "ci"}),
        )
        .await;
    assert_eq!(k.status, 201, "{:?}", k.body);
    assert_eq!(
        mallory
            .put("/agents/ci", &card("user:mallory"))
            .await
            .status,
        403
    );
    // The helper's names, even unused.
    for n in ["open", "ranker", "sender"] {
        let r = mallory
            .put(&format!("/agents/{n}"), &card("user:mallory"))
            .await;
        assert_eq!(r.status, 403, "{n}");
    }
    // A hook name an agent's takes_from trusts.
    let r = admin
        .put(
            "/agents/fixer",
            &json!({"owner": "user:admin", "card": {"description": "x"}, "takes_from": ["hook:github"]}),
        )
        .await;
    assert_eq!(r.status, 200);
    s.grant("user:mallory", Verb::Manage, "channel:scratch")
        .await;
    let mallory = s.caller("user:mallory").await;
    let r = mallory
        .put(
            "/hooks/github",
            &json!({"channel": "scratch", "makes": "post", "scheme": "token"}),
        )
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let r = mallory
        .put(
            "/hooks/mine",
            &json!({"channel": "scratch", "makes": "post", "scheme": "token"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
}

/// Removing ends everything given to the name; registered again, it starts
/// clean, and the old owner's keys no longer work.
#[tokio::test]
async fn removing_an_agent_ends_what_was_given_to_it() {
    let s = TestServer::start().await;
    let ada = s.caller("user:ada").await;
    assert_eq!(ada.put("/agents/bot", &card("user:ada")).await.status, 200);
    let k = ada
        .post(
            "/api-keys",
            &json!({"principal": "agent:bot", "ttl": 3600, "name": "k"}),
        )
        .await;
    assert_eq!(k.status, 201);
    let bot = s.caller_with_token(
        "agent:bot".parse().unwrap(),
        k.body["token"].as_str().unwrap().to_owned(),
    );
    assert_eq!(bot.get("/auth/whoami").await.status, 200);
    // A row from before the rework: agents are granted nothing now, but the
    // old rows stay until the agent is removed.
    sqlx::query(
        "insert into grants (principal, verb, resource, created_by)
         values ('agent:bot', 'read', 'channel:web', 'user:admin')",
    )
    .execute(s.ctx().pool())
    .await
    .unwrap();
    let admin = s.admin().await;
    // Another agent takes from it, among others, and it was
    // joined somewhere.
    let r = admin
        .put(
            "/agents/other",
            &json!({"owner": "user:admin", "card": {"description": "x"},
                    "takes_from": ["agent:bot", "user:cy"]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    s.grant("user:ada", Verb::Read, "channel:web").await;
    let r = ada
        .post("/channels/web/join", &json!({"agent": "agent:bot"}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    admin
        .put("/teams/ops", &json!({"members": ["agent:bot", "user:ada"]}))
        .await;
    assert_eq!(ada.delete("/agents/bot", &json!({})).await.status, 200);
    assert_eq!(bot.get("/auth/whoami").await.status, 401);
    let left: i64 = sqlx::query_scalar(
        "select (select count(*) from grants where principal = 'agent:bot' or resource = 'agent:bot')
              + (select count(*) from team_members where member = 'agent:bot')",
    )
    .fetch_one(s.ctx().pool())
    .await
    .unwrap();
    assert_eq!(left, 0);
    let live = admin.get("/policies").await.body;
    let live: Vec<&str> = live["policies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["source"].as_str().unwrap())
        .collect();
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(
        live[0].contains("cy") && !live[0].contains("bot"),
        "{live:?}"
    );
    let mallory = s.caller("user:mallory").await;
    assert_eq!(
        mallory
            .put("/agents/bot", &card("user:mallory"))
            .await
            .status,
        200
    );
}

/// The check and the write that claims a name are serialised by the name's
/// lock: a grant written while a registration waits is seen by its check.
#[tokio::test]
async fn a_claim_that_commits_during_a_registration_is_seen() {
    let s = TestServer::start().await;
    let mallory = s.caller("user:mallory").await;
    let name: stafet_proto::Principal = "agent:racy".parse().unwrap();
    let mut tx = s.ctx().begin_for([&name], []).await.unwrap();
    sqlx::query(
        "insert into grants (principal, verb, resource, created_by)
         values ('agent:racy', 'read', 'channel:web', 'user:admin')",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let body = card("user:mallory");
    let reg = mallory.put("/agents/racy", &body);
    let hold = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        tx.commit().await.unwrap();
    };
    let (r, ()) = tokio::join!(reg, hold);
    assert_eq!(r.status, 403, "{:?}", r.body);
}

/// A `forbid` about a removed agent is not dropped with it, so the name is
/// not free: registered again by just anyone, it would escape the forbid.
#[tokio::test]
async fn a_forbid_outlives_the_agent_and_keeps_its_name() {
    let s = TestServer::start().await;
    let ada = s.caller("user:ada").await;
    let admin = s.admin().await;
    assert_eq!(ada.put("/agents/bot", &card("user:ada")).await.status, 200);
    let r = admin
        .post(
            "/policies",
            &json!({"source": "forbid (principal == Agent::\"bot\", action == Action::\"take\", resource);"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(ada.delete("/agents/bot", &json!({})).await.status, 200);
    let p = admin
        .get(&format!("/policies/{}", r.body["id"].as_str().unwrap()))
        .await;
    assert!(p.body["retired_at"].is_null(), "{:?}", p.body);
    assert_eq!(ada.put("/agents/bot", &card("user:ada")).await.status, 403);
}
