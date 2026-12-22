//! Policies: Cedar rules that say which agents may take which tasks,
//! stored as versioned rows and found by the channel path they name. This
//! feature stores them under the rule of who may write what, makes every
//! decision ([`gate`]), and writes the ones that `takes_from`, a join and a
//! webhook are shorthand for ([`kept`]). See `docs/20_policies.md`.

mod cache;
pub mod gate;
pub mod kept;
mod routes;
mod store;

use axum::{Router, routing::get};
use stafet_kernel::{BoxFuture, Ctx, Feature, Migration, Result};

pub use cache::{bundle, forget};
pub use routes::{check_may_write, readable, require_writer};
pub use store::{agents_permitted_under, channel, in_scope, is_mentioned};

/// The channel `policy.written` and `policy.retired` are appended to.
/// Grant `read` on `channel:policies` to follow policy changes.
pub const CHANNEL: &str = "policies";

pub struct Policies;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "policies and their versions",
        sql: "
-- One row per policy, pointing at its latest version. The scope columns
-- are what the latest version's source says, read out when it was stored,
-- so a decision finds policies without parsing any.
create table policies (
    id          uuid primary key,
    version     bigint not null,
    -- The channel path the resource scope names; '' is everywhere.
    index_key   text not null,
    effect      text not null,
    action      text not null,
    -- `agent:x`, `user:x`, `svc:x` or `team:x`; null when unscoped.
    principal   text,
    created_by  text not null,
    created_at  timestamptz not null default now(),
    retired_at  timestamptz,
    retired_by  text
);
create index policies_live_by_key on policies (index_key) where retired_at is null;
create index policies_live_by_principal on policies (principal) where retired_at is null;

-- Every version ever written. A row is never changed: a (policy, version)
-- names one source for good, which is what lets parsed policies be cached.
create table policy_versions (
    id      uuid not null references policies (id),
    version bigint not null,
    source  text not null,
    by      text not null,
    at      timestamptz not null default now(),
    primary key (id, version)
);
create index policy_versions_by_writer on policy_versions (by);
",
    },
    Migration {
        number: 2,
        name: "policies kept by a shorthand, and the names policies mention",
        sql: "
-- The shorthand that writes this policy (`takes_from:agent:x`,
-- `join:PATH:agent:x`, `hook:NAME:take`); null for one written as Cedar.
alter table policies add column kept_by text;
create unique index policies_kept_live on policies (kept_by) where retired_at is null;
-- Every principal the latest version names, so a name a policy mentions
-- counts as in use. Null on a row from before the column until the server
-- fills it at its next start.
alter table policies add column mentions text[];
create index policies_live_by_mention on policies using gin (mentions) where retired_at is null;

-- What a server start did once to an older board's rows.
create table policy_backfills (
    what text primary key,
    at   timestamptz not null default now()
);
",
    },
];

impl Feature for Policies {
    fn name(&self) -> &'static str {
        "policies"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/policies", get(routes::list).post(routes::create))
            .route(
                "/policies/{id}",
                get(routes::one).put(routes::replace).delete(routes::retire),
            )
    }

    fn on_start<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<()>> {
        Box::pin(kept::backfill(ctx))
    }
}
