//! The webhook sender against a real board and a receiver on loopback.

mod support;

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use stafet_client::{Client, Retry};
use stafet_crypto::webhook::{WebhookSecret, verify_standard};
use stafet_helper::sender::{Http, Sender, ssrf::Guard, state::Store};
use stafet_proto::{
    ChannelPath, Cursor, Event, EventKind, Verb,
    api::{
        edges::PutSubscription,
        log::{EventsQuery, MessagesQuery, PostMessage},
    },
};
use support::Receiver;
use tokio_util::sync::CancellationToken;

fn web() -> ChannelPath {
    "web".parse().unwrap()
}

fn sender(client: &Client, dir: &std::path::Path, allow_private: bool) -> Sender {
    let http = Http::new(allow_private, Duration::from_secs(5), None).unwrap();
    let mut s = Sender::with(
        client.clone(),
        http,
        Store::new(Some(dir)),
        "helper".parse().unwrap(),
    )
    .refresh(Duration::from_millis(200));
    s.backoff = Retry {
        attempts: u32::MAX,
        base: Duration::from_millis(50),
        max_delay: Duration::from_millis(400),
        ..Retry::default()
    };
    s
}

/// A board with a subscription on `web` to `url`, and its secret.
async fn setup(
    url: &str,
) -> (
    stafet_testkit::TestServer,
    tempfile::TempDir,
    Client,
    Client,
    WebhookSecret,
) {
    let (s, keys) = support::server_with_keys().await;
    s.grant("agent:sender", Verb::Read, "channel:*").await;
    s.grant("agent:sender", Verb::Post, "channel:*").await;
    let admin = support::client(&s, "user:admin").await;
    let created = admin
        .subscriptions()
        .put(
            "out",
            &PutSubscription {
                url: url.into(),
                kinds: vec![EventKind::MessagePosted],
                under: Some(web()),
            },
        )
        .await
        .unwrap();
    let secret = WebhookSecret::from_whsec(created.secret.unwrap().expose()).unwrap();
    let me = support::client(&s, "agent:sender").await;
    (s, keys, admin, me, secret)
}

async fn post(admin: &Client, text: &str) {
    let m = PostMessage {
        text: text.into(),
        ..PostMessage::default()
    };
    admin.log().post(&web(), &m).await.unwrap();
}

/// Waits until the sender has saved its cursor, so it sees what follows.
async fn started(me: &Client, name: &str) {
    support::until(20, "the sender's cursor", || async {
        me.cursors().get(name).await.is_ok()
    })
    .await;
}

async fn posted_ids(s: &stafet_testkit::TestServer, admin: &Client) -> Vec<String> {
    stafet_testkit::settled(s.ctx().pool()).await;
    let q = EventsQuery {
        under: Some(web()),
        kinds: Some("message.posted".into()),
        limit: Some(1000),
        wait: Some(0),
        cursor: Some(Cursor::START),
    };
    admin
        .events()
        .poll(&q)
        .await
        .unwrap()
        .events
        .into_iter()
        .map(|e| e.id.to_string())
        .collect()
}

#[tokio::test]
async fn two_copies_killed_at_random_deliver_every_event_in_order() {
    let rx = Receiver::start().await;
    rx.mode.store(2, Ordering::SeqCst);
    let (s, _keys, admin, me, secret) = setup(&rx.url).await;
    let dir = tempfile::tempdir().unwrap();
    let stop = CancellationToken::new();
    let chaos = {
        let (me, dir, stop) = (me.clone(), dir.path().to_owned(), stop.clone());
        tokio::spawn(async move {
            support::chaos(2, stop, move |t| sender(&me, &dir, true).run(t)).await
        })
    };
    started(&me, "sender/out").await;
    for i in 0..40 {
        post(&admin, &format!("post {i}")).await;
        tokio::time::sleep(Duration::from_millis(fastrand::u64(0..60))).await;
    }
    let want = posted_ids(&s, &admin).await;
    assert_eq!(want.len(), 40);
    support::until(60, "every event at the receiver", || async {
        rx.first_seen().len() >= want.len()
    })
    .await;
    stop.cancel();
    let kills = chaos.await.unwrap();
    assert!(kills >= 3, "only {kills} kills");

    assert_eq!(rx.first_seen(), want, "lost, extra or out of order");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for g in rx.got.lock().unwrap().iter() {
        verify_standard(
            &secret,
            &g.id,
            &g.timestamp,
            &g.signature,
            &g.body,
            now,
            300,
        )
        .expect("a valid signature");
        let body: serde_json::Value = serde_json::from_slice(&g.body).unwrap();
        let ev: Event = serde_json::from_value(body["data"].clone()).unwrap();
        assert_eq!(ev.id.to_string(), g.id);
        assert_eq!(body["type"], "message.posted");
    }
}

/// The sender was down when the subscription was made: what was posted
/// before it first looked is still delivered, from where it was made.
#[tokio::test]
async fn events_before_the_sender_first_looks_are_delivered() {
    let rx = Receiver::start().await;
    rx.mode.store(2, Ordering::SeqCst);
    let (s, _keys, admin, me, _secret) = setup(&rx.url).await;
    for i in 0..3 {
        post(&admin, &format!("early {i}")).await;
    }
    let dir = tempfile::tempdir().unwrap();
    let stop = CancellationToken::new();
    let h = tokio::spawn(sender(&me, dir.path(), true).run(stop.clone()));
    started(&me, "sender/out").await;
    post(&admin, "late").await;
    let want = posted_ids(&s, &admin).await;
    assert_eq!(want.len(), 4);
    support::until(20, "every event at the receiver", || async {
        rx.first_seen().len() >= want.len()
    })
    .await;
    stop.cancel();
    h.await.unwrap();
    assert_eq!(rx.first_seen(), want);
}

#[tokio::test]
async fn a_receiver_down_too_long_pauses_until_the_subscription_changes() {
    let rx = Receiver::start().await;
    rx.mode.store(1, Ordering::SeqCst);
    let (s, _keys, admin, me, _secret) = setup(&rx.url).await;
    let dir = tempfile::tempdir().unwrap();
    let run = |stop: CancellationToken| {
        let mut s = sender(&me, dir.path(), true);
        s.pause_after = Duration::from_secs(1);
        tokio::spawn(s.run(stop))
    };
    let stop = CancellationToken::new();
    let h = run(stop.clone());
    started(&me, "sender/out").await;
    post(&admin, "one").await;
    support::until(20, "a pause message", || async {
        let ms = admin
            .log()
            .messages(&web(), &MessagesQuery::default())
            .await
            .unwrap();
        ms.messages.iter().any(|m| m.text.contains("is paused"))
    })
    .await;
    let ms = admin
        .log()
        .messages(&web(), &MessagesQuery::default())
        .await
        .unwrap();
    let note = ms
        .messages
        .iter()
        .find(|m| m.text.contains("is paused"))
        .unwrap();
    assert!(
        !note.text.contains("/in"),
        "the pause names the host only: {}",
        note.text
    );

    // Paused, it stays paused across a restart while nothing changes.
    stop.cancel();
    h.await.unwrap();
    rx.mode.store(0, Ordering::SeqCst);
    let stop = CancellationToken::new();
    let h = run(stop.clone());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(rx.ids().is_empty(), "a paused subscription delivered");

    // Someone changes it: it resumes from where it stopped.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let put = PutSubscription {
        url: rx.url.clone(),
        kinds: vec![EventKind::MessagePosted],
        under: Some(web()),
    };
    admin.subscriptions().put("out", &put).await.unwrap();
    support::until(20, "the held event", || async { !rx.ids().is_empty() }).await;
    stop.cancel();
    h.await.unwrap();
    let held = posted_ids(&s, &admin).await;
    assert_eq!(rx.first_seen()[0], held[0]);
}

#[tokio::test]
async fn the_guard_refuses_inside_addresses_and_redirects() {
    let rx = Receiver::start().await;
    let elsewhere = Receiver::start().await;
    let (s, _keys, admin, me, secret) = setup(&rx.url).await;
    post(&admin, "one").await;
    stafet_testkit::settled(s.ctx().pool()).await;
    let ev = admin
        .events()
        .poll(&EventsQuery {
            wait: Some(0),
            cursor: Some(Cursor::START),
            ..EventsQuery::default()
        })
        .await
        .unwrap()
        .events
        .remove(0);
    let _ = me;
    let port = rx
        .url
        .split(':')
        .nth(2)
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    let guarded = Http::new(false, Duration::from_secs(5), None).unwrap();
    for url in [
        rx.url.clone(),
        format!("http://localhost:{port}/in"),
        format!("http://2130706433:{port}/in"),
        format!("http://[::ffff:127.0.0.1]:{port}/in"),
        format!("http://[::1]:{port}/in"),
    ] {
        let e = guarded.deliver(&url, &secret, &ev).await.unwrap_err();
        assert!(e.contains("not public"), "{url}: {e}");
    }
    // A name an attacker's DNS points at loopback.
    let fixed: stafet_helper::sender::ssrf::Fixed =
        Arc::new(|_| Some(vec!["127.0.0.1".parse().unwrap()]));
    let tricked = Http::new(
        false,
        Duration::from_secs(5),
        Some(Guard {
            allow_private: false,
            fixed: Some(fixed),
        }),
    )
    .unwrap();
    let e = tricked
        .deliver(&format!("http://hooks.example.com:{port}/in"), &secret, &ev)
        .await
        .unwrap_err();
    assert!(e.contains("not public"), "{e}");
    assert!(rx.ids().is_empty(), "the guard let a request through");

    // A redirect is not followed, even where private addresses are allowed.
    rx.mode.store(3, Ordering::SeqCst);
    *rx.redirect.lock().unwrap() = elsewhere.url.clone();
    let open = Http::new(true, Duration::from_secs(5), None).unwrap();
    let e = open.deliver(&rx.url, &secret, &ev).await.unwrap_err();
    assert!(e.contains("redirects are not followed"), "{e}");
    assert!(elsewhere.ids().is_empty(), "the redirect was followed");

    rx.mode.store(0, Ordering::SeqCst);
    open.deliver(&rx.url, &secret, &ev).await.unwrap();
    assert_eq!(rx.ids(), vec![ev.id.to_string()]);
}
