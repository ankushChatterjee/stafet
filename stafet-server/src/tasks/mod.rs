//! Tasks: a thread whose root is a piece of work, claimed on a lease by
//! the agent it is for, or, when it is open (`agent:open`), by the first
//! agent the route feature lets take it. The rules are `stafet_core::task`; this feature
//! loads what a rule needs, calls it and stores the answer. See
//! `docs/04_tasks.md` and `docs/05_clocks.md`.

mod actions;
mod claim;
mod routes;
mod store;
mod sweep;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Extension, Router,
    routing::{get, post},
};
use sqlx::PgConnection;
use stafet_kernel::{Attempt, AttemptCheck, BoxFuture, Ctx, Feature, Migration, Result, Sweep};
use stafet_proto::Principal;

pub use actions::visible;
pub use store::{LiveClaim, attach, create, live_claim, live_claims, load, load_all};

/// What an install may tune. Every copy of one install gets the same.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Seconds a claim lasts between renewals.
    pub lease_secs: u64,
}

impl Default for Settings {
    /// The lease is `STAFET_LEASE_SECS` when set to 2 to 3600, else 300 s.
    fn default() -> Self {
        let lease = std::env::var("STAFET_LEASE_SECS").ok().map(|v| {
            v.parse::<u64>()
                .ok()
                .filter(|s| (2..=3600).contains(s))
                .ok_or(v)
        });
        let lease_secs = match lease {
            Some(Ok(s)) => s,
            Some(Err(v)) => {
                tracing::warn!(value = %v, "STAFET_LEASE_SECS is not 2 to 3600; using the default");
                stafet_core::task::DEFAULT_LEASE_SECS
            }
            None => stafet_core::task::DEFAULT_LEASE_SECS,
        };
        Self { lease_secs }
    }
}

pub struct Tasks {
    shared: Arc<Shared>,
}

/// What handlers and sweeps of one copy share.
struct Shared {
    settings: Settings,
    /// One claim at a time per agent in this copy. Many waiters for one
    /// agent then make one locking transaction per copy, not one each.
    gates: Mutex<HashMap<Principal, Arc<tokio::sync::Mutex<()>>>>,
}

impl Shared {
    fn gate(&self, agent: &Principal) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.gates.lock().unwrap_or_else(|p| p.into_inner());
        gates.entry(agent.clone()).or_default().clone()
    }
}

impl Tasks {
    pub fn new(settings: Settings) -> Self {
        Self {
            shared: Arc::new(Shared {
                settings,
                gates: Mutex::default(),
            }),
        }
    }
}

impl Default for Tasks {
    fn default() -> Self {
        Self::new(Settings::default())
    }
}

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "tasks, needs",
        sql: r#"
create table tasks (
    id          uuid primary key references messages (id),
    channel     text collate "C" not null,
    state       text not null,
    owner       text not null,
    assignee    text not null,
    -- The claim's agent while claimed.
    holder      text,
    epoch       bigint not null,
    lease_until timestamptz,
    due_at      timestamptz,
    created_at  timestamptz not null,
    updated_at  timestamptz not null,
    -- Words of the title and the root's text, for `GET /tasks?text=`.
    search      tsvector not null,
    -- The whole task as stafet-core answered it; the columns above are
    -- copies of its fields, for the indexes.
    body        jsonb not null
);
create index tasks_ready on tasks (assignee, created_at, id) where state = 'ready';
create index tasks_due on tasks (due_at) where due_at is not null;
create index tasks_held on tasks (holder) where state = 'claimed';
create index tasks_open on tasks (id) where state in ('waiting', 'ready', 'claimed', 'blocked');
create index tasks_by_channel on tasks (channel, id);
create index tasks_by_assignee on tasks (assignee, id);
create index tasks_by_owner on tasks (owner, id);
create index tasks_search on tasks using gin (search);

create table task_needs (
    task uuid not null references tasks (id),
    need uuid not null references tasks (id),
    primary key (task, need)
);
create index task_needs_by_need on task_needs (need);

-- Dependents of a task that just completed, for the needs sweep to
-- ready, each in its own channel's transaction.
create table task_needs_done (
    task uuid primary key references tasks (id)
);
"#,
    },
    Migration {
        number: 2,
        name: "revisions",
        sql: r#"
-- A copy of the body's revision: offers belong to one.
alter table tasks add column revision bigint not null default 1;
"#,
    },
    Migration {
        number: 3,
        name: "the origin of a task",
        // The account at the start of the chain; null on a task made before
        // it, which matches nobody. A copy of the body's field, written once.
        sql: "alter table tasks add column origin text;",
    },
];

/// Returns a ready task to its author, as the board, in `tx`, which holds
/// its channel. Says why in its thread, since the thread is what its
/// author reads next.
pub async fn return_ready(
    tx: &mut stafet_kernel::Tx,
    t: &stafet_proto::Task,
    reason: String,
) -> Result<stafet_proto::Task> {
    let c = store::rule_ctx(tx, t, None, Settings::default().lease_secs, None, None).await?;
    let tr = stafet_core::apply(
        t,
        stafet_core::Command::Return {
            reason: reason.clone(),
        },
        &c,
    )
    .map_err(store::refused)?;
    store::save(tx, &tr.task).await?;
    let system = stafet_kernel::Actor::system();
    store::append(tx, &system, &tr.task, &tr.events).await?;
    let m = crate::log::NewMessage {
        text: format!("returned: {reason}"),
        data: Some(serde_json::json!({ "action": "returned" })),
        thread: Some(t.id),
        ..Default::default()
    };
    crate::log::post_message(tx, &system, &t.channel, m).await?;
    store::after(tx, t, &tr.task, c.now).await?;
    Ok(tr.task)
}

impl Feature for Tasks {
    fn name(&self) -> &'static str {
        "tasks"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/tasks", post(routes::create).get(routes::list))
            .route("/tasks/batch", post(routes::batch))
            .route("/tasks/claim", post(claim::claim))
            .route("/tasks/{id}", get(routes::get))
            .route("/tasks/{id}/{action}", post(actions::act))
            .layer(Extension(self.shared.clone()))
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![
            Arc::new(sweep::Due(self.shared.clone())),
            Arc::new(sweep::NeedsDone(self.shared.clone())),
            Arc::new(sweep::Closed(self.shared.clone())),
        ]
    }

    fn attempt_check(&self) -> Option<Arc<dyn AttemptCheck>> {
        Some(Arc::new(Live))
    }
}

/// The fence: an attempt token works while its task is claimed at its
/// epoch and the lease has not run out, by the database's clock.
struct Live;

impl AttemptCheck for Live {
    fn live<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        attempt: &'a Attempt,
    ) -> BoxFuture<'a, Result<bool>> {
        Box::pin(async move {
            Ok(sqlx::query_scalar(
                "select exists (select from tasks where id = $1 and state = 'claimed'
                     and epoch = $2 and (lease_until is null or lease_until > now()))",
            )
            .bind(attempt.task.uuid())
            .bind(i64::try_from(attempt.epoch).unwrap_or(-1))
            .fetch_one(conn)
            .await?)
        })
    }
}
