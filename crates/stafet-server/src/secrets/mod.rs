//! Secrets: values sealed at rest, given only to the runner of a live
//! claim after six checks, and audited each time, allowed or refused.
//! See `docs/07_secrets.md`.
//!
//! A value goes in through `PUT` and out only through `release`. It is
//! never logged, put in an error, an event or an idempotency record:
//! `release` answers outside the idempotency store, and its refusals say
//! which check failed, never what was stored.

mod release;
mod routes;

use axum::{
    Router,
    routing::{get, post},
};
use serde::Serialize;
use sqlx::PgConnection;
use stafet_kernel::{Ctx, Error, Feature, Keyring, Migration, Result};
use stafet_proto::{Resource, api::access::Conditions};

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
];

impl Feature for Secrets {
    fn name(&self) -> &'static str {
        "secrets"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/secrets", get(routes::list))
            .route(
                "/secrets/{name}",
                get(routes::read).put(routes::put).delete(routes::remove),
            )
            .route("/secrets/{name}/release", post(release::release))
            .route("/secrets/{name}/uses", post(routes::uses))
            .route("/secrets/{name}/audit", get(routes::audit))
    }
}

/// The context a version is sealed under: its name and version, so a row
/// moved to another name or version does not open.
fn context(name: &str, version: i32) -> Vec<u8> {
    format!("secret\n{name}\n{version}").into_bytes()
}

/// A secret's name, as `secret:NAME` takes it.
fn check_name(name: &str) -> Result<Resource> {
    match format!("secret:{name}").parse::<Resource>() {
        Ok(r @ Resource::Secret(_)) if name.len() <= 100 => Ok(r),
        _ => Err(Error::invalid(format!("{name:?} is not a secret's name"))),
    }
}

/// Checks a grant's conditions when it is written, so a release never
/// meets one it cannot apply. Only `use` on a secret has conditions.
pub(crate) fn check_conditions(
    resource: &Resource,
    verb: stafet_proto::Verb,
    c: Option<&Conditions>,
) -> Result<()> {
    let Some(c) = c else { return Ok(()) };
    if !(matches!(resource, Resource::Secret(_)) && verb == stafet_proto::Verb::Use) {
        return Err(Error::invalid("only `use` on a secret takes conditions"));
    }
    let bad = |m: String| Err(Error::invalid(m));
    let lists = [
        ("hosts", &c.hosts),
        ("methods", &c.methods),
        ("paths", &c.paths),
        ("pools", &c.pools),
    ];
    for (what, list) in lists {
        if list.len() > 100 {
            return bad(format!("{what} has at most 100 entries"));
        }
        if list.iter().any(|v| {
            v.is_empty()
                || v.len() > 255
                || v.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        }) {
            return bad(format!(
                "each of {what} is 1 to 255 characters, without spaces"
            ));
        }
    }
    for h in &c.hosts {
        let name = h.strip_prefix("*.").unwrap_or(h);
        let ok = name.contains('.') || name == "localhost";
        let chars = name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
        if !ok || !chars || name.contains('*') || h != &h.to_ascii_lowercase() {
            return bad(format!(
                "{h:?} is not a host: a lowercase name, or `*.` and a name"
            ));
        }
    }
    for m in &c.methods {
        if !m.bytes().all(|b| b.is_ascii_uppercase()) {
            return bad(format!("{m:?} is not a method: GET, POST and so on"));
        }
    }
    for p in &c.paths {
        if !p.starts_with('/') || p.contains("..") || p.contains('?') || p.contains('#') {
            return bad(format!(
                "{p:?} is not a path prefix: it starts with '/', without '..', '?' or '#'"
            ));
        }
    }
    for p in &c.pools {
        format!("pool:{p}")
            .parse::<Resource>()
            .map_err(|e| Error::invalid(e.to_string()))?;
    }
    Ok(())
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
    let made: bool = sqlx::query_scalar("select to_regclass('secret_versions') is not null")
        .fetch_one(&mut *conn)
        .await?;
    if !made {
        return Ok(0);
    }
    let sealed: Vec<String> = sqlx::query_scalar("select value from secret_versions")
        .fetch_all(conn)
        .await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use stafet_proto::Verb;

    fn c(v: serde_json::Value) -> Conditions {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn conditions_are_checked_when_written() {
        let s: Resource = "secret:gh".parse().unwrap();
        let ok = c(
            serde_json::json!({"hosts": ["api.github.com", "*.example.com"], "methods": ["GET"], "paths": ["/repos/"], "pools": ["gpu"]}),
        );
        assert!(check_conditions(&s, Verb::Use, Some(&ok)).is_ok());
        for bad in [
            serde_json::json!({"hosts": ["*"]}),
            serde_json::json!({"hosts": ["evil.com/x"]}),
            serde_json::json!({"hosts": ["API.github.com"]}),
            serde_json::json!({"hosts": ["a.*.com"]}),
            serde_json::json!({"methods": ["get"]}),
            serde_json::json!({"paths": ["repos"]}),
            serde_json::json!({"paths": ["/a/../b"]}),
            serde_json::json!({"pools": ["no spaces"]}),
        ] {
            assert!(
                check_conditions(&s, Verb::Use, Some(&c(bad.clone()))).is_err(),
                "{bad}"
            );
        }
        let ch: Resource = "channel:web".parse().unwrap();
        assert!(check_conditions(&ch, Verb::Read, Some(&ok)).is_err());
        assert!(check_conditions(&ch, Verb::Read, None).is_ok());
    }
}
