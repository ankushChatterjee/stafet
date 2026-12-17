//! `POST /secrets/{name}/release`: the six checks of `docs/07_secrets.md`,
//! in one transaction. A refusal is audited in a transaction of its own,
//! since the release's own is rolled back.

use axum::{
    extract::State,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use sqlx::PgConnection;
use stafet_core::{Caller as Who, decide};
use stafet_crypto::mldsa::Payload;
use stafet_kernel::{Caller, Ctx, Error, Json, Path, Policy, Result};
use stafet_proto::{
    ErrorCode, Id, Principal, PrincipalKind, Resource, Verb,
    api::{
        Redacted,
        access::Conditions,
        secrets::{RELEASE_DOMAIN, ReleaseRequest, Released, SecretMode},
    },
};

use super::{check_name, context};
use crate::{directory, identity, tasks};

/// Why a release was refused: the audit's words, and the caller's answer.
struct Refusal {
    reason: String,
    error: Error,
}

fn refuse(reason: impl Into<String>) -> Refusal {
    let reason = reason.into();
    Refusal {
        error: Error::forbidden(format!("the release was refused: {reason}")),
        reason,
    }
}

/// What the checks found, for the audit row.
#[derive(Default)]
struct Seen {
    epoch: Option<u64>,
    version: Option<i32>,
}

/// What a release that passed every check gives out.
struct Granted {
    version: i32,
    limits: Conditions,
    waived: bool,
}

fn word<T: serde::Serialize>(v: T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(super) async fn release(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    Json(req): Json<ReleaseRequest>,
) -> Result<Response> {
    let keyring = ctx.keyring()?;
    let resource = check_name(&name)?;
    let mut seen = Seen::default();
    let mut tx = ctx.begin_unlocked().await?;
    let checked = checks(&mut tx, &ctx, &caller, &name, &resource, &req, &mut seen).await;
    let granted = match checked {
        Ok(g) => g,
        Err(refusal) => {
            tx.rollback().await?;
            let mut conn = ctx.conn().await?;
            audit(
                &mut conn,
                &name,
                &caller,
                &req,
                &seen,
                false,
                Some(&refusal.reason),
            )
            .await?;
            tracing::info!(secret = %name, runner = %caller.principal, agent = %req.agent, reason = %refusal.reason, "secret release refused");
            return Err(refusal.error);
        }
    };
    seen.version = Some(granted.version);
    let waived = granted
        .waived
        .then_some("isolation waived by the grant's allow_unisolated");
    audit(&mut tx, &name, &caller, &req, &seen, true, waived).await?;
    let sealed: String =
        sqlx::query_scalar("select value from secret_versions where name = $1 and version = $2")
            .bind(&name)
            .bind(granted.version)
            .fetch_one(&mut *tx)
            .await?;
    let value = keyring
        .open(&context(&name, granted.version), &sealed)
        .map_err(|_| Error::internal(format!("secret {name} could not be opened")))?;
    let value = String::from_utf8(value.to_vec())
        .map_err(|_| Error::internal(format!("secret {name} is not text")))?;
    tx.commit().await?;
    tracing::info!(secret = %name, version = granted.version, runner = %caller.principal, agent = %req.agent, task = %req.task, "secret released");
    // Answered directly: never kept for a replay.
    let answer = Released {
        value: Redacted::new(value),
        version: u32::try_from(granted.version).unwrap_or(0),
        limits: granted.limits,
    };
    let mut res = (StatusCode::OK, axum::Json(answer)).into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    conn: &mut PgConnection,
    ctx: &Ctx,
    caller: &Caller,
    name: &str,
    resource: &Resource,
    req: &ReleaseRequest,
    seen: &mut Seen,
) -> Result<Granted, Refusal> {
    let runner = &caller.principal;
    if runner.kind() != PrincipalKind::Runner || caller.attempt.is_some() || caller.via.is_some() {
        return Err(refuse(
            "only a runner, signed in as itself, releases a secret",
        ));
    }
    let version: Option<i32> =
        sqlx::query_scalar("select version from secrets where name = $1 for share")
            .bind(name)
            .fetch_optional(&mut *conn)
            .await
            .map_err(failed)?;
    let Some(version) = version else {
        let mut r = refuse(format!("there is no secret {name}"));
        r.error = Error::not_found(format!("no secret {name}"));
        return Err(r);
    };

    // 1. The task's claim is live, held for this agent through this runner.
    let claim = tasks::live_claim(conn, req.task).await.map_err(failed)?;
    let Some(claim) = claim else {
        let mut r = refuse(format!("{} has no live claim", req.task));
        r.error = Error::conflict(ErrorCode::StaleClaim, r.error.to_string());
        return Err(r);
    };
    seen.epoch = Some(claim.epoch);
    if claim.agent != req.agent {
        return Err(refuse(format!(
            "the claim is held for {}, not {}",
            claim.agent, req.agent
        )));
    }
    if claim.via.as_ref() != Some(runner) {
        return Err(refuse("the claim is not held through this runner"));
    }

    // 2. The runner's key signed this release, over a nonce used once.
    let key = identity::public_key(conn, runner).await.map_err(failed)?;
    let sig = identity::decode_signature(&req.signature);
    let (Some(key), Some(sig)) = (key, sig) else {
        return Err(refuse("the signature is missing or malformed"));
    };
    let audience = identity::audience(ctx.config());
    let (task, epoch) = (req.task.to_string(), claim.epoch.to_string());
    let (mode, isolation) = (word(req.mode), word(req.isolation));
    let fields = [
        audience,
        &runner.to_string(),
        name,
        &task,
        &epoch,
        &mode,
        &isolation,
        &req.nonce,
    ];
    let payload =
        Payload::of(RELEASE_DOMAIN, &fields).map_err(|_| refuse("a signed field is malformed"))?;
    if key.verify(&payload, &sig).is_err() {
        return Err(refuse(
            "the signature is not the runner's over this release and the claim's epoch",
        ));
    }
    if !identity::use_challenge(conn, Some(runner), &req.nonce)
        .await
        .map_err(failed)?
    {
        return Err(refuse("the nonce is unknown, used or expired"));
    }

    // 3. The agent's current declaration names the secret, with this mode.
    let agent = directory::get(conn, &req.agent).await.map_err(failed)?;
    let declared = agent.and_then(|a| a.run).is_some_and(|r| {
        r.secrets
            .iter()
            .any(|d| d.name == name && d.expose == req.mode)
    });
    if !declared {
        return Err(refuse(format!(
            "{}'s declaration does not name {name} with expose {mode}",
            req.agent
        )));
    }

    // 4. The owner's `use` grant covers the agent, the mode, and the pool.
    let policy = Policy::load(conn, &req.agent).await.map_err(failed)?;
    let who = Who::new(req.agent.clone());
    // `decide` itself: an admin's shortcut must not reach a secret.
    let grants = decide(
        policy.grants(),
        policy.memberships(),
        &who,
        Verb::Use,
        resource,
    )
    .conditions;
    if grants.is_empty() {
        return Err(refuse(format!(
            "no use grant on secret:{name} covers {}",
            req.agent
        )));
    }
    let grants: Vec<Conditions> = grants
        .into_iter()
        .filter(|c| req.mode == SecretMode::Kept || c.expose)
        .collect();
    if grants.is_empty() {
        return Err(refuse(
            "no use grant lets the agent have the value itself (expose)",
        ));
    }
    let hosts = |pool: &String| {
        let me = Who::new(runner.clone());
        let p = caller.policy();
        decide(
            p.grants(),
            p.memberships(),
            &me,
            Verb::Host,
            &Resource::Pool(pool.clone()),
        )
        .allowed
    };
    let grants: Vec<Conditions> = grants
        .into_iter()
        .filter(|c| c.pools.is_empty() || c.pools.iter().any(hosts))
        .collect();
    if grants.is_empty() {
        return Err(refuse("the runner hosts none of the grant's pools"));
    }

    // 5. A kept secret goes only to an agent isolated from its runner.
    let isolated = req.isolation.is_isolated();
    let pick = grants
        .iter()
        .find(|_| req.mode == SecretMode::Env || isolated)
        .or_else(|| grants.iter().find(|c| c.allow_unisolated));
    let Some(limits) = pick.cloned() else {
        return Err(refuse(format!(
            "a kept secret needs isolation container or sandbox, not {isolation}, unless the grant allows it"
        )));
    };
    let waived = req.mode == SecretMode::Kept && !isolated;
    Ok(Granted {
        version,
        limits,
        waived,
    })
}

/// A database failure during the checks: refused, and said plainly.
fn failed(e: impl Into<Error>) -> Refusal {
    let error = e.into();
    Refusal {
        reason: "the server could not check the release".into(),
        error,
    }
}

async fn audit(
    conn: &mut PgConnection,
    name: &str,
    caller: &Caller,
    req: &ReleaseRequest,
    seen: &Seen,
    allowed: bool,
    reason: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "insert into secret_audit
             (secret, version, agent, runner, task, epoch, mode, isolation, allowed, reason)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(name)
    .bind(seen.version)
    .bind(req.agent.to_string())
    .bind(caller.principal.to_string())
    .bind(req.task.uuid())
    .bind(seen.epoch.and_then(|e| i64::try_from(e).ok()))
    .bind(word(req.mode))
    .bind(word(req.isolation))
    .bind(allowed)
    .bind(reason)
    .execute(conn)
    .await?;
    Ok(())
}

/// The runner that a release for `task` went to, if any did.
pub(super) async fn released_to(
    conn: &mut PgConnection,
    name: &str,
    task: Id,
    runner: &Principal,
) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "select id from secret_audit
         where secret = $1 and task = $2 and runner = $3 and allowed
         order by id desc limit 1",
    )
    .bind(name)
    .bind(task.uuid())
    .bind(runner.to_string())
    .fetch_optional(conn)
    .await?)
}
