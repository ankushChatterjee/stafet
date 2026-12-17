//! Following the log: long-polls and the server-sent stream both resume
//! from their cursor, and lose nothing across a failure.

use std::sync::{Arc, Mutex};

use stafet_client::{
    Client, Retry,
    fake::{FakeBoard, Recorded, Reply},
    proto::{Cursor, Event, api::log::EventsQuery},
};

fn event(n: i64) -> serde_json::Value {
    let id = stafet_client::proto::Id::new(stafet_client::proto::IdKind::Event);
    serde_json::json!({
        "id": id.to_string(), "cursor": Cursor::new(1, n).to_string(), "channel": "web",
        "seq": n, "kind": "message.posted", "subject": "msg_0193b2c0f0a07000800000000000000a",
        "actor": "user:ada", "via": null, "at": "2026-12-17T08:00:00Z", "data": {}
    })
}

fn cursor_of(r: &Recorded) -> Option<Cursor> {
    let q: EventsQuery = serde_urlencoded::from_str(r.query.as_deref().unwrap_or("")).unwrap();
    q.cursor
}

fn client(b: &FakeBoard) -> Client {
    Client::builder(b.url())
        .retry(Retry::none())
        .build()
        .unwrap()
}

#[tokio::test]
async fn the_follower_resumes_from_its_cursor_after_failures() {
    let b = FakeBoard::start().await;
    let calls = Arc::new(Mutex::new(0));
    b.on("GET", "/events", move |r| {
        let mut n = calls.lock().unwrap();
        *n += 1;
        let after = cursor_of(r).map_or(0, |c| c.gid);
        match *n {
            // A failure between pages must not move the cursor.
            2 | 3 => Reply::error(stafet_client::proto::ErrorCode::Internal, "db"),
            4 => Reply::hang_up(),
            _ if after >= 5 => Reply::ok(&serde_json::json!({
                "events": [], "cursor": Cursor::new(1, after).to_string()
            })),
            _ => {
                let evs: Vec<_> = (after + 1..=(after + 2).min(5)).map(event).collect();
                let end = (after + 2).min(5);
                Reply::ok(
                    &serde_json::json!({"events": evs, "cursor": Cursor::new(1, end).to_string()}),
                )
            }
        }
    });
    let q = EventsQuery {
        cursor: Some(Cursor::START),
        wait: Some(0),
        ..Default::default()
    };
    let mut f = client(&b).events().follow(q);
    let mut seen = vec![];
    while seen.len() < 5 {
        seen.extend(f.next().await.unwrap().into_iter().map(|e: Event| e.seq));
    }
    assert_eq!(seen, [1, 2, 3, 4, 5]);
    assert_eq!(f.cursor(), Some(Cursor::new(1, 5)));
    let asked: Vec<_> = b
        .requests_to("GET", "/events")
        .iter()
        .map(cursor_of)
        .collect();
    assert_eq!(
        asked[1],
        Some(Cursor::new(1, 2)),
        "it asks from where it got to"
    );
    assert!(asked[1..4].iter().all(|c| *c == Some(Cursor::new(1, 2))));
}

#[tokio::test]
async fn the_stream_reopens_with_last_event_id() {
    let b = FakeBoard::start().await;
    b.on("GET", "/events/stream", |r| {
        let sse = |evs: &[i64]| {
            evs.iter()
                .map(|n| format!("id: {}\ndata: {}\n\n", Cursor::new(1, *n), event(*n)))
                .collect::<String>()
        };
        match r.header("last-event-id") {
            None => Reply::raw(
                200,
                "text/event-stream",
                format!(": hello\n\n{}", sse(&[1, 2])),
            ),
            Some(_) => Reply::raw(200, "text/event-stream", sse(&[3])),
        }
    });
    let mut s = client(&b)
        .events()
        .stream(&EventsQuery::default())
        .await
        .unwrap();
    let mut seen = vec![];
    for _ in 0..3 {
        seen.push(s.next().await.unwrap().seq);
    }
    assert_eq!(seen, [1, 2, 3]);
    let reqs = b.requests_to("GET", "/events/stream");
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[1].header("last-event-id"),
        Some(Cursor::new(1, 2).to_string().as_str())
    );
    assert_eq!(cursor_of(&reqs[1]), Some(Cursor::new(1, 2)));
}
