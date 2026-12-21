//! Access: grants, teams, `/can`, whoami and revoke, and the tokens other
//! features mint. The decision itself is the kernel's `can()`; see
//! `docs/09_access.md`.

pub mod accounts;
pub mod grants;
pub mod names;
pub mod tokens;

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use stafet_kernel::{
    BoxFuture, Caller, Ctx, Error, Feature, Migration, Path, Query, Result, Write, locks,
};
use stafet_proto::{
    Principal, Resource, Verb,
    api::{
        access::{
            CanRequest, CanResponse, DeleteGrant, Grant, Grants, GrantsQuery, PutGrant, PutTeam,
            Team,
        },
        identity::{AttemptInfo, WhoAmI},
    },
};

use tokens::{Mint, TokenKind};

pub struct Access;

/// How long the first admin's invite lasts.
const BOOTSTRAP_TTL: u64 = 7 * 24 * 3600;

impl Feature for Access {
    fn name(&self) -> &'static str {
        "access"
    }

    // The tables are the kernel's: auth reads them on every request.
    fn migrations(&self) -> &'static [Migration] {
        &[]
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route(
                "/grants",
                put(put_grant).delete(delete_grant).get(list_grants),
            )
            .route("/can", post(can))
            .route("/teams", get(list_teams))
            .route("/teams/{name}", put(put_team).get(get_team))
            .route("/auth/whoami", get(whoami))
            .route("/auth/revoke", post(revoke))
    }

    fn accounts(&self) -> Option<std::sync::Arc<dyn stafet_kernel::Accounts>> {
        Some(std::sync::Arc::new(accounts::Finder))
    }

    fn on_start<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<()>> {
        Box::pin(bootstrap(ctx))
    }
}

/// Who may change grants on `resource`: whoever may manage it.
fn require_manage(caller: &Caller, resource: &Resource) -> Result<()> {
    if caller.can(Verb::Manage, resource) {
        return Ok(());
    }
    // Hide channels the caller cannot read, as everywhere.
    if let Resource::Channel(c) = resource
        && !caller.can_on_channel(Verb::Read, c)
    {
        return Err(Error::not_found(format!("no channel {c}")));
    }
    Err(Error::forbidden(format!(
        "{} may not manage {resource}",
        caller.principal
    )))
}

async fn put_grant(State(ctx): State<Ctx>, caller: Caller, w: Write<PutGrant>) -> Result<Response> {
    let g = Grant::from(w.body);
    require_manage(&caller, &g.resource)?;
    // A grant claims the names it mentions (`names`): locked as they are.
    let mut named = vec![g.principal.clone()];
    if let Resource::Agent(a) = &g.resource {
        named.push(Principal::agent(a)?);
    }
    let mut tx = ctx.begin_for(&named, []).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    grants::put(&mut tx, &g, &caller.principal).await?;
    tx.commit_with(StatusCode::OK, &g).await
}

async fn delete_grant(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<DeleteGrant>,
) -> Result<Response> {
    let g = Grant {
        principal: w.body.principal,
        verb: w.body.verb,
        resource: w.body.resource,
    };
    require_manage(&caller, &g.resource)?;
    let mut tx = ctx.begin_unlocked().await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    if !grants::delete(&mut tx, &g).await? {
        return Err(Error::not_found("no such grant"));
    }
    tx.commit_with(StatusCode::OK, &g).await
}

/// Grants the caller may see: on what it manages, and its own.
async fn list_grants(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<GrantsQuery>,
) -> Result<Json<Grants>> {
    let mut conn = ctx.conn().await?;
    let all = grants::list(&mut conn, q.resource.as_ref(), q.principal.as_ref()).await?;
    let grants = all
        .into_iter()
        .filter(|g| g.principal == caller.principal || caller.can(Verb::Manage, &g.resource))
        .collect();
    Ok(Json(Grants { grants }))
}

async fn can(
    State(ctx): State<Ctx>,
    caller: Caller,
    stafet_kernel::Json(q): stafet_kernel::Json<CanRequest>,
) -> Result<Json<CanResponse>> {
    let d = match q.principal.filter(|p| *p != caller.principal) {
        None => caller.decide(q.verb, &q.resource),
        Some(p) => {
            // Who may read what is the ranker's question; it answers nothing
            // more, and only to the ranker and admins.
            let ranker =
                caller.principal == Principal::agent("ranker")? && caller.attempt.is_none();
            if !(ranker || caller.is_admin()) {
                return Err(Error::forbidden(
                    "only agent:ranker and admins may ask about another principal",
                ));
            }
            if q.verb != Verb::Read {
                return Err(Error::invalid(
                    "about another principal, only read may be asked",
                ));
            }
            let mut conn = ctx.conn().await?;
            let account = accounts::account_of(&mut conn, &p).await?;
            let policy = stafet_kernel::Policy::load_acting(&mut conn, &p, account).await?;
            policy.can(q.verb, &q.resource)
        }
    };
    Ok(Json(CanResponse { allowed: d.allowed }))
}

fn team_name(name: &str) -> Result<Principal> {
    Ok(Principal::team(name)?)
}

async fn put_team(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    w: Write<PutTeam>,
) -> Result<Response> {
    caller.require_admin()?;
    let team = Team {
        name: team_name(&name)?,
        members: w.body.members,
        idp_group: w.body.idp_group,
    };
    let mut tx = ctx.begin_for(&team.members, []).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    grants::put_team(&mut tx, &team).await?;
    tx.commit_with(StatusCode::OK, &team).await
}

async fn get_team(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
) -> Result<Json<Team>> {
    let p = team_name(&name)?;
    if !caller.is_admin() && !caller.teams().contains(&p) {
        return Err(Error::not_found(format!("no team {p}")));
    }
    let mut conn = ctx.conn().await?;
    grants::team(&mut conn, p.name())
        .await?
        .map(Json)
        .ok_or_else(|| Error::not_found(format!("no team {p}")))
}

async fn list_teams(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<serde_json::Value>> {
    caller.require_admin()?;
    let mut conn = ctx.conn().await?;
    let teams = grants::teams(&mut conn).await?;
    Ok(Json(serde_json::json!({ "teams": teams })))
}

async fn whoami(caller: Caller) -> Json<WhoAmI> {
    Json(WhoAmI {
        attempt: caller.attempt.as_ref().map(|a| AttemptInfo {
            task: a.task,
            epoch: a.epoch,
        }),
        teams: caller.teams().to_vec(),
        principal: caller.principal,
        via: caller.via,
    })
}

/// Revokes the token the request came with, and the rest of its sign-in.
async fn revoke(State(ctx): State<Ctx>, caller: Caller) -> Result<Response> {
    let mut tx = ctx.begin_unlocked().await?;
    tokens::revoke(&mut tx, caller.token_id).await?;
    crate::identity::end_login(&mut tx, caller.token_id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// On the first start of an install: the admin team, with the configured
/// principal in it, and an invite for that principal written to a file
/// only its owner can read. Never logged. Copies starting together take a
/// lock, so only one makes it.
async fn bootstrap(ctx: &Ctx) -> Result<()> {
    let mut tx = ctx.begin_unlocked().await?;
    sqlx::query("select pg_advisory_xact_lock($1, $2)")
        .bind(locks::KERNEL)
        .bind(locks::BOOTSTRAP)
        .execute(&mut *tx)
        .await?;
    if !grants::create_admin_team(&mut tx).await? {
        return Ok(());
    }
    let admin: Principal = ctx.config().bootstrap_admin.parse()?;
    let team = Team {
        name: Principal::team(stafet_kernel::ADMIN_TEAM)?,
        members: vec![admin.clone()],
        idp_group: None,
    };
    grants::put_team(&mut tx, &team).await?;
    let mut mint = Mint::new(TokenKind::Invite, &admin, BOOTSTRAP_TTL);
    mint.name = Some("bootstrap");
    let invite = tokens::mint(&mut tx, mint).await?;
    let path = &ctx.config().bootstrap_file;
    write_private(path, invite.token.expose()).map_err(|e| {
        Error::internal(format!(
            "write the bootstrap invite to {}: {e}",
            path.display()
        ))
    })?;
    tx.commit().await?;
    tracing::info!(file = %path.display(), principal = %admin, "first start: wrote the admin's invite");
    Ok(())
}

fn write_private(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts.open(path)?;
    f.write_all(contents.as_bytes())?;
    f.write_all(b"\n")
}
