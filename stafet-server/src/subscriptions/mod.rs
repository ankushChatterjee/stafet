//! Subscriptions: what the sender in `stafet helper` posts out, and the
//! key it signs with. The server only keeps the definition; it calls
//! nothing. The key is sealed with the master key, shown once to whoever
//! made the subscription, and readable afterwards only by `agent:sender`,
//! which is recorded each time. See `docs/11_webhooks.md`.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_crypto::webhook::WebhookSecret;
use stafet_kernel::{Caller, Ctx, Error, Feature, Migration, Path, Result, Write};
use stafet_proto::{
    ChannelPath, Principal, Resource, Timestamp, Verb,
    api::{
        Redacted,
        edges::{self, PutSubscription, Subscription, SubscriptionCreated, SubscriptionKey},
    },
};
use time::OffsetDateTime;

pub struct Subscriptions;

static MIGRATIONS: &[Migration] = &[
    Migration {
        number: 1,
        name: "subscriptions, and who read their keys",
        sql: "
create table subscriptions (
    name       text primary key,
    url        text not null,
    kinds      text[] not null,
    under      text,
    key        text not null,
    created_by text not null,
    updated_at timestamptz not null default now()
);

create table subscription_key_reads (
    name      text not null,
    principal text not null,
    via       text,
    at        timestamptz not null default now()
);
create index subscription_key_reads_by_name on subscription_key_reads (name, at);
",
    },
    Migration {
        number: 2,
        name: "where in the log a subscription begins",
        sql: "alter table subscriptions add column start_cursor text;",
    },
];

impl Feature for Subscriptions {
    fn name(&self) -> &'static str {
        "subscriptions"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/subscriptions", get(list))
            .route("/subscriptions/{name}", get(read).put(put).delete(remove))
            .route("/subscriptions/{name}/key", get(key))
    }
}

/// Who reads every key: the sender follower.
fn sender() -> Principal {
    Principal::agent("sender").expect("a valid name")
}

/// The context the key is sealed under, so a key cannot be moved to
/// another subscription's row.
fn context(name: &str) -> Vec<u8> {
    format!("subscription\n{name}").into_bytes()
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 100
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(Error::invalid(
            "a subscription's name is 1 to 100 letters, digits, '.', '_' or '-'",
        ));
    }
    Ok(())
}

/// Whether the caller manages all it covers: a channel and those below, or
/// every channel.
fn manages(caller: &Caller, under: Option<&ChannelPath>) -> bool {
    match under {
        Some(c) => caller.can_on_tree(Verb::Manage, c),
        None => caller.can(Verb::Manage, &Resource::AllChannels),
    }
}

fn require_manage(caller: &Caller, under: Option<&ChannelPath>, name: &str) -> Result<()> {
    if manages(caller, under) {
        Ok(())
    } else {
        Err(Error::not_found(format!("no subscription {name}")))
    }
}

fn from_row(r: &PgRow) -> Result<Subscription> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored subscription: {e}"));
    Ok(Subscription {
        name: r.get("name"),
        url: r.get("url"),
        kinds: r
            .get::<Vec<String>, _>("kinds")
            .iter()
            .map(|k| k.parse())
            .collect::<Result<_, _>>()
            .map_err(bad)?,
        under: r
            .get::<Option<String>, _>("under")
            .map(|u| u.parse())
            .transpose()
            .map_err(bad)?,
        updated_at: Timestamp::new(r.get::<OffsetDateTime, _>("updated_at")),
        start: r
            .get::<Option<String>, _>("start_cursor")
            .map(|c| c.parse())
            .transpose()
            .map_err(bad)?,
    })
}

async fn load(conn: &mut PgConnection, name: &str) -> Result<Option<Subscription>> {
    let row = sqlx::query(
        "select name, url, kinds, under, updated_at, start_cursor from subscriptions where name = $1",
    )
    .bind(name)
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// `PUT /subscriptions/{name}`. Made, it answers its signing secret once;
/// changed, it keeps the secret it had.
async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutSubscription>,
) -> Result<Response> {
    check_name(&name)?;
    let b = w.body;
    let ok_url = (b.url.starts_with("https://") || b.url.starts_with("http://"))
        && b.url.len() <= 2000
        && !b.url.chars().any(|c| c.is_whitespace() || c.is_control());
    if !ok_url {
        return Err(Error::invalid("url is an http or https URL"));
    }
    require_manage(&caller, b.under.as_ref(), &name)?;
    let keyring = ctx.keyring()?;
    let mut tx = ctx.begin_unlocked().await?;
    let before = load(&mut tx, &name).await?;
    if let Some(old) = &before {
        require_manage(&caller, old.under.as_ref(), &name)?;
    }
    let kinds: Vec<String> = b.kinds.iter().map(ToString::to_string).collect();
    let under = b.under.as_ref().map(ToString::to_string);
    let (status, secret) = if before.is_some() {
        sqlx::query(
            "update subscriptions set url = $2, kinds = $3, under = $4, updated_at = now()
             where name = $1",
        )
        .bind(&name)
        .bind(&b.url)
        .bind(&kinds)
        .bind(&under)
        .execute(&mut *tx)
        .await?;
        (StatusCode::OK, None)
    } else {
        let secret = WebhookSecret::generate().map_err(|e| Error::internal(e.to_string()))?;
        let whsec = secret.to_whsec();
        let sealed = keyring
            .seal(&context(&name), whsec.as_bytes())
            .map_err(|e| Error::internal(format!("seal: {e}")))?;
        // Every event that commits from now on is after this cursor.
        let start = stafet_kernel::log::end(&mut tx).await?;
        sqlx::query(
            "insert into subscriptions (name, url, kinds, under, key, created_by, start_cursor)
             values ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(&name)
        .bind(&b.url)
        .bind(&kinds)
        .bind(&under)
        .bind(sealed)
        .bind(caller.principal.to_string())
        .bind(start.to_string())
        .execute(&mut *tx)
        .await?;
        (StatusCode::CREATED, Some(Redacted::new(whsec.as_str())))
    };
    let subscription = load(&mut tx, &name)
        .await?
        .ok_or_else(|| Error::internal("the subscription vanished"))?;
    tx.commit().await?;
    // Not kept for a replay: the answer may hold the secret.
    let answer = SubscriptionCreated {
        subscription,
        secret,
    };
    Ok((status, Json(answer)).into_response())
}

async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<edges::Subscriptions>> {
    let rows = sqlx::query(
        "select name, url, kinds, under, updated_at, start_cursor from subscriptions order by name",
    )
    .fetch_all(ctx.pool())
    .await?;
    let subscriptions = rows
        .iter()
        .map(from_row)
        .filter(|s| {
            s.as_ref().map_or(true, |s| {
                // The sender follows every subscription.
                caller.principal == sender() || manages(&caller, s.under.as_ref())
            })
        })
        .collect::<Result<_>>()?;
    Ok(Json(edges::Subscriptions { subscriptions }))
}

async fn read(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<Subscription>> {
    let missing = || Error::not_found(format!("no subscription {name}"));
    let s = load(&mut *ctx.conn().await?, &name)
        .await?
        .ok_or_else(missing)?;
    require_manage(&caller, s.under.as_ref(), &name)?;
    Ok(Json(s))
}

async fn remove(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Response> {
    let mut tx = ctx.begin_unlocked().await?;
    let missing = || Error::not_found(format!("no subscription {name}"));
    let s = load(&mut tx, &name).await?.ok_or_else(missing)?;
    require_manage(&caller, s.under.as_ref(), &name)?;
    sqlx::query("delete from subscriptions where name = $1")
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `GET /subscriptions/{name}/key`: for `agent:sender` alone, and recorded.
async fn key(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<SubscriptionKey>> {
    let missing = || Error::not_found(format!("no subscription {name}"));
    if caller.principal != sender() {
        return Err(missing());
    }
    let keyring = ctx.keyring()?;
    let mut tx = ctx.begin_unlocked().await?;
    let sealed: String = sqlx::query_scalar("select key from subscriptions where name = $1")
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(missing)?;
    sqlx::query("insert into subscription_key_reads (name, principal, via) values ($1, $2, $3)")
        .bind(&name)
        .bind(caller.principal.to_string())
        .bind(caller.via.as_ref().map(ToString::to_string))
        .execute(&mut *tx)
        .await?;
    let key = keyring
        .open(&context(&name), &sealed)
        .map_err(|e| Error::internal(format!("open subscription key: {e}")))?;
    let key =
        String::from_utf8(key.to_vec()).map_err(|_| Error::internal("a stored key is not text"))?;
    tx.commit().await?;
    tracing::info!(subscription = %name, "agent:sender read a subscription key");
    Ok(Json(SubscriptionKey {
        key: Redacted::new(key),
    }))
}

/// Every sealed key, for rewrapping under a new master key.
pub(crate) async fn rewrap(
    conn: &mut PgConnection,
    keyring: &stafet_kernel::Keyring,
) -> Result<u64> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("select name, key from subscriptions for update")
            .fetch_all(&mut *conn)
            .await?;
    let mut n = 0;
    for (name, sealed) in rows {
        let moved = keyring
            .rewrap(&context(&name), &sealed)
            .map_err(|e| Error::internal(format!("rewrap subscription {name}: {e}")))?;
        if let Some(new) = moved {
            sqlx::query("update subscriptions set key = $2 where name = $1")
                .bind(&name)
                .bind(new)
                .execute(&mut *conn)
                .await?;
            n += 1;
        }
    }
    Ok(n)
}
