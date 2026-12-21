//! Trust rules: which workload tokens are which service account. A rule names an
//! issuer and an audience exactly, a subject exactly or by a prefix that
//! ends at a separator, and claims that must be equal, type and all.

use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value};
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Caller, Ctx, Error, Path, Result, Write};
use stafet_proto::{
    Timestamp,
    api::access::{PutTrustRule, TrustRule},
};
use time::OffsetDateTime;

use super::{oidc::Claims, stored};

/// Whether a token's claims satisfy a rule. The issuer and signature were
/// checked when the token was read.
pub fn matches(rule: &TrustRule, claims: &Claims) -> bool {
    super::oidc::audience_ok(claims, &rule.audience)
        && claims
            .get("sub")
            .and_then(Value::as_str)
            .is_some_and(|sub| subject_matches(&rule.subject, sub))
        && rule.claims.iter().all(|(k, v)| claims.get(k) == Some(v))
}

/// `pattern` is a subject, or a prefix and `*`. The prefix ends at `:` or
/// `/`, so `repo:acme/web:*` cannot match `repo:acme/web-evil:…`.
pub fn subject_matches(pattern: &str, subject: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => subject.len() > prefix.len() && subject.starts_with(prefix),
        None => pattern == subject,
    }
}

fn check(name: &str, r: &PutTrustRule) -> Result<()> {
    if name.is_empty()
        || name.len() > 100
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(Error::invalid(
            "a trust rule's name is 1 to 100 letters, digits, '.', '_' or '-'",
        ));
    }
    if !r.issuer.starts_with("https://") || r.issuer.chars().any(char::is_whitespace) {
        return Err(Error::invalid(
            "issuer is an https URL, exactly as tokens name it",
        ));
    }
    if r.audience.trim().is_empty() {
        return Err(Error::invalid(
            "a rule needs an audience, or any token from the issuer would do",
        ));
    }
    let s = &r.subject;
    let prefix = s.strip_suffix('*');
    let body = prefix.unwrap_or(s);
    if body.is_empty() || body.contains('*') || s.chars().any(char::is_control) {
        return Err(Error::invalid(
            "subject is exact, or a prefix ending in `*`; a bare `*` matches anyone",
        ));
    }
    if prefix.is_some_and(|p| !p.ends_with([':', '/'])) {
        return Err(Error::invalid(format!(
            "{s:?} could match more than meant: end the prefix at ':' or '/' before the '*'"
        ))
        .with_hint("`repo:acme/web:*`, not `repo:acme/web*`"));
    }
    if r.principal.kind() != stafet_proto::PrincipalKind::Svc {
        return Err(Error::invalid(
            "a trust rule maps a workload to a service account (svc:NAME)",
        ));
    }
    Ok(())
}

fn from_row(r: &PgRow) -> Result<TrustRule> {
    let claims: Map<String, Value> = serde_json::from_value(r.get("claims"))?;
    Ok(TrustRule {
        name: r.get("name"),
        issuer: r.get("issuer"),
        audience: r.get("audience"),
        subject: r.get("subject"),
        claims: claims.into_iter().collect(),
        principal: stored(&r.get::<String, _>("principal"))?,
        updated_at: Timestamp::new(r.get::<OffsetDateTime, _>("updated_at")),
    })
}

macro_rules! columns {
    () => {
        "name, issuer, audience, subject, claims, principal, updated_at"
    };
}
macro_rules! select {
    ($rest:literal) => {
        concat!("select ", columns!(), " from trust_rules ", $rest)
    };
}

/// The rules for tokens from `issuer`, matched exactly.
pub(super) async fn for_issuer(conn: &mut PgConnection, issuer: &str) -> Result<Vec<TrustRule>> {
    let rows = sqlx::query(select!("where issuer = $1 order by name"))
        .bind(issuer)
        .fetch_all(conn)
        .await?;
    rows.iter().map(from_row).collect()
}

pub(super) async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutTrustRule>,
) -> Result<Response> {
    caller.require_admin()?;
    check(&name, &w.body)?;
    let r = w.body;
    let mut tx = ctx.begin_for([&r.principal], []).await?;
    if !super::accounts::exists(&mut tx, &r.principal).await? {
        return Err(Error::not_found(format!(
            "no service account {}",
            r.principal
        )));
    }
    if let Some(res) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(res);
    }
    let row = sqlx::query(concat!(
        "insert into trust_rules (name, issuer, audience, subject, claims, principal, created_by)
         values ($1, $2, $3, $4, $5, $6, $7)
         on conflict (name) do update set issuer = excluded.issuer, audience = excluded.audience,
             subject = excluded.subject, claims = excluded.claims, principal = excluded.principal,
             created_by = excluded.created_by, updated_at = now()
         returning ",
        columns!()
    ))
    .bind(&name)
    .bind(&r.issuer)
    .bind(&r.audience)
    .bind(&r.subject)
    .bind(serde_json::to_value(&r.claims)?)
    .bind(r.principal.to_string())
    .bind(caller.principal.to_string())
    .fetch_one(&mut *tx)
    .await?;
    let rule = from_row(&row)?;
    tx.commit_with(StatusCode::OK, &rule).await
}

pub(super) async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<Value>> {
    caller.require_admin()?;
    let rows = sqlx::query(select!("order by name"))
        .fetch_all(ctx.pool())
        .await?;
    let rules = rows.iter().map(from_row).collect::<Result<Vec<_>>>()?;
    Ok(Json(serde_json::json!({ "rules": rules })))
}

pub(super) async fn get(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<TrustRule>> {
    caller.require_admin()?;
    let row = sqlx::query(select!("where name = $1"))
        .bind(&name)
        .fetch_optional(ctx.pool())
        .await?
        .ok_or_else(|| Error::not_found(format!("no trust rule {name}")))?;
    from_row(&row).map(Json)
}

pub(super) async fn remove(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Response> {
    caller.require_admin()?;
    let n = sqlx::query("delete from trust_rules where name = $1")
        .bind(&name)
        .execute(ctx.pool())
        .await?
        .rows_affected();
    if n == 0 {
        return Err(Error::not_found(format!("no trust rule {name}")));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use stafet_proto::Principal;

    use super::*;

    #[test]
    fn prefixes_end_at_a_separator() {
        assert!(subject_matches(
            "repo:acme/web:*",
            "repo:acme/web:ref:refs/heads/main"
        ));
        assert!(!subject_matches(
            "repo:acme/web:*",
            "repo:acme/web-evil:ref:x"
        ));
        assert!(!subject_matches("repo:acme/web:*", "repo:acme/web:"));
        assert!(!subject_matches("repo:acme/web", "repo:acme/web:x"));
        assert!(subject_matches("repo:acme/web", "repo:acme/web"));
    }

    fn rule(subject: &str) -> PutTrustRule {
        PutTrustRule {
            issuer: "https://token.actions.example".into(),
            audience: "stafet".into(),
            subject: subject.into(),
            claims: Default::default(),
            principal: Principal::svc("ci").unwrap(),
        }
    }

    #[test]
    fn refuses_wide_rules() {
        for bad in ["*", "", "repo:acme*", "repo:*:x", "repo:acme/*/x"] {
            assert!(check("r", &rule(bad)).is_err(), "{bad}");
        }
        assert!(check("r", &rule("repo:acme/web:*")).is_ok());
        let mut no_aud = rule("x");
        no_aud.audience = " ".into();
        assert!(check("r", &no_aud).is_err());
        let mut http = rule("x");
        http.issuer = "http://token.actions.example".into();
        assert!(check("r", &http).is_err());
    }
}
