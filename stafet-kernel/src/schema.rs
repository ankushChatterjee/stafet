//! The kernel's own tables, applied before any feature's: the log, tokens,
//! grants, teams and idempotency keys. Auth reads them on every request.

use crate::{Ctx, Feature, Migration, Result, Sweep, sweep::BoxFuture};
use std::sync::Arc;

pub(crate) struct Kernel;

const V1: &str = "
create table kernel_state (
    one        boolean primary key default true check (one),
    -- Added to transaction IDs so they stay above stored ones after a restore.
    xid_offset bigint not null default 0
);
insert into kernel_state default values;

create table channel_heads (
    channel text primary key,
    seq     bigint not null,
    last_at timestamptz not null
);

create table events (
    gid     bigint generated always as identity primary key,
    xid     bigint not null,
    id      uuid not null unique,
    channel text not null,
    seq     bigint not null,
    kind    text not null,
    subject text not null,
    actor   text not null,
    via     text,
    at      timestamptz not null,
    data    jsonb not null,
    unique (channel, seq)
);
create index events_by_cursor on events (xid, gid);

create table tokens (
    id         uuid primary key,
    hash       bytea not null unique,
    kind       text not null,
    principal  text not null,
    via        text,
    task       uuid,
    epoch      bigint,
    name       text,
    created_by text,
    created_at timestamptz not null default now(),
    expires_at timestamptz not null,
    used_at    timestamptz,
    revoked_at timestamptz
);
create index tokens_by_principal on tokens (principal);

create table grants (
    principal  text not null,
    verb       text not null,
    resource   text not null,
    conditions jsonb,
    created_by text not null,
    created_at timestamptz not null default now(),
    primary key (principal, verb, resource)
);
create index grants_by_resource on grants (resource);

create table teams (
    name       text primary key,
    idp_group  text,
    updated_at timestamptz not null default now()
);

create table team_members (
    team   text not null references teams (name) on delete cascade,
    member text not null,
    primary key (team, member)
);
create index team_members_by_member on team_members (member);

create table idempotency_keys (
    principal    text not null,
    key          text not null,
    request_hash bytea not null,
    status       int,
    body         jsonb,
    created_at   timestamptz not null default now(),
    primary key (principal, key)
);
create index idempotency_keys_by_age on idempotency_keys (created_at);
";

// Who opened each channel, once: the account that wrote the first event,
// and the database's time. A channel that had events before this has a row
// with no opener (unknown), so a later write cannot claim it.
const V2: &str = "
create table channel_openers (
    channel   text primary key,
    opener    text,
    opened_at timestamptz
);
insert into channel_openers (channel, opener, opened_at)
    select channel, null, null from channel_heads;
";

// A grant on a channel used to reach all below it, which now takes one on
// `channel:web/*` as well: whoever had both keeps both.
const V3: &str = "
insert into grants (principal, verb, resource, created_by, created_at)
    select principal, verb, resource || '/*', created_by, created_at from grants
    where resource like 'channel:%' and resource not like '%*'
    on conflict do nothing;
";

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "log, tokens, grants, teams, idempotency",
        sql: V1,
    },
    Migration {
        number: 2,
        name: "who opened each channel",
        sql: V2,
    },
    Migration {
        number: 3,
        name: "grants below a channel are their own",
        sql: V3,
    },
];

impl Feature for Kernel {
    fn name(&self) -> &'static str {
        "kernel"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> axum::Router<Ctx> {
        axum::Router::new()
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![Arc::new(Forget)]
    }
}

/// Forgets idempotency keys after 7 days and tokens a day after they end.
struct Forget;

impl Sweep for Forget {
    fn name(&self) -> &'static str {
        "kernel.forget"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let keys = sqlx::query(
                "delete from idempotency_keys where ctid in (
                     select ctid from idempotency_keys
                     where created_at < now() - interval '7 days' limit 1000)",
            )
            .execute(ctx.pool())
            .await?
            .rows_affected();
            let tokens = sqlx::query(
                "delete from tokens where ctid in (
                     select ctid from tokens
                     where coalesce(revoked_at, expires_at) < now() - interval '1 day' limit 1000)",
            )
            .execute(ctx.pool())
            .await?
            .rows_affected();
            Ok(usize::try_from(keys + tokens).unwrap_or(usize::MAX))
        })
    }

    fn batch(&self) -> usize {
        2000
    }

    fn every(&self) -> Option<std::time::Duration> {
        Some(std::time::Duration::from_secs(60))
    }
}
