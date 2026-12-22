//! The audit of credential use. The board stores no credential and
//! releases none; a runner holds the values and reports each request its
//! proxy was asked to make, by name. This feature keeps those reports and
//! shows them to whoever manages the account (`docs/07_secrets.md`).

mod routes;
mod stored;

pub use stored::{release, usable, usable_by};

use axum::{
    Router,
    routing::{get, post, put},
};
use stafet_kernel::{Ctx, Feature, Migration};

pub struct Credentials;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "the audit of credential use",
        sql: "
create table credential_uses (
    id         bigserial primary key,
    -- The board's clock, when the report arrived.
    at         timestamptz not null default now(),
    credential text not null,
    agent      text not null,
    account    text not null,
    session    uuid not null,
    task       uuid not null,
    epoch      bigint not null,
    host       text not null,
    method     text not null,
    path       text not null,
    allowed    boolean not null,
    reason     text
);
create index credential_uses_by_account on credential_uses (account, id desc);
create index credential_uses_by_task on credential_uses (task, id desc);
",
    },
    Migration {
        number: 2,
        name: "credentials kept in the store",
        // What each is, never its value: that is in the store beside the board.
        sql: "
create table stored_credentials (
    -- Its place in the store, so a name made again finds nothing old there.
    id          uuid primary key,
    owner       text not null,
    name        text not null,
    shared_with text[] not null default '{}',
    limits      jsonb not null,
    expose      boolean not null default false,
    updated_at  timestamptz not null default now(),
    unique (owner, name)
);
-- Removed here; the store still has the value until a server removes it.
create table removed_credentials (
    id uuid primary key,
    at timestamptz not null default now()
);
",
    },
    Migration {
        number: 3,
        name: "when the store was first set up",
        sql: "
create table credential_store (
    one    boolean primary key default true check (one),
    set_up timestamptz not null default now()
);
",
    },
];

impl Feature for Credentials {
    fn name(&self) -> &'static str {
        "credentials"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/credentials/uses", post(routes::report).get(routes::list))
            .route("/credentials", get(stored::list))
            .route("/credentials/passes", post(stored::passes))
            .route(
                "/credentials/{name}",
                put(stored::put).delete(stored::delete),
            )
    }
}
