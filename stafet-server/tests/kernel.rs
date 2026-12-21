//! The kernel's promises that need no particular feature: migrations,
//! lock order, sweeps, attempt tokens and shutdown.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::json;
use sqlx::{Connection, PgConnection};
use stafet_kernel::{
    Actor, Attempt, AttemptCheck, BoxFuture, Ctx, Feature, Migration, NewEvent, Result, Sweep,
};
use stafet_proto::{ChannelPath, EventKind, Id, IdKind, Principal};
use stafet_server::access::tokens::{self, Mint, TokenKind};
use stafet_testkit::{TestDb, TestServer};

struct Fake {
    name: &'static str,
    migrations: &'static [Migration],
    sweeps: Vec<Arc<dyn Sweep>>,
    check: Option<Arc<dyn AttemptCheck>>,
}

impl Fake {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            migrations: &[],
            sweeps: vec![],
            check: None,
        }
    }
}

impl Feature for Fake {
    fn name(&self) -> &'static str {
        self.name
    }
    fn migrations(&self) -> &'static [Migration] {
        self.migrations
    }
    fn routes(&self) -> axum::Router<Ctx> {
        axum::Router::new()
    }
    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        self.sweeps.clone()
    }
    fn attempt_check(&self) -> Option<Arc<dyn AttemptCheck>> {
        self.check.clone()
    }
}

static ONE: &[Migration] = &[
    Migration {
        number: 1,
        name: "a",
        sql: "create table fake_a (x int)",
    },
    Migration {
        number: 2,
        name: "b",
        sql: "insert into fake_a values (1)",
    },
];
static EDITED: &[Migration] = &[
    Migration {
        number: 1,
        name: "a",
        sql: "create table fake_a (x int, y int)",
    },
    Migration {
        number: 2,
        name: "b",
        sql: "insert into fake_a values (1)",
    },
];
static GAP: &[Migration] = &[Migration {
    number: 2,
    name: "b",
    sql: "select 1",
}];

#[tokio::test]
async fn migrations_apply_once_under_a_lock_and_refuse_edits() {
    let db = TestDb::new().await;
    let runs: Vec<_> = (0..4)
        .map(|_| {
            let url = db.url().to_owned();
            tokio::spawn(async move {
                let mut c = PgConnection::connect(&url).await.unwrap();
                stafet_kernel::migrate(
                    &mut c,
                    &[&Fake {
                        migrations: ONE,
                        ..Fake::new("fake")
                    }],
                )
                .await
                .unwrap()
            })
        })
        .collect();
    let mut applied = 0;
    for r in runs {
        applied += r.await.unwrap();
    }
    assert_eq!(applied, 2, "each migration runs once across copies");
    let mut c = PgConnection::connect(db.url()).await.unwrap();
    let rows: i64 = sqlx::query_scalar("select count(*) from fake_a")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(rows, 1);

    let e = stafet_kernel::migrate(
        &mut c,
        &[&Fake {
            migrations: EDITED,
            ..Fake::new("fake")
        }],
    )
    .await
    .unwrap_err();
    assert!(
        e.to_string().contains("was changed after it was applied"),
        "{e}"
    );
    let e = stafet_kernel::migrate(
        &mut c,
        &[&Fake {
            migrations: GAP,
            ..Fake::new("gap")
        }],
    )
    .await
    .unwrap_err();
    assert!(e.to_string().contains("out of order"), "{e}");
}

/// Random agent and channel sets, given in random order: the kernel sorts
/// them, so none of these transactions can deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transactions_over_random_lock_sets_never_deadlock() {
    let s = TestServer::start_with(|c| c.pool_size = 40).await;
    let chans: Vec<ChannelPath> = (0..5).map(|i| format!("d{i}").parse().unwrap()).collect();
    let agents: Vec<Principal> = (0..4)
        .map(|i| Principal::agent(&format!("a{i}")).unwrap())
        .collect();
    let started = Instant::now();
    let tasks: Vec<_> = (0..32u64)
        .map(|seed| {
            let (ctx, chans, agents) = (s.ctx().clone(), chans.clone(), agents.clone());
            tokio::spawn(async move {
                let mut x = seed * 2_654_435_761 + 1;
                let mut next = |n: usize| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x % n as u64) as usize
                };
                for _ in 0..25 {
                    let cs: Vec<_> = (0..1 + next(3)).map(|_| chans[next(5)].clone()).collect();
                    let ags: Vec<_> = (0..next(3)).map(|_| agents[next(4)].clone()).collect();
                    let mut tx = ctx.begin_for(&ags, &cs).await?;
                    for c in &cs {
                        let actor = Actor::system();
                        tx.append(NewEvent {
                            channel: c,
                            kind: EventKind::MessagePosted,
                            subject: "x".into(),
                            actor: &actor,
                            data: json!({}),
                        })
                        .await?;
                    }
                    tokio::time::sleep(Duration::from_millis(next(3) as u64)).await;
                    tx.commit().await?;
                }
                Ok::<_, stafet_kernel::Error>(())
            })
        })
        .collect();
    for t in tasks {
        tokio::time::timeout(Duration::from_secs(60), t)
            .await
            .expect("a transaction hung")
            .unwrap()
            .unwrap();
    }
    eprintln!(
        "800 transactions over random lock sets in {:?}",
        started.elapsed()
    );
}

/// The same two locks taken in opposite orders do deadlock, which is why
/// the kernel sorts them: a check that the test above could fail.
#[tokio::test]
async fn unsorted_locks_do_deadlock() {
    let db = TestDb::new().await;
    let mut a = PgConnection::connect(db.url()).await.unwrap();
    let mut b = PgConnection::connect(db.url()).await.unwrap();
    let mut ta = a.begin().await.unwrap();
    let mut tb = b.begin().await.unwrap();
    let lock = "select pg_advisory_xact_lock(3, $1)";
    sqlx::query(lock).bind(1).execute(&mut *ta).await.unwrap();
    sqlx::query(lock).bind(2).execute(&mut *tb).await.unwrap();
    let (ra, rb) = tokio::join!(
        sqlx::query(lock).bind(2).execute(&mut *ta),
        sqlx::query(lock).bind(1).execute(&mut *tb)
    );
    let deadlocked = [ra.err(), rb.err()]
        .into_iter()
        .flatten()
        .any(|e| e.to_string().contains("deadlock"));
    assert!(deadlocked);
}

struct Flaky(AtomicUsize);

impl Sweep for Flaky {
    fn name(&self) -> &'static str {
        "test.flaky"
    }
    fn run<'a>(&'a self, _: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => panic!("first run panics"),
                1 => Err(stafet_kernel::Error::internal("second run fails")),
                _ => Ok(0),
            }
        })
    }
}

struct Slow(AtomicUsize);

impl Sweep for Slow {
    fn name(&self) -> &'static str {
        "test.slow"
    }
    fn run<'a>(&'a self, _: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(0)
        })
    }
    fn every(&self) -> Option<Duration> {
        Some(Duration::from_secs(3600))
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn sweeps_survive_panics_and_errors_and_can_be_kicked() {
    let flaky = Arc::new(Flaky(AtomicUsize::new(0)));
    let slow = Arc::new(Slow(AtomicUsize::new(0)));
    let mut f = Fake::new("sweeps");
    f.sweeps = vec![flaky.clone(), slow.clone()];
    let s = TestServer::start_custom(vec![Box::new(f)], |c| {
        c.sweep_every = Duration::from_millis(20)
    })
    .await;
    until("the sweep to recover", || {
        flaky.0.load(Ordering::SeqCst) >= 4
    })
    .await;

    // Its own interval is an hour; only a kick runs it.
    assert_eq!(slow.0.load(Ordering::SeqCst), 0);
    s.ctx().kick_sweeps();
    until("the kicked run", || slow.0.load(Ordering::SeqCst) == 1).await;
}

struct EpochOne;

impl AttemptCheck for EpochOne {
    fn live<'a>(&'a self, _: &'a mut PgConnection, a: &'a Attempt) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move { Ok(a.epoch == 1) })
    }
}

const SESSION: &str = "ses_0193b2c0f0a07000800000000000000a";

async fn attempt_token(s: &TestServer, epoch: u64) -> String {
    let agent = Principal::agent("web/fixer").unwrap();
    let session: Id = SESSION.parse().unwrap();
    let attempt = Attempt {
        task: Id::new(IdKind::Message),
        epoch,
    };
    let mut m = Mint::new(TokenKind::Attempt, &agent, 300);
    m.via = Some(session);
    m.attempt = Some(&attempt);
    let mut tx = s.ctx().begin_unlocked().await.unwrap();
    let t = tokens::mint(&mut tx, m).await.unwrap();
    tx.commit().await.unwrap();
    t.token.into_inner()
}

#[tokio::test]
async fn attempt_tokens_are_refused_once_their_claim_moves_on() {
    let mut f = Fake::new("tasks-stand-in");
    f.check = Some(Arc::new(EpochOne));
    let mut features = without_tasks();
    features.push(Box::new(f));
    let s = TestServer::start_custom(features, |_| {}).await;
    let agent = Principal::agent("web/fixer").unwrap();

    let live = s.caller_with_token(agent.clone(), attempt_token(&s, 1).await);
    let r = live.get("/auth/whoami").await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["via"], SESSION);
    assert_eq!(r.body["attempt"]["epoch"], 1);

    let stale = s.caller_with_token(agent, attempt_token(&s, 2).await);
    let r = stale.get("/auth/whoami").await;
    assert_eq!((r.status, r.code()), (409, "stale_claim"));
}

/// The server's features but tasks, which would supply its own check.
fn without_tasks() -> Vec<Box<dyn Feature>> {
    let mut f = stafet_server::features();
    f.retain(|f| f.name() != "tasks");
    f
}

#[tokio::test]
async fn without_a_tasks_feature_every_attempt_token_is_stale() {
    let s = TestServer::start_custom(without_tasks(), |_| {}).await;
    let agent = Principal::agent("web/fixer").unwrap();
    let r = s
        .caller_with_token(agent, attempt_token(&s, 1).await)
        .get("/auth/whoami")
        .await;
    assert_eq!((r.status, r.code()), (409, "stale_claim"));
}

#[tokio::test]
async fn shutdown_ends_long_polls_at_once() {
    let s = TestServer::start().await;
    s.grant("user:ada", stafet_proto::Verb::Read, "channel:*")
        .await;
    let ada = s.caller("user:ada").await;
    let stream = ada
        .request(reqwest::Method::GET, "/events/stream")
        .send()
        .await
        .unwrap();
    let poll = tokio::spawn(async move { ada.get("/events?wait=60").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let t = Instant::now();
    s.stop().await;
    let r = poll.await.unwrap();
    assert_eq!(r.status, 200);
    // The stream ends rather than holding the shutdown open.
    stream.bytes().await.unwrap();
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "took {:?}",
        t.elapsed()
    );
}

/// After a `pg_dump` restore the database's transaction IDs restart below
/// the stored ones. At start the kernel shifts new IDs past them, so a
/// reader holding an old cursor still sees what is written next.
#[tokio::test]
async fn a_restore_does_not_hide_new_events_behind_old_cursors() {
    let db = TestDb::new().await;
    let mut c = PgConnection::connect(db.url()).await.unwrap();
    let far = 1_000_000_000_000i64;
    sqlx::query(
        "insert into events (xid, id, channel, seq, kind, subject, actor, at, data)
         values ($1, gen_random_uuid(), 'r0', 1, 'message.posted', 'x', 'agent:stafet', now(), '{}')",
    )
    .bind(far)
    .execute(&mut c)
    .await
    .unwrap();
    let old = stafet_proto::Cursor::new(far as u64, i64::MAX - 1);
    c.close().await.unwrap();

    let s = TestServer::start_custom(vec![], |cfg| {
        *cfg = stafet_kernel::Config {
            database_url: db.url().into(),
            ..cfg.clone()
        }
    })
    .await;
    let ch: ChannelPath = "r".parse().unwrap();
    let mut tx = s.ctx().begin([&ch]).await.unwrap();
    let actor = Actor::system();
    let e = tx
        .append(NewEvent {
            channel: &ch,
            kind: EventKind::MessagePosted,
            subject: "y".into(),
            actor: &actor,
            data: json!({}),
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(e.cursor > old);
    // The server shifted transaction IDs at start, under its migration lock.
    // Any open transaction on the server, in any database, holds readers
    // back until it ends; so wait for it rather than read once.
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let mut conn = s.ctx().conn().await.unwrap();
        let page = stafet_kernel::log::read(&mut conn, old, &Default::default(), 10)
            .await
            .unwrap();
        if !page.events.is_empty() {
            assert_eq!(page.events[0].id, e.id);
            break;
        }
        assert!(
            Instant::now() < end,
            "the new event stayed hidden behind the old cursor"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut conn = s.ctx().conn().await.unwrap();
    assert!(
        stafet_kernel::log::fix_xid_offset(&mut conn)
            .await
            .unwrap()
            .is_none(),
        "only once"
    );
}

#[tokio::test]
async fn a_test_database_is_quick_to_make() {
    let _warm = TestDb::new().await;
    let t = Instant::now();
    for _ in 0..5 {
        drop(TestDb::new().await);
    }
    eprintln!("make and drop a test database: {:?} each", t.elapsed() / 5);
}
