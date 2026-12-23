//! Sessions: a runner is not a principal, it is a session of the account
//! that started it. The account opens one with the agents it runs, its
//! slots and labels; claim polls and lease renewals through it are
//! sightings, and the database's clock decides whether it is live. See
//! `docs/13_runner.md`. The rules are `stafet_core::session`.

mod routes;
mod store;

use std::{sync::Arc, time::Duration};

use axum::{Router, routing::get};
use stafet_core::SESSION_TIMEOUT_SECS;
use stafet_kernel::{BoxFuture, Ctx, Feature, Migration, Result, Sweep};

pub use store::{
    Seen, Stated, capacities, end_account, ended, fillers, get as get_session, open, see, select,
    touch,
};

pub struct Sessions;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "runner sessions",
        sql: "
create table sessions (
    id         uuid primary key,
    account    text not null,
    agents     text[] not null,
    slots      int not null,
    labels     jsonb not null default '{}',
    started_at timestamptz not null default now(),
    seen_at    timestamptz not null default now(),
    ended_at   timestamptz,
    -- Why: `stopped`, `ended by <principal>`, `not seen`, `account removed`.
    ended      text
);
create index sessions_by_account on sessions (account, started_at);
create index sessions_unseen on sessions (seen_at) where ended_at is null;
",
    },
    Migration {
        number: 2,
        name: "the credential names a session holds",
        // Per agent, names only: {"agent:web/fixer": ["GITHUB_TOKEN"]}.
        sql: "alter table sessions add column credentials jsonb not null default '{}';",
    },
    Migration {
        number: 3,
        name: "sessions that fetch from the credential store",
        sql: "alter table sessions add column fetches boolean not null default false;",
    },
    Migration {
        number: 4,
        name: "sessions for every agent of their account",
        // `agents` is empty on these: the last release sees a session that
        // runs nothing.
        sql: "alter table sessions add column all_agents boolean not null default false;",
    },
    Migration {
        number: 5,
        name: "sessions that choose agents by pattern",
        // `agents` keeps the names alone. `all_agents` is unused from here.
        sql: "alter table sessions add column patterns text[] not null default '{}';
              update sessions set patterns = '{agent:*}' where all_agents;",
    },
];

impl Feature for Sessions {
    fn name(&self) -> &'static str {
        "sessions"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/sessions", get(routes::list).post(routes::open))
            .route("/sessions/{id}", get(routes::one).delete(routes::end))
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![Arc::new(Unseen)]
    }
}

/// Ends sessions not seen for [`SESSION_TIMEOUT_SECS`], and forgets ended
/// ones a day later. An unseen session is revived by its next sighting,
/// so a runner busy with one long attempt is not lost.
struct Unseen;

impl Sweep for Unseen {
    fn name(&self) -> &'static str {
        "sessions.unseen"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let ended = sqlx::query(
                "update sessions set ended_at = now(), ended = 'not seen' where id in (
                     select id from sessions
                     where ended_at is null and seen_at < now() - make_interval(secs => $1)
                     limit 1000)",
            )
            .bind(SESSION_TIMEOUT_SECS as f64)
            .execute(ctx.pool())
            .await?
            .rows_affected();
            let gone = sqlx::query(
                "delete from sessions where id in (select id from sessions
                     where ended_at < now() - interval '1 day' limit 1000)",
            )
            .execute(ctx.pool())
            .await?
            .rows_affected();
            Ok(usize::try_from(ended + gone).unwrap_or(usize::MAX))
        })
    }

    fn batch(&self) -> usize {
        2000
    }

    fn every(&self) -> Option<Duration> {
        Some(Duration::from_secs(15))
    }
}
