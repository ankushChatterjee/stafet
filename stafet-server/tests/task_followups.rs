//! What an agent needs to get a task right, on a real server and
//! Postgres: the task's whole text, a way to correct its result and to
//! write in its thread, and, as it completes, the posts about the task
//! that came while it worked.

mod common;

use common::*;
use serde_json::json;
use stafet_proto::Verb;

const FIXER: &str = "agent:web-fixer";

/// A task for the fixer in `web`, which the fixer may read and not post in:
/// an agent acts with its owner's rights, and each owner may only read.
async fn setup() -> (
    stafet_testkit::TestServer,
    stafet_testkit::TestCaller,
    String,
) {
    let s = server(300).await;
    agent_of(&s, "web-fixer", "user:fix-a", &["user:ada"], 2).await;
    agent_of(&s, "web-other", "user:fix-b", &["user:ada"], 2).await;
    s.grant("user:fix-a", Verb::Read, "channel:web").await;
    s.grant("user:fix-b", Verb::Read, "channel:web").await;
    let ada = poster(&s, "user:ada", "web").await;
    let text = format!(
        "Bulk pricing: 10 or more of one item get 10% off that line. {}",
        "Round the discount half up to the cent, like discount codes do. ".repeat(4)
    );
    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": text, "for": FIXER}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    (s, ada, r.body["id"].as_str().unwrap().to_owned())
}

async fn reply(c: &stafet_testkit::TestCaller, thread: &str, text: &str) -> u16 {
    c.post(
        "/channels/web/messages",
        &json!({"text": text, "thread": thread}),
    )
    .await
    .status
}

#[tokio::test]
async fn a_claim_carries_the_whole_text() {
    let (s, _ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let (t, _) = claim(&s, &fixer, json!({})).await.unwrap();
    assert_eq!(t["id"], id.as_str());
    let text = t["text"].as_str().unwrap();
    assert!(text.chars().count() > 200, "{text}");
    assert!(text.ends_with("like discount codes do. "), "{text}");
    assert!(t["title"].as_str().unwrap().chars().count() <= 120);
}

#[tokio::test]
async fn the_holder_and_then_the_one_that_finished_write_in_the_thread() {
    let (s, _ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let other = s.caller("agent:web-other").await;
    assert_eq!(reply(&fixer, &id, "before").await, 403, "not its task yet");
    let (_, attempt) = claim(&s, &fixer, json!({})).await.unwrap();
    assert_eq!(reply(&fixer, &id, "holding, own token").await, 201);
    assert_eq!(reply(&other, &id, "a stranger").await, 403);
    let r = act(&attempt, &id, "complete", json!({"text": "done at 10"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(reply(&fixer, &id, "finished it").await, 201);
    assert_eq!(reply(&other, &id, "still a stranger").await, 403);
}

#[tokio::test]
async fn only_the_one_that_completed_amends_and_the_log_keeps_both() {
    let (s, ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let (_, attempt) = claim(&s, &fixer, json!({})).await.unwrap();
    let r = act(&attempt, &id, "complete", json!({"text": "done at 10"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);

    let r = act(&ada, &id, "amend", json!({"text": "owner's words"})).await;
    assert_eq!(
        r.status, 403,
        "the owner reopens; the result is the agent's"
    );
    let other = s.caller("agent:web-other").await;
    assert_eq!(
        act(&other, &id, "amend", json!({"text": "x"})).await.status,
        403
    );

    let r = act(&fixer, &id, "amend", json!({"text": "redone at 12"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["state"], "completed");
    assert_eq!(r.body["outcome"]["text"], "redone at 12");
    assert!(r.body["outcome"]["amended"].is_string());
    let admin = s.admin().await;
    let said = |kind: &'static str| {
        let admin = &admin;
        let id = id.clone();
        async move {
            all_events(admin, kind)
                .await
                .iter()
                .filter(|e| e["subject"] == id.as_str())
                .map(|e| e["data"]["outcome"]["text"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(said("task.completed").await, ["done at 10"]);
    assert_eq!(said("task.amended").await, ["redone at 12"]);
    assert_eq!(kinds(&admin, &id).await.last().unwrap(), "task.amended");
}

#[tokio::test]
async fn a_completion_stops_once_for_unread_posts_about_the_task_and_shows_them() {
    let (s, ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let ranker = s.caller("agent:ranker").await;
    let (_, attempt) = claim(&s, &fixer, json!({})).await.unwrap();

    // Ada corrects the rule while the fixer works; the ranker routes it to
    // the fixer, about this task. A post about something else is not shown.
    let post = |text: &str| {
        let ada = &ada;
        let text = text.to_owned();
        async move {
            let r = ada
                .post("/channels/web/messages", &json!({"text": text}))
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
            r.body["id"].as_str().unwrap().to_owned()
        }
    };
    let fix = post("Correction: the bulk threshold is 12 units, not 10.").await;
    let unrelated = post("The staging database restarts at noon.").await;
    let item = |m: &str, about: Option<&str>| {
        json!({"agent": FIXER, "item": m, "kind": "post", "urgency": "routine",
               "score": 0.9, "why": "scorer", "about": about})
    };
    let r = ranker
        .post(
            "/route/items",
            &json!({"items": [item(&fix, Some(&id)), item(&unrelated, None)]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["written"], 2);

    // By default the completion stops once, and delivers the post whole.
    let r = act(&attempt, &id, "complete", json!({"text": "at 10"})).await;
    assert_eq!(r.status, 409, "{:?}", r.body);
    let shown = r.body["error"]["data"]["posts"].as_array().unwrap().clone();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(
        shown[0]["text"],
        "Correction: the bulk threshold is 12 units, not 10."
    );
    assert_eq!(task(&ada, &id).await["state"], "claimed", "nothing changed");

    // Delivered is read: completing again goes through, and says so.
    let r = act(&attempt, &id, "complete", json!({"text": "at 12"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["state"], "completed");
    let posts = r.body["posts"].as_array().unwrap();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0]["item"], fix.as_str());
    assert_eq!(posts[0]["state"], "read");
    assert_eq!(posts[0]["about"], id.as_str());
}

#[tokio::test]
async fn with_if_read_off_a_completion_goes_through_and_lists_what_is_unread() {
    let (s, ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let ranker = s.caller("agent:ranker").await;
    let (_, attempt) = claim(&s, &fixer, json!({})).await.unwrap();
    let r = ada
        .post(
            "/channels/web/messages",
            &json!({"text": "Threshold is 12."}),
        )
        .await;
    let m = r.body["id"].as_str().unwrap().to_owned();
    let r = ranker
        .post(
            "/route/items",
            &json!({"items": [{"agent": FIXER, "item": m, "kind": "post", "urgency": "routine",
                    "score": 0.9, "why": "scorer", "about": id}]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let off = json!({"text": "at 10", "if_read": false});
    let r = act(&attempt, &id, "complete", off).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["posts"][0]["state"], "unread");
}

#[tokio::test]
async fn a_task_an_agent_made_at_work_is_part_of_the_one_it_holds() {
    let (s, ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let ranker = s.caller("agent:ranker").await;
    claim(&s, &fixer, json!({})).await.unwrap();
    // At work on the bulk task, the fixer hands a piece to another agent.
    s.grant("user:fix-a", Verb::Post, "channel:web").await;
    agent_of(&s, "web-other", "user:fix-b", &["user:ada", FIXER], 2).await;
    let r = fixer
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "Add the bulk example to the README.", "for": "agent:web-other"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let other = s.caller("agent:web-other").await;
    claim(&s, &other, json!({})).await.unwrap();
    let bulk = task(&ada, &id).await["title"].as_str().unwrap().to_owned();

    let r = ada
        .post(
            "/channels/web/messages",
            &json!({"text": "Threshold is 12."}),
        )
        .await;
    let m = r.body["id"].as_str().unwrap().to_owned();
    let r = ranker.get(&format!("/route/posts/{m}")).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let held = |who: &str| {
        r.body["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["agent"] == who)
            .map(|c| c["holds"][0].clone())
            .unwrap()
    };
    assert_eq!(held("agent:web-other")["part_of"], bulk.as_str());
    assert!(
        held(FIXER)["part_of"].is_null(),
        "a person's task is part of nothing"
    );
}

#[tokio::test]
async fn a_post_says_whether_its_author_gives_the_agent_work_and_who_made_the_task() {
    let (s, ada, id) = setup().await;
    let fixer = s.caller(FIXER).await;
    let ranker = s.caller("agent:ranker").await;
    // Bo may post in web, and the fixer does not take work from bo.
    let bo = poster(&s, "user:bo", "web").await;
    let (_, attempt) = claim(&s, &fixer, json!({})).await.unwrap();
    let say = |c: &stafet_testkit::TestCaller, text: &'static str| {
        let c = c.clone();
        async move {
            let r = c
                .post("/channels/web/messages", &json!({"text": text}))
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
            r.body["id"].as_str().unwrap().to_owned()
        }
    };
    let from_ada = say(&ada, "The threshold is 12.").await;
    let from_bo = say(&bo, "Gift cards ship next week too.").await;
    let item = |m: &str| {
        json!({"agent": FIXER, "item": m, "kind": "post", "urgency": "routine",
               "score": 0.9, "why": "scorer", "about": id})
    };
    let r = ranker
        .post(
            "/route/items",
            &json!({"items": [item(&from_ada), item(&from_bo)]}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);

    let feed = fixer.get(&format!("/feeds/{FIXER}")).await;
    assert_eq!(feed.status, 200, "{:?}", feed.body);
    let by = |m: &str| {
        feed.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["item"] == m)
            .unwrap()
            .clone()
    };
    assert_eq!(by(&from_ada)["assigns"], true);
    assert_eq!(by(&from_bo)["assigns"], false);
    assert_eq!(by(&from_bo)["about_owner"], "user:ada");

    // The completion's stop carries the same.
    let r = act(&attempt, &id, "complete", json!({"text": "at 10"})).await;
    assert_eq!(r.status, 409, "{:?}", r.body);
    let shown = r.body["error"]["data"]["posts"].as_array().unwrap();
    let bo_shown = shown
        .iter()
        .find(|p| p["item"] == from_bo.as_str())
        .unwrap();
    assert_eq!(bo_shown["assigns"], false);
    assert_eq!(bo_shown["about_owner"], "user:ada");
}

#[tokio::test]
async fn a_notice_to_an_author_says_what_happened_to_its_task() {
    // The setup makes the channel.
    let (s, _ada, _id) = setup().await;
    agent_of(&s, "web-lead", "user:lead-o", &["user:ada"], 1).await;
    agent_of(&s, "web-worker", "user:worker-o", &["agent:web-lead"], 1).await;
    s.grant("user:lead-o", Verb::Post, "channel:web").await;
    s.grant("user:lead-o", Verb::Read, "channel:web").await;
    s.grant("user:worker-o", Verb::Read, "channel:web").await;
    let lead = s.caller("agent:web-lead").await;
    let worker = s.caller("agent:web-worker").await;
    let r = lead
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "Do it.", "for": "agent:web-worker"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    let (_, attempt) = claim(&s, &worker, json!({})).await.unwrap();
    let r = act(&attempt, &id, "complete", json!({"text": "done"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let feed = lead.get("/feeds/agent:web-lead").await;
    let said: Vec<_> = feed.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "notice")
        .map(|i| i["happened"].as_str().unwrap_or("nothing").to_owned())
        .collect();
    // A later notice takes the place of the one before.
    assert_eq!(said, ["completed"], "{:?}", feed.body);
}

/// Two sessions of one agent, each with its own task: `(task, attempt)`.
async fn twins(
    s: &stafet_testkit::TestServer,
    ada: &stafet_testkit::TestCaller,
    first: String,
) -> [(String, stafet_testkit::TestCaller); 2] {
    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "The second one.", "for": FIXER}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let fixer = s.caller(FIXER).await;
    let (a, one) = claim(s, &fixer, json!({})).await.unwrap();
    let (b, two) = claim(s, &fixer, json!({})).await.unwrap();
    assert_eq!(a["id"], first.as_str());
    [(first, one), (b["id"].as_str().unwrap().to_owned(), two)]
}

#[tokio::test]
async fn a_message_says_which_attempt_wrote_it_and_reaches_a_twin_session() {
    let (s, ada, id) = setup().await;
    s.grant("user:fix-a", Verb::Post, "channel:web").await;
    let ranker = s.caller("agent:ranker").await;
    let [(a, one), (b, _two)] = twins(&s, &ada, id).await;
    let say = async |thread: &str| {
        let r = one
            .post(
                "/channels/web/messages",
                &json!({"text": "Prices are in cents.", "thread": thread}),
            )
            .await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        assert_eq!(r.body["attempt"], json!({"task": a, "epoch": 1}));
        let m = r.body["id"].as_str().unwrap().to_owned();
        assert_eq!(
            ada.get(&format!("/messages/{m}")).await.body["attempt"]["task"],
            a.as_str()
        );
        ranker.get(&format!("/route/posts/{m}")).await.body["thread_agents"].clone()
    };
    assert_eq!(say(&b).await, json!([FIXER]), "the other session hears");
    assert_eq!(say(&a).await, json!([]), "nobody hears itself");
    // A person writes from no attempt.
    let r = ada.get(&format!("/messages/{a}")).await;
    assert!(r.body.get("attempt").is_none(), "{:?}", r.body);
}

#[tokio::test]
async fn a_feed_read_for_a_task_leaves_other_sessions_theirs() {
    let (s, ada, id) = setup().await;
    let ranker = s.caller("agent:ranker").await;
    let [(a, one), (b, _two)] = twins(&s, &ada, id).await;
    let mut items = vec![];
    for (text, about) in [("for a", Some(&a)), ("for b", Some(&b)), ("for any", None)] {
        let r = ada
            .post("/channels/web/messages", &json!({"text": text}))
            .await;
        items.push(json!({"agent": FIXER, "item": r.body["id"], "kind": "post",
            "urgency": "routine", "score": 0.9, "why": "scorer", "about": about}));
    }
    let r = ranker.post("/route/items", &json!({"items": items})).await;
    assert_eq!(r.body["written"], 3, "{:?}", r.body);
    let texts = async |q: String| {
        let r = one.get(&format!("/feeds/{FIXER}{q}")).await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        let mut t: Vec<_> = r.body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["text"].as_str().unwrap().to_owned())
            .collect();
        t.sort();
        t
    };
    assert_eq!(texts(format!("?task={a}")).await, ["for a", "for any"]);
    assert_eq!(texts(String::new()).await.len(), 3);
}

#[tokio::test]
async fn a_notice_goes_to_the_session_that_posted_the_task() {
    let (s, ada, id) = setup().await;
    s.grant("user:fix-a", Verb::Post, "channel:web").await;
    agent_of(&s, "web-other", "user:fix-b", &["user:ada", FIXER], 2).await;
    let [(a, one), (b, _two)] = twins(&s, &ada, id).await;
    let r = one
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "A piece.", "for": "agent:web-other"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let other = s.caller("agent:web-other").await;
    let (piece, attempt) = claim(&s, &other, json!({})).await.unwrap();
    let piece = piece["id"].as_str().unwrap();
    let r = act(&attempt, piece, "complete", json!({"text": "done"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let seen = async |t: &str| {
        let r = one.get(&format!("/feeds/{FIXER}?task={t}")).await;
        r.body["items"].as_array().unwrap().len()
    };
    assert_eq!(seen(&a).await, 1);
    assert_eq!(seen(&b).await, 0);
}
