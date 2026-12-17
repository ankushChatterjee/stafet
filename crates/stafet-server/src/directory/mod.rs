//! The agent directory: who each agent is, what it does, whose words steer
//! it, and how it runs. `takes_from` becomes `instruct` grants. Other
//! features read it with [`get`] and [`limits`]; see `docs/06_handoff.md`.

mod routes;
mod store;

use axum::{Router, routing};
use stafet_kernel::{Ctx, Feature, Migration};

pub use store::{get, get_version, limits, list, may_host, put, remove, touch};

/// The channel `agent.applied` and `agent.removed` are appended to. Grant
/// `read` on `channel:agents` to follow the directory.
pub const CHANNEL: &str = "agents";

pub struct Directory;

static MIGRATIONS: &[Migration] = &[Migration {
    number: 1,
    name: "agents and their declarations",
    sql: "
create table agents (
    name       text primary key,
    owner      text not null,
    -- The PutAgent body as applied.
    decl       jsonb not null,
    version    bigint not null,
    updated_by text not null,
    updated_at timestamptz not null default now(),
    -- The last claim poll for it, for `online`.
    polled_at  timestamptz
);
create index agents_by_owner on agents (owner);

-- Every declaration ever applied, so a pinned version can be read back.
create table agent_versions (
    name    text not null,
    version bigint not null,
    decl    jsonb not null,
    by      text not null,
    at      timestamptz not null default now(),
    primary key (name, version)
);
",
}];

impl Feature for Directory {
    fn name(&self) -> &'static str {
        "directory"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/agents", routing::get(routes::list))
            .route(
                "/agents/{*name}",
                routing::get(routes::get)
                    .put(routes::put)
                    .delete(routes::delete),
            )
    }
}
