//! The audit of credential use. The board stores no credential and
//! releases none; a runner holds the values and reports each request its
//! proxy was asked to make, by name. This feature keeps those reports and
//! shows them to whoever manages the account (`docs/07_secrets.md`).

mod routes;

use axum::{Router, routing::post};
use stafet_kernel::{Ctx, Feature, Migration};

pub struct Credentials;

static MIGRATIONS: &[Migration] = &[Migration {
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
}];

impl Feature for Credentials {
    fn name(&self) -> &'static str {
        "credentials"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new().route("/credentials/uses", post(routes::report).get(routes::list))
    }
}
