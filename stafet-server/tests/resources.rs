//! What a channel shares: who adds and changes it, how it is inherited,
//! where a secret may go and who is given a pass to it
//! (docs/21_resources.md). No store runs here; `tests/vault.rs` has one.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_crypto::keyring::Keyring;
use stafet_proto::Verb;
use stafet_testkit::{Resp, TestCaller, TestServer};

async fn board() -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("master.key");
    std::fs::write(&key, Keyring::generate_text().unwrap().as_bytes()).unwrap();
    // Read once, as the server starts.
    TestServer::start_custom(features(300), |c| {
        quick(c);
        c.master_key_file = Some(key);
        c.vault_url = Some("http://store.invalid".into());
    })
    .await
}

/// Someone who may post in `web` and below, and manages none of it.
async fn member(s: &TestServer, who: &str) -> TestCaller {
    for all in ["channel:web", "channel:web/*"] {
        s.grant(who, Verb::Read, all).await;
        s.grant(who, Verb::Post, all).await;
    }
    s.caller(who).await
}

async fn worker(s: &TestServer, name: &str, secrets: Value) {
    agent_with(
        s,
        name,
        json!({"owner": "user:ada", "card": {"description": name}, "takes_from": ["user:ada"],
               "run": {"command": ["work"], "secrets": secrets}}),
    )
    .await;
}

async fn share(who: &TestCaller, channel: &str, patch: Value) -> Resp {
    who.post(&format!("/channels/{channel}/resources"), &patch)
        .await
}

/// The same, which must work.
async fn shared(who: &TestCaller, channel: &str, patch: Value) -> Value {
    let r = share(who, channel, patch).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

/// The place in the store of the one secret a change gave.
fn place(v: &Value) -> String {
    v["passes"][0]["id"].as_str().unwrap().to_owned()
}

fn repo() -> Value {
    json!({"repo": {"url": "https://github.com/acme/shop", "secret": true}})
}

async fn session(who: &TestCaller, agent: &str, fetches: bool, names: &[&str]) -> String {
    let r = who
        .post(
            "/sessions",
            &json!({"agents": [agent], "slots": 30, "labels": {}, "fetches": fetches,
                    "credentials": {agent: names}}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn take(who: &TestCaller, sid: &str) -> Value {
    let r = who.post("/tasks/claim", &json!({"session": sid})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

fn ask(sid: &str, got: &Value, names: Value) -> Value {
    json!({"session": sid, "task": got["task"]["id"],
           "epoch": got["task"]["holder"]["epoch"], "names": names})
}

#[tokio::test]
async fn whoever_may_post_adds_and_a_channel_below_inherits() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    let ci = member(&s, "svc:ci").await;
    let eve = s.caller("user:eve").await;
    s.grant("user:eve", Verb::Read, "channel:web").await;
    s.grant("user:eve", Verb::Read, "channel:web/*").await;
    shared(
        &ada,
        "web",
        json!({"docs": {"url": "https://docs.acme.com"}}),
    )
    .await;
    shared(&ci, "web/api", json!({"build": {"number": 7, "ok": true}})).await;

    let below = eve.get("/channels/web/api/resources").await.body;
    assert_eq!(
        below["resources"],
        json!({"build": {"number": 7, "ok": true}, "docs": {"url": "https://docs.acme.com"}})
    );
    assert_eq!(below["from"]["docs"]["channel"], "web");
    assert_eq!(below["from"]["build"]["by"], "svc:ci");
    let above = eve.get("/channels/web/resources").await.body;
    assert!(above["resources"]["build"].is_null(), "{above}");

    assert_eq!(share(&eve, "web", json!({"x": {"a": 1}})).await.status, 403);
    let out = s.caller("user:out").await;
    assert_eq!(out.get("/channels/web/resources").await.status, 404);
    assert_eq!(share(&out, "web", json!({"x": {"a": 1}})).await.status, 404);
    // Refused whole: one bad name leaves the good one out.
    let r = share(&ada, "web", json!({"good": {"a": 1}, "bad": {}})).await;
    assert_eq!(r.status, 400, "{:?}", r.body);
    let now = eve.get("/channels/web/resources").await.body;
    assert!(now["resources"]["good"].is_null(), "{now}");
}

#[tokio::test]
async fn an_agent_shares_what_it_made_with_its_attempt_and_no_secret() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    worker(&s, "w", json!([])).await;
    let sid = session(&ada, "agent:w", false, &[]).await;
    create(&ada, "web", "agent:w").await;
    let got = take(&ada, &sid).await;
    let token = got["token"].as_str().unwrap().to_owned();
    let agent = ada.with_token("agent:w".parse().unwrap(), token);
    let made = json!({"preview": {"url": "https://pr-7.acme.com"}});
    let now = shared(&agent, "web", made).await;
    assert_eq!(now["from"]["preview"]["by"], "agent:w");
    assert_eq!(share(&agent, "web", repo()).await.status, 403);
}

#[tokio::test]
async fn what_another_set_is_changed_by_who_manages_the_channel() {
    let s = board().await;
    let ada = member(&s, "user:ada").await;
    let bob = member(&s, "user:bob").await;
    let lead = poster(&s, "user:lead", "web").await;
    let docs = |v: &str| json!({"docs": {"url": v}});
    shared(&ada, "web", docs("https://a.com")).await;
    // Neither there, nor by standing in for it below, nor by its double.
    for (ch, patch) in [
        ("web", docs("https://b.com")),
        ("web", json!({"docs": null})),
        ("web/api", docs("https://b.com")),
    ] {
        assert_eq!(share(&bob, ch, patch.clone()).await.status, 403, "{patch}");
    }
    let twin = json!({"DOCS": {"url": "https://b.com"}});
    assert_eq!(share(&bob, "web", twin).await.status, 400);

    let now = shared(&ada, "web", json!({"docs": {"about": "the API"}})).await;
    assert_eq!(
        now["resources"]["docs"],
        json!({"url": "https://a.com", "about": "the API"})
    );
    shared(&lead, "web/api", docs("https://below.com")).await;
    // The nearest channel's stands for the name, while the one above has it too.
    let below = ada.get("/channels/web/api/resources").await.body;
    assert_eq!(
        below["resources"]["docs"],
        json!({"url": "https://below.com"})
    );
    assert_eq!(below["from"]["docs"]["channel"], "web/api");
    shared(&lead, "web", json!({"docs": null})).await;
    let below = ada.get("/channels/web/api/resources").await.body;
    assert_eq!(below["resources"]["docs"]["url"], "https://below.com");

    let admin = s.admin().await;
    let said = all_events(&admin, "channel.resources_set").await;
    let said: Vec<&Value> = said.iter().map(|e| &e["data"]).collect();
    assert_eq!(said.len(), 4, "{said:?}");
    assert_eq!(said[0]["docs"]["url"], "https://a.com");
    assert_eq!(said[3], &json!({"docs": null}));
    // The same again changes nothing, and says nothing.
    shared(&lead, "web/api", docs("https://below.com")).await;
    assert_eq!(all_events(&admin, "channel.resources_set").await.len(), 4);
}

#[tokio::test]
async fn a_secret_is_a_mark_here_and_moves_only_with_a_new_value() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    let first = shared(&ada, "web", repo()).await;
    assert_eq!(first["passes"][0]["credential"], "repo");
    let first = place(&first);
    // Rotated in place: work under way reads the old value until the new.
    assert_eq!(place(&shared(&ada, "web", repo()).await), first);
    // Words about it need no value.
    let now = shared(&ada, "web", json!({"repo": {"about": "the shop"}})).await;
    assert!(now["passes"].is_null(), "{now}");

    // To another host only with a value of its own, in a place of its own,
    // so nobody sends another's secret to theirs.
    let elsewhere = "https://evil.com/acme/shop";
    for patch in [
        json!({"repo": {"url": elsewhere}}),
        json!({"repo": {"expose": true}}),
        json!({"repo": {"methods": ["GET"]}}),
    ] {
        let r = share(&ada, "web", patch.clone()).await;
        assert_eq!(r.status, 400, "{patch}: {:?}", r.body);
    }
    let moved = json!({"repo": {"url": elsewhere, "secret": true}});
    assert_ne!(place(&shared(&ada, "web", moved).await), first);

    // A value put where the mark goes is refused, and not said back.
    let r = share(&ada, "web", json!({"repo": {"secret": "fake-value"}})).await;
    assert_eq!(r.status, 400);
    assert!(!format!("{:?}", r.body).contains("fake-value"));
}

async fn values_to_remove(s: &TestServer) -> i64 {
    sqlx::query_scalar("select count(*) from removed_credentials")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_secret_goes_with_its_resource_and_with_its_channel() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    shared(&ada, "web", repo()).await;
    shared(&ada, "web", json!({"repo": {"secret": null}})).await;
    assert_eq!(values_to_remove(&s).await, 1);
    shared(&ada, "web", repo()).await;
    shared(&ada, "web", json!({"repo": null})).await;
    assert_eq!(values_to_remove(&s).await, 2);

    shared(&ada, "web/run-7", repo()).await;
    shared(&ada, "web/run-7/deep", json!({"api": repo()["repo"]})).await;
    shared(&ada, "web/run-70", repo()).await;
    create(&ada, "web/run-7/deep", "user:ada").await;
    let r = ada
        .post("/channels/web/run-7/close", &json!({"under": true}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(values_to_remove(&s).await, 4);
    let left = ada.get("/channels/web/run-7/deep/resources").await.body;
    assert_eq!(left["resources"], json!({}));
    let other = ada.get("/channels/web/run-70/resources").await.body;
    assert!(other["resources"]["repo"].is_object());
    assert_eq!(share(&ada, "web/run-7", repo()).await.status, 409);
}

#[tokio::test]
async fn only_the_account_that_holds_the_claim_gets_a_pass() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    let bob = member(&s, "user:bob").await;
    worker(&s, "a", json!([])).await;
    // Whoever shares it, whoever's agent works there is given it.
    let at = place(&shared(&bob, "web", repo()).await);
    let sid = session(&ada, "agent:a", true, &[]).await;
    create(&ada, "web", "agent:a").await;
    let got = take(&ada, &sid).await;
    assert_eq!(got["channel"]["resources"], repo());
    let q = ask(&sid, &got, json!(["repo"]));
    let r = ada.post("/credentials/passes", &q).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let p = &r.body["passes"][0];
    assert_eq!(p["pass"]["id"], json!(at));
    assert_eq!(p["limits"]["hosts"], json!(["github.com"]));
    assert_eq!(p["expose"], false);

    assert_eq!(bob.post("/credentials/passes", &q).await.status, 404);
    let token = got["token"].as_str().unwrap().to_owned();
    let agent = ada.with_token("agent:a".parse().unwrap(), token);
    assert_eq!(agent.post("/credentials/passes", &q).await.status, 403);
    let unknown = ask(&sid, &got, json!(["repo", "db"]));
    let r = ada.post("/credentials/passes", &unknown).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let mut old = q.clone();
    old["epoch"] = json!(0);
    let r = ada.post("/credentials/passes", &old).await;
    assert_eq!(r.code(), "stale_claim", "{:?}", r.body);

    let id = got["task"]["id"].as_str().unwrap();
    let r = agent
        .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = ada.post("/credentials/passes", &q).await;
    assert_eq!(r.code(), "stale_claim", "{:?}", r.body);
}

/// Work with a secret goes to a session that can get it, by fetching or
/// from its own config. One that cannot leaves it ready for others, and
/// still gets the rest however much it passes over.
#[tokio::test]
async fn a_session_that_cannot_get_the_secret_leaves_the_task_for_others() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    worker(&s, "w", json!([])).await;
    shared(&ada, "web/shop", repo()).await;
    let mut shop = vec![];
    for _ in 0..18 {
        shop.push(create(&ada, "web/shop", "agent:w").await);
    }
    let plain = create(&ada, "web", "agent:w").await;
    let ranker = s.caller("agent:ranker").await;
    let open = json!({"channel": "web/shop", "text": "x"});
    let open = ada.post("/tasks", &open).await.body["id"].clone();
    let route = format!("/route/tasks/{}", open.as_str().unwrap());
    let online = |r: Resp| r.body["candidates"][0]["online"].clone();

    let without = session(&ada, "agent:w", false, &["other"]).await;
    let got = take(&ada, &without).await;
    assert_eq!(got["task"]["id"], json!(plain), "{got:?}");
    assert!(take(&ada, &without).await["task"].is_null());
    for id in &shop {
        assert_eq!(task(&ada, id).await["state"], "ready", "{id}");
    }
    assert_eq!(online(ranker.get(&route).await), json!(false));

    let own = session(&ada, "agent:w", false, &["repo"]).await;
    assert_eq!(take(&ada, &own).await["task"]["state"], "claimed");
    assert_eq!(online(ranker.get(&route).await), json!(true));
    for sid in [&without, &own] {
        let r = ada.delete(&format!("/sessions/{sid}"), &json!({})).await;
        assert_eq!(r.status, 204, "{:?}", r.body);
    }
    assert_eq!(online(ranker.get(&route).await), json!(false));
    let fetches = session(&ada, "agent:w", true, &[]).await;
    assert_eq!(online(ranker.get(&route).await), json!(true));
    assert_eq!(take(&ada, &fetches).await["task"]["state"], "claimed");
}

/// An agent that declares a name gets it from the channel that shares it,
/// and a claim already waiting wakes when it is shared.
#[tokio::test]
async fn sharing_what_an_agent_declares_wakes_its_waiting_claim() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    worker(&s, "w", json!(["MODEL_KEY"])).await;
    create(&ada, "web", "agent:w").await;
    let sid = session(&ada, "agent:w", true, &[]).await;
    assert!(take(&ada, &sid).await["task"].is_null());
    let waiting = {
        let ada = ada.clone();
        tokio::spawn(async move {
            ada.post("/tasks/claim", &json!({"session": sid, "wait": 20}))
                .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let began = std::time::Instant::now();
    // The name alone is not the secret.
    shared(&ada, "web", json!({"MODEL_KEY": {"about": "ask ada"}})).await;
    let key = json!({"MODEL_KEY": {"expose": true, "secret": true}});
    shared(&ada, "web", key).await;
    let got = waiting.await.unwrap();
    assert_eq!(got.body["task"]["state"], "claimed", "{:?}", got.body);
    assert!(began.elapsed().as_secs() < 10);
}

#[tokio::test]
async fn a_board_without_a_store_shares_all_but_secrets() {
    let s = server(300).await;
    let ada = poster(&s, "user:ada", "web").await;
    shared(&ada, "web", json!({"docs": {"url": "https://a.com"}})).await;
    let r = share(&ada, "web", repo()).await;
    assert_eq!(r.status, 404, "{:?}", r.body);
}
