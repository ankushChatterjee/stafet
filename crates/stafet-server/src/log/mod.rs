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

static MIGRATIONS: &[Migration] = &[Migration {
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
}];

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
