//! Policies: Cedar rules that say which agents may take which tasks,
//! stored as versioned rows and found by the channel path they name. This
//! feature is the storage half: writing under the rule of who may write
//! what, and the three loads a decision needs ([`in_scope`], [`bundle`],
//! [`agents_permitted_under`]). Nothing consults a decision yet. See
//! `docs/20_policies.md`.

mod cache;
mod routes;
mod store;

use axum::{Router, routing::get};
use stafet_kernel::{Ctx, Feature, Migration};

pub use cache::{bundle, forget};
pub use store::{agents_permitted_under, in_scope};

/// The channel `policy.written` and `policy.retired` are appended to.
/// Grant `read` on `channel:policies` to follow policy changes.
pub const CHANNEL: &str = "policies";

pub struct Policies;

static MIGRATIONS: &[Migration] = &[Migration {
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
}];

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
}
