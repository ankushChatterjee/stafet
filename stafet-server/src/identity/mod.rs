//! Identity: the server accepts proof of who someone is from outside (an
//! ID token, a workload token, a key's signature, an invite) and answers
//! with its own short-lived random token. See `docs/08_identity.md`.

mod accounts;
mod keys;
pub(crate) mod limit;
mod logins;
pub(crate) mod oidc;
mod signin;
mod trust;

use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    routing::{delete, get, post},
};
use sqlx::PgConnection;
use stafet_crypto::token::{Token, TokenKind};
use stafet_kernel::{BoxFuture, Config, Ctx, Error, Feature, Migration, Result, Sweep};
use stafet_proto::{Principal, api::meta::LoginMethod};

pub use accounts::exists as service_account_exists;
pub use logins::end_login;

pub struct Identity;

/// A person's or a lone agent's access token.
const ACCESS_TTL: u64 = 15 * 60;
/// How long a person stays signed in without the provider.
const LOGIN_TTL: u64 = 30 * 24 * 3600;
/// Failed sign-ins per client address per minute.
const MAX_FAILURES: u32 = 20;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "runners, keys, provider identities, logins, challenges, trust rules",
        sql: "
-- Unused since the identity rework: a runner is a session of an account
-- (see `sessions`). Kept, as migrations only add.
create table runners (
    name       text primary key,
    owner      text not null,
    public_key text not null,
    labels     jsonb not null default '{}',
    pools      text[] not null default '{}',
    created_at timestamptz not null default now(),
    updated_at timestamptz not null default now()
);
create index runners_by_owner on runners (owner);

-- Agents that sign in with a key of their own, registered by an invite.
create table principal_keys (
    principal  text primary key,
    public_key text not null,
    created_at timestamptz not null default now()
);

-- A provider's subject is a person: never another's name.
create table identities (
    issuer        text not null,
    subject       text not null,
    principal     text not null unique,
    email         text,
    created_at    timestamptz not null default now(),
    last_login_at timestamptz not null default now(),
    primary key (issuer, subject)
);

-- One sign-in and the tokens it led to, so a reused refresh token ends all of them.
create table logins (
    id         uuid primary key,
    principal  text not null,
    expires_at timestamptz not null,
    revoked_at timestamptz,
    created_at timestamptz not null default now()
);
create table login_tokens (
    token uuid primary key,
    login uuid not null references logins (id) on delete cascade
);
create index login_tokens_by_login on login_tokens (login);

-- Nonces: for a principal's key, or (principal null) for an ID token.
create table challenges (
    hash       bytea primary key,
    principal  text,
    expires_at timestamptz not null,
    used_at    timestamptz
);
create index challenges_by_expiry on challenges (expires_at);

create table trust_rules (
    name       text primary key,
    issuer     text not null,
    audience   text not null,
    subject    text not null,
    claims     jsonb not null default '{}',
    principal  text not null,
    created_by text not null,
    updated_at timestamptz not null default now()
);
create index trust_rules_by_issuer on trust_rules (issuer);
",
    },
    Migration {
        number: 2,
        name: "service accounts",
        sql: "
create table service_accounts (
    name       text primary key,
    created_by text not null,
    created_at timestamptz not null default now()
);
",
    },
];

impl Feature for Identity {
    fn name(&self) -> &'static str {
        "identity"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        let limiter = Arc::new(limit::Limiter::new(MAX_FAILURES, Duration::from_secs(60)));
        Router::new()
            .route("/auth/token", post(signin::token))
            .route("/auth/challenge", post(signin::challenge))
            .route("/invites", post(keys::invite))
            .route("/api-keys", post(keys::create).get(keys::list))
            .route("/api-keys/{id}", delete(keys::remove))
            .route("/service-accounts", get(accounts::list))
            .route(
                "/service-accounts/{name}",
                get(accounts::get)
                    .put(accounts::put)
                    .delete(accounts::delete),
            )
            .route("/trust-rules", get(trust::list))
            .route(
                "/trust-rules/{name}",
                get(trust::get).put(trust::put).delete(trust::remove),
            )
            .layer(Extension(limiter))
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![Arc::new(Forget)]
    }
}

/// How to sign in here, for `/.well-known/stafet`: the provider, if one is
/// configured, then invites and keys, which always work.
pub async fn login_methods(config: &Config) -> Vec<LoginMethod> {
    let mut all = vec![];
    if let (Some(issuer), Some(client_id)) = (&config.oidc_issuer, &config.oidc_client_id) {
        let device = match oidc::provider(config, issuer).await {
            Ok(p) => p.device,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the identity provider's discovery");
                false
            }
        };
        all.push(LoginMethod {
            kind: "oidc".into(),
            issuer: Some(issuer.clone()),
            client_id: Some(client_id.clone()),
            scopes: config.oidc_scopes.clone(),
            device,
        });
    }
    for kind in ["invite", "key"] {
        all.push(LoginMethod {
            kind: kind.into(),
            issuer: None,
            client_id: None,
            scopes: vec![],
            device: false,
        });
    }
    all
}

/// What signatures name as their audience: this install's URL, so one
/// server cannot replay a signature made for another.
pub fn audience(config: &Config) -> &str {
    &config.public_url
}

/// Uses up a nonce from `/auth/challenge` issued for `principal` (`None`:
/// for an ID token). True if it was live and unused.
pub async fn use_challenge(
    conn: &mut PgConnection,
    principal: Option<&Principal>,
    nonce: &str,
) -> Result<bool> {
    let Ok(t) = Token::parse(nonce) else {
        return Ok(false);
    };
    if t.kind() != TokenKind::Nonce {
        return Ok(false);
    }
    let n = sqlx::query(
        "update challenges set used_at = now()
         where hash = $1 and principal is not distinct from $2
           and used_at is null and expires_at > now()",
    )
    .bind(t.hash().as_bytes().as_slice())
    .bind(principal.map(ToString::to_string))
    .execute(conn)
    .await?
    .rows_affected();
    Ok(n == 1)
}

/// The database's clock, in Unix seconds, for checking outside tokens.
pub(crate) async fn db_now(conn: &mut PgConnection) -> Result<i64> {
    Ok(
        sqlx::query_scalar("select extract(epoch from now())::bigint")
            .fetch_one(conn)
            .await?,
    )
}

fn stored(p: &str) -> Result<Principal> {
    p.parse()
        .map_err(|e| Error::internal(format!("stored principal: {e}")))
}

/// Forgets challenges and logins a day after they end.
struct Forget;

impl Sweep for Forget {
    fn name(&self) -> &'static str {
        "identity.forget"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let c = sqlx::query(
                "delete from challenges where ctid in (select ctid from challenges
                     where expires_at < now() - interval '1 day' limit 1000)",
            )
            .execute(ctx.pool())
            .await?
            .rows_affected();
            let l = sqlx::query(
                "delete from logins where id in (select id from logins
                     where coalesce(revoked_at, expires_at) < now() - interval '1 day' limit 1000)",
            )
            .execute(ctx.pool())
            .await?
            .rows_affected();
            Ok(usize::try_from(c + l).unwrap_or(usize::MAX))
        })
    }

    fn batch(&self) -> usize {
        2000
    }

    fn every(&self) -> Option<Duration> {
        Some(Duration::from_secs(60))
    }
}

/// Whether a key, a trust rule or a service account names `p`: for
/// `access::names`.
pub(crate) async fn names(conn: &mut PgConnection, p: &Principal) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "select exists (select 1 from principal_keys where principal = $1)
             or exists (select 1 from trust_rules where principal = $1)
             or exists (select 1 from service_accounts where name = $1)",
    )
    .bind(p.to_string())
    .fetch_one(conn)
    .await?)
}

/// Removes `p`'s key and every trust rule that maps to it: for
/// `access::names::release`.
pub(crate) async fn forget(conn: &mut PgConnection, p: &Principal) -> Result<()> {
    for q in [
        "delete from principal_keys where principal = $1",
        "delete from trust_rules where principal = $1",
    ] {
        sqlx::query(q)
            .bind(p.to_string())
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}
