//! Named cursors: where a follower got to in the log, saved by the server
//! so a helper can restart, or two copies can share one. Each principal
//! has its own names; a write is compare and set, so of two copies racing
//! to move one cursor, one wins and the other learns where it is.

use axum::{Json, Router, extract::State, http::StatusCode, response::Response, routing::get};
use serde_json::json;
use sqlx::PgConnection;
use stafet_kernel::{Caller, Ctx, Error, Feature, Migration, Path, Result, Write};
use stafet_proto::{
    Cursor, ErrorCode, Principal, Timestamp,
    api::edges::{PutCursor, SavedCursor},
};
use time::OffsetDateTime;

pub struct Cursors;

static MIGRATIONS: &[Migration] = &[Migration {
    number: 1,
    name: "named cursors",
    sql: "
create table cursors (
    principal  text not null,
    name       text not null,
    xid        bigint not null,
    gid        bigint not null,
    updated_at timestamptz not null default now(),
    primary key (principal, name)
);
",
}];

impl Feature for Cursors {
    fn name(&self) -> &'static str {
        "cursors"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new().route("/cursors/{*name}", get(read).put(put))
    }
}

fn check(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && name.split('/').all(|s| !s.is_empty())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'));
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(
            "a cursor's name is 1 to 200 letters, digits, '.', '_', '-' and '/'",
        ))
    }
}

type Row = (i64, i64, OffsetDateTime);

fn saved((xid, gid, at): Row) -> SavedCursor {
    SavedCursor {
        cursor: Cursor::new(u64::try_from(xid).unwrap_or(0), gid),
        updated_at: Some(Timestamp::new(at)),
    }
}

async fn load(conn: &mut PgConnection, p: &Principal, name: &str) -> Result<Option<Row>> {
    Ok(sqlx::query_as(
        "select xid, gid, updated_at from cursors where principal = $1 and name = $2",
    )
    .bind(p.to_string())
    .bind(name)
    .fetch_optional(conn)
    .await?)
}

/// `GET /cursors/{name}`: the caller's own; 404 if not saved yet.
async fn read(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<SavedCursor>> {
    check(&name)?;
    let mut conn = ctx.conn().await?;
    load(&mut conn, &caller.principal, &name)
        .await?
        .map(|r| Json(saved(r)))
        .ok_or_else(|| Error::not_found(format!("no cursor {name}")))
}

/// `PUT /cursors/{name}`: moves it if it is where `expect` says, else 409
/// with where it is.
async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutCursor>,
) -> Result<Response> {
    check(&name)?;
    let PutCursor { cursor, expect } = w.body;
    let xid =
        |c: Cursor| i64::try_from(c.xid).map_err(|_| Error::invalid("the cursor is out of range"));
    let mut tx = ctx.begin_unlocked().await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let p = caller.principal.to_string();
    let row: Option<Row> = match expect {
        None => {
            sqlx::query_as(
                "insert into cursors (principal, name, xid, gid) values ($1, $2, $3, $4)
                 on conflict do nothing returning xid, gid, updated_at",
            )
            .bind(&p)
            .bind(&name)
            .bind(xid(cursor)?)
            .bind(cursor.gid)
            .fetch_optional(&mut *tx)
            .await?
        }
        Some(e) => {
            sqlx::query_as(
                "update cursors set xid = $3, gid = $4, updated_at = now()
                 where principal = $1 and name = $2 and xid = $5 and gid = $6
                 returning xid, gid, updated_at",
            )
            .bind(&p)
            .bind(&name)
            .bind(xid(cursor)?)
            .bind(cursor.gid)
            .bind(xid(e)?)
            .bind(e.gid)
            .fetch_optional(&mut *tx)
            .await?
        }
    };
    let Some(row) = row else {
        let now = load(&mut tx, &caller.principal, &name).await?;
        let current = now.map(|r| saved(r).cursor.to_string());
        return Err(Error::conflict(
            ErrorCode::Conflict,
            format!("cursor {name} is not where `expect` says"),
        )
        .with_data(json!({ "cursor": current })));
    };
    tx.commit_with(StatusCode::OK, &saved(row)).await
}
