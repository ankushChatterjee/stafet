//! What a channel shares: a map from a name to a JSON object, set by
//! whoever may post there and inherited by the channels below it
//! (`docs/21_resources.md`). A secret's value is in the credential store;
//! here is only its place there.

mod store;

pub(crate) use store::change;
pub use store::{all, forget, secrets};

use axum::{
    Router,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use stafet_kernel::{Caller, Ctx, Error, Feature, Migration, Result};
use stafet_proto::{
    ChannelPath, Verb,
    api::credentials::Pass,
    resources::{Patch, has_secret},
};

use crate::{credentials, vault::Op};

pub struct Resources;

static MIGRATIONS: &[Migration] = &[Migration {
    number: 1,
    name: "what a channel shares",
    sql: "
create table channel_resources (
    channel text not null,
    name    text not null,
    object  jsonb not null,
    -- The place of its secret in the credential store, if it has one.
    secret  uuid,
    set_by  text not null,
    set_at  timestamptz not null default now(),
    primary key (channel, name)
);
",
}];

/// The routes are under `/channels/{path}/`, which the log serves.
impl Feature for Resources {
    fn name(&self) -> &'static str {
        "resources"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
    }
}

/// `GET /channels/{path}/resources`.
pub async fn get(ctx: &Ctx, caller: &Caller, channel: &ChannelPath) -> Result<Response> {
    caller.require_on_channel(Verb::Read, channel)?;
    let mut conn = ctx.conn().await?;
    Ok(axum::Json(all(&mut conn, channel).await?).into_response())
}

/// `POST /channels/{path}/resources`. A patch sent again changes nothing
/// more, so no answer is kept for a retry: it may hold passes.
pub async fn post(
    ctx: &Ctx,
    caller: &Caller,
    channel: &ChannelPath,
    patch: &Patch,
) -> Result<Response> {
    caller.require_on_channel(Verb::Post, channel)?;
    let gives = |o: &Option<_>| o.as_ref().is_some_and(has_secret);
    if patch.values().any(gives) {
        if !caller.principal.is_account() || caller.attempt.is_some() {
            return Err(Error::forbidden(
                "only a person or a service account shares a secret",
            ));
        }
        credentials::store(ctx)?;
    }
    let mut tx = ctx.begin([channel]).await?;
    let given = change(&mut tx, caller, channel, patch).await?;
    let mut now = all(&mut tx, channel).await?;
    now.passes = given
        .iter()
        .map(|(name, id)| credentials::pass(ctx, Op::Write, name, *id, &caller.principal, ""))
        .collect::<Result<Vec<Pass>>>()?;
    tx.commit().await?;
    Ok((StatusCode::OK, axum::Json(now)).into_response())
}
