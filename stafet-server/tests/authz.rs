//! The authorization foundation (`docs/09_access.md`, `docs/03_log.md`,
//! `docs/04_tasks.md`): grants go to accounts, teams and everyone; an agent
//! acts with its owner's rights and never manages; a channel records who
//! opened it; a task carries the account it began with.

mod common;

use common::*;
use serde_json::{Value, json};
use sqlx::Row;
use stafet_kernel::Feature;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

async fn grant(c: &stafet_testkit::TestCaller, who: &str, verb: &str, on: &str) -> (u16, Value) {
    let r = c
        .put(
            "/grants",
            &json!({"principal": who, "verb": verb, "resource": on}),
        )
        .await;
    (r.status, r.body)
}

#[tokio::test]
async fn a_grant_to_an_agent_or_a_hook_is_refused_with_a_way_forward() {
    let s = server(300).await;
    let admin = s.admin().await;
    for who in ["agent:fixer", "agent:web/fixer", "hook:gh"] {
        for verb in ["read", "post", "label", "manage"] {
            let (status, body) = grant(&admin, who, verb, "channel:web").await;
            assert_eq!(status, 400, "{who} {verb}: {body}");
            assert!(
                body["error"]["hint"]
                    .as_str()
                    .unwrap()
                    .contains("owner account"),
                "{body}"
            );
        }
    }
    // Accounts, teams and everyone take all four.
    for who in ["user:ada", "svc:ci", "team:web", "everyone"] {
        for verb in ["read", "post", "label", "manage"] {
            assert_eq!(
                grant(&admin, who, verb, "channel:web").await.0,
                200,
                "{who}"
            );
        }
    }
    // `instruct` gives nothing any more, to anyone.
    for who in ["agent:fixer", "user:ada", "team:web"] {
        let (status, body) = grant(&admin, who, "instruct", "agent:other").await;
        assert_eq!(status, 400, "{who}: {body}");
        assert!(
            body["error"]["hint"].as_str().unwrap().contains("policy"),
            "{body}"
        );
    }
    // The board's own helpers keep grants of their own for read and post.
    assert_eq!(
        grant(&admin, "agent:sender", "read", "channel:*").await.0,
        200
    );
    assert_eq!(
        grant(&admin, "agent:sender", "post", "channel:*").await.0,
        200
    );
    assert_eq!(
        grant(&admin, "agent:sender", "manage", "channel:*").await.0,
        400
    );
    // The refusal wrote nothing.
    let n: i64 = sqlx::query_scalar(
        "select count(*) from grants where principal in ('agent:fixer', 'hook:gh')
           or verb = 'instruct'",
    )
    .fetch_one(s.ctx().pool())
    .await
    .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_star_stands_only_at_the_end_of_a_path() {
    let s = server(300).await;
    let admin = s.admin().await;
    for bad in [
        "channel:pay*",
        "channel:pay/*/eu",
        "channel:*/refunds",
        "channel:p?y",
    ] {
        let (status, body) = grant(&admin, "user:ada", "read", bad).await;
        assert_eq!(status, 400, "{bad}: {body}");
    }
    assert_eq!(grant(&admin, "user:ada", "read", "channel:*").await.0, 200);
    // A prefix covers whole segments: `payments` is not `payments-eu`.
    s.grant("user:bo", Verb::Read, "channel:payments").await;
    s.grant("user:bo", Verb::Read, "channel:payments/*").await;
    let bo = s.caller("user:bo").await;
    admin
        .post("/channels/payments/refunds/messages", &json!({"text": "a"}))
        .await;
    admin
        .post("/channels/payments-eu/messages", &json!({"text": "b"}))
        .await;
    assert_eq!(
        bo.get("/channels/payments/refunds/messages").await.status,
        200
    );
    assert_eq!(bo.get("/channels/payments-eu/messages").await.status, 404);
    let seen: Vec<String> = bo.get("/channels").await.body["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["channel"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(seen, ["payments/refunds"]);
}

/// A key for `agent`, as the agent's own API key: no claim, no attempt.
async fn key_of(s: &TestServer, agent: &str) -> stafet_testkit::TestCaller {
    s.caller(agent).await
}

#[tokio::test]
async fn an_agent_acts_with_its_owners_rights_through_its_key_and_its_attempt_and_never_manages() {
    let s = server(300).await;
    agent_of(&s, "fixer", "user:owner", &["user:ada"], 1).await;
    // The owner reads and posts in web, and manages ops; its team may label in lab.
    s.grant("user:owner", Verb::Read, "channel:web").await;
    s.grant("user:owner", Verb::Post, "channel:web").await;
    s.grant("user:owner", Verb::Manage, "channel:ops").await;
    s.grant("team:lab", Verb::Label, "channel:lab").await;
    s.grant("team:lab", Verb::Read, "channel:lab").await;
    s.admin()
        .await
        .put("/teams/lab", &json!({"members": ["user:owner"]}))
        .await;
    // Its own old grants (written before the rework) count for nothing.
    sqlx::query(
        "insert into grants (principal, verb, resource, created_by)
         values ('agent:fixer', 'read', 'channel:secret', 'user:admin'),
                ('agent:fixer', 'manage', 'channel:web', 'user:admin')",
    )
    .execute(s.ctx().pool())
    .await
    .unwrap();
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web", "agent:fixer").await;
    let key = key_of(&s, "agent:fixer").await;
    let (_, attempt) = claim(&s, &key, json!({})).await.unwrap();

    for who in [&key, &attempt] {
        let name = format!(
            "{} ({})",
            who.principal,
            if who.principal == key.principal {
                "key"
            } else {
                "attempt"
            }
        );
        // Read and post in web, as the owner.
        assert_eq!(
            who.get("/channels/web/messages").await.status,
            200,
            "{name}"
        );
        let r = who
            .post(
                "/channels/web/messages",
                &json!({"text": "hi", "thread": id}),
            )
            .await;
        assert_eq!(r.status, 201, "{name}: {:?}", r.body);
        // Through the owner's team.
        assert_eq!(
            who.get("/channels/lab/messages").await.status,
            200,
            "{name}"
        );
        // Not what the owner lacks, and not the agent's own old grant.
        assert_eq!(
            who.get("/channels/secret/messages").await.status,
            404,
            "{name}"
        );
        assert_eq!(
            who.get("/channels/elsewhere/messages").await.status,
            404,
            "{name}"
        );
        // The owner manages ops: the agent reads there, and never manages.
        assert_eq!(
            who.get("/channels/ops/messages").await.status,
            200,
            "{name}"
        );
        let can = who
            .post(
                "/can",
                &json!({"verb": "manage", "resource": "channel:ops"}),
            )
            .await;
        assert_eq!(can.body["allowed"], false, "{name}");
        let can = who
            .post("/can", &json!({"verb": "post", "resource": "channel:ops"}))
            .await;
        assert_eq!(can.body["allowed"], true, "{name}");
        let r = who
            .put("/channels/ops/settings", &json!({"description": "x"}))
            .await;
        assert_eq!(r.status, 403, "{name}: {:?}", r.body);
        let g = grant(who, "user:x", "read", "channel:ops").await;
        assert_eq!(g.0, 403, "{name}: {}", g.1);
        let r = who
            .post(
                "/sessions",
                &json!({"agents": [], "slots": 1, "labels": {}}),
            )
            .await;
        assert!(r.status >= 400, "{name}: an agent opens no session");
    }
    // The owner, as a person, still does.
    let owner = s.caller("user:owner").await;
    assert_eq!(
        owner
            .put("/channels/ops/settings", &json!({"description": "x"}))
            .await
            .status,
        200
    );
}

#[tokio::test]
async fn an_admins_agent_reads_and_posts_everywhere_and_manages_nothing() {
    let s = server(300).await;
    agent(&s, "boss-bot", &[], 1).await; // owned by user:admin
    let bot = s.caller("agent:boss-bot").await;
    assert_eq!(
        bot.post("/channels/anywhere/messages", &json!({"text": "x"}))
            .await
            .status,
        201
    );
    assert_eq!(bot.get("/channels/anywhere/messages").await.status, 200);
    for (path, body) in [
        ("/teams/x", json!({"members": []})),
        (
            "/grants",
            json!({"principal": "user:x", "verb": "read", "resource": "channel:a"}),
        ),
    ] {
        let r = bot.put(path, &body).await;
        assert_eq!(r.status, 403, "{path}: {:?}", r.body);
    }
    let me = bot.get("/auth/whoami").await;
    assert_eq!(me.status, 200);
}

#[tokio::test]
async fn an_agent_no_account_owns_gets_nothing_from_grants() {
    let s = server(300).await;
    s.grant("everyone", Verb::Manage, "channel:open").await;
    // Applied before the rework under a team, then left there.
    agent_of(&s, "old", "user:ada", &[], 1).await;
    sqlx::query("update agents set owner = 'team:web' where name = 'agent:old'")
        .execute(s.ctx().pool())
        .await
        .unwrap();
    let old = s.caller("agent:old").await;
    assert_eq!(old.get("/channels/open/messages").await.status, 404);
    assert_eq!(
        old.post("/channels/open/messages", &json!({"text": "x"}))
            .await
            .status,
        404
    );
    // Nor does an agent that was never registered.
    let ghost = s.caller("agent:ghost").await;
    assert_eq!(ghost.get("/channels/open/messages").await.status, 404);
}

#[tokio::test]
async fn migration_copies_agent_grants_to_the_owner_once_and_leaves_the_rest() {
    let s = server(300).await;
    agent_of(&s, "a", "user:ada", &[], 1).await;
    agent_of(&s, "t", "user:ada", &[], 1).await;
    sqlx::query("update agents set owner = 'team:web' where name = 'agent:t'")
        .execute(s.ctx().pool())
        .await
        .unwrap();
    sqlx::query(
        "insert into grants (principal, verb, resource, created_by) values
           ('agent:a', 'read', 'channel:x', 'user:admin'),
           ('agent:a', 'post', 'channel:x/y', 'user:admin'),
           ('agent:a', 'label', 'channel:*', 'user:admin'),
           ('agent:a', 'manage', 'channel:z', 'user:admin'),
           ('agent:a', 'instruct', 'agent:q', 'user:admin'),
           ('agent:t', 'read', 'channel:legacy', 'user:admin'),
           ('user:ada', 'read', 'channel:x', 'user:boss')",
    )
    .execute(s.ctx().pool())
    .await
    .unwrap();
    // The migration that copies them, run again as it is on an upgrade.
    let sql = stafet_server::directory::Directory.migrations()[2].sql;
    for _ in 0..2 {
        sqlx::raw_sql(sql).execute(s.ctx().pool()).await.unwrap();
    }
    let rows = sqlx::query(
        "select principal, verb, resource, created_by from grants
         where principal in ('user:ada', 'agent:a', 'agent:t') order by principal, verb, resource",
    )
    .fetch_all(s.ctx().pool())
    .await
    .unwrap();
    let got: Vec<(String, String, String)> = rows
        .iter()
        .map(|r| (r.get("principal"), r.get("verb"), r.get("resource")))
        .collect();
    let t = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
    assert_eq!(
        got,
        [
            // The old rows stay.
            t("agent:a", "instruct", "agent:q"),
            t("agent:a", "label", "channel:*"),
            t("agent:a", "manage", "channel:z"),
            t("agent:a", "post", "channel:x/y"),
            t("agent:a", "read", "channel:x"),
            t("agent:t", "read", "channel:legacy"),
            // Copied to the owner: read, post and label; never manage, never
            // instruct, and nothing from a team-owned agent.
            t("user:ada", "label", "channel:*"),
            t("user:ada", "post", "channel:x/y"),
            t("user:ada", "read", "channel:x"),
        ]
    );
    // A row someone wrote by hand is not overwritten: it keeps its writer.
    let by: String = sqlx::query_scalar(
        "select created_by from grants where principal = 'user:ada' and resource = 'channel:x'
           and verb = 'read'",
    )
    .fetch_one(s.ctx().pool())
    .await
    .unwrap();
    assert_eq!(by, "user:boss");
}

#[tokio::test]
async fn a_channel_records_who_opened_it_once() {
    let s = server(300).await;
    agent_of(&s, "fixer", "user:owner", &["user:ada"], 1).await;
    s.grant("everyone", Verb::Manage, "channel:*").await;
    let ada = s.caller("user:ada").await;
    let bo = s.caller("user:bo").await;
    let fixer = s.caller("agent:fixer").await;

    // A post, a task and a setting each open the exact path they first write.
    ada.post("/channels/a/messages", &json!({"text": "x"}))
        .await;
    bo.post("/channels/a/messages", &json!({"text": "y"})).await;
    let r = bo
        .post("/tasks", &json!({"channel": "b/deep", "text": "t"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    ada.put("/channels/c/settings", &json!({"description": "d"}))
        .await;
    // By an agent's key: its owner.
    fixer
        .post("/channels/d/messages", &json!({"text": "z"}))
        .await;
    let opened = |list: &Value, c: &str| -> Option<(String, bool)> {
        list["channels"]
            .as_array()?
            .iter()
            .find(|x| x["channel"] == c)
            .map(|x| {
                (
                    x["opener"].as_str().unwrap_or("").to_owned(),
                    x["opened_at"].is_string(),
                )
            })
    };
    let list = ada.get("/channels").await.body;
    assert_eq!(opened(&list, "a"), Some(("user:ada".into(), true)));
    assert_eq!(opened(&list, "b/deep"), Some(("user:bo".into(), true)));
    // `b` itself was never written: it has no channel, so no opener.
    assert_eq!(opened(&list, "b"), None);
    assert_eq!(opened(&list, "c"), Some(("user:ada".into(), true)));
    assert_eq!(opened(&list, "d"), Some(("user:owner".into(), true)));

    // It never changes, whoever writes next, by whatever route.
    let at = |list: &Value| list["channels"][0]["opened_at"].clone();
    let before = ada.get("/channels?under=a").await.body;
    bo.post("/channels/a/messages", &json!({"text": "again"}))
        .await;
    bo.put("/channels/a/settings", &json!({"description": "again"}))
        .await;
    let after = ada.get("/channels?under=a").await.body;
    assert_eq!(after["channels"][0]["opener"], "user:ada");
    assert_eq!(at(&before), at(&after));
}

#[tokio::test]
async fn a_channel_older_than_the_record_has_no_opener_and_keeps_none() {
    let s = server(300).await;
    s.grant("everyone", Verb::Manage, "channel:*").await;
    let ada = s.caller("user:ada").await;
    ada.post("/channels/old/messages", &json!({"text": "x"}))
        .await;
    // As the migration leaves a channel that already had events.
    sqlx::query("update channel_openers set opener = null, opened_at = null where channel = 'old'")
        .execute(s.ctx().pool())
        .await
        .unwrap();
    let bo = s.caller("user:bo").await;
    bo.post("/channels/old/messages", &json!({"text": "y"}))
        .await;
    let list = ada.get("/channels?under=old").await.body;
    assert!(list["channels"][0].get("opener").is_none(), "{list}");
    assert!(list["channels"][0].get("opened_at").is_none(), "{list}");
}

async fn origin(c: &stafet_testkit::TestCaller, id: &str) -> Value {
    task(c, id).await["origin"].clone()
}

#[tokio::test]
async fn a_task_carries_the_account_it_began_with_all_the_way_down() {
    let s = server(300).await;
    agent_of(
        &s,
        "lead",
        "user:lead-owner",
        &["user:ada", "agent:lead"],
        1,
    )
    .await;
    agent_of(
        &s,
        "worker",
        "user:worker-owner",
        &["agent:lead", "agent:worker"],
        1,
    )
    .await;
    for who in ["user:lead-owner", "user:worker-owner"] {
        s.grant(who, Verb::Manage, "channel:web").await;
    }
    s.grant("svc:ci", Verb::Post, "channel:web").await;
    s.grant("svc:ci", Verb::Read, "channel:web").await;
    let ada = poster(&s, "user:ada", "web").await;

    // A person's.
    let t0 = create(&ada, "web", "agent:lead").await;
    assert_eq!(origin(&ada, &t0).await, "user:ada");
    // A service account's.
    let ci = s.caller("svc:ci").await;
    let r = ci
        .post("/tasks", &json!({"channel": "web", "text": "t"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["origin"], "svc:ci");
    // An agent's own key, outside a claim: its owner's.
    let lead_key = s.caller("agent:lead").await;
    let r = lead_key
        .post("/tasks", &json!({"channel": "web", "text": "by key"}))
        .await;
    assert_eq!(r.body["origin"], "user:lead-owner", "{:?}", r.body);
    // An attempt: the origin of the task it works on, however far down.
    let (_, lead_attempt) = claim(&s, &lead_key, json!({"id": t0})).await.unwrap();
    let r = lead_attempt
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "child", "for": "agent:worker"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let child = r.body["id"].as_str().unwrap().to_owned();
    assert_eq!(r.body["origin"], "user:ada", "not the lead's owner");
    let worker_key = s.caller("agent:worker").await;
    let (_, worker_attempt) = claim(&s, &worker_key, json!({"id": child})).await.unwrap();
    let r = worker_attempt
        .post("/tasks", &json!({"channel": "web", "text": "grandchild"}))
        .await;
    assert_eq!(r.body["origin"], "user:ada", "{:?}", r.body);
    // In a batch too.
    let r = worker_attempt
        .post(
            "/tasks/batch",
            &json!({"channel": "web", "tasks": [{"text": "a"}, {"text": "b"}]}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    for t in r.body["tasks"].as_array().unwrap() {
        assert_eq!(t["origin"], "user:ada");
    }
    // It is stored, and listed.
    let n: i64 = sqlx::query_scalar("select count(*) from tasks where origin = 'user:ada'")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert!(n >= 5, "{n}");
}

#[tokio::test]
async fn a_client_cannot_set_an_origin_and_an_old_task_has_none() {
    let s = server(300).await;
    let ada = poster(&s, "user:ada", "web").await;
    for body in [
        json!({"channel": "web", "text": "t", "origin": "user:admin"}),
        json!({"channel": "web", "text": "t", "owner": "user:admin"}),
    ] {
        let r = ada.post("/tasks", &body).await;
        assert_eq!(r.status, 400, "{:?}", r.body);
    }
    let r = ada
        .post(
            "/tasks/batch",
            &json!({"channel": "web", "tasks": [{"text": "t", "origin": "user:admin"}]}),
        )
        .await;
    assert_eq!(r.status, 400, "{:?}", r.body);
    // Made before the field: the body has none.
    let id = create(&ada, "web", "user:ada").await;
    sqlx::query("update tasks set origin = null, body = body - 'origin' where id = $1")
        .bind(uuid_of(&id))
        .execute(s.ctx().pool())
        .await
        .unwrap();
    let t = task(&ada, &id).await;
    assert!(t.get("origin").is_none(), "{t}");
}

fn uuid_of(id: &str) -> uuid::Uuid {
    id.parse::<stafet_proto::Id>().unwrap().uuid()
}
