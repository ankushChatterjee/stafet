//! Policies: Cedar rules stored by channel path. Written under the rule of
//! who may write what, versioned, retired and never deleted, and found by
//! the path they name. These tests cover the storage; what the policies
//! decide is in `gate.rs`.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_policy::{PrincipalScope, join_policy, takes_from_policy, team_policy};
use stafet_proto::{ChannelPath, Principal, Verb};
use stafet_testkit::{TestCaller, TestServer};

fn path(s: &str) -> ChannelPath {
    s.parse().unwrap()
}

fn forbid(p: &str) -> String {
    format!("forbid (principal, action == Action::\"take\", resource in Channel::\"{p}\");")
}

fn join(agent: &str, p: &str) -> String {
    join_policy(&Principal::agent(agent).unwrap(), &path(p)).unwrap()
}

async fn put(c: &TestCaller, source: &str) -> (u16, Value) {
    let r = c.post("/policies", &json!({ "source": source })).await;
    (r.status, r.body)
}

/// Writes a policy that must be accepted, and answers its ID.
async fn made(c: &TestCaller, source: &str) -> String {
    let (status, body) = put(c, source).await;
    assert_eq!(status, 201, "{body}");
    body["id"].as_str().unwrap().to_owned()
}

/// An agent registered for `owner`.
async fn agent_of(s: &TestServer, name: &str, owner: &str) {
    agent_with(
        s,
        name,
        json!({"owner": owner, "card": {"description": "x"}}),
    )
    .await;
}

async fn candidates(s: &TestServer, p: &str) -> Vec<PrincipalScope> {
    let mut conn = s.ctx().conn().await.unwrap();
    stafet_server::policies::agents_permitted_under(&mut conn, &path(p))
        .await
        .unwrap()
}

async fn in_scope(s: &TestServer, p: &str) -> Vec<(String, u32)> {
    let mut conn = s.ctx().conn().await.unwrap();
    stafet_server::policies::in_scope(&mut conn, &path(p))
        .await
        .unwrap()
        .into_iter()
        .map(|x| (x.id, x.version))
        .collect()
}

#[tokio::test]
async fn a_policy_is_made_read_replaced_and_retired_and_its_history_only_grows() {
    let s = server(300).await;
    let admin = s.admin().await;
    let id = made(&admin, &forbid("pol-a")).await;
    assert!(id.starts_with("pol_"), "{id}");

    let got = admin.get(&format!("/policies/{id}")).await.body;
    assert_eq!(got["version"], 1);
    assert_eq!(got["effect"], "forbid");
    assert_eq!(got["action"], "take");
    assert_eq!(got["path"], "pol-a");
    assert_eq!(got["written_by"], "user:admin");
    assert!(got.get("principal").is_none());
    assert!(got.get("history").is_none());

    // The same source again is no new version.
    let same = admin
        .put(
            &format!("/policies/{id}"),
            &json!({"source": forbid("pol-a")}),
        )
        .await;
    assert_eq!((same.status, same.body["version"].clone()), (200, json!(1)));

    // Replacing it moves its path and bumps the version.
    let r = admin
        .put(
            &format!("/policies/{id}"),
            &json!({"source": forbid("pol-b")}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        (r.body["version"].clone(), r.body["path"].clone()),
        (json!(2), json!("pol-b"))
    );
    assert_eq!(in_scope(&s, "pol-a").await, vec![]);
    assert_eq!(in_scope(&s, "pol-b/x").await, vec![(id.clone(), 2)]);

    // Retiring marks it; nothing is deleted.
    let r = admin
        .delete(&format!("/policies/{id}"), &json!({"reason": "done"}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert!(r.body["retired_at"].is_string());
    assert_eq!(r.body["retired_by"], "user:admin");
    assert_eq!(in_scope(&s, "pol-b").await, vec![]);
    let again = admin
        .put(
            &format!("/policies/{id}"),
            &json!({"source": forbid("pol-b")}),
        )
        .await;
    assert_eq!(again.status, 409, "a retired policy is not written again");
    let twice = admin.delete(&format!("/policies/{id}"), &json!({})).await;
    assert_eq!(twice.status, 409);

    let h = admin
        .get(&format!("/policies/{id}?history=true"))
        .await
        .body;
    let versions: Vec<_> = h["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["version"].clone(),
                v["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        versions,
        vec![(json!(2), forbid("pol-b")), (json!(1), forbid("pol-a"))]
    );

    // The rows are all still there.
    let n: i64 = sqlx::query_scalar("select count(*) from policy_versions")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert!(n >= 2);

    // Each write and the retire are events.
    let ev = admin
        .events("cursor=0&kinds=policy.written,policy.retired")
        .await
        .body;
    let kinds: Vec<_> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["subject"] == id.as_str())
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        kinds,
        ["policy.written", "policy.written", "policy.retired"]
    );
    s.stop().await;
}

#[tokio::test]
async fn a_policy_that_does_not_vet_is_invalid_and_says_why() {
    let s = server(300).await;
    let admin = s.admin().await;
    for (src, why) in [
        ("forbid (principal, action, resource);", "action"),
        (
            "forbid (principal, action == Action::\"take\", resource) when { resource.author like \"a*\" };",
            "",
        ),
        ("this is not cedar", ""),
        (
            "forbid (principal, action == Action::\"take\", resource); forbid (principal, action == Action::\"take\", resource);",
            "one policy",
        ),
    ] {
        let r = admin.post("/policies", &json!({ "source": src })).await;
        assert_eq!(r.status, 400, "{src}: {:?}", r.body);
        assert_eq!(r.body["error"]["code"], "invalid");
        assert!(r.body["error"]["hint"].is_string(), "{:?}", r.body);
        assert!(
            r.body["error"]["message"].as_str().unwrap().contains(why),
            "{:?}",
            r.body
        );
    }
    // A replace is vetted the same way, and a bad ID is refused as one.
    let id = made(&admin, &forbid("vet-a")).await;
    let r = admin
        .put(&format!("/policies/{id}"), &json!({"source": "nope"}))
        .await;
    assert_eq!(r.status, 400);
    assert_eq!(
        admin
            .get("/policies/ses_0193b2c0f0a07000800000000000000a")
            .await
            .status,
        400
    );
    assert_eq!(
        admin
            .get("/policies/pol_0193b2c0f0a07000800000000000000a")
            .await
            .status,
        404
    );
    s.stop().await;
}

#[tokio::test]
async fn who_may_write_what_is_decided_by_the_grants() {
    let s = server(300).await;
    let admin = s.admin().await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    agent_of(&s, "ada-bot", "user:ada").await;
    agent_of(&s, "bob-bot", "user:bob").await;

    // A permit for the agent of an account one acts as: yes. For another's: no.
    let own = join("ada-bot", "who/a");
    let id = made(&ada, &own).await;
    let (st, body) = put(&bob, &join("ada-bot", "who/a")).await;
    assert_eq!(st, 403, "{body}");
    assert_eq!(body["error"]["code"], "forbidden");
    assert!(
        body["error"]["message"].as_str().unwrap().contains("agent"),
        "{body}"
    );
    // Not even an admin permits for another person's agents.
    assert_eq!(put(&admin, &join("bob-bot", "who/a")).await.0, 403);
    // An unregistered agent has no owner to act as.
    assert_eq!(put(&ada, &join("nobody-bot", "who/a")).await.0, 403);
    // An unscoped permit: never.
    let any = "permit (principal, action == Action::\"take\", resource in Channel::\"who/a\");";
    assert_eq!(put(&admin, any).await.0, 403);

    // A forbid: whoever manages the path, or an admin; not others.
    assert_eq!(put(&bob, &forbid("who/a")).await.0, 403);
    s.grant("user:bob", Verb::Manage, "channel:who").await;
    s.grant("user:bob", Verb::Manage, "channel:who/*").await;
    assert_eq!(
        put(&bob, &forbid("who/a/deeper")).await.0,
        201,
        "manage covers the subtree"
    );
    assert_eq!(put(&bob, &forbid("whoever")).await.0, 403, "whole segments");
    assert_eq!(put(&admin, &forbid("whoever")).await.0, 201);
    let everywhere = "forbid (principal, action == Action::\"take\", resource);";
    assert_eq!(
        put(&bob, everywhere).await.0,
        403,
        "only an admin forbids everywhere"
    );
    assert_eq!(put(&admin, everywhere).await.0, 201);

    // A team's agents: a member who manages the path.
    admin
        .put(
            "/teams/pol-t",
            &json!({"members": ["user:ada", "user:bob"]}),
        )
        .await;
    let team = team_policy(&"team:pol-t".parse().unwrap(), &path("who/a")).unwrap();
    assert_eq!(put(&ada, &team).await.0, 403, "ada does not manage who/a");
    assert_eq!(put(&bob, &team).await.0, 201);
    let outsider = s.caller("user:eve").await;
    s.grant("user:eve", Verb::Manage, "channel:who").await;
    s.grant("user:eve", Verb::Manage, "channel:who/*").await;
    assert_eq!(put(&outsider, &team).await.0, 403, "eve is not in the team");

    // A service account's agents: whoever manages the account.
    s.grant("user:ada", Verb::Manage, "svc:ci").await;
    agent_of(&s, "ci-bot", "svc:ci").await;
    assert_eq!(put(&ada, &join("ci-bot", "who/a")).await.0, 201);
    assert_eq!(put(&bob, &join("ci-bot", "who/a")).await.0, 403);

    // Changing a policy needs the right to write it as it stands, too: bob
    // cannot replace ada's with a forbid he may write.
    let r = bob
        .put(
            &format!("/policies/{id}"),
            &json!({"source": forbid("who/a")}),
        )
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert_eq!(
        bob.delete(&format!("/policies/{id}"), &json!({}))
            .await
            .status,
        403
    );
    // And not onto a scope he may not write either.
    let r = ada
        .put(
            &format!("/policies/{id}"),
            &json!({"source": join("bob-bot", "who/a")}),
        )
        .await;
    assert_eq!(r.status, 403);
    assert_eq!(
        ada.delete(&format!("/policies/{id}"), &json!({}))
            .await
            .status,
        200
    );
    s.stop().await;
}

#[tokio::test]
async fn an_agent_or_a_runner_attempt_does_not_write_policies() {
    let s = server(300).await;
    agent_of(&s, "ada-bot", "user:ada").await;
    let agent = s.caller("agent:ada-bot").await;
    // Its owner manages the path: the agent still writes no policy.
    s.grant("user:ada", Verb::Manage, "channel:ag").await;
    s.grant("user:ada", Verb::Manage, "channel:ag/*").await;
    for src in [forbid("ag"), join("ada-bot", "ag")] {
        let (st, body) = put(&agent, &src).await;
        assert_eq!(st, 403, "{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("person or a service account")
        );
    }
    let id = made(&s.admin().await, &forbid("ag")).await;
    assert_eq!(
        agent
            .delete(&format!("/policies/{id}"), &json!({}))
            .await
            .status,
        403
    );
    assert_eq!(
        agent
            .put(&format!("/policies/{id}"), &json!({"source": forbid("ag")}))
            .await
            .status,
        403
    );
    // It reads what its owner may read: manage includes read.
    assert_eq!(agent.get(&format!("/policies/{id}")).await.status, 200);
    s.stop().await;
}

#[tokio::test]
async fn a_policy_is_read_by_those_who_may_read_its_path() {
    let s = server(300).await;
    let admin = s.admin().await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    s.grant("user:ada", Verb::Manage, "channel:vis").await;
    s.grant("user:ada", Verb::Manage, "channel:vis/*").await;
    let mine = made(&ada, &forbid("vis/x")).await;
    let secret = made(&admin, &forbid("hidden/x")).await;
    let everywhere = made(
        &admin,
        "forbid (principal, action == Action::\"obey\", resource);",
    )
    .await;

    let ids = |r: &Value| -> Vec<String> {
        r["policies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = ada.get("/policies").await.body;
    assert!(ids(&all).contains(&mine) && ids(&all).contains(&everywhere));
    assert!(!ids(&all).contains(&secret));
    assert_eq!(ada.get(&format!("/policies/{secret}")).await.status, 404);
    // Bob cannot read vis, so sees only what names no path.
    let bobs = bob.get("/policies").await.body;
    assert_eq!(ids(&bobs), vec![everywhere.clone()]);
    assert_eq!(bob.get(&format!("/policies/{mine}")).await.status, 404);

    // Filters: a prefix by whole segments, a writer, retired ones, history.
    let under = admin.get("/policies?under=vis").await.body;
    assert_eq!(ids(&under), vec![mine.clone()]);
    assert_eq!(
        ids(&admin.get("/policies?under=vi").await.body),
        Vec::<String>::new()
    );
    let by_ada = admin.get("/policies?writer=user:ada").await.body;
    assert_eq!(ids(&by_ada), vec![mine.clone()]);
    ada.put(
        &format!("/policies/{mine}"),
        &json!({"source": forbid("vis/y")}),
    )
    .await;
    let hist = admin.get("/policies?under=vis&history=true").await.body;
    assert_eq!(hist["policies"][0]["history"].as_array().unwrap().len(), 2);
    ada.delete(&format!("/policies/{mine}"), &json!({})).await;
    assert_eq!(
        ids(&admin.get("/policies?under=vis").await.body),
        Vec::<String>::new()
    );
    assert_eq!(
        ids(&admin.get("/policies?under=vis&retired=true").await.body),
        vec![mine]
    );
    s.stop().await;
}

#[tokio::test]
async fn policies_in_scope_are_those_on_the_path_and_above_it_in_one_query() {
    let s = server(300).await;
    let admin = s.admin().await;
    let at_payments = made(&admin, &forbid("payments")).await;
    let at_refunds = made(&admin, &forbid("payments/refunds")).await;
    let at_eu = made(&admin, &forbid("payments-eu")).await;
    let at_deep = made(&admin, &forbid("payments/refunds/q4")).await;
    let everywhere = made(
        &admin,
        "forbid (principal, action == Action::\"take\", resource);",
    )
    .await;
    let retired = made(&admin, &forbid("payments")).await;
    admin
        .delete(&format!("/policies/{retired}"), &json!({}))
        .await;

    let ids = |v: Vec<(String, u32)>| -> Vec<String> { v.into_iter().map(|x| x.0).collect() };
    let got = ids(in_scope(&s, "payments/refunds").await);
    assert!(
        got.contains(&at_payments),
        "a policy at payments is in scope below it"
    );
    assert!(got.contains(&at_refunds) && got.contains(&everywhere));
    assert!(!got.contains(&at_eu), "payments-eu is another channel");
    assert!(
        !got.contains(&at_deep),
        "a policy below is not in scope above it"
    );
    assert!(!got.contains(&retired), "a retired policy is not in scope");
    assert!(!ids(in_scope(&s, "payments-eu").await).contains(&at_payments));
    assert!(ids(in_scope(&s, "payments").await).contains(&at_payments));

    // The ids it hands back are the policies' own ID strings, ready for Bundle.
    let mut conn = s.ctx().conn().await.unwrap();
    let stored = stafet_server::policies::in_scope(&mut conn, &path("payments/refunds"))
        .await
        .unwrap();
    assert!(
        stored
            .iter()
            .all(|p| p.id.starts_with("pol_") && p.version >= 1)
    );
    drop(conn);
    s.stop().await;
}

#[tokio::test]
async fn the_bundle_for_a_set_of_versions_is_parsed_once_and_a_new_version_is_a_new_set() {
    let s = server(300).await;
    let admin = s.admin().await;
    let id = made(&admin, &forbid("cache/a")).await;
    let mut conn = s.ctx().conn().await.unwrap();
    let first = stafet_server::policies::in_scope(&mut conn, &path("cache/a"))
        .await
        .unwrap();
    let a = stafet_server::policies::bundle(&first).unwrap();
    let b = stafet_server::policies::bundle(&first).unwrap();
    assert!(std::sync::Arc::ptr_eq(&a, &b));

    admin
        .put(
            &format!("/policies/{id}"),
            &json!({"source": forbid("cache/a/b")}),
        )
        .await;
    let second = stafet_server::policies::in_scope(&mut conn, &path("cache/a/b"))
        .await
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].version, 2);
    let c = stafet_server::policies::bundle(&second).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&a, &c));
    drop(conn);
    s.stop().await;
}

#[tokio::test]
async fn the_agents_a_path_may_name_come_from_the_same_index() {
    let s = server(300).await;
    let admin = s.admin().await;
    let ada = s.caller("user:ada").await;
    agent_of(&s, "ada-bot", "user:ada").await;
    s.grant("user:ada", Verb::Manage, "channel:cand").await;
    s.grant("user:ada", Verb::Manage, "channel:cand/*").await;
    made(&ada, &join("ada-bot", "cand")).await;
    let takes = takes_from_policy(
        &Principal::agent("ada-bot").unwrap(),
        &["user:bob".parse().unwrap()],
    )
    .unwrap();
    made(&ada, &takes).await; // the same agent twice is one candidate
    admin
        .put("/teams/cand-t", &json!({"members": ["user:admin"]}))
        .await;
    made(
        &admin,
        &team_policy(&"team:cand-t".parse().unwrap(), &path("cand/sub")).unwrap(),
    )
    .await;
    made(&admin, &forbid("cand")).await; // names nobody
    // A forbid that names a team is no candidate: it permits nobody.
    made(&admin, "forbid (principal in Team::\"cand-t\", action == Action::\"take\", resource in Channel::\"cand/other\");").await;
    // An `obey` permit is not a candidate for taking.
    made(&ada, "permit (principal in User::\"ada\", action == Action::\"obey\", resource in Channel::\"cand\");").await;

    let agent = PrincipalScope::Agent(Principal::agent("ada-bot").unwrap());
    let team = PrincipalScope::Team("team:cand-t".parse().unwrap());
    assert_eq!(candidates(&s, "cand").await, vec![agent.clone()]);
    assert_eq!(candidates(&s, "cand/sub/x").await.len(), 2);
    assert!(candidates(&s, "cand/sub/x").await.contains(&team));
    assert!(
        !candidates(&s, "cand/other").await.contains(&team),
        "a forbid names no candidate"
    );
    // `cand-t` is another channel: only the takes-from, which names no path, applies.
    assert_eq!(candidates(&s, "cand-t").await, vec![agent.clone()]);
    s.stop().await;
}

#[tokio::test]
async fn a_repeated_write_with_the_same_key_makes_one_policy() {
    let s = server(300).await;
    let admin = s.admin().await;
    let send = || async {
        let rb = admin
            .request(reqwest::Method::POST, "/policies")
            .header("Idempotency-Key", "pol-once")
            .json(&json!({"source": forbid("idem")}));
        admin.send(rb).await
    };
    let (a, b) = (send().await, send().await);
    assert_eq!((a.status, b.status), (201, 201));
    assert_eq!(a.body["id"], b.body["id"]);
    s.stop().await;
}
