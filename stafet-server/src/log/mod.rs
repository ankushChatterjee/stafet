//! The log feature: channels, messages, threads, labels, channel settings,
//! and events by cursor, polled or streamed. See `docs/03_log.md`.

mod events;
mod routes;
pub mod store;

use axum::{
    Router,
    routing::{get, post},
};
use stafet_kernel::{Ctx, Feature, Migration};

pub use store::{
    LabelChange, NewMessage, message, post_message, present, put_settings, roots, set_labels,
    settings, thread,
};

pub struct Log;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "messages, labels, channel settings",
        sql: "
create table messages (
    id      uuid primary key,
    channel text not null,
    -- The seq of its message.posted event, so one order serves both.
    seq     bigint not null,
    thread  uuid not null,
    author  text not null,
    via     text,
    text    text not null,
    data    jsonb,
    at      timestamptz not null,
    unique (channel, seq)
);
create index messages_roots on messages (channel, seq desc) where thread = id;
create index messages_by_thread on messages (thread, seq);

create table message_labels (
    message uuid not null references messages (id),
    key     text not null,
    value   text not null,
    primary key (message, key)
);

create table channel_settings (
    channel        text primary key,
    person         text,
    start_deadline bigint,
    updated_by     text not null,
    updated_at     timestamptz not null default now()
);
",
    },
    Migration {
        number: 2,
        name: "posters, a description and joins for channels",
        sql: "
alter table channel_settings add column posters text[];
alter table channel_settings add column description text;
alter table channel_settings add column join_policy text;

create table channel_members (
    channel   text not null,
    agent     text not null,
    joined_by text not null,
    at        timestamptz not null default now(),
    primary key (channel, agent)
);
",
    },
    Migration {
        number: 3,
        name: "how a channel dispatches its open tasks",
        sql: "
alter table channel_settings add column dispatch text;
",
    },
    Migration {
        number: 4,
        name: "how many agents a channel offers a task to first",
        sql: "
alter table channel_settings add column wave1_max integer;
",
    },
    Migration {
        number: 5,
        name: "the credentials a channel's tasks need",
        // A list of {name, description}, the channel's own; null: none set.
        sql: "alter table channel_settings add column needs jsonb;",
    },
    Migration {
        number: 6,
        name: "closed channels",
        // `settled` once no task under it can still be open, so the sweep
        // looks only at the channels just closed.
        sql: "
create table channel_closed (
    channel   text primary key,
    closed_by text not null,
    closed_at timestamptz not null default now(),
    settled   boolean not null default false
);
create index channel_closed_unsettled on channel_closed (closed_at) where not settled;
",
    },
    Migration {
        number: 7,
        name: "which attempt wrote a message",
        sql: "
alter table messages add column by_task uuid;
alter table messages add column by_epoch bigint;
",
    },
];

impl Feature for Log {
    fn name(&self) -> &'static str {
        "log"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/channels", get(routes::channels))
            .route(
                "/channels/{*rest}",
                get(routes::channel_get)
                    .post(routes::channel_post)
                    .put(routes::channel_put),
            )
            .route("/messages/{id}", get(routes::get_message))
            .route("/messages/{id}/labels", post(routes::labels))
            .route("/threads/{id}", get(routes::get_thread))
            .route("/events", get(events::poll))
            .route("/events/stream", get(events::stream))
    }
}
