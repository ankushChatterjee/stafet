//! The agent directory: who each agent is, what it does, whose words steer
//! it, and how it runs. `takes_from` is shorthand for one policy of its
//! owner's (`crate::policies::kept`). Other
//! features read it with [`get`] and [`limits`]; see `docs/06_handoff.md`.

mod routes;
mod store;

use axum::{Router, routing};
use stafet_kernel::{Ctx, Feature, Migration};

pub use store::{
    agent_ctx, apply, caps, digest, get, get_version, limits, list, locks, owned_by, owners, put,
    remove, rule_ctx, some, versions,
};

/// The channel `agent.applied` and `agent.removed` are appended to. Grant
/// `read` on `channel:agents` to follow the directory.
pub const CHANNEL: &str = "agents";

pub struct Directory;

static MIGRATIONS: &[Migration] = &[
    Migration {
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
    },
    Migration {
        number: 2,
        name: "digests and rollbacks of agent versions",
        // `agents.polled_at` is no longer written: an agent is online while
        // a live session runs it or it holds a live claim.
        // `digest` is null on the rows of earlier versions; it is a function
        // of `decl`, and is worked out when read.
        sql: "
alter table agent_versions add column digest text;
alter table agent_versions add column rolled_back_to bigint;
",
    },
    Migration {
        number: 3,
        name: "an agent's read, post and label grants, copied to its owner",
        // An agent acts with its owner's rights now, so what it was granted
        // for these verbs is granted to the account that owns it, unless
        // that grant is already there. The agent's own rows stay and are
        // ignored for these verbs. `manage` is not copied: no agent manages,
        // and a person should not gain what an admin gave a machine. An
        // agent a team owns (applied before accounts) has no account to
        // copy to. Safe to run again.
        sql: "
insert into grants (principal, verb, resource, created_by)
select distinct a.owner, g.verb, g.resource, 'migration:agent-grants'
from grants g join agents a on a.name = g.principal
where g.verb in ('read', 'post', 'label')
  and g.resource not like 'secret:%'
  and (a.owner like 'user:%' or a.owner like 'svc:%')
on conflict (principal, verb, resource) do nothing;
",
    },
];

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
            .route("/agent-versions/{*name}", routing::get(routes::versions))
            .route("/agent-rollbacks/{*name}", routing::post(routes::rollback))
            .route(
                "/agents/{*name}",
                routing::get(routes::get)
                    .put(routes::put)
                    .delete(routes::delete),
            )
    }
}
