//! Hooks: webhooks in. A hook belongs to one channel; each delivery that
//! carries a good signature becomes a post or a task by `hook:NAME`, with
//! the payload kept as it arrived. Deliveries come to the main listener or
//! to one of their own (`STAFET_HOOKS_LISTEN`). See `docs/11_webhooks.md`.

mod deliver;

use std::{sync::Arc, time::Duration};

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_crypto::{
    token::{Token, TokenKind},
    webhook::WebhookSecret,
};
use stafet_kernel::{
    BoxFuture, Caller, Ctx, Error, Feature, Keyring, Migration, Path, Result, Sweep, Write,
};
use stafet_proto::{
    Principal, Resource, Timestamp, Verb,
    api::{
        Redacted,
        edges::{self, Hook, HookCreated, HookMakes, HookScheme, PutHook},
    },
};
use time::OffsetDateTime;
use zeroize::Zeroizing;

pub struct Hooks;

static MIGRATIONS: &[Migration] = &[Migration {
    number: 1,
    name: "hooks, and the deliveries each has seen",
    sql: "
create table hooks (
    name       text primary key,
    channel    text not null,
    makes      text not null,
    assignee   text,
    labels     jsonb not null default '{}',
    scheme     text not null,
    key_hash   bytea not null unique,
    secret     text not null,
    created_by text not null,
    updated_at timestamptz not null default now()
);

create table hook_deliveries (
    hook       text not null references hooks (name) on delete cascade,
    dedupe     text not null,
    message    uuid not null,
    keep_until timestamptz not null,
    primary key (hook, dedupe)
);
create index hook_deliveries_by_age on hook_deliveries (keep_until);
",
}];

impl Feature for Hooks {
    fn name(&self) -> &'static str {
        "hooks"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/hooks", get(list))
            .route("/hooks/{name}", get(read).put(put).delete(remove))
            // The same parameter name as above, as axum requires; here it
            // holds the hook's URL key.
            .route("/hooks/{name}/deliver", post(deliver::deliver))
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![Arc::new(Forget)]
    }
}

/// The router for `STAFET_HOOKS_LISTEN`: deliveries and nothing else.
pub(crate) fn listener_router(ctx: Ctx) -> Router {
    Router::new()
        .route("/v1/hooks/{name}/deliver", post(deliver::deliver))
        .fallback(|| async { Error::not_found("no such route") })
        .with_state(ctx)
}

/// The context a hook's secret is sealed under, so it cannot be moved to
/// another hook's row.
fn context(name: &str) -> Vec<u8> {
    format!("hook\n{name}").into_bytes()
}

/// The HMAC key for a scheme. Standard Webhooks secrets are `whsec_`
/// base64; GitHub and PagerDuty key with the secret's text as typed.
fn hmac_key(scheme: HookScheme, text: &str) -> Result<WebhookSecret> {
    match scheme {
        HookScheme::Standard => WebhookSecret::from_whsec(text)
            .map_err(|_| Error::internal("a stored hook secret is malformed")),
        _ => Ok(WebhookSecret::from_bytes(text.as_bytes())),
    }
}

fn new_secret(scheme: HookScheme) -> Result<Zeroizing<String>> {
    let s = WebhookSecret::generate().map_err(|e| Error::internal(e.to_string()))?;
    Ok(match scheme {
        HookScheme::Standard => s.to_whsec(),
        _ => Zeroizing::new(URL_SAFE_NO_PAD.encode(s.as_bytes())),
    })
}

fn scheme_str(s: HookScheme) -> &'static str {
    match s {
        HookScheme::Standard => "standard",
        HookScheme::Github => "github",
        HookScheme::Pagerduty => "pagerduty",
        HookScheme::Token => "token",
    }
}

fn parse<T: serde::de::DeserializeOwned>(s: String) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(s))
        .map_err(|e| Error::internal(format!("stored hook: {e}")))
}

macro_rules! select {
    ($rest:literal) => {
        concat!(
            "select name, channel, makes, assignee, labels, scheme, updated_at from hooks ",
            $rest
        )
    };
}

fn from_row(r: &PgRow) -> Result<Hook> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored hook: {e}"));
    Ok(Hook {
        name: Principal::hook(r.get("name")).map_err(bad)?,
        channel: r.get::<String, _>("channel").parse().map_err(bad)?,
        makes: parse(r.get("makes"))?,
        assignee: r
            .get::<Option<String>, _>("assignee")
            .map(|a| a.parse())
            .transpose()
            .map_err(bad)?,
        labels: serde_json::from_value(r.get("labels"))?,
        scheme: parse(r.get("scheme"))?,
        updated_at: Timestamp::new(r.get::<OffsetDateTime, _>("updated_at")),
    })
}

async fn load(conn: &mut PgConnection, name: &str) -> Result<Option<Hook>> {
    let row = sqlx::query(select!("where name = $1"))
        .bind(name)
        .fetch_optional(conn)
        .await?;
    row.as_ref().map(from_row).transpose()
}

fn missing(name: &str) -> Error {
    Error::not_found(format!("no hook {name}"))
}

/// `PUT /hooks/{name}`. Made, it answers its URL key and secret once;
/// changed, it keeps both.
async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutHook>,
) -> Result<Response> {
    let principal = Principal::hook(&name).map_err(|e| Error::invalid(e.to_string()))?;
    let b = w.body;
    caller.require_on_channel(Verb::Manage, &b.channel)?;
    if b.makes == HookMakes::Post && b.assignee.is_some() {
        return Err(Error::invalid("`for` is for hooks that make tasks"));
    }
    // Each delivery gives the assignee a task, so making the hook is
    // giving it tasks: docs/04 rule 5.
    if let Some(a) = b.assignee.as_ref().filter(|a| a.is_agent())
        && !caller.can(Verb::Instruct, &Resource::agent(a)?)
    {
        return Err(
            Error::forbidden(format!("{} may not instruct {a}", caller.principal))
                .with_hint(format!("{a}'s takes_from decides who may give it tasks")),
        );
    }
    let keyring = ctx.keyring()?;
    let mut tx = ctx.begin_for([&principal], []).await?;
    let before = load(&mut tx, &name).await?;
    if let Some(old) = &before
        && !caller.can_on_channel(Verb::Manage, &old.channel)
    {
        return Err(missing(&name));
    }
    if before.is_none() {
        crate::access::names::require_free(&mut tx, &caller, &principal).await?;
    }
    let labels = serde_json::to_value(&b.labels)?;
    let assignee = b.assignee.as_ref().map(ToString::to_string);
    let makes = if b.makes == HookMakes::Post {
        "post"
    } else {
        "task"
    };
    let created = if let Some(old) = before {
        if old.scheme != b.scheme {
            return Err(Error::invalid("a hook's scheme cannot change")
                .with_hint("delete it and make it again, for a new secret"));
        }
        sqlx::query(
            "update hooks set channel = $2, makes = $3, assignee = $4, labels = $5,
                 created_by = $6, updated_at = now() where name = $1",
        )
        .bind(&name)
        .bind(b.channel.as_str())
        .bind(makes)
        .bind(&assignee)
        .bind(&labels)
        // Whoever last set `for` is whose `instruct` a delivery checks.
        .bind(caller.principal.to_string())
        .execute(&mut *tx)
        .await?;
        None
    } else {
        let key = Token::generate(TokenKind::Hook).map_err(|e| Error::internal(e.to_string()))?;
        let secret = new_secret(b.scheme)?;
        sqlx::query(
            "insert into hooks (name, channel, makes, assignee, labels, scheme, key_hash,
                 secret, created_by)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&name)
        .bind(b.channel.as_str())
        .bind(makes)
        .bind(&assignee)
        .bind(&labels)
        .bind(scheme_str(b.scheme))
        .bind(key.hash().as_bytes().as_slice())
        .bind(seal(keyring, &name, &secret)?)
        .bind(caller.principal.to_string())
        .execute(&mut *tx)
        .await?;
        Some((key, secret))
    };
    let hook = load(&mut tx, &name).await?.ok_or_else(|| missing(&name))?;
    tx.commit().await?;
    // Not kept for a replay: the answer may hold the key and secret.
    Ok(match created {
        Some((key, secret)) => {
            let answer = HookCreated {
                hook,
                key: key.expose().to_owned(),
                secret: Redacted::new(secret.as_str()),
            };
            (StatusCode::CREATED, Json(answer)).into_response()
        }
        None => (StatusCode::OK, Json(hook)).into_response(),
    })
}

fn seal(keyring: &Keyring, name: &str, secret: &str) -> Result<String> {
    keyring
        .seal(&context(name), secret.as_bytes())
        .map_err(|e| Error::internal(format!("seal: {e}")))
}

async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<edges::Hooks>> {
    let rows = sqlx::query(select!("order by name"))
        .fetch_all(ctx.pool())
        .await?;
    let mut hooks = vec![];
    for r in &rows {
        let h = from_row(r)?;
        if caller.can_on_channel(Verb::Manage, &h.channel) {
            hooks.push(h);
        }
    }
    Ok(Json(edges::Hooks { hooks }))
}

async fn read(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<Hook>> {
    let h = load(&mut *ctx.conn().await?, &name)
        .await?
        .ok_or_else(|| missing(&name))?;
    if !caller.can_on_channel(Verb::Manage, &h.channel) {
        return Err(missing(&name));
    }
    Ok(Json(h))
}

async fn remove(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Response> {
    let principal = Principal::hook(&name).map_err(|e| Error::invalid(e.to_string()))?;
    let mut tx = ctx.begin_for([&principal], []).await?;
    let h = load(&mut tx, &name).await?.ok_or_else(|| missing(&name))?;
    if !caller.can_on_channel(Verb::Manage, &h.channel) {
        return Err(missing(&name));
    }
    sqlx::query("delete from hooks where name = $1")
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    // A hook made again under this name starts clean (`access::names`).
    crate::access::names::release(&mut tx, &principal).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Every sealed hook secret, for rewrapping under a new master key.
pub(crate) async fn rewrap(conn: &mut PgConnection, keyring: &Keyring) -> Result<u64> {
    let rows: Vec<(String, String)> = sqlx::query_as("select name, secret from hooks for update")
        .fetch_all(&mut *conn)
        .await?;
    let mut n = 0;
    for (name, sealed) in rows {
        let moved = keyring
            .rewrap(&context(&name), &sealed)
            .map_err(|e| Error::internal(format!("rewrap hook {name}: {e}")))?;
        if let Some(new) = moved {
            sqlx::query("update hooks set secret = $2 where name = $1")
                .bind(&name)
                .bind(new)
                .execute(&mut *conn)
                .await?;
            n += 1;
        }
    }
    Ok(n)
}

/// Forgets deliveries once a replay of them could no longer get in.
struct Forget;

impl Sweep for Forget {
    fn name(&self) -> &'static str {
        "hooks.forget"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let n = sqlx::query("delete from hook_deliveries where keep_until < now()")
                .execute(ctx.pool())
                .await?
                .rows_affected();
            Ok(usize::try_from(n).unwrap_or(usize::MAX))
        })
    }

    fn every(&self) -> Option<Duration> {
        Some(Duration::from_secs(3600))
    }
}
