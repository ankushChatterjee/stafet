//! `POST /can`: the AuthZEN shape in and out, who may ask about whom, and
//! that an answer names nothing its reader could not read with `GET`. What
//! the policies decide is in `gate.rs`.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_proto::Verb;
use stafet_testkit::{Resp, TestCaller, TestServer};

fn forbid(path: &str) -> String {
    format!("forbid (principal, action == Action::\"take\", resource in Channel::\"{path}\");")
}

async fn write(c: &TestCaller, source: &str) -> String {
    let r = c.post("/policies", &json!({ "source": source })).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn ask(c: &TestCaller, subject: &str, action: &str, resource: Value) -> Resp {
    let (kind, id) = subject.split_once(':').unwrap();
    c.post(
        "/can",
        &json!({"subject": {"type": kind, "id": id}, "action": {"name": action},
                "resource": resource}),
    )
    .await
}

fn task(id: &str) -> Value {
    json!({"type": "task", "id": id})
}

fn new_task(channel: &str, author: &str) -> Value {
    json!({"type": "task", "id": "new", "properties": {"channel": channel, "author": author}})
}

/// ada and her agent `mine`, who reads and posts in `web/x` alone.
async fn setup() -> (TestServer, TestCaller) {
    let s = server(300).await;
    agent_of(&s, "mine", "user:ada", &[], 5).await;
    s.grant("user:ada", Verb::Read, "channel:web/x").await;
    s.grant("user:ada", Verb::Post, "channel:web/x").await;
    let ada = s.caller("user:ada").await;
    (s, ada)
}

#[tokio::test]
async fn an_answer_is_the_authzen_shape_for_grants_and_for_policies() {
    let (s, ada) = setup().await;
    let web_x = json!({"type": "channel", "id": "web/x"});
    let r = ask(&ada, "user:ada", "post", web_x.clone()).await;
    assert_eq!(
        (r.status, r.body),
        (
            200,
            json!({"decision": true, "context": {"verdict": "allow",
                "reason": "user:ada may post channel:web/x", "deciding": []}})
        )
    );
    let r = ask(&ada, "user:ada", "manage", web_x).await;
    assert_eq!(r.body["decision"], false);
    assert_eq!(r.body["context"]["verdict"], "no_grant");

    let own = json!({"id": "builtin:own", "version": 1});
    let r = ask(&ada, "agent:mine", "take", new_task("web/x", "user:ada")).await;
    assert_eq!(
        r.body,
        json!({"decision": true, "context": {"verdict": "allow",
            "reason": "allowed by builtin:own", "deciding": [own], "words": "instructions"}})
    );
    // The same author, for work someone else started.
    let mut started = new_task("web/x", "user:ada");
    started["properties"]["origin"] = json!("user:bob");
    let r = ask(&ada, "agent:mine", "take", started.clone()).await;
    assert_eq!(
        r.body,
        json!({"decision": false, "context": {"verdict": "no_permit_matched",
            "reason": "no permit matched; considered builtin:own",
            "deciding": [], "applied": [own]}})
    );

    // What cannot be asked is refused, and says why.
    started["properties"]["origin"] = json!("agent:mine");
    for (subject, action, resource) in [
        ("agent:mine", "take", started),
        ("agent:mine", "take", new_task("web/x", "team:web")),
        (
            "agent:mine",
            "take",
            json!({"type": "channel", "id": "web/x"}),
        ),
        ("user:ada", "take", new_task("web/x", "user:ada")),
        ("user:ada", "fly", json!({"type": "channel", "id": "web/x"})),
    ] {
        let r = ask(&ada, subject, action, resource.clone()).await;
        assert_eq!(r.status, 400, "{action} {resource}: {:?}", r.body);
    }

    // The body from before it, with its own answer.
    let old = json!({"verb": "post", "resource": "channel:web/x"});
    let r = ada.post("/can", &old).await;
    assert_eq!((r.status, r.body), (200, json!({"allowed": true})));
    s.stop().await;
}

#[tokio::test]
async fn only_the_agent_its_owner_and_admins_ask_what_it_may_take() {
    let (s, ada) = setup().await;
    agent_of(&s, "bots", "svc:ci", &[], 5).await;
    s.grant("user:mo", Verb::Manage, "svc:ci").await;
    for who in ["user:mo", "user:bob"] {
        s.grant(who, Verb::Read, "channel:web/x").await;
    }
    let (mo, bob) = (s.caller("user:mo").await, s.caller("user:bob").await);
    let (mine, admin) = (s.caller("agent:mine").await, s.admin().await);
    let ranker = s.caller("agent:ranker").await;
    let q = || new_task("web/x", "user:ada");

    for (who, agent, status) in [
        (&ada, "agent:mine", 200),
        (&mine, "agent:mine", 200),
        (&admin, "agent:mine", 200),
        (&admin, "agent:bots", 200),
        (&mo, "agent:bots", 200),
        (&mo, "agent:mine", 403),
        (&bob, "agent:mine", 403),
        (&mine, "agent:bots", 403),
        (&ranker, "agent:mine", 403),
        // As for one that is another's: nothing tells the two apart.
        (&bob, "agent:unheard-of", 403),
    ] {
        for action in ["take", "obey"] {
            let r = ask(who, agent, action, q()).await;
            assert_eq!(r.status, status, "{action} {agent}: {:?}", r.body);
        }
    }

    // Of what grants decide, the ranker and admins ask what another reads.
    let web_x = json!({"type": "channel", "id": "web/x"});
    let r = ask(&ranker, "user:ada", "read", web_x.clone()).await;
    assert_eq!(r.body["decision"], true, "{:?}", r.body);
    let r = ask(&admin, "user:ada", "post", web_x.clone()).await;
    assert_eq!(r.status, 400, "{:?}", r.body);
    let r = ask(&ada, "user:bob", "read", web_x).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    s.stop().await;
}

#[tokio::test]
async fn an_answer_shows_no_task_channel_or_policy_the_asker_may_not_read() {
    let (s, ada) = setup().await;
    let admin = s.admin().await;
    // A task she may not read answers as one that is not there.
    let hidden = create(&admin, "secret", "agent:open").await;
    let r = ask(&ada, "agent:mine", "take", task(&hidden)).await;
    let gone = "msg_0193b2c0f0a07000800000000000000a";
    let none = ask(&ada, "agent:mine", "take", task(gone)).await;
    assert_eq!((r.status, none.status), (404, 404), "{:?}", r.body);
    assert_eq!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .replace(&hidden, gone),
        none.body["error"]["message"]
    );
    let r = ask(&ada, "agent:mine", "take", new_task("secret", "user:ada")).await;
    assert_eq!(r.status, 404, "{:?}", r.body);

    // A forbid on the channel above, which she may not read: it decides,
    // and she is not told which it is.
    let above = write(&admin, &forbid("web")).await;
    assert_eq!(ada.get(&format!("/policies/{above}")).await.status, 404);
    let q = new_task("web/x", "user:ada");
    let r = ask(&ada, "agent:mine", "take", q.clone()).await;
    assert_eq!(r.body["decision"], false);
    assert_eq!(r.body["context"]["verdict"], "forbidden");
    assert!(!r.body.to_string().contains(&above), "{:?}", r.body);
    assert_eq!(
        r.body["context"]["reason"],
        "forbidden by policies you may not read"
    );
    let r = ask(&admin, "agent:mine", "take", q.clone()).await;
    assert_eq!(r.body["context"]["deciding"][0]["id"], json!(above));

    // One on a channel she reads is named to her.
    let here = write(&admin, &forbid("web/x")).await;
    let r = ask(&ada, "agent:mine", "take", q).await;
    assert_eq!(
        r.body["context"]["deciding"],
        json!([{"id": here, "version": 1}])
    );
    s.stop().await;
}
