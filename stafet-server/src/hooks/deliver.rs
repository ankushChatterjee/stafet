//! `POST /hooks/{key}/deliver`: check the signature, drop a replay, and
//! post the payload as it arrived. Every refusal before the hook is known
//! to have signed it gives the same answer, so a caller cannot tell an
//! unknown key from a bad signature.

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sqlx::Row;
use stafet_crypto::{
    hex, sha256,
    token::{Token, TokenKind},
    webhook,
};
use stafet_kernel::{Actor, Ctx, Error, Path, Result};
use stafet_proto::{
    ChannelPath, Id, IdKind, Labels, Principal,
    api::{edges::Delivered, edges::HookMakes, edges::HookScheme, tasks::CreateTask},
};

use super::{context, hmac_key, parse};
use crate::{identity::db_now, log, tasks};

/// The most a delivery may carry.
const MAX_BODY: usize = 1 << 20;
/// How far a Standard Webhooks timestamp may be from the database's clock.
const TOLERANCE: u64 = 300;

fn refused() -> Error {
    Error::unauthenticated("the delivery was refused").with_hint("check the hook's URL and secret")
}

struct Found {
    name: String,
    channel: ChannelPath,
    makes: HookMakes,
    assignee: Option<Principal>,
    labels: Labels,
    scheme: HookScheme,
    sealed: String,
    created_by: String,
}

/// What dedupes a delivery, and for how long it is kept.
struct Seen {
    key: String,
    keep: &'static str,
}

pub(super) async fn deliver(
    State(ctx): State<Ctx>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response> {
    let body = to_bytes(body, MAX_BODY)
        .await
        .map_err(|_| Error::too_large(format!("a delivery is at most {MAX_BODY} bytes")))?;
    let token = match Token::parse(&key) {
        Ok(t) if t.kind() == TokenKind::Hook => t,
        _ => return Err(refused()),
    };
    let mut conn = ctx.conn().await?;
    let row = sqlx::query(
        "select name, channel, makes, assignee, labels, scheme, secret, created_by from hooks
         where key_hash = $1",
    )
    .bind(token.hash().as_bytes().as_slice())
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Err(refused());
    };
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored hook: {e}"));
    let hook = Found {
        name: row.get("name"),
        channel: row.get::<String, _>("channel").parse().map_err(bad)?,
        makes: parse(row.get("makes"))?,
        assignee: row
            .get::<Option<String>, _>("assignee")
            .map(|a| a.parse())
            .transpose()
            .map_err(bad)?,
        labels: serde_json::from_value(row.get("labels"))?,
        scheme: parse(row.get("scheme"))?,
        sealed: row.get("secret"),
        created_by: row.get("created_by"),
    };
    let now = db_now(&mut conn).await?;
    drop(conn);
    let seen = check(&ctx, &hook, &headers, &body, now)?;

    let payload = match serde_json::from_slice::<Value>(&body) {
        Ok(v) => v,
        Err(_) => match std::str::from_utf8(&body) {
            Ok(text) => Value::String(text.to_owned()),
            Err(_) => return Err(Error::invalid("a delivery's body is JSON or text")),
        },
    };
    let event = event_type(hook.scheme, &headers, &payload);
    let text = summary(&hook.name, event.as_deref(), title(&payload));
    let data = json!({ "payload": payload, "event": event });
    // A hook acts with the rights of the account that made it (or last set
    // it), never `manage`: that account must still be allowed to post here.
    let principal = Principal::hook(&hook.name).map_err(bad)?;
    let account = {
        let mut conn = ctx.conn().await?;
        let account = crate::access::accounts::account_of(&mut conn, &principal).await?;
        let rights =
            stafet_kernel::Policy::load_acting(&mut conn, &principal, account.clone()).await?;
        if !rights
            .can(
                stafet_proto::Verb::Post,
                &stafet_proto::Resource::Channel(hook.channel.clone()),
            )
            .allowed
        {
            return Err(Error::forbidden(format!(
                "the account behind hook {} may not post in {}",
                hook.name, hook.channel
            ))
            .with_hint("the account that made the hook, or an admin, sets the hook again"));
        }
        account
    };
    let actor = Actor {
        principal,
        via: None,
        account: account.clone(),
    };

    let mut tx = ctx.begin([&hook.channel]).await?;
    let before: Option<uuid::Uuid> =
        sqlx::query_scalar("select message from hook_deliveries where hook = $1 and dedupe = $2")
            .bind(&hook.name)
            .bind(&seen.key)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(m) = before {
        tx.rollback().await?;
        let message = Id::from_uuid(IdKind::Message, m).map_err(bad)?;
        let answer = Delivered {
            message,
            duplicate: true,
        };
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }
    let message = match hook.makes {
        HookMakes::Post => {
            let m = log::NewMessage {
                text,
                data: Some(data),
                files: vec![],
                labels: hook.labels,
                thread: None,
            };
            log::post_message(&mut tx, &actor, &hook.channel, m)
                .await?
                .id
        }
        HookMakes::Task => {
            let assignee = still_instructs(&mut tx, &hook).await?;
            let t = CreateTask {
                channel: hook.channel.clone(),
                title: None,
                text,
                assignee,
                labels: hook.labels,
                needs: vec![],
                deadline: None,
                max_attempts: None,
                budget_usd: None,
                check: None,
                data: Some(data),
            };
            let origin = stafet_core::origin_of(stafet_core::Poster::Hook {
                maker: account.as_ref(),
            });
            tasks::create(&mut tx, &actor, origin, t).await?.id
        }
    };
    sqlx::query(
        "insert into hook_deliveries (hook, dedupe, message, keep_until)
         values ($1, $2, $3, now() + $4::interval)",
    )
    .bind(&hook.name)
    .bind(&seen.key)
    .bind(message.uuid())
    .bind(seen.keep)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let answer = Delivered {
        message,
        duplicate: false,
    };
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

/// The hook's assignee, if whoever made the hook may still instruct it;
/// else open, so the board offers it and the delivery is not lost.
async fn still_instructs(conn: &mut sqlx::PgConnection, hook: &Found) -> Result<Option<Principal>> {
    let Some(a) = hook.assignee.as_ref().filter(|a| a.is_named_agent()) else {
        return Ok(hook.assignee.clone());
    };
    let maker: Principal = hook
        .created_by
        .parse()
        .map_err(|e| Error::internal(format!("stored hook: {e}")))?;
    let may = stafet_kernel::Policy::load_own(conn, &maker)
        .await?
        .can(
            stafet_proto::Verb::Instruct,
            &stafet_proto::Resource::agent(a)?,
        )
        .allowed;
    Ok(Some(if may { a.clone() } else { Principal::open() }))
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// Checks the signature by the hook's scheme, and says what dedupes the
/// delivery. Only a Standard Webhooks ID is signed; GitHub's and
/// PagerDuty's are not, so for them a replay is caught by the body's hash.
fn check(ctx: &Ctx, hook: &Found, h: &HeaderMap, body: &[u8], now: i64) -> Result<Seen> {
    let text = ctx
        .keyring()?
        .open(&context(&hook.name), &hook.sealed)
        .map_err(|e| Error::internal(format!("open hook secret: {e}")))?;
    let text = std::str::from_utf8(&text)
        .map_err(|_| Error::internal("a stored hook secret is not text"))?;
    let secret = hmac_key(hook.scheme, text)?;
    let body_hash = || format!("sha256:{}", hex(&sha256(body)));
    let (ok, seen) = match hook.scheme {
        HookScheme::Standard => {
            let (Some(id), Some(ts), Some(sig)) = (
                header(h, "webhook-id"),
                header(h, "webhook-timestamp"),
                header(h, "webhook-signature"),
            ) else {
                return Err(refused());
            };
            let ok = webhook::verify_standard(&secret, id, ts, sig, body, now, TOLERANCE);
            // A signed timestamp more than five minutes off is refused, so
            // an ID need not be kept much longer than that.
            (
                ok,
                Seen {
                    key: format!("id:{id}"),
                    keep: "1 day",
                },
            )
        }
        HookScheme::Github => {
            let sig = header(h, "x-hub-signature-256").ok_or_else(refused)?;
            let ok = webhook::verify_github(&secret, sig, body);
            (
                ok,
                Seen {
                    key: body_hash(),
                    keep: "30 days",
                },
            )
        }
        HookScheme::Pagerduty => {
            let sig = header(h, "x-pagerduty-signature").ok_or_else(refused)?;
            let ok = webhook::verify_pagerduty(&secret, sig, body);
            (
                ok,
                Seen {
                    key: body_hash(),
                    keep: "30 days",
                },
            )
        }
        HookScheme::Token => {
            let presented = header(h, "x-hook-token")
                .or_else(|| header(h, "authorization").and_then(|a| a.strip_prefix("Bearer ")))
                .ok_or_else(refused)?;
            let ok = webhook::verify_token(text, presented);
            // Whoever can replay this has the secret itself, so the
            // sender's own ID is as good as any; without one, the body's
            // hash for an hour.
            let seen = match header(h, "webhook-id").or_else(|| header(h, "idempotency-key")) {
                Some(id) if !id.is_empty() && id.len() <= 200 => Seen {
                    key: format!("id:{id}"),
                    keep: "1 day",
                },
                _ => Seen {
                    key: body_hash(),
                    keep: "1 hour",
                },
            };
            (ok, seen)
        }
    };
    ok.map_err(|_| refused())?;
    Ok(seen)
}

/// The event's type, when the sender says it plainly.
fn event_type(scheme: HookScheme, h: &HeaderMap, p: &Value) -> Option<String> {
    let s = match scheme {
        HookScheme::Github => header(h, "x-github-event").map(|e| match p["action"].as_str() {
            Some(a) => format!("{e}.{a}"),
            None => e.to_owned(),
        }),
        HookScheme::Pagerduty => p["event"]["event_type"].as_str().map(str::to_owned),
        _ => p["type"].as_str().map(str::to_owned),
    };
    s.filter(|s| s.len() <= 100)
}

/// A title, when the payload has one where such payloads keep it.
fn title(p: &Value) -> Option<&str> {
    [
        &p["title"],
        &p["pull_request"]["title"],
        &p["issue"]["title"],
        &p["event"]["data"]["title"],
        &p["data"]["title"],
    ]
    .into_iter()
    .find_map(Value::as_str)
}

fn summary(hook: &str, event: Option<&str>, title: Option<&str>) -> String {
    let mut s = String::from(event.unwrap_or(hook));
    if let Some(t) = title {
        s.push_str(": ");
        s.extend(t.chars().filter(|c| !c.is_control()).take(200));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_names_the_event_and_title() {
        let p = json!({"action": "opened", "pull_request": {"title": "Fix\nlogin"}});
        assert_eq!(title(&p), Some("Fix\nlogin"));
        assert_eq!(
            summary("gh", Some("pull_request.opened"), title(&p)),
            "pull_request.opened: Fixlogin"
        );
        assert_eq!(summary("gh", None, None), "gh");
    }
}
