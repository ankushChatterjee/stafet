//! Secrets: a release passes six checks, and breaking any one of them is
//! refused and audited. A stolen runner token alone releases nothing.

mod support;

use serde_json::{Value, json};
use stafet_proto::Verb;
use stafet_testkit::{Resp, TestCaller, TestServer};
use support::TestRunner;

const VALUE: &str = "ghp_secrets-test-value-0123456789";

/// A secret `gh` owned by ada, an agent `fixer` declaring it kept, a
/// runner in pool `gpu` holding a claim for it, and ada's `use` grant.
struct Flow {
    s: TestServer,
    ada: TestCaller,
    runner: TestRunner,
    me: TestCaller,
    task: String,
    epoch: u64,
}

fn declaration(secrets: Value) -> Value {
    json!({
        "owner": "user:ada", "card": {"description": "fixes"}, "takes_from": ["user:ada"],
        "run": {"command": ["fix"], "secrets": secrets, "runs_on": {"pool": "gpu"}},
    })
}

async fn use_grant(ada: &TestCaller, conditions: Value) -> Resp {
    ada.put(
        "/grants",
        &json!({"principal": "agent:fixer", "verb": "use", "resource": "secret:gh", "conditions": conditions}),
    )
    .await
}

async fn flow() -> Flow {
    let (s, _key) = support::with_keyring().await;
    let admin = s.admin().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = s.caller("user:ada").await;
    let r = ada
        .put("/secrets/gh", &json!({"value": VALUE, "owner": "user:ada"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let r = admin
        .put("/agents/fixer", &declaration(json!([{"name": "gh"}])))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = use_grant(&ada, json!({"hosts": ["api.github.com"], "pools": ["gpu"]})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let runner = TestRunner::new("ada-gpu");
    runner.enrol(&ada, &["gpu"]).await;
    s.grant(&runner.principal(), Verb::Host, "pool:gpu").await;
    let me = runner.sign_in(&s).await;
    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "fix it", "for": "agent:fixer"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let task = r.body["id"].as_str().unwrap().to_owned();
    let r = me
        .post("/tasks/claim", &json!({"agents": ["agent:fixer"]}))
        .await;
    assert_eq!(
        r.body["task"]["id"].as_str(),
        Some(task.as_str()),
        "{:?}",
        r.body["task"]
    );
    let epoch = r.body["task"]["epoch"].as_u64().unwrap();
    Flow {
        s,
        ada,
        runner,
        me,
        task,
        epoch,
    }
}

/// A release, as a runner would make it, with each part changeable.
struct Ask<'a> {
    by: &'a TestCaller,
    key: &'a TestRunner,
    signer: &'a TestRunner,
    epoch: u64,
    mode: &'a str,
    isolation: &'a str,
    nonce: Option<String>,
    agent: &'a str,
}

impl Flow {
    fn ask(&self) -> Ask<'_> {
        Ask {
            by: &self.me,
            key: &self.runner,
            signer: &self.runner,
            epoch: self.epoch,
            mode: "kept",
            isolation: "container",
            nonce: None,
            agent: "agent:fixer",
        }
    }

    /// Sends `a`, and answers the response and the nonce it used.
    async fn release(&self, a: Ask<'_>) -> (Resp, String) {
        let nonce = match a.nonce {
            Some(n) => n,
            None => a.key.nonce(&self.s).await,
        };
        let epoch = a.epoch.to_string();
        let fields = [
            self.s.url.as_str(),
            &a.key.principal(),
            "gh",
            &self.task,
            &epoch,
            a.mode,
            a.isolation,
            &nonce,
        ];
        let signature = a.signer.sign("stafet-release-v1", &fields);
        let body = json!({"task": self.task, "agent": a.agent, "mode": a.mode,
            "isolation": a.isolation, "nonce": nonce, "signature": signature});
        (a.by.post("/secrets/gh/release", &body).await, nonce)
    }

    async fn last_audit(&self) -> Value {
        let r = self.ada.get("/secrets/gh/audit").await;
        assert_eq!(r.status, 200);
        r.body["entries"][0].clone()
    }

    /// Asserts a refusal that was audited, with `why` in its reason.
    async fn refused(&self, r: Resp, why: &str) {
        assert!(matches!(r.status, 403 | 409), "{why}: {}", r.status);
        assert!(r.body.get("value").is_none(), "{why}");
        let a = self.last_audit().await;
        assert_eq!(a["allowed"], json!(false), "{why}");
        let reason = a["reason"].as_str().unwrap_or("");
        assert!(reason.contains(why), "expected {why:?} in {reason:?}");
    }
}

fn released(r: &Resp) -> bool {
    r.status == 200 && r.body["value"].as_str() == Some(VALUE)
}

#[tokio::test]
async fn a_release_passes_all_six_checks() {
    let f = flow().await;
    let (r, _) = f.release(f.ask()).await;
    assert!(released(&r), "{}: {:?}", r.status, r.body.get("error"));
    assert_eq!(r.body["version"], json!(1));
    assert_eq!(r.body["limits"]["hosts"], json!(["api.github.com"]));
    assert_eq!(r.headers["cache-control"], "no-store");
    let a = f.last_audit().await;
    assert_eq!(a["allowed"], json!(true));
    assert_eq!(
        (a["runner"].as_str(), a["agent"].as_str()),
        (Some("runner:ada-gpu"), Some("agent:fixer"))
    );
    assert_eq!(a["epoch"], json!(f.epoch));

    let uses = json!({"task": f.task, "uses": [{"method": "GET", "host": "api.github.com",
        "path": "/repos/acme/web", "status": 200, "at": "2026-12-17T00:00:00Z"}]});
    assert_eq!(f.me.post("/secrets/gh/uses", &uses).await.status, 200);
    assert_eq!(
        f.last_audit().await["uses"][0]["path"],
        json!("/repos/acme/web")
    );
    // A runner past its own limit reports a count; the audit keeps it.
    let counted = json!({"task": f.task, "uses": [], "skipped": 7});
    assert_eq!(f.me.post("/secrets/gh/uses", &counted).await.status, 200);
    assert_eq!(f.last_audit().await["uses_skipped"], json!(7));
    let other = TestRunner::new("other");
    other.enrol(&f.ada, &[]).await;
    let o = other.sign_in(&f.s).await;
    assert_eq!(
        o.post("/secrets/gh/uses", &uses).await.status,
        404,
        "not released to it"
    );

    let bob = f.s.caller("user:bob").await;
    assert_eq!(bob.get("/secrets/gh/audit").await.status, 404);
    assert_eq!(bob.get("/secrets").await.body["secrets"], json!([]));
    let listed = f.ada.get("/secrets").await;
    assert_eq!(listed.body["secrets"][0]["name"], json!("gh"));
    assert!(!listed.body.to_string().contains(VALUE));
}

#[tokio::test]
async fn breaking_any_check_is_refused_and_audited() {
    let f = flow().await;
    // 1. The claim: stale epoch, and another runner.
    let a = Ask {
        epoch: f.epoch + 1,
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "signature").await;
    let thief = TestRunner::new("ada-other");
    thief.enrol(&f.ada, &["gpu"]).await;
    f.s.grant(&thief.principal(), Verb::Host, "pool:gpu").await;
    let t = thief.sign_in(&f.s).await;
    let a = Ask {
        by: &t,
        key: &thief,
        signer: &thief,
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "not held through this runner")
        .await;
    let a = Ask {
        agent: "agent:other",
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "held for agent:fixer")
        .await;

    // 2. The signature: another key, and a nonce used twice.
    let impostor = TestRunner::new("ada-gpu");
    let a = Ask {
        signer: &impostor,
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "signature").await;
    let (ok, nonce) = f.release(f.ask()).await;
    assert!(released(&ok), "the flow itself works");
    let a = Ask {
        nonce: Some(nonce),
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "nonce").await;

    // 3. The declaration: the wrong mode, then without the secret.
    let a = Ask {
        mode: "env",
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "declaration").await;
    let admin = f.s.admin().await;
    admin.put("/agents/fixer", &declaration(json!([]))).await;
    f.refused(f.release(f.ask()).await.0, "declaration").await;
    admin
        .put("/agents/fixer", &declaration(json!([{"name": "gh"}])))
        .await;
    assert!(released(&f.release(f.ask()).await.0));

    // 4. The grant: env needs `expose`; the pool; then no grant at all.
    admin
        .put(
            "/agents/fixer",
            &declaration(json!([{"name": "gh", "expose": "env"}])),
        )
        .await;
    let a = Ask {
        mode: "env",
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "expose").await;
    use_grant(&f.ada, json!({"pools": ["gpu"], "expose": true})).await;
    let a = Ask {
        mode: "env",
        isolation: "none",
        ..f.ask()
    };
    assert!(released(&f.release(a).await.0), "env needs no isolation");
    admin
        .put("/agents/fixer", &declaration(json!([{"name": "gh"}])))
        .await;
    use_grant(&f.ada, json!({"pools": ["cpu"]})).await;
    f.refused(f.release(f.ask()).await.0, "pools").await;
    let r = f
        .ada
        .delete(
            "/grants",
            &json!({"principal": "agent:fixer", "verb": "use", "resource": "secret:gh"}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    f.refused(f.release(f.ask()).await.0, "no use grant").await;
    let r = f
        .ada
        .put(
            "/grants",
            &json!({"principal": "agent:else", "verb": "use", "resource": "secret:gh"}),
        )
        .await;
    assert_eq!(r.status, 200);
    f.refused(f.release(f.ask()).await.0, "no use grant").await;

    // 5. Isolation, for a kept secret.
    use_grant(&f.ada, json!({})).await;
    let a = Ask {
        isolation: "none",
        ..f.ask()
    };
    f.refused(f.release(a).await.0, "isolation").await;
    use_grant(&f.ada, json!({"allow_unisolated": true})).await;
    let a = Ask {
        isolation: "none",
        ..f.ask()
    };
    assert!(released(&f.release(a).await.0));
    let a = f.last_audit().await;
    assert_eq!(a["allowed"], json!(true));
    assert!(a["reason"].as_str().unwrap().contains("waived"));

    // 1 again: a claim that ended releases nothing.
    let r = f
        .ada
        .post(
            &format!("/tasks/{}/preempt", f.task),
            &json!({"reason": "stop"}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    f.refused(f.release(f.ask()).await.0, "no live claim").await;
    let refusals = f.ada.get("/secrets/gh/audit").await.body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["allowed"] == json!(false))
        .count();
    assert_eq!(refusals, 13);
}

#[tokio::test]
async fn a_stolen_runner_token_alone_releases_nothing() {
    let f = flow().await;
    // The thief has the runner's token and saw one whole release go by.
    let (seen, _) = f.release(f.ask()).await;
    assert!(released(&seen));
    let a = f.last_audit().await;
    let thief_key = TestRunner::new("ada-gpu");
    let a2 = Ask {
        signer: &thief_key,
        ..f.ask()
    };
    f.refused(f.release(a2).await.0, "signature").await;
    let unsigned = json!({"task": f.task, "agent": "agent:fixer", "mode": "kept",
        "isolation": "container", "nonce": "stf_n", "signature": ""});
    let r = f.me.post("/secrets/gh/release", &unsigned).await;
    assert_eq!(r.status, 403);
    assert!(a["allowed"] == json!(true));
    // The agent's attempt token is no runner's.
    let r =
        f.me.post("/tasks/claim", &json!({"agents": ["agent:fixer"]}))
            .await;
    assert!(r.body["task"].is_null());
    let agent = f.s.caller("agent:fixer").await;
    let a3 = Ask {
        by: &agent,
        ..f.ask()
    };
    f.refused(f.release(a3).await.0, "only a runner").await;
}

#[tokio::test]
async fn values_are_versioned_owned_and_never_answered() {
    let f = flow().await;
    let bob = f.s.caller("user:bob").await;
    let r = bob
        .put("/secrets/gh", &json!({"value": "x", "owner": "user:bob"}))
        .await;
    assert_eq!(r.status, 404, "bob does not manage gh");
    let r = bob
        .put("/secrets/mine", &json!({"value": "x", "owner": "user:ada"}))
        .await;
    assert_eq!(r.status, 403, "not an owner bob may name");
    let r = f
        .ada
        .put(
            "/secrets/gh",
            &json!({"value": "v2-value", "owner": "user:ada"}),
        )
        .await;
    assert_eq!((r.status, r.body["version"].clone()), (200, json!(2)));
    assert!(r.body.get("value").is_none());
    let (r, _) = f.release(f.ask()).await;
    assert!(r.body["value"] == json!("v2-value") && r.body["version"] == json!(2));
    for bad in ["../x", "a b", ""] {
        let r = f
            .ada
            .put(
                &format!("/secrets/{bad}"),
                &json!({"value": "x", "owner": "user:ada"}),
            )
            .await;
        assert!(matches!(r.status, 400 | 404 | 405), "{bad:?}: {}", r.status);
    }
    let r = use_grant(&f.ada, json!({"hosts": ["*"]})).await;
    assert_eq!(r.status, 400, "conditions are checked when written");
    let r = f
        .ada
        .put("/grants", &json!({"principal": "user:bob", "verb": "read", "resource": "channel:web", "conditions": {"hosts": ["a.com"]}}))
        .await;
    assert_eq!(r.status, 400, "only use on a secret takes conditions");
    // Swapping two versions' sealed values makes both unopenable.
    sqlx::query(
        "update secret_versions a set value = b.value from secret_versions b
         where a.name = 'gh' and b.name = 'gh' and a.version <> b.version",
    )
    .execute(f.s.ctx().pool())
    .await
    .unwrap();
    let (r, _) = f.release(f.ask()).await;
    assert_eq!(r.status, 500, "a moved row does not open");
    assert_eq!(f.ada.delete("/secrets/gh", &json!({})).await.status, 204);
    let r = f.ada.get("/grants?resource=secret:gh").await;
    assert_eq!(r.body["grants"], json!([]), "its grants went with it");
    assert_eq!(
        f.ada.get("/secrets/gh/audit").await.status,
        404,
        "and ada's manage with them"
    );
}

#[tokio::test]
async fn secrets_need_a_master_key() {
    let s = TestServer::start().await;
    let ada = s.caller("user:ada").await;
    let r = ada
        .put("/secrets/gh", &json!({"value": VALUE, "owner": "user:ada"}))
        .await;
    assert_eq!(r.status, 409);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("master key")
    );
}

#[tokio::test]
async fn rewrapping_moves_every_value_to_the_new_master_key() {
    use stafet_crypto::keyring::Keyring;
    let (s, old) = support::with_keyring().await;
    let ada = s.caller("user:ada").await;
    ada.put("/secrets/gh", &json!({"value": VALUE, "owner": "user:ada"}))
        .await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let h = ada
        .put(
            "/hooks/h",
            &json!({"channel": "web", "makes": "post", "scheme": "token"}),
        )
        .await;
    assert_eq!(h.status, 201);
    let fresh = Keyring::generate_text().unwrap();
    let both = std::env::temp_dir().join(format!("stafet-both-{}", uuid::Uuid::now_v7()));
    let old_text = std::fs::read_to_string(&old).unwrap();
    std::fs::write(&both, format!("{}\n{}", fresh.as_str(), old_text)).unwrap();
    let mut config = s.ctx().config().clone();
    config.master_key_file = Some(both);
    let moved = stafet_server::rewrap_secrets(config).await.unwrap();
    assert_eq!((moved.secrets, moved.hooks, moved.subscriptions), (1, 1, 0));
    let only_new = Keyring::parse(fresh.as_str()).unwrap();
    let stored: String = sqlx::query_scalar("select value from secret_versions where name = 'gh'")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    let opened = only_new.open(b"secret\ngh\n1", &stored).unwrap();
    assert!(
        opened.as_slice() == VALUE.as_bytes(),
        "the new key alone opens it"
    );
}
