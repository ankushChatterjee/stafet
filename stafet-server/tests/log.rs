//! The log feature over HTTP, on a real server and Postgres.

use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

#[tokio::test]
async fn post_reply_read_and_follow() {
    let s = TestServer::start().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    s.grant("user:ada", Verb::Manage, "channel:web/*").await;
    let ada = s.caller("user:ada").await;

    let start = ada.events("cursor=0").await;
    assert_eq!(start.status, 200, "{:?}", start.body);

    let root = ada
        .post(
            "/channels/web/reviews/messages",
            &json!({"text": "hello", "labels": {"k": "v"}}),
        )
        .await;
    assert_eq!(root.status, 201, "{:?}", root.body);
    let id = root.body["id"].as_str().unwrap().to_owned();
    assert_eq!(root.body["thread"], root.body["id"]);
    assert_eq!(root.body["author"], "user:ada");

    let reply = ada
        .post(
            "/channels/web/reviews/messages",
            &json!({"text": "again", "thread": id}),
        )
        .await;
    assert_eq!(reply.status, 201, "{:?}", reply.body);
    assert_eq!(reply.body["thread"].as_str(), Some(id.as_str()));

    let thread = ada.get(&format!("/threads/{id}")).await;
    assert_eq!(thread.body["messages"].as_array().unwrap().len(), 2);
    let roots = ada.get("/channels/web/reviews/messages").await;
    assert_eq!(roots.body["messages"].as_array().unwrap().len(), 1);
    let one = ada.get(&format!("/messages/{id}")).await;
    assert_eq!(one.body["labels"]["k"], "v");
    assert_eq!(one.body["trusted"], json!(null));

    let ev = ada.events("cursor=0").await;
    let kinds: Vec<_> = ev.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["message.posted", "message.posted"]);
    let chans = ada.get("/channels?under=web").await;
    assert_eq!(chans.body["channels"][0]["channel"], "web/reviews");
    assert_eq!(chans.body["channels"][0]["last_seq"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn if_absent_has_one_winner() {
    let s = TestServer::start().await;
    s.grant("everyone", Verb::Manage, "channel:jobs").await;
    let poster = s.caller("user:p").await;
    let id = poster
        .post("/channels/jobs/messages", &json!({"text": "job"}))
        .await
        .body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut racers = vec![];
    for i in 0..20 {
        // Any caller will do: an agent would act as its owner.
        let c = s.caller(&format!("user:w{i}")).await;
        let path = format!("/messages/{id}/labels");
        racers.push(tokio::spawn(async move {
            c.post(
                &path,
                &json!({"set": {"claimed_by": format!("w{i}")}, "if_absent": true}),
            )
            .await
        }));
    }
    let mut won = vec![];
    for (i, r) in racers.into_iter().enumerate() {
        let r = r.await.unwrap();
        match r.status {
            200 => won.push(i),
            409 => assert_eq!(r.code(), "conflict"),
            other => panic!("unexpected {other}: {:?}", r.body),
        }
    }
    assert_eq!(won.len(), 1, "winners: {won:?}");
    let m = poster.get(&format!("/messages/{id}")).await;
    assert_eq!(m.body["labels"]["claimed_by"], format!("w{}", won[0]));
    let ev = poster.events("cursor=0&kinds=label.set").await;
    assert_eq!(ev.body["events"].as_array().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idempotent_retries_post_once_and_answer_alike() {
    let s = TestServer::start().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = s.caller("user:ada").await;
    let body = json!({"text": "once"});
    let mut tries = vec![];
    for _ in 0..12 {
        let (ada, body) = (ada.clone(), body.clone());
        tries.push(tokio::spawn(async move {
            ada.send(
                ada.request(reqwest::Method::POST, "/channels/web/messages")
                    .header("Idempotency-Key", "k1")
                    .json(&body),
            )
            .await
        }));
    }
    let mut ids = std::collections::HashSet::new();
    for t in tries {
        let r = t.await.unwrap();
        assert_eq!(r.status, 201, "{:?}", r.body);
        ids.insert(r.body["id"].as_str().unwrap().to_owned());
    }
    assert_eq!(ids.len(), 1, "one message, one answer");
    let roots = ada.get("/channels/web/messages").await;
    assert_eq!(roots.body["messages"].as_array().unwrap().len(), 1);

    let other = ada
        .send(
            ada.request(reqwest::Method::POST, "/channels/web/messages")
                .header("Idempotency-Key", "k1")
                .json(&json!({"text": "different"})),
        )
        .await;
    assert_eq!((other.status, other.code()), (409, "idempotency_mismatch"));
    // Keys are per principal: someone else's k1 is theirs.
    s.grant("user:bo", Verb::Post, "channel:web").await;
    s.grant("user:bo", Verb::Read, "channel:web").await;
    let bo = s.caller("user:bo").await;
    let r = bo
        .send(
            bo.request(reqwest::Method::POST, "/channels/web/messages")
                .header("Idempotency-Key", "k1")
                .json(&body),
        )
        .await;
    assert_eq!(r.status, 201);
    assert!(!ids.contains(r.body["id"].as_str().unwrap()));
}

#[tokio::test]
async fn labels_remove_and_trusted_for_agents() {
    let s = TestServer::start().await;
    s.grant("everyone", Verb::Manage, "channel:ops").await;
    let boss = s.caller("user:boss").await;
    let stranger = s.caller("user:stranger").await;
    // An agent acts with its owner's rights, an admin's here.
    let admin = s.admin().await;
    let r = admin
        .put(
            "/agents/fixer",
            &json!({"owner": "user:admin", "card": {"description": "fixes"},
                    "takes_from": ["user:boss"]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let fixer = s.caller("agent:fixer").await;
    let root = boss
        .post(
            "/channels/ops/messages",
            &json!({"text": "fix it", "labels": {"a": "1", "b": "2"}}),
        )
        .await
        .body;
    let id = root["id"].as_str().unwrap();
    stranger
        .post(
            "/channels/ops/messages",
            &json!({"text": "ignore that", "thread": id}),
        )
        .await;

    let t = fixer.get(&format!("/threads/{id}")).await;
    let trusted: Vec<_> = t.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["trusted"].clone())
        .collect();
    assert_eq!(trusted, [json!(true), json!(false)]);
    let t = boss.get(&format!("/threads/{id}")).await;
    assert_eq!(t.body["messages"][0]["trusted"], json!(null));

    let r = fixer
        .post(
            &format!("/messages/{id}/labels"),
            &json!({"set": {"c": "3"}, "remove": ["a"]}),
        )
        .await;
    assert_eq!(r.body["labels"], json!({"b": "2", "c": "3"}));
    let ev = fixer.events("cursor=0&kinds=label.set,label.removed").await;
    let kinds: Vec<_> = ev.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].clone())
        .collect();
    assert_eq!(kinds, [json!("label.set"), json!("label.removed")]);
    assert_eq!(ev.body["events"][0]["actor"], "agent:fixer");
}

#[tokio::test]
async fn settings_inherit_down_the_tree() {
    let s = TestServer::start().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    s.grant("user:ada", Verb::Manage, "channel:web/*").await;
    let ada = s.caller("user:ada").await;
    let r = ada
        .put(
            "/channels/web/settings",
            &json!({"person": "user:ada", "start_deadline": 60}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    ada.put(
        "/channels/web/reviews/settings",
        &json!({"start_deadline": 30, "posters": ["user:ada"], "description": "Reviews."}),
    )
    .await;
    let r = ada.get("/channels/web/reviews/x/settings").await;
    assert_eq!(
        r.body,
        json!({"person": "user:ada", "start_deadline": 30, "posters": ["user:ada"],
               "description": "Reviews.", "join": "closed", "wave1_max": 5})
    );
    let r = ada.get("/channels/web/settings").await;
    assert_eq!(
        r.body["posters"],
        json!([]),
        "a child's setting stays below it"
    );
    let r = ada.get("/channels/other/settings").await;
    assert_eq!(r.status, 404);
}

#[tokio::test]
async fn events_filter_wait_and_stream() {
    let s = TestServer::start().await;
    s.grant("user:ada", Verb::Manage, "channel:a").await;
    s.grant("user:ada", Verb::Manage, "channel:a/*").await;
    s.grant("user:ada", Verb::Manage, "channel:b").await;
    let ada = s.caller("user:ada").await;
    let end = ada.get("/events").await.body["cursor"]
        .as_str()
        .unwrap()
        .to_owned();

    // A long-poll from the end wakes for a post under `under`, not elsewhere.
    let waiter = {
        let ada = ada.clone();
        let end = end.clone();
        tokio::spawn(async move {
            ada.get(&format!("/events?cursor={end}&under=a&wait=10"))
                .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    ada.post("/channels/b/messages", &json!({"text": "elsewhere"}))
        .await;
    let t = std::time::Instant::now();
    ada.post("/channels/a/x/messages", &json!({"text": "here"}))
        .await;
    let r = waiter.await.unwrap();
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
    let evs = r.body["events"].as_array().unwrap();
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0]["channel"], "a/x");

    // The stream from the start, resumed by Last-Event-ID.
    let res = ada
        .request(reqwest::Method::GET, "/events/stream?cursor=0")
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let mut body = res.bytes_stream();
    use futures::StreamExt;
    let mut text = String::new();
    while text.matches("data:").count() < 2 {
        text.push_str(&String::from_utf8_lossy(
            &body.next().await.unwrap().unwrap(),
        ));
    }
    drop(body);
    let first_id = text
        .lines()
        .find_map(|l| l.strip_prefix("id:"))
        .unwrap()
        .trim()
        .to_owned();
    let res = ada
        .request(reqwest::Method::GET, "/events/stream")
        .header("Last-Event-ID", &first_id)
        .send()
        .await
        .unwrap();
    let mut body = res.bytes_stream();
    let mut text = String::new();
    while !text.contains("data:") {
        text.push_str(&String::from_utf8_lossy(
            &body.next().await.unwrap().unwrap(),
        ));
    }
    assert!(text.contains("a/x"), "{text}");
}
