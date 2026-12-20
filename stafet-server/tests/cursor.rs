//! The log cursor loses nothing. Many writers across and within channels,
//! some holding their transaction open and some rolling back, while
//! readers follow from a cursor. Every reader must see every committed
//! event exactly once, in each channel's order. A reader with a plain
//! `max(gid)` cursor runs beside them, to show the test can fail.

use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::json;
use sqlx::Row;
use stafet_kernel::{Actor, Ctx, NewEvent, log};
use stafet_proto::{ChannelPath, Cursor, EventKind, Id};
use stafet_testkit::TestServer;
use tokio::sync::Mutex;

struct Rng(u64);
impl Rng {
    fn new() -> Self {
        Self(RandomState::new().hash_one(0u8) | 1)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

const CHANNELS: usize = 6;
const WRITERS: usize = 16;
const TXS_PER_WRITER: usize = 40;

fn channels() -> Vec<ChannelPath> {
    (0..CHANNELS)
        .map(|i| format!("c{i}").parse().unwrap())
        .collect()
}

/// Writes until done; returns the IDs of the events that committed.
async fn writer(ctx: Ctx, stats: Arc<Mutex<(usize, usize)>>) -> Vec<Id> {
    let mut rng = Rng::new();
    let all = channels();
    let actor = Actor::system();
    let mut committed = vec![];
    for _ in 0..TXS_PER_WRITER {
        let n = 1 + rng.below(3) as usize;
        let picked: Vec<ChannelPath> = (0..n)
            .map(|_| all[rng.below(CHANNELS as u64) as usize].clone())
            .collect();
        let mut tx = ctx.begin(&picked).await.unwrap();
        let mut ids = vec![];
        for c in &picked {
            for _ in 0..=rng.below(2) {
                let e = tx
                    .append(NewEvent {
                        channel: c,
                        kind: EventKind::MessagePosted,
                        subject: "x".into(),
                        actor: &actor,
                        data: json!({}),
                    })
                    .await
                    .unwrap();
                ids.push(e.id);
            }
        }
        match rng.below(10) {
            // Held open after its writes: a later transaction commits first.
            0 | 1 => tokio::time::sleep(Duration::from_millis(20 + rng.below(150))).await,
            2 => {
                tx.rollback().await.unwrap();
                stats.lock().await.1 += ids.len();
                continue;
            }
            _ => {}
        }
        tx.commit().await.unwrap();
        stats.lock().await.0 += ids.len();
        committed.extend(ids);
    }
    committed
}

/// Follows the log by cursor until `done` and then one more full read.
async fn reader(ctx: Ctx, done: Arc<AtomicBool>) -> Vec<(Id, ChannelPath, i64)> {
    let mut seen = vec![];
    let mut cursor = Cursor::START;
    loop {
        let finished = done.load(Ordering::SeqCst);
        let page = log::read(
            &mut ctx.conn().await.unwrap(),
            cursor,
            &log::Filter::default(),
            50,
        )
        .await
        .unwrap();
        let empty = page.events.is_empty();
        assert!(page.next >= cursor, "the cursor went back");
        cursor = page.next;
        seen.extend(page.events.into_iter().map(|e| (e.id, e.channel, e.seq)));
        if finished && empty {
            return seen;
        }
        if empty {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

/// The cursor people write first: the largest global ID seen so far.
async fn naive_reader(ctx: Ctx, done: Arc<AtomicBool>) -> Vec<Id> {
    let mut seen = vec![];
    let mut last = 0i64;
    loop {
        let finished = done.load(Ordering::SeqCst);
        let rows = sqlx::query("select gid, id from events where gid > $1 order by gid limit 50")
            .bind(last)
            .fetch_all(ctx.pool())
            .await
            .unwrap();
        for r in &rows {
            last = r.get("gid");
            seen.push(Id::from_uuid(stafet_proto::IdKind::Event, r.get("id")).unwrap());
        }
        if finished && rows.is_empty() {
            return seen;
        }
        if rows.is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cursor_sees_every_committed_event_once_in_order() {
    let rounds: usize = std::env::var("CURSOR_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let mut naive_missed_total = 0;
    for round in 0..rounds {
        let s = TestServer::start_with(|c| c.pool_size = 40).await;
        let ctx = s.ctx().clone();
        let stats = Arc::new(Mutex::new((0usize, 0usize)));
        let done = Arc::new(AtomicBool::new(false));
        let readers: Vec<_> = (0..3)
            .map(|_| tokio::spawn(reader(ctx.clone(), done.clone())))
            .collect();
        let naive = tokio::spawn(naive_reader(ctx.clone(), done.clone()));
        let writers: Vec<_> = (0..WRITERS)
            .map(|_| tokio::spawn(writer(ctx.clone(), stats.clone())))
            .collect();
        let mut committed = HashSet::new();
        for w in writers {
            committed.extend(w.await.unwrap());
        }
        stafet_testkit::settled(ctx.pool()).await;
        done.store(true, Ordering::SeqCst);

        for r in readers {
            let seen = r.await.unwrap();
            let ids: HashSet<Id> = seen.iter().map(|s| s.0).collect();
            assert_eq!(
                ids.len(),
                seen.len(),
                "round {round}: an event was seen twice"
            );
            assert_eq!(ids, committed, "round {round}: seen differs from committed");
            let mut last: HashMap<&ChannelPath, i64> = HashMap::new();
            for (_, c, seq) in &seen {
                let prev = last.insert(c, *seq).unwrap_or(0);
                assert!(
                    *seq > prev,
                    "round {round}: {c} went from seq {prev} to {seq}"
                );
            }
        }
        let naive: HashSet<Id> = naive.await.unwrap().into_iter().collect();
        let missed = committed.difference(&naive).count();
        naive_missed_total += missed;
        let (ok, rolled_back) = *stats.lock().await;
        eprintln!(
            "round {round}: committed {ok}, rolled back {rolled_back}, cursor readers saw {ok} each, max(gid) reader missed {missed}"
        );
    }
    eprintln!("max(gid) reader missed {naive_missed_total} events over {rounds} rounds");
    assert!(
        naive_missed_total > 0,
        "the workload never committed out of order; the test is too weak"
    );
}
