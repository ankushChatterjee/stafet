//! The policies decide who takes a task, on a real server and Postgres: at
//! each offer, each claim and each renewal, in the feed, and whether a
//! message's words are instructions; at two queries a decision. And what a
//! board from before them turned into.

mod common;
mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use common::*;
use serde_json::{Value, json};
use sqlx::Row;
use stafet_proto::{ChannelPath, Id, IdKind, Principal, Task, Verb};
use stafet_server::policies::gate::{self, Ask, Gate};
use stafet_testkit::{TestCaller, TestServer};
use tracing::Instrument;
use tracing_subscriber::layer::SubscriberExt;

/// ada and her agent `mine`; bob, who posts; all in `web`.
async fn setup() -> (TestServer, TestCaller, TestCaller) {
    let s = server(300).await;
    agent_of(&s, "mine", "user:ada", &[], 5).await;
    let ada = poster(&s, "user:ada", "web").await;
    s.grant("user:bob", Verb::Read, "channel:web").await;
    s.grant("user:bob", Verb::Read, "channel:web/*").await;
    s.grant("user:bob", Verb::Post, "channel:web").await;
    s.grant("user:bob", Verb::Post, "channel:web/*").await;
    let bob = s.caller("user:bob").await;
    (s, ada, bob)
}

async fn write(c: &TestCaller, source: &str) -> String {
    let r = c.post("/policies", &json!({ "source": source })).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn retire(c: &TestCaller, id: &str) {
    let r = c.delete(&format!("/policies/{id}"), &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
}

fn forbid(path: &str) -> String {
    format!("forbid (principal, action == Action::\"take\", resource in Channel::\"{path}\");")
}

fn takes(agent: &str, who: &str) -> String {
    stafet_policy::takes_from_policy(&agent.parse().unwrap(), &[who.parse().unwrap()]).unwrap()
}

fn joins(agent: &str, path: &str) -> String {
    stafet_policy::join_policy(&agent.parse().unwrap(), &path.parse().unwrap()).unwrap()
}

async fn open_task(c: &TestCaller, channel: &str) -> String {
    let r = c
        .post("/tasks", &json!({"channel": channel, "text": "open work"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn offer(s: &TestServer, id: &str, agents: &[&str]) -> Value {
    let order: Vec<Value> = agents
        .iter()
        .map(|a| json!({"agent": a, "score": 0.4}))
        .collect();
    let r = s
        .caller("agent:ranker")
        .await
        .put(
            &format!("/route/tasks/{id}/offers/1"),
            &json!({"order": order, "other": 0.0, "by": "test"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body
}

async fn candidates(s: &TestServer, id: &str) -> Vec<String> {
    let r = s
        .caller("agent:ranker")
        .await
        .get(&format!("/route/tasks/{id}"))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["agent"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn candidates_are_who_the_policies_and_the_default_let_take_it() {
    let (s, ada, bob) = setup().await;
    let cy = s.caller("user:cy").await;
    for (name, owner) in [
        ("joined", "user:ada"),
        ("listed", "user:ada"),
        ("other", "user:ada"),
        ("bobs", "user:bob"),
        ("teamed", "user:cy"),
        ("unread", "user:dee"),
    ] {
        agent_of(&s, name, owner, &[], 1).await;
    }
    s.grant("user:cy", Verb::Read, "channel:web").await;
    s.grant("user:cy", Verb::Read, "channel:web/*").await;
    write(&ada, &joins("agent:joined", "web")).await;
    write(&ada, &takes("agent:listed", "user:bob")).await;
    // Of a channel beside this one, and of someone else's tasks.
    write(&ada, &joins("agent:other", "website")).await;
    write(&ada, &takes("agent:mine", "user:cy")).await;
    // Its owner may not read the channel.
    let dee = s.caller("user:dee").await;
    write(&dee, &takes("agent:unread", "user:bob")).await;
    // By its owner's team.
    s.admin()
        .await
        .put("/teams/crew", &json!({"members": ["user:cy"]}))
        .await;
    s.grant("user:cy", Verb::Manage, "channel:web/x").await;
    s.grant("user:cy", Verb::Manage, "channel:web/x/*").await;
    write(
        &cy,
        "permit (principal in Team::\"crew\", action == Action::\"take\", resource in Channel::\"web/x\");",
    )
    .await;

    let id = open_task(&bob, "web").await;
    assert_eq!(
        candidates(&s, &id).await,
        ["agent:bobs", "agent:joined", "agent:listed"]
    );
    let deeper = open_task(&bob, "web/x/y").await;
    assert_eq!(
        candidates(&s, &deeper).await,
        ["agent:bobs", "agent:joined", "agent:listed", "agent:teamed"]
    );
    // The ranker cannot widen it.
    let got = offer(&s, &id, &["agent:other", "agent:unread", "agent:joined"]).await;
    let offered: Vec<_> = got["offers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["agent"].as_str().unwrap())
        .collect();
    assert_eq!(offered, ["agent:joined"]);
}

#[tokio::test]
async fn a_task_nobody_may_take_goes_back_with_what_the_policies_said() {
    let (s, ada, bob) = setup().await;
    let hold = async |id: &str| {
        task(&bob, id).await["hold"]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Nobody is even named: what was considered.
    let other = s.caller("user:other").await;
    s.grant("user:other", Verb::Post, "channel:web").await;
    s.grant("user:other", Verb::Read, "channel:web").await;
    let id = open_task(&other, "web").await;
    let got = offer(&s, &id, &[]).await;
    assert_eq!(got["returned"], true, "{got}");
    let text = task(&ada, &id).await["hold"]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(text.contains("builtin:own"), "{text}");
    // One is named, and a forbid beats its permit: the forbid says so.
    write(&ada, &joins("agent:mine", "web")).await;
    let f = write(&ada, &forbid("web/held")).await;
    let id = open_task(&bob, "web/held").await;
    offer(&s, &id, &["agent:mine"]).await;
    let text = hold(&id).await;
    assert!(text.contains("agent:mine") && text.contains(&f), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_stops_counting_when_a_policy_ends_it() {
    let (s, ada, bob) = setup().await;
    let j = write(&ada, &joins("agent:mine", "web")).await;
    let id = open_task(&bob, "web").await;
    offer(&s, &id, &["agent:mine"]).await;
    let mine = s.caller("agent:mine").await;
    let feed = async || mine.get("/feeds/agent:mine").await.body["items"].clone();
    let seen = feed().await;
    assert_eq!(seen[0]["item"], id.as_str(), "{seen}");
    assert_eq!(seen[0]["words"], "instructions", "{seen}");

    retire(&ada, &j).await;
    assert_eq!(
        feed().await,
        json!([]),
        "an offer it may not take is not shown"
    );
    assert!(claim(&s, &mine, json!({ "id": id })).await.is_none());
    // The return clock, made due: back to bob, saying why.
    sqlx::query("update route_revisions set return_at = now() where return_at is not null")
        .execute(s.ctx().pool())
        .await
        .unwrap();
    let t = until(&bob, &id, 10, |t| t["state"] == "blocked").await;
    let text = t["hold"]["text"].as_str().unwrap();
    assert!(
        text.contains("agent:mine") && text.contains("builtin:own"),
        "{text}"
    );
}

#[tokio::test]
async fn a_renewal_the_policies_refuse_ends_the_claim_and_frees_an_open_task() {
    let (s, ada, bob) = setup().await;
    agent_of(&s, "second", "user:ada", &[], 1).await;
    write(&ada, &joins("agent:mine", "web")).await;
    write(&ada, &joins("agent:second", "web")).await;
    let id = open_task(&bob, "web").await;
    offer(&s, &id, &["agent:mine", "agent:second"]).await;
    let mine = s.caller("agent:mine").await;
    let (_, holder) = claim(&s, &mine, json!({ "id": id })).await.unwrap();
    assert_eq!(act(&holder, &id, "renew", json!({})).await.status, 200);
    let f = write(
        &ada,
        "forbid (principal == Agent::\"mine\", action == Action::\"take\", resource in Channel::\"web\");",
    )
    .await;
    let r = act(&holder, &id, "renew", json!({})).await;
    assert_eq!((r.status, r.code()), (409, "stale_claim"), "{:?}", r.body);
    let data = &r.body["error"]["data"];
    assert_eq!(data["ended"], "refused", "{data}");
    assert!(data["reason"].as_str().unwrap().contains(&f), "{data}");
    // Ready again, the attempt not counted, and the other agent has it.
    let t = task(&bob, &id).await;
    assert_eq!((&t["state"], &t["attempts"]), (&json!("ready"), &json!(0)));
    assert_eq!(act(&holder, &id, "renew", json!({})).await.status, 409);
    assert!(claim(&s, &mine, json!({ "id": id })).await.is_none());
    let second = s.caller("agent:second").await;
    assert!(claim(&s, &second, json!({ "id": id })).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_named_for_an_agent_goes_back_unstarted_saying_why() {
    let (s, ada, _bob) = setup().await;
    let r = ada
        .put("/channels/web/settings", &json!({"start_deadline": 1}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let id = create(&ada, "web", "agent:mine").await;
    let f = write(&ada, &forbid("web")).await;
    let mine = s.caller("agent:mine").await;
    assert!(claim(&s, &mine, json!({})).await.is_none());
    let t = until(&ada, &id, 15, |t| t["state"] == "blocked").await;
    assert!(
        t["hold"]["text"].as_str().unwrap().contains(&f),
        "{:?}",
        t["hold"]
    );
}

/// A page of tasks an agent may not take is passed over once, not read for
/// ever, and does not hide one it may.
#[tokio::test]
async fn refused_tasks_do_not_hide_one_it_may_take() {
    let (s, ada, _bob) = setup().await;
    for _ in 0..20 {
        create(&ada, "web/held", "agent:mine").await;
    }
    let id = create(&ada, "web/free", "agent:mine").await;
    write(&ada, &forbid("web/held")).await;
    let mine = s.caller("agent:mine").await;
    let got = tokio::time::timeout(Duration::from_secs(20), claim(&s, &mine, json!({})))
        .await
        .expect("the claim ends");
    assert_eq!(got.unwrap().0["id"], id.as_str());
    let none = tokio::time::timeout(Duration::from_secs(20), claim(&s, &mine, json!({}))).await;
    assert!(none.expect("the claim ends").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_claim_wakes_when_a_policy_changes() {
    let (s, ada, _bob) = setup().await;
    let id = create(&ada, "web/held", "agent:mine").await;
    let f = write(&ada, &forbid("web/held")).await;
    let mine = s.caller("agent:mine").await;
    let waiting = {
        let s = &s;
        let mine = &mine;
        async move { claim(s, mine, json!({"wait": 30, "under": "web/held"})).await }
    };
    let lift = async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        let t = std::time::Instant::now();
        retire(&ada, &f).await;
        t
    };
    let (got, lifted) = tokio::join!(waiting, lift);
    assert_eq!(got.expect("a task").0["id"], id.as_str());
    assert!(
        lifted.elapsed() < Duration::from_secs(10),
        "it woke by timeout, not by the policy"
    );
}

/// Outside a task, a post is judged as the task its author would have made
/// of it there.
#[tokio::test]
async fn a_posts_words_are_instructions_where_its_authors_task_would_be() {
    let (s, ada, bob) = setup().await;
    write(&ada, &joins("agent:mine", "web/open")).await;
    let mine = s.caller("agent:mine").await;
    let post = async |by: &TestCaller, c: &str| {
        let r = by
            .post(
                &format!("/channels/{c}/messages"),
                &json!({"text": "do it"}),
            )
            .await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        let id = r.body["id"].as_str().unwrap().to_owned();
        mine.get(&format!("/messages/{id}")).await.body["trusted"].clone()
    };
    assert_eq!(post(&ada, "web").await, true, "its owner's words");
    assert_eq!(post(&bob, "web").await, false, "a stranger's");
    assert_eq!(
        post(&bob, "web/open").await,
        true,
        "where it takes any task"
    );
    assert_eq!(post(&mine, "web").await, true, "its own");
    write(&ada, &forbid("web/open")).await;
    assert_eq!(post(&bob, "web/open").await, false, "a forbid ends it");
    assert_eq!(post(&mine, "web/open").await, true, "its own, always");
}

/// Counts the statements `sqlx` says it ran.
struct Statements(Arc<AtomicUsize>);

impl<S> tracing_subscriber::Layer<S> for Statements
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(&self, e: &tracing::Event<'_>, c: tracing_subscriber::layer::Context<'_, S>) {
        // The server's sweeps share this thread: only what runs inside the
        // span is counted.
        let ours = c
            .event_scope(e)
            .is_some_and(|mut s| s.any(|s| s.name() == "counted"));
        if ours && e.metadata().target() == "sqlx::query" {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// How many statements `f` runs on this thread.
async fn counted<T>(f: impl Future<Output = T>) -> (T, usize) {
    let n = Arc::new(AtomicUsize::new(0));
    let sub = tracing_subscriber::registry().with(Statements(n.clone()));
    let _on = tracing::subscriber::set_default(sub);
    let out = f.instrument(tracing::info_span!("counted")).await;
    (out, n.load(Ordering::Relaxed))
}

#[tokio::test]
async fn a_decision_is_two_queries_however_many_are_asked() {
    let (s, ada, bob) = setup().await;
    write(&ada, &joins("agent:mine", "web")).await;
    let mut agents: Vec<Principal> = vec!["agent:mine".parse().unwrap()];
    for i in 0..5 {
        agent_of(&s, &format!("a{i}"), "user:ada", &["user:bob"], 1).await;
        agents.push(format!("agent:a{i}").parse().unwrap());
    }
    let mut tasks: Vec<Task> = vec![];
    for i in 0..4 {
        let id = open_task(&bob, &format!("web/c{i}")).await;
        tasks.push(serde_json::from_value(task(&bob, &id).await).unwrap());
    }
    let mut conn = s.ctx().conn().await.unwrap();
    let ask = Ask::task(&tasks[0]);
    let (d, n) = counted(gate::may_take(&mut conn, &agents[0], &ask)).await;
    assert!(d.unwrap().allowed());
    assert_eq!(n, 2, "one decision");
    let asks: Vec<Ask<'_>> = tasks.iter().map(Ask::task).collect();
    let (gate, n) = counted(async {
        let g = Gate::load(&mut conn, &agents, &asks).await.unwrap();
        for a in &agents {
            for t in &asks {
                assert!(g.ask(a, t).unwrap().allowed(), "{a}");
            }
        }
        g
    })
    .await;
    assert_eq!(n, 2, "six agents and four tasks");
    assert_eq!(gate.owner(&agents[0]).unwrap().to_string(), "user:ada");
}

/// Asked together, each answer weighs what could match that agent on that
/// path, and nothing that was loaded for the others.
#[tokio::test]
async fn one_answer_does_not_weigh_the_policies_of_another() {
    let (s, ada, bob) = setup().await;
    agent_of(&s, "other", "user:ada", &[], 1).await;
    let mine = write(&ada, &joins("agent:mine", "web/a")).await;
    let other = write(&ada, &joins("agent:other", "web/b")).await;
    let mut tasks: Vec<Task> = vec![];
    for c in ["web/a", "web/b"] {
        let id = open_task(&bob, c).await;
        tasks.push(serde_json::from_value(task(&bob, &id).await).unwrap());
    }
    let agents: [Principal; 2] = ["agent:mine", "agent:other"].map(|a| a.parse().unwrap());
    let asks: Vec<Ask<'_>> = tasks.iter().map(Ask::task).collect();
    let mut conn = s.ctx().conn().await.unwrap();
    let gate = Gate::load(&mut conn, &agents, &asks).await.unwrap();
    for (a, own) in agents.iter().zip([0, 1]) {
        for (i, t) in asks.iter().enumerate() {
            let d = gate.ask(a, t).unwrap();
            assert_eq!(d.allowed(), i == own, "{a} {i}");
            let ids: Vec<&str> = d.in_scope.iter().map(|p| p.id.as_str()).collect();
            for (id, whose) in [(&mine, 0), (&other, 1)] {
                let weighed = whose == own && i == own;
                assert_eq!(ids.contains(&id.as_str()), weighed, "{a} {i}: {ids:?}");
            }
        }
    }
}

/// `decide` takes facts from anywhere: a task that does not exist.
#[tokio::test]
async fn a_decision_can_be_asked_about_facts_that_are_not_stored() {
    use stafet_policy::{Account, AgentFacts, Author, Facts, TaskFacts};
    let (s, ada, _bob) = setup().await;
    agent_of(&s, "ghost", "user:ada", &[], 1).await;
    let id = write(&ada, &takes("agent:ghost", "user:nobody")).await;
    let account = |p: &str| Account {
        principal: p.parse().unwrap(),
        teams: Default::default(),
    };
    let mut facts = Facts {
        agent: AgentFacts {
            name: "agent:mine".parse().unwrap(),
            owner: account("user:ada"),
        },
        task: TaskFacts {
            id: Id::new(IdKind::Message),
            channel: "nowhere/yet".parse::<ChannelPath>().unwrap(),
            opener: None,
            author: Author::Account(account("user:ada")),
            origin: Some(account("user:ada")),
        },
    };
    let mut conn = s.ctx().conn().await.unwrap();
    let (d, n) = counted(gate::decide(&mut conn, &facts)).await;
    assert!(d.unwrap().allowed());
    assert_eq!(n, 1);
    facts.task.author = Author::Account(account("user:zed"));
    let d = gate::decide(&mut conn, &facts).await.unwrap();
    assert!(!d.allowed());
    assert!(
        !d.reason().contains(&id),
        "a policy about another agent is not considered: {}",
        d.reason()
    );
}

/// The live policies the board keeps, by key.
async fn kept(s: &TestServer) -> Vec<(String, String, String)> {
    sqlx::query(
        "select kept_by, v.by as written_by, v.source from policies p
         join policy_versions v on v.id = p.id and v.version = p.version
         where kept_by is not null and retired_at is null order by kept_by",
    )
    .fetch_all(s.ctx().pool())
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get("kept_by"), r.get("written_by"), r.get("source")))
    .collect()
}

/// A board as the last release left it: its rows, and none of ours.
#[tokio::test(flavor = "multi_thread")]
async fn a_board_from_before_the_policies_keeps_what_its_agents_took() {
    let s = server(300).await;
    for (name, list) in [
        ("lister", json!(["user:bob", "hook:gh", "user:gone"])),
        ("anyone", json!(["everyone"])),
        ("joined", json!([])),
        ("left", json!([])),
        ("legacy", json!(["user:bob"])),
    ] {
        agent_of(&s, name, "user:ada", &[], 1).await;
        // What the last release stored: the list in the declaration, and a
        // grant for each.
        sqlx::query("update agents set decl = jsonb_set(decl, '{takes_from}', $2) where name = $1")
            .bind(format!("agent:{name}"))
            .bind(&list)
            .execute(s.ctx().pool())
            .await
            .unwrap();
        for p in list.as_array().unwrap() {
            // `user:gone` was removed since, and its grant with it.
            if p != "user:gone" {
                sqlx::query(
                    "insert into grants (principal, verb, resource, created_by)
                     values ($1, 'instruct', $2, 'directory')",
                )
                .bind(p.as_str().unwrap())
                .bind(format!("agent:{name}"))
                .execute(s.ctx().pool())
                .await
                .unwrap();
            }
        }
    }
    let run = |sql: &'static str| {
        let pool = s.ctx().pool().clone();
        async move { sqlx::query(sql).execute(&pool).await.unwrap() }
    };
    // Owned by a team, from before accounts: nobody's policy.
    run("update agents set owner = 'team:web' where name = 'agent:legacy'").await;
    run(
        "insert into channel_members (channel, agent, joined_by, at) values
           ('web/a', 'agent:joined', 'user:ada', now()),
           ('web/a', 'agent:left', 'user:ada', now() - interval '1 day')",
    )
    .await;
    // `left` was removed after it joined, and registered again.
    s.caller("user:ada")
        .await
        .delete("/agents/left", &json!({}))
        .await;
    agent_of(&s, "left", "user:ada", &[], 1).await;
    run(
        "insert into channel_members (channel, agent, joined_by, at) values
           ('web/a', 'agent:left', 'user:ada', now() - interval '1 day') on conflict do nothing",
    )
    .await;
    // Hooks for ada's agent: her own, and one by bob, who may not have
    // instructed it.
    run("insert into grants (principal, verb, resource, created_by)
         values ('user:ada', 'instruct', 'agent:joined', 'directory')")
    .await;
    run(
        "insert into hooks (name, channel, makes, assignee, labels, scheme, key_hash, secret,
                            created_by)
         select n, 'ops', 'task', 'agent:joined', '{}', 'token', n::bytea, '', by
         from (values ('hers', 'user:ada'), ('his', 'user:bob')) h(n, by)",
    )
    .await;
    run("delete from policy_versions").await;
    run("delete from policies").await;
    run("delete from policy_backfills").await;

    let copies: Vec<_> = (0..2)
        .map(|_| s.ctx().config().database_url.clone())
        .collect();
    // Two copies of the new release start at once.
    let started = copies
        .into_iter()
        .map(|url| tokio::task::spawn_blocking(move || Copy::start(&url, 300)));
    let mut running = vec![];
    for c in started.collect::<Vec<_>>() {
        running.push(c.await.unwrap());
    }
    let got = kept(&s).await;
    let keys: Vec<&str> = got.iter().map(|(k, ..)| k.as_str()).collect();
    assert_eq!(
        keys,
        [
            "hook:hers:take",
            "join:web/a:agent:joined",
            "takes_from:agent:anyone",
            "takes_from:agent:lister"
        ]
    );
    assert!(got.iter().all(|(_, by, _)| by == "user:ada"), "{got:?}");
    let lister = &got[3].2;
    assert!(
        lister.contains("bob") && lister.contains("gh") && !lister.contains("gone"),
        "{lister}"
    );

    // It decides as it did.
    let bob = poster(&s, "user:bob", "web").await;
    for (to, channel, status) in [
        ("agent:lister", "web", 201),
        ("agent:anyone", "web", 201),
        ("agent:joined", "web/a/b", 201),
        ("agent:joined", "web/b", 403),
        ("agent:left", "web/a", 403),
        ("agent:legacy", "web", 403),
    ] {
        let r = bob
            .post(
                "/tasks",
                &json!({"channel": channel, "text": "x", "for": to}),
            )
            .await;
        assert_eq!(r.status, status, "{to} in {channel}: {:?}", r.body);
    }
    // Once: what an owner retires since stays retired.
    run(
        "update policies set retired_at = now(), retired_by = 'user:ada'
         where kept_by like 'join:%'",
    )
    .await;
    let url = s.ctx().config().database_url.clone();
    running.push(
        tokio::task::spawn_blocking(move || Copy::start(&url, 300))
            .await
            .unwrap(),
    );
    assert_eq!(kept(&s).await.len(), 3);
}

/// What the hook writes, who may have it written, and that the words follow
/// the `obey` permit alone.
#[tokio::test]
async fn a_hooks_words_are_data_until_the_owner_says_otherwise() {
    let (s, _k) = support::with_keyring().await;
    agent_of(&s, "mine", "user:ada", &["user:bob"], 5).await;
    let ada = poster(&s, "user:ada", "web").await;
    let bob = poster(&s, "user:bob", "web").await;
    let hook = |instructions: bool| {
        json!({"channel": "web", "makes": "task", "for": "agent:mine", "scheme": "token",
               "instructions": instructions})
    };
    let keys = async || -> Vec<String> { kept(&s).await.into_iter().map(|k| k.0).collect() };
    // bob may give it tasks himself, and still not have it take a hook's.
    let r = bob.put("/hooks/gh", &hook(false)).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert_eq!(keys().await, ["takes_from:agent:mine"]);
    let r = ada
        .put(
            "/hooks/gh",
            &json!({"channel": "web", "makes": "post", "scheme": "token", "instructions": true}),
        )
        .await;
    assert_eq!(r.status, 400, "no agent to follow it: {:?}", r.body);

    let deliver = async |r: &stafet_testkit::Resp, n: &str| {
        let rb = s
            .http()
            .post(format!(
                "{}/v1/hooks/{}/deliver",
                s.url,
                r.body["key"].as_str().unwrap()
            ))
            .header("x-hook-token", r.body["secret"].as_str().unwrap())
            .header("webhook-id", n)
            .body(r#"{"title":"disk full"}"#);
        let d = support::anon(&s).send(rb).await;
        assert_eq!(d.status, 201, "{:?}", d.body);
        d.body["message"].as_str().unwrap().to_owned()
    };
    let mine = s.caller("agent:mine").await;
    let words = async |id: &str| {
        let r = mine.post("/tasks/claim", &json!({ "id": id })).await;
        assert_eq!(r.body["task"]["id"], id, "{:?}", r.body);
        let trusted = mine.get(&format!("/messages/{id}")).await.body["trusted"].clone();
        (r.body["words"].clone(), trusted)
    };
    let r = ada.put("/hooks/gh", &hook(false)).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(keys().await, ["hook:gh:take", "takes_from:agent:mine"]);
    let id = deliver(&r, "1").await;
    assert_eq!(words(&id).await, (json!("data"), json!(false)));
    let r2 = ada.put("/hooks/gh", &hook(true)).await;
    assert_eq!(r2.status, 200, "{:?}", r2.body);
    assert_eq!(r2.body["instructions"], true, "{:?}", r2.body);
    assert_eq!(
        keys().await,
        ["hook:gh:obey", "hook:gh:take", "takes_from:agent:mine"]
    );
    let id = deliver(&r, "2").await;
    assert_eq!(words(&id).await, (json!("instructions"), json!(true)));
    // Back, and gone with the hook.
    ada.put("/hooks/gh", &hook(false)).await;
    assert_eq!(keys().await, ["hook:gh:take", "takes_from:agent:mine"]);
    assert_eq!(ada.delete("/hooks/gh", &json!({})).await.status, 204);
    assert_eq!(keys().await, ["takes_from:agent:mine"]);
}
