//! What is left of the board's secrets: nothing is stored, released or
//! served any more. A credential's value lives only in a runner's config
//! (`docs/07_secrets.md`). The tables below stay, unused, because a
//! migration only adds; this feature exists for them, and for the master
//! key's two chores that still reach them: `rewrap`, so a key change leaves
//! old rows openable, and `unopenable`, which says whether any are not.

use serde::Serialize;
use sqlx::PgConnection;
use stafet_kernel::{Ctx, Error, Feature, Keyring, Migration, Result};

pub struct Secrets;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "secrets, their versions, and the audit",
        sql: "
create table secrets (
    name       text primary key,
    owner      text not null,
    version    int not null,
    created_by text not null,
    updated_at timestamptz not null default now()
);

create table secret_versions (
    name       text not null references secrets (name) on delete cascade,
    version    int not null,
    value      text not null,
    created_by text not null,
    created_at timestamptz not null default now(),
    primary key (name, version)
);

create table secret_audit (
    id        bigserial primary key,
    at        timestamptz not null default now(),
    secret    text not null,
    version   int,
    agent     text,
    runner    text,
    task      uuid,
    epoch     bigint,
    mode      text,
    isolation text,
    allowed   boolean not null,
    reason    text,
    uses      jsonb not null default '[]'
);
create index secret_audit_by_secret on secret_audit (secret, at);
create index secret_audit_by_task on secret_audit (task, runner) where allowed;
",
    },
    Migration {
        number: 2,
        name: "uses counted but not listed",
        sql: "alter table secret_audit add column uses_skipped bigint not null default 0;",
    },
    Migration {
        number: 3,
        name: "releases name the account and the session",
        // `runner` is unused from here: a release is made by an account
        // through a session of it.
        sql: "
alter table secret_audit add column account text, add column session text;
create index secret_audit_by_task_account on secret_audit (task, account) where allowed;
",
    },
];

impl Feature for Secrets {
    fn name(&self) -> &'static str {
        "secrets"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> axum::Router<Ctx> {
        axum::Router::new()
    }
}

/// The context a version was sealed under: its name and version.
fn context(name: &str, version: i32) -> Vec<u8> {
    format!("secret\n{name}\n{version}").into_bytes()
}

/// How many values moved to the current master key.
#[derive(Debug, Default, Serialize)]
pub struct Rewrapped {
    pub secrets: u64,
    pub hooks: u64,
    pub subscriptions: u64,
}

/// Seals every stored value under the master key file's first key, in one
/// transaction. The old keys stay in the file until this has run.
pub async fn rewrap(ctx: &Ctx) -> Result<Rewrapped> {
    let keyring = ctx.keyring()?;
    let mut tx = ctx.pool().begin().await?;
    let out = Rewrapped {
        secrets: rewrap_versions(&mut tx, keyring).await?,
        hooks: crate::hooks::rewrap(&mut tx, keyring).await?,
        subscriptions: crate::subscriptions::rewrap(&mut tx, keyring).await?,
    };
    tx.commit().await?;
    tracing::info!(
        secrets = out.secrets,
        hooks = out.hooks,
        subscriptions = out.subscriptions,
        "rewrapped under the current master key"
    );
    Ok(out)
}

/// How many stored secret values no key in `keyring` opens: the file is the
/// wrong one, or an old key was dropped before `rewrap`. None before the
/// first start, when there is no table yet.
pub async fn unopenable(conn: &mut PgConnection, keyring: &Keyring) -> Result<usize> {
    let mut sealed: Vec<String> = vec![];
    // The old secret versions are unused but still sealed; hook and
    // subscription signing secrets are what the key is for now.
    for q in [
        "select value from secret_versions",
        "select secret from hooks",
        "select key from subscriptions",
    ] {
        let table = q.rsplit(' ').next().unwrap_or_default();
        let made: bool = sqlx::query_scalar("select to_regclass($1) is not null")
            .bind(table)
            .fetch_one(&mut *conn)
            .await?;
        if made {
            sealed.extend(
                sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(q.to_owned()))
                    .fetch_all(&mut *conn)
                    .await?,
            );
        }
    }
    Ok(sealed.iter().filter(|s| !keyring.holds(s)).count())
}

async fn rewrap_versions(conn: &mut PgConnection, keyring: &Keyring) -> Result<u64> {
    let rows: Vec<(String, i32, String)> =
        sqlx::query_as("select name, version, value from secret_versions for update")
            .fetch_all(&mut *conn)
            .await?;
    let mut n = 0;
    for (name, version, sealed) in rows {
        let moved = keyring
            .rewrap(&context(&name, version), &sealed)
            .map_err(|e| Error::internal(format!("rewrap secret {name} version {version}: {e}")))?;
        if let Some(new) = moved {
            sqlx::query("update secret_versions set value = $3 where name = $1 and version = $2")
                .bind(&name)
                .bind(version)
                .bind(new)
                .execute(&mut *conn)
                .await?;
            n += 1;
        }
    }
    Ok(n)
}
