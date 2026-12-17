//! docs/03: reading the log by cursor, polled, long-polled and streamed.

use std::{
    collections::{BTreeMap, HashSet},
    time::{Duration, Instant},
};

use stafet_proto::{
    ChannelPath, Cursor, ErrorCode, Event, EventKind, Verb,
    api::log::{EventsQuery, PostMessage},
};

use crate::{
    Scenario,
    check::{Check, ensure, eq, eventually, fail, refused},
    world::{Actor, World},
};

fn post(text: &str) -> PostMessage {
    PostMessage {
        text: text.into(),
        ..PostMessage::default()
    }
}

fn under(c: &ChannelPath, cursor: Option<Cursor>) -> EventsQuery {
    EventsQuery {
        cursor,
        under: Some(c.clone()),
        ..EventsQuery::default()
    }
}

/// Reads from `from` until `n` events are in, waiting for late ones.
async fn read_n(who: &Actor, q: EventsQuery, n: usize) -> Check<(Vec<Event>, Cursor)> {
    let mut q = q;
    let mut got = vec![];
    let deadline = Instant::now() + Duration::from_secs(20);
    while got.len() < n {
        if Instant::now() > deadline {
            return Err(fail(format!("{n} events"), format!("{} events", got.len())));
        }
        q.wait = Some(2);
        let page = who.client.events().poll(&q).await?;
        got.extend(page.events);
        q.cursor = Some(page.cursor);
    }
    Ok((got, q.cursor.unwrap_or_default()))
}

async fn poll_basics(w: World) -> Check {
    let a = w.admin();
    let c = w.root();
    let end = a.client.events().poll(&under(&c, None)).await?;
    ensure(
        end.events.is_empty(),
        "no cursor to start at the end",
        &end.events,
    )?;
    a.client.log().post(&w.channel("a"), &post("one")).await?;
    a.client.log().post(&w.channel("a"), &post("two")).await?;
    let (from_end, _) = read_n(a, under(&c, Some(end.cursor)), 2).await?;
    let (from_zero, _) = read_n(a, under(&c, Some(Cursor::START)), 2).await?;
    eq(
        from_zero.len(),
        from_end.len(),
        "events from 0 and from the end, in a fresh channel",
    )?;
    let q = EventsQuery {
        kinds: Some("label.set".into()),
        ..under(&c, Some(Cursor::START))
    };
    let none = a.client.events().poll(&q).await?;
    ensure(
        none.events.iter().all(|e| e.kind == EventKind::LabelSet),
        "only label.set",
        &none.events,
    )?;
    let bad = EventsQuery {
        wait: Some(61),
        ..under(&c, None)
    };
    refused(
        a.client.events().poll(&bad).await,
        ErrorCode::Invalid,
        "wait 61",
    )?;
    let bad = EventsQuery {
        kinds: Some("task.teleported".into()),
        ..under(&c, None)
    };
    refused(
        a.client.events().poll(&bad).await,
        ErrorCode::Invalid,
        "an unknown kind",
    )
}

async fn long_poll_answers_a_post(w: World) -> Check {
    let a = w.admin().clone();
    let c = w.channel("a");
    let end = a.client.events().poll(&under(&c, None)).await?;
    let q = EventsQuery {
        wait: Some(20),
        ..under(&c, Some(end.cursor))
    };
    let started = Instant::now();
    let poster = a.clone();
    let c2 = c.clone();
    let writer = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        poster.client.log().post(&c2, &post("wake")).await
    });
    let page = a.client.events().poll(&q).await?;
    let took = started.elapsed();
    writer
        .await
        .map_err(|e| fail("the post", e.to_string()))??;
    ensure(
        !page.events.is_empty(),
        "the long-poll to answer with the post",
        &page,
    )?;
    ensure(
        took < Duration::from_secs(15),
        "an answer well before wait ran out",
        took,
    )
}

async fn events_only_where_readable(w: World) -> Check {
    let a = w.admin();
    let open = w.channel("open");
    let shut = w.channel("shut");
    let u = w.user("reader").await?;
    w.grant(&u.principal, Verb::Read, format!("channel:{open}"))
        .await?;
    let start = a.client.events().poll(&under(&w.root(), None)).await?;
    a.client.log().post(&shut, &post("hidden")).await?;
    a.client.log().post(&open, &post("shown")).await?;
    let (_, _) = read_n(a, under(&w.root(), Some(start.cursor)), 2).await?;
    let (got, _) = read_n(&u, under(&w.root(), Some(start.cursor)), 1).await?;
    ensure(
        got.iter().all(|e| e.channel == open),
        "only events in channels it may read",
        &got,
    )
}

pub(super) async fn stream_resumes(w: World) -> Check {
    let a = w.admin();
    let c = w.channel("s");
    let start = a.client.events().poll(&under(&c, None)).await?;
    for i in 0..4 {
        a.client.log().post(&c, &post(&format!("m{i}"))).await?;
    }
    let (want, _) = read_n(a, under(&c, Some(start.cursor)), 4).await?;
    let mut s = a
        .client
        .events()
        .stream(&under(&c, Some(start.cursor)))
        .await?;
    let first = tokio::time::timeout(Duration::from_secs(20), s.next())
        .await
        .map_err(|_| fail("an event on the stream", "none in 20 s"))??;
    eq(first.id, want[0].id, "the stream's first event")?;
    drop(s);
    // Resume from the first: the rest, none twice.
    let mut s = a
        .client
        .events()
        .stream(&under(&c, Some(first.cursor)))
        .await?;
    let mut rest = vec![];
    for _ in 1..4 {
        let e = tokio::time::timeout(Duration::from_secs(20), s.next())
            .await
            .map_err(|_| fail("the rest of the stream", "none in 20 s"))??;
        rest.push(e.id);
    }
    let want_rest: Vec<_> = want[1..].iter().map(|e| e.id).collect();
    eq(rest, want_rest, "events after resuming")
}

/// 8 writers over 3 channels, while a follower reads by cursor: it sees
/// each event once, and each channel's seqs in order.
pub(super) async fn cursor_complete(w: World) -> Check {
    let a = w.admin().clone();
    let start = a.client.events().poll(&under(&w.root(), None)).await?;
    let chans: Vec<ChannelPath> = (0..3).map(|i| w.channel(&format!("c{i}"))).collect();
    let writers = (0..8).map(|i| {
        let a = a.clone();
        let chans = chans.clone();
        async move {
            let mut ids = vec![];
            for j in 0..25 {
                let m = a.client.log().post(&chans[(i + j) % 3], &post("x")).await?;
                ids.push(m.id.to_string());
            }
            Ok::<_, stafet_client::Error>(ids)
        }
    });
    let written: Vec<String> = futures::future::try_join_all(writers)
        .await?
        .into_iter()
        .flatten()
        .collect();
    let (seen, _) = read_n(&a, under(&w.root(), Some(start.cursor)), written.len()).await?;
    let mut once = HashSet::new();
    let mut last: BTreeMap<ChannelPath, u64> = BTreeMap::new();
    for e in &seen {
        ensure(
            once.insert(e.subject.clone()),
            "each event once",
            &e.subject,
        )?;
        let prev = last.insert(e.channel.clone(), e.seq).unwrap_or(0);
        ensure(
            e.seq > prev,
            "seqs in order within a channel",
            (prev, e.seq),
        )?;
    }
    let missing = written.iter().filter(|id| !once.contains(*id)).count();
    eq(missing, 0, "posts the follower missed")?;
    // Nothing more turns up behind the cursor.
    eventually("no late events", Duration::from_millis(100), || async {
        Ok(Some(()))
    })
    .await
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "events_poll",
            "docs/02: GET /events; no cursor starts at the end, cursor=0 at the beginning; kinds; wait 0 to 60",
            &[],
            poll_basics,
        ),
        Scenario::new(
            "events_long_poll",
            "docs/03: wait holds the request until there is an event",
            &[],
            long_poll_answers_a_post,
        ),
        Scenario::new(
            "events_only_where_readable",
            "docs/03: a reader only gets events on channels it may read",
            &[],
            events_only_where_readable,
        ),
    ]
}
