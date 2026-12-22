//! Credentials kept in the store beside the board (`docs/07_secrets.md`).
//! The board keeps a credential's name, owner and limits, and signs passes;
//! the CLI and the runner take a pass to the store and move the value
//! themselves, so it never comes through here.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Caller, Ctx, Error, Path, Query, Result, Write};
use stafet_proto::{
    ErrorCode, Principal, PrincipalKind, Resource, TaskState, Timestamp, Verb,
    api::credentials::{
        AskPasses, Credential, CredentialList, Pass, Passes, PutCredential, ReadPass,
    },
    credentials::{Limits, check_limits, check_name, missing},
};
use uuid::Uuid;

use crate::{
    directory, log, tasks,
    vault::{self, Op},
};

/// Most accounts, teams and agents one credential is shared with.
const MAX_SHARED: usize = 100;
/// Names that are routes.
const TAKEN: [&str; 2] = ["uses", "passes"];

const COLUMNS: &str = "id, name, owner, shared_with, limits, expose, updated_at";

fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored credential: {e}"))
}

fn from_row(r: &PgRow) -> Result<Credential> {
    Ok(Credential {
        name: r.get("name"),
        owner: r.get::<String, _>("owner").parse().map_err(stored)?,
        shared_with: r
            .get::<Vec<String>, _>("shared_with")
            .iter()
            .map(|p| p.parse())
            .collect::<Result<_, _>>()
            .map_err(stored)?,
        limits: serde_json::from_value(r.get("limits"))?,
        expose: r.get("expose"),
        used_by: vec![],
        updated_at: Timestamp::new(r.get("updated_at")),
    })
}

/// The credential each name gives each of `agents`, of its owner's and of
/// those shared with it, its owner, or a team its owner is in.
async fn given(
    conn: &mut PgConnection,
    agents: &[String],
) -> Result<HashMap<String, BTreeMap<String, Uuid>>> {
    let rows = sqlx::query(
        "select a.name as agent, c.name as credential, c.id, c.owner = a.owner as own
         from agents a join stored_credentials c
           on c.owner = a.owner
           or c.shared_with && (array[a.name, a.owner]
                || array(select 'team:' || team from team_members where member = a.owner))
         where a.name = any($1)",
    )
    .bind(agents)
    .fetch_all(conn)
    .await?;
    let mut offered: HashMap<(String, String), Vec<(bool, Uuid)>> = HashMap::new();
    for r in &rows {
        offered
            .entry((r.get("agent"), r.get("credential")))
            .or_default()
            .push((r.get("own"), r.get("id")));
    }
    let mut out: HashMap<String, BTreeMap<String, Uuid>> = HashMap::new();
    for ((agent, name), all) in offered {
        if let Some(id) = stafet_core::choose_credential(all) {
            out.entry(agent).or_default().insert(name, id);
        }
    }
    Ok(out)
}

/// The names of the stored credentials each of `agents` may use.
pub async fn usable(
    conn: &mut PgConnection,
    agents: &[String],
) -> Result<HashMap<String, BTreeSet<String>>> {
    let all = given(conn, agents).await?;
    Ok(all
        .into_iter()
        .map(|(agent, c)| (agent, c.into_keys().collect()))
        .collect())
}

pub async fn usable_by(conn: &mut PgConnection, agent: &Principal) -> Result<BTreeSet<String>> {
    let name = agent.to_string();
    let mut all = usable(conn, std::slice::from_ref(&name)).await?;
    Ok(all.remove(&name).unwrap_or_default())
}

/// Ends what `p` owns and what was shared with it.
pub async fn release(conn: &mut PgConnection, p: &Principal) -> Result<()> {
    remove(conn, p, None).await?;
    sqlx::query(
        "update stored_credentials set shared_with = array_remove(shared_with, $1)
         where $1 = any(shared_with)",
    )
    .bind(p.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

/// Forgets `owner`'s credential `name`, or all of them, and leaves word
/// for the server that runs the store to remove the values. How many.
async fn remove(conn: &mut PgConnection, owner: &Principal, name: Option<&str>) -> Result<u64> {
    Ok(sqlx::query(
        "with gone as (delete from stored_credentials
                       where owner = $1 and ($2::text is null or name = $2) returning id)
         insert into removed_credentials (id) select id from gone",
    )
    .bind(owner.to_string())
    .bind(name)
    .execute(conn)
    .await?
    .rows_affected())
}

/// An account, by its own login. An agent has an attempt token, or a key
/// of its own, and gets neither a pass nor a say.
fn account(caller: &Caller) -> Result<()> {
    if !caller.principal.is_account() || caller.attempt.is_some() {
        return Err(Error::forbidden(
            "only a person or a service account handles credentials",
        ));
    }
    Ok(())
}

/// `?owner=`: whose credential the path names; the caller's when left out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Of {
    owner: Option<Principal>,
}

/// Whether the caller sees to what `owner` keeps: its own, or a service
/// account's it manages.
fn manages(caller: &Caller, owner: &Principal) -> bool {
    caller.principal == *owner
        || (owner.kind() == PrincipalKind::Svc
            && Resource::svc(owner).is_ok_and(|r| caller.can(Verb::Manage, &r)))
}

/// Where the store is, on a server that runs one.
fn store(ctx: &Ctx) -> Result<String> {
    ctx.config().vault_url.clone().ok_or_else(|| {
        Error::not_found("this server runs no credential store")
            .with_hint("start it with STAFET_VAULT_URL, or keep the value in runner.yaml")
    })
}

fn pass(ctx: &Ctx, op: Op, name: &str, id: Uuid, who: &Principal, task: &str) -> Result<Pass> {
    let url = store(ctx)?;
    Ok(Pass {
        credential: name.to_owned(),
        id: id.to_string(),
        url,
        pass: vault::pass(ctx.keyring()?.current(), op, id, who, task)?,
    })
}

/// `PUT /credentials/{name}`: says what the credential is, and answers with
/// the pass to write its value.
pub(super) async fn put(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    Query(of): Query<Of>,
    w: Write<PutCredential>,
) -> Result<Json<Pass>> {
    account(&caller)?;
    store(&ctx)?;
    check_name(&name)?;
    if TAKEN.contains(&name.as_str()) {
        return Err(Error::invalid(format!(
            "{name:?} is not a credential's name"
        )));
    }
    let owner = of.owner.unwrap_or_else(|| caller.principal.clone());
    let b = w.body;
    // Held until the commit, so none of them can be removed meanwhile.
    let named = b.shared_with.iter().flatten().chain([&owner]);
    let named: Vec<&Principal> = named.filter(|p| p.kind() != PrincipalKind::Team).collect();
    let mut tx = ctx.begin_for(named, []).await?;
    let exists: bool = owner == caller.principal
        || sqlx::query_scalar("select exists (select from service_accounts where name = $1)")
            .bind(owner.to_string())
            .fetch_one(&mut *tx)
            .await?;
    if !exists || !manages(&caller, &owner) {
        return Err(Error::not_found(format!("no service account {owner}")));
    }
    let old = sqlx::query(sqlx::AssertSqlSafe(format!(
        "select {COLUMNS} from stored_credentials where owner = $1 and name = $2"
    )))
    .bind(owner.to_string())
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?;
    let old = old.as_ref().map(from_row).transpose()?;
    let shared = b
        .shared_with
        .or_else(|| old.as_ref().map(|o| o.shared_with.clone()))
        .unwrap_or_default();
    let limits: Limits = b
        .limits
        .or_else(|| old.as_ref().map(|o| o.limits.clone()))
        .unwrap_or_default();
    let expose = b
        .expose
        .unwrap_or_else(|| old.as_ref().is_some_and(|o| o.expose));
    if shared.len() > MAX_SHARED
        || shared
            .iter()
            .any(|p| !(p.is_account() || p.is_named_agent() || p.kind() == PrincipalKind::Team))
    {
        return Err(Error::invalid(format!(
            "a credential is shared with at most {MAX_SHARED} agents, accounts or teams"
        )));
    }
    // A name made later must not come with a credential shared before.
    let names: Vec<String> = shared.iter().map(ToString::to_string).collect();
    let unknown: Option<String> = sqlx::query_scalar(
        "select p from unnest($1::text[]) p
         where (p like 'agent:%' and not exists (select from agents where name = p))
            or (p like 'svc:%' and not exists (select from service_accounts where name = p))
            or (p like 'team:%' and not exists (select from teams where 'team:' || name = p))
         limit 1",
    )
    .bind(&names)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(p) = unknown {
        return Err(Error::not_found(format!(
            "there is no {p} to share it with"
        )));
    }
    check_limits(&limits)?;
    if limits.hosts.is_empty() && !expose {
        return Err(Error::invalid("name the hosts it may be sent to")
            .with_hint("hosts: [api.github.com], or expose it to the agent"));
    }
    let id: Uuid = sqlx::query_scalar(
        "insert into stored_credentials (id, owner, name, shared_with, limits, expose)
         values ($1, $2, $3, $4, $5, $6)
         on conflict (owner, name) do update
             set shared_with = $4, limits = $5, expose = $6, updated_at = now()
         returning id",
    )
    .bind(Uuid::new_v4())
    .bind(owner.to_string())
    .bind(&name)
    .bind(&names)
    .bind(serde_json::to_value(&limits)?)
    .bind(expose)
    .fetch_one(&mut *tx)
    .await?;
    let p = pass(&ctx, Op::Write, &name, id, &caller.principal, "")?;
    tx.commit().await?;
    Ok(Json(p))
}

/// `DELETE /credentials/{name}`. An admin may remove anyone's.
pub(super) async fn delete(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(name): Path<String>,
    Query(of): Query<Of>,
) -> Result<StatusCode> {
    account(&caller)?;
    let owner = of.owner.unwrap_or_else(|| caller.principal.clone());
    let mut tx = ctx.begin_unlocked().await?;
    if !(manages(&caller, &owner) || caller.is_admin())
        || remove(&mut tx, &owner, Some(&name)).await? == 0
    {
        return Err(Error::not_found(format!("no credential {name}")));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /credentials`: what the caller owns or manages, and what its
/// agents may use, with which of them do. An admin sees all of them.
pub(super) async fn list(State(ctx): State<Ctx>, caller: Caller) -> Result<Json<CredentialList>> {
    account(&caller)?;
    let mut conn = ctx.conn().await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "select {COLUMNS} from stored_credentials order by name, owner"
    )))
    .fetch_all(&mut *conn)
    .await?;
    let mine: Vec<String> = sqlx::query_scalar("select name from agents where owner = $1")
        .bind(caller.principal.to_string())
        .fetch_all(&mut *conn)
        .await?;
    let mut used_by: HashMap<Uuid, BTreeSet<Principal>> = HashMap::new();
    for (agent, names) in given(&mut conn, &mine).await? {
        for id in names.into_values() {
            let agent = agent.parse().map_err(stored)?;
            used_by.entry(id).or_default().insert(agent);
        }
    }
    let mut credentials = vec![];
    for r in &rows {
        let mut c = from_row(r)?;
        if let Some(agents) = used_by.remove(&r.get("id")) {
            c.used_by = agents.into_iter().collect();
        }
        if !c.used_by.is_empty() || manages(&caller, &c.owner) || caller.is_admin() {
            credentials.push(c);
        }
    }
    Ok(Json(CredentialList { credentials }))
}

/// `POST /credentials/passes`: for a live claim held through a session of
/// the caller's, a pass for each credential its work names.
pub(super) async fn passes(
    State(ctx): State<Ctx>,
    caller: Caller,
    stafet_kernel::Json(q): stafet_kernel::Json<AskPasses>,
) -> Result<(StatusCode, Json<Passes>)> {
    account(&caller)?;
    let mut conn = ctx.conn().await?;
    let own: bool =
        sqlx::query_scalar("select exists (select from sessions where id = $1 and account = $2)")
            .bind(q.session.uuid())
            .bind(caller.principal.to_string())
            .fetch_one(&mut *conn)
            .await?;
    if !own {
        return Err(Error::not_found(format!("no session {}", q.session)));
    }
    let gone = || {
        Error::api(
            ErrorCode::StaleClaim,
            format!(
                "{} is not held at epoch {} by this session",
                q.task, q.epoch
            ),
        )
    };
    let t = tasks::load(&mut conn, q.task).await?.ok_or_else(gone)?;
    let h = t.holder.as_ref().ok_or_else(gone)?;
    let live: bool = sqlx::query_scalar(
        "select exists (select from tasks where id = $1 and state = 'claimed' and epoch = $2
                            and lease_until > now())",
    )
    .bind(q.task.uuid())
    .bind(i64::try_from(q.epoch).unwrap_or(i64::MAX))
    .fetch_one(&mut *conn)
    .await?;
    if !live
        || t.state != TaskState::Claimed
        || h.via != Some(q.session)
        || h.account.as_ref() != Some(&caller.principal)
    {
        return Err(gone());
    }
    // Only what the work names: what its agent declares, and its channel needs.
    let mut named: BTreeSet<String> = directory::get(&mut conn, &h.agent)
        .await?
        .and_then(|a| a.run)
        .map(|r| r.secrets.into_iter().collect())
        .unwrap_or_default();
    let needs = log::settings(&mut conn, &t.channel).await?.needs;
    named.extend(needs.into_iter().map(|n| n.name));
    let agent = h.agent.to_string();
    let mut may = given(&mut conn, std::slice::from_ref(&agent))
        .await?
        .remove(&agent)
        .unwrap_or_default();
    may.retain(|name, _| named.contains(name));
    let have: BTreeSet<String> = may.keys().cloned().collect();
    let refused = missing(q.names.iter().map(String::as_str), &have);
    if !refused.is_empty() {
        return Err(Error::forbidden(format!(
            "{} may not use {} for this task",
            h.agent,
            refused.join(", ")
        )));
    }
    let mut out = vec![];
    for (name, id) in may.iter().filter(|(n, _)| q.names.contains(n)) {
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "select {COLUMNS} from stored_credentials where id = $1"
        )))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| Error::not_found(format!("no credential {name}")))?;
        let c = from_row(&row)?;
        out.push(ReadPass {
            pass: pass(&ctx, Op::Read, name, *id, &h.agent, &t.id.to_string())?,
            limits: c.limits,
            expose: c.expose,
        });
    }
    Ok((StatusCode::OK, Json(Passes { passes: out })))
}
