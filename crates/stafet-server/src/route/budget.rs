//! The scorer's limits, kept on the board so every ranker copy keeps to
//! the same ones: tokens a minute (one bucket in three lanes), requests a
//! second, and tokens a day. A lane short of tokens borrows what another
//! holds above half its own size, so an idle lane's share is not wasted.
//!
//! The limits are set on the board (`PUT /route/budget/settings`, admins),
//! else by `STAFET_SCORER_TOKENS_PER_MIN`, `STAFET_SCORER_REQUESTS_PER_SEC`
//! and `STAFET_SCORER_TOKENS_PER_DAY`. With no tokens a minute set, nothing
//! is scored.

use axum::{Json, extract::State};
use sqlx::{PgConnection, Row};
use stafet_kernel::{Caller, Ctx, Error, Result};
use stafet_proto::api::route::{
    BudgetFrom, BudgetStatus, Granted, Lane, LaneLeft, Refused, ScorerBudget, TakeBudget,
};

use super::require_ranker;

const LANES: [(Lane, &str, f64); 3] = [
    (Lane::Tasks, "tasks", 0.40),
    (Lane::Posts, "posts", 0.45),
    (Lane::Catchup, "catchup", 0.15),
];
const REQUESTS: &str = "requests";

fn env(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|v| *v > 0)
}

/// The limits in force, and where they came from.
async fn settings(conn: &mut PgConnection) -> Result<(ScorerBudget, BudgetFrom)> {
    let row = sqlx::query(
        "select tokens_per_minute, requests_per_second, tokens_per_day
         from route_settings where id = 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let get = |r: &sqlx::postgres::PgRow, c: &str| {
        r.get::<Option<i64>, _>(c)
            .and_then(|v| u64::try_from(v).ok())
    };
    if let Some(r) = row {
        return Ok((
            ScorerBudget {
                tokens_per_minute: get(&r, "tokens_per_minute"),
                requests_per_second: get(&r, "requests_per_second"),
                tokens_per_day: get(&r, "tokens_per_day"),
            },
            BudgetFrom::Board,
        ));
    }
    let b = ScorerBudget {
        tokens_per_minute: env("STAFET_SCORER_TOKENS_PER_MIN"),
        requests_per_second: env("STAFET_SCORER_REQUESTS_PER_SEC"),
        tokens_per_day: env("STAFET_SCORER_TOKENS_PER_DAY"),
    };
    let from = if b == ScorerBudget::default() {
        BudgetFrom::Unset
    } else {
        BudgetFrom::Env
    };
    Ok((b, from))
}

/// Each bucket refilled to now, locked for the transaction:
/// `(name, tokens, size, refill a second)`, the three token lanes in
/// `LANES`' order, then requests.
async fn buckets(
    tx: &mut PgConnection,
    b: &ScorerBudget,
) -> Result<Vec<(&'static str, f64, f64, f64)>> {
    let rate = b.tokens_per_minute.unwrap_or(0) as f64;
    let rps = b.requests_per_second.unwrap_or(0) as f64;
    let mut want: Vec<(&'static str, f64, f64)> = LANES
        .iter()
        .map(|(_, n, s)| (*n, rate * s, rate * s / 60.0))
        .collect();
    want.push((REQUESTS, rps, rps));
    for (name, size, _) in &want {
        sqlx::query(
            "insert into route_budget (lane, tokens, at) values ($1, $2, now()) on conflict do nothing",
        )
        .bind(name)
        .bind(size)
        .execute(&mut *tx)
        .await?;
    }
    let rows = sqlx::query(
        "select lane, tokens, extract(epoch from (now() - at))::float8 as secs
         from route_budget order by lane for update",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut out = Vec::new();
    for (name, size, per_sec) in want {
        let r = rows
            .iter()
            .find(|r| r.get::<String, _>("lane") == name)
            .ok_or_else(|| Error::internal("a budget lane is missing"))?;
        let secs: f64 = r.get::<f64, _>("secs").max(0.0);
        let tokens = (r.get::<f64, _>("tokens") + per_sec * secs).min(size);
        out.push((name, tokens, size, per_sec));
    }
    Ok(out)
}

async fn spend(tx: &mut PgConnection, tokens: f64, requests: i64) -> Result<()> {
    sqlx::query(
        "insert into route_spend (day, tokens, requests)
         values ((now() at time zone 'utc')::date, $1, $2)
         on conflict (day) do update set tokens = route_spend.tokens + $1,
                                         requests = route_spend.requests + $2",
    )
    .bind(tokens)
    .bind(requests)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn today(conn: &mut PgConnection) -> Result<(String, f64, u64)> {
    let r = sqlx::query(
        "select t.d::text as day, coalesce(s.tokens, 0)::float8 as tokens,
                coalesce(s.requests, 0)::bigint as requests
         from (select (now() at time zone 'utc')::date as d) t
         left join route_spend s on s.day = t.d",
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok((
        r.get("day"),
        r.get("tokens"),
        u64::try_from(r.get::<i64, _>("requests")).unwrap_or(0),
    ))
}

async fn store(tx: &mut PgConnection, after: &[(&str, f64)]) -> Result<()> {
    for (name, tokens) in after {
        sqlx::query("update route_budget set tokens = $2, at = now() where lane = $1")
            .bind(name)
            .bind(tokens)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

fn refused(left: f64, retry_ms: u64, why: Refused) -> Json<Granted> {
    Json(Granted {
        granted: false,
        retry_ms,
        left,
        refused: Some(why),
    })
}

pub(super) async fn take(
    State(ctx): State<Ctx>,
    caller: Caller,
    stafet_kernel::Json(req): stafet_kernel::Json<TakeBudget>,
) -> Result<Json<Granted>> {
    require_ranker(&caller)?;
    let mut tx = ctx.pool().begin().await?;
    let (b, _) = settings(&mut tx).await?;
    let own = LANES.iter().position(|(l, ..)| *l == req.lane).unwrap_or(0);

    // Settling a call already made: charge or give back the difference.
    if let Some(taken) = req.taken {
        let delta = req.tokens as f64 - taken as f64;
        if b.tokens_per_minute.is_some() {
            let have = buckets(&mut tx, &b).await?;
            let after: Vec<(&str, f64)> = have
                .iter()
                .enumerate()
                .map(|(i, (n, t, size, _))| {
                    (*n, if i == own { (t - delta).min(*size) } else { *t })
                })
                .collect();
            store(&mut tx, &after).await?;
        }
        spend(&mut tx, delta, 0).await?;
        tx.commit().await?;
        return Ok(Json(Granted {
            granted: true,
            retry_ms: 0,
            left: 0.0,
            refused: None,
        }));
    }

    let Some(rate) = b.tokens_per_minute else {
        return Ok(refused(0.0, 0, Refused::Unset));
    };
    if req.tokens > rate {
        return Err(Error::invalid("a take is at most one minute's tokens"));
    }
    let have = buckets(&mut tx, &b).await?;
    let lanes = &have[..3];
    let left_now: f64 = lanes.iter().map(|h| h.1).sum();
    if let Some(day) = b.tokens_per_day {
        let (_, spent, _) = today(&mut tx).await?;
        if spent + req.tokens as f64 > day as f64 {
            return Ok(refused(left_now, 0, Refused::Day));
        }
    }
    let requests = have[3];
    if b.requests_per_second.is_some() && requests.1 < 1.0 {
        let retry = ((1.0 - requests.1) / requests.3.max(1.0) * 1000.0).ceil();
        return Ok(refused(
            left_now,
            retry.clamp(5.0, 1000.0) as u64,
            Refused::Requests,
        ));
    }

    let mut need = req.tokens as f64;
    let mut take = [0.0; 3];
    take[own] = need.min(lanes[own].1.max(0.0));
    need -= take[own];
    for i in 0..3 {
        if need <= 0.0 || i == own {
            continue;
        }
        let spare = (lanes[i].1 - lanes[i].2 / 2.0).max(0.0);
        take[i] = need.min(spare);
        need -= take[i];
    }
    let granted = need <= 1e-9;
    let mut after: Vec<(&str, f64)> = lanes
        .iter()
        .enumerate()
        .map(|(i, (n, t, ..))| (*n, if granted { t - take[i] } else { *t }))
        .collect();
    after.push((
        REQUESTS,
        if granted {
            requests.1 - 1.0
        } else {
            requests.1
        },
    ));
    store(&mut tx, &after).await?;
    if granted {
        spend(&mut tx, req.tokens as f64, 1).await?;
    }
    tx.commit().await?;
    let left: f64 = after[..3].iter().map(|a| a.1).sum();
    if granted {
        return Ok(Json(Granted {
            granted,
            retry_ms: 0,
            left,
            refused: None,
        }));
    }
    let short = req.tokens as f64 - lanes[own].1.max(0.0);
    let retry = (short / lanes[own].3.max(1e-9) * 1000.0)
        .ceil()
        .clamp(50.0, 60_000.0);
    Ok(refused(left, retry as u64, Refused::Tokens))
}

async fn status(conn: &mut PgConnection) -> Result<BudgetStatus> {
    let (settings, from) = settings(&mut *conn).await?;
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let have = buckets(&mut tx, &settings).await?;
    tx.rollback().await?;
    let (day, tokens_today, requests_today) = today(&mut *conn).await?;
    Ok(BudgetStatus {
        settings,
        from,
        lanes: LANES
            .iter()
            .zip(&have)
            .map(|((lane, ..), (_, tokens, size, _))| LaneLeft {
                lane: *lane,
                tokens: *tokens,
                size: *size,
            })
            .collect(),
        day,
        tokens_today,
        requests_today,
    })
}

/// `GET /route/budget`: the limits in force, what is left, and today's
/// spend. The ranker and admins.
pub(super) async fn get_status(
    State(ctx): State<Ctx>,
    caller: Caller,
) -> Result<Json<BudgetStatus>> {
    require_ranker(&caller)?;
    let mut conn = ctx.conn().await?;
    Ok(Json(status(&mut conn).await?))
}

/// `PUT /route/budget/settings`: admins set the limits on the board, for
/// every ranker copy at once. Each bucket starts full at its new size.
pub(super) async fn put_settings(
    State(ctx): State<Ctx>,
    caller: Caller,
    stafet_kernel::Json(b): stafet_kernel::Json<ScorerBudget>,
) -> Result<Json<BudgetStatus>> {
    if !caller.is_admin() {
        return Err(Error::forbidden("only admins set the scorer's budget"));
    }
    if [b.tokens_per_minute, b.requests_per_second, b.tokens_per_day].contains(&Some(0)) {
        return Err(
            Error::invalid("a limit is a positive number, or left out for none")
                .with_hint("leave out tokens_per_minute to stop scoring"),
        );
    }
    let big = |v: Option<u64>| v.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
    let mut conn = ctx.conn().await?;
    {
        let mut tx = sqlx::Connection::begin(&mut *conn).await?;
        sqlx::query(
            "insert into route_settings
                 (id, tokens_per_minute, requests_per_second, tokens_per_day, by_principal, at)
             values (1, $1, $2, $3, $4, now())
             on conflict (id) do update set tokens_per_minute = $1, requests_per_second = $2,
                 tokens_per_day = $3, by_principal = $4, at = now()",
        )
        .bind(big(b.tokens_per_minute))
        .bind(big(b.requests_per_second))
        .bind(big(b.tokens_per_day))
        .bind(caller.principal.to_string())
        .execute(&mut *tx)
        .await?;
        sqlx::query("delete from route_budget")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    Ok(Json(status(&mut conn).await?))
}
