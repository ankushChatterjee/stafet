//! Routing (`docs/06_handoff.md`): the board's half. The ranker, a client,
//! reads who may take a task or read a post (`gate`), and writes advice: an
//! order of agents per task revision (`offers`) and feed items (`feed`).
//! The board turns an order into offers that become visible in waves, runs
//! the return clock (`sweep`), checks every claim against the gate, and
//! keeps the one token bucket every ranker copy spends from (`budget`).

mod budget;
mod feed;
pub mod gate;
mod offers;
mod sweep;

use std::sync::Arc;

use axum::{
    Router,
    routing::{get, post, put},
};
use stafet_core::route::Timing;
use stafet_kernel::{Caller, Ctx, Error, Feature, Migration, Result, Sweep};
use stafet_proto::{Principal, api::routes};

pub use feed::{about_task, after_task, notice};
pub use offers::claimable;

pub struct Route;

/// Who writes advice: `agent:ranker`, or an admin. Never an attempt.
fn require_ranker(caller: &Caller) -> Result<()> {
    let ranker = caller.principal == ranker() && caller.attempt.is_none();
    if ranker || caller.is_admin() {
        return Ok(());
    }
    Err(Error::forbidden("only agent:ranker and admins route")
        .with_hint("the ranker runs in `stafet helper` under agent:ranker"))
}

pub fn ranker() -> Principal {
    stafet_core::grants::ranker()
}

/// `STAFET_ROUTE_*` seconds, for tests and benchmarks that cannot wait
/// minutes; the defaults are the design's.
static SET: std::sync::RwLock<Option<Timing>> = std::sync::RwLock::new(None);

/// Sets the clocks for this process, over the environment's: for tests,
/// which cannot change the environment safely.
pub fn set_timing(t: Timing) {
    *SET.write().unwrap_or_else(|p| p.into_inner()) = Some(t);
}

/// The route's clocks: [`set_timing`]'s, else `STAFET_ROUTE_*_SECS`, else
/// the defaults.
pub fn timing() -> Timing {
    if let Some(t) = *SET.read().unwrap_or_else(|p| p.into_inner()) {
        return t;
    }
    let mut t = Timing::default();
    let get = |k: &str, d: u64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|s| (1..=86_400).contains(s))
            .unwrap_or(d)
    };
    t.wave_secs = get("STAFET_ROUTE_WAVE_SECS", t.wave_secs);
    t.return_secs = get("STAFET_ROUTE_RETURN_SECS", t.return_secs);
    t.max_wait_secs = get("STAFET_ROUTE_MAX_WAIT_SECS", t.max_wait_secs);
    t.offline_wait_secs = get("STAFET_ROUTE_OFFLINE_WAIT_SECS", t.offline_wait_secs);
    t.degraded_secs = get("STAFET_ROUTE_DEGRADED_SECS", t.degraded_secs);
    t.wave1_max = usize::try_from(get("STAFET_ROUTE_WAVE1_MAX", t.wave1_max as u64))
        .unwrap_or(t.wave1_max)
        .min(1000);
    if let Some(r) = std::env::var("STAFET_ROUTE_TIE_RATIO")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|r| (0.0..=1.0).contains(r))
    {
        t.tie_ratio = r;
    }
    if let Some(l) = std::env::var("STAFET_ROUTE_LOAD")
        .ok()
        .and_then(|v| stafet_core::route::Load::parse(&v))
    {
        t.load = l;
    }
    t
}

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "offers, feeds, the scorer's bucket",
        sql: r#"
-- One row per task revision the ranker wrote offers for. `return_at` is
-- the return clock: null once the revision is claimed, returned or over.
create table route_revisions (
    task            uuid not null references tasks (id),
    revision        bigint not null,
    by_scorer       text not null,
    written_at      timestamptz not null,
    return_at       timestamptz,
    primary key (task, revision)
);
create index route_return_due on route_revisions (return_at) where return_at is not null;

create table route_offers (
    task        uuid not null,
    revision    bigint not null,
    agent       text not null,
    score       double precision not null,
    wave        integer not null,
    visible_at  timestamptz not null,
    primary key (task, revision, agent),
    foreign key (task, revision) references route_revisions (task, revision)
);
create index route_offers_by_agent on route_offers (agent, visible_at);

-- Bookkeeping, not facts: what the log says is in the log.
create table feed_items (
    id          bigserial primary key,
    agent       text not null,
    item        uuid not null references messages (id),
    rev         bigint not null,
    kind        text not null,
    -- Tells notices about one task apart: the event that made each.
    note        text not null default '',
    urgency     text not null,
    score       double precision not null,
    why         text not null,
    by_scorer   text,
    state       text not null default 'unread',
    created_at  timestamptz not null default now(),
    read_at     timestamptz,
    unique (agent, item, rev, kind, note)
);
create index feed_unread on feed_items (agent, id) where state = 'unread';

create table route_budget (
    lane    text primary key,
    tokens  double precision not null,
    at      timestamptz not null
);
"#,
    },
    Migration {
        number: 2,
        name: "the scorer's limits as a setting, and its spend a day",
        sql: r#"
-- One row, when an admin set the limits on the board. A null limit is no
-- limit; a null tokens_per_minute means nothing is scored.
create table route_settings (
    id                  integer primary key check (id = 1),
    tokens_per_minute   bigint,
    requests_per_second bigint,
    tokens_per_day      bigint,
    by_principal        text not null,
    at                  timestamptz not null
);

alter table route_revisions add column other double precision;

create table route_spend (
    day         date primary key,
    tokens      double precision not null default 0,
    requests    bigint not null default 0
);
"#,
    },
    Migration {
        number: 3,
        name: "feed items say which task they were routed for",
        sql: r#"
-- The task the item was scored against (the one its agent was working
-- on), or the task whose thread a reply is in. Completing a task lists
-- the posts about it that came during the attempt.
alter table feed_items add column about uuid;
create index feed_items_about on feed_items (agent, about) where about is not null;
"#,
    },
];

impl Feature for Route {
    fn name(&self) -> &'static str {
        "route"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route(routes::ROUTE_TASK, get(gate::task_route))
            .route(routes::ROUTE_POST, get(gate::post_route))
            .route(
                routes::ROUTE_OFFERS,
                put(offers::put_offers).get(offers::get_offers),
            )
            .route(routes::ROUTE_ITEMS, post(feed::put_items))
            .route(
                routes::ROUTE_BUDGET,
                post(budget::take).get(budget::get_status),
            )
            .route(routes::ROUTE_BUDGET_SETTINGS, put(budget::put_settings))
            .route(routes::FEED, get(feed::get_feed))
            .route(routes::FEED_READ, post(feed::mark_read))
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![Arc::new(sweep::Returns)]
    }
}
