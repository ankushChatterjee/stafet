//! The policy tables, as functions. Writes take a [`Tx`] holding the
//! `policies` channel (every policy write is serialised there, so version
//! numbers need no further care); reads take any connection.

use std::collections::HashMap;

use serde_json::json;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Actor, Error, NewEvent, Result, Tx};
use stafet_policy::{Act, Effect, PrincipalScope, StoredPolicy, Vetted};
use stafet_proto::{
    ChannelPath, EventKind, Id, IdKind, Principal, PrincipalKind, Timestamp,
    api::policies::{PoliciesQuery, Policy, PolicyAction, PolicyEffect, PolicyVersion},
};
use time::OffsetDateTime;
use uuid::Uuid;

fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored policy: {e}"))
}

pub fn channel() -> ChannelPath {
    super::CHANNEL.parse().expect("a valid channel")
}

macro_rules! columns {
    () => {
        "h.id, h.version, h.index_key, h.effect, h.action, h.principal,
         h.created_by, h.created_at, h.retired_at, h.retired_by, h.kept_by,
         v.source, v.by as written_by, v.at as written_at"
    };
}

macro_rules! from {
    () => {
        " from policies h join policy_versions v on v.id = h.id and v.version = h.version"
    };
}

fn principal(s: String) -> Result<Principal> {
    s.parse().map_err(stored)
}

fn from_row(r: &PgRow) -> Result<Policy> {
    let key: String = r.get("index_key");
    let effect = match r.get::<String, _>("effect").as_str() {
        "permit" => PolicyEffect::Permit,
        "forbid" => PolicyEffect::Forbid,
        other => return Err(stored(format!("effect {other:?}"))),
    };
    let action = match r.get::<String, _>("action").as_str() {
        "take" => PolicyAction::Take,
        "obey" => PolicyAction::Obey,
        other => return Err(stored(format!("action {other:?}"))),
    };
    Ok(Policy {
        id: Id::from_uuid(IdKind::Policy, r.get("id")).map_err(stored)?,
        version: u64::try_from(r.get::<i64, _>("version")).unwrap_or(0),
        source: r.get("source"),
        effect,
        action,
        path: if key.is_empty() {
            None
        } else {
            Some(key.parse().map_err(stored)?)
        },
        principal: r
            .get::<Option<String>, _>("principal")
            .map(principal)
            .transpose()?,
        written_by: principal(r.get("written_by"))?,
        written_at: Timestamp::new(r.get::<OffsetDateTime, _>("written_at")),
        created_by: principal(r.get("created_by"))?,
        created_at: Timestamp::new(r.get::<OffsetDateTime, _>("created_at")),
        retired_at: r
            .get::<Option<OffsetDateTime>, _>("retired_at")
            .map(Timestamp::new),
        retired_by: r
            .get::<Option<String>, _>("retired_by")
            .map(principal)
            .transpose()?,
        kept_by: r.get("kept_by"),
        history: Vec::new(),
    })
}

/// The principal a vetted scope names, as stored.
pub(super) fn scope_string(scope: &PrincipalScope) -> Option<String> {
    match scope {
        PrincipalScope::Any => None,
        PrincipalScope::Agent(p) | PrincipalScope::Account(p) | PrincipalScope::Team(p) => {
            Some(p.to_string())
        }
    }
}

fn scope_from(s: &str) -> Result<PrincipalScope> {
    let p: Principal = s.parse().map_err(stored)?;
    Ok(match p.kind() {
        PrincipalKind::Agent => PrincipalScope::Agent(p),
        PrincipalKind::Team => PrincipalScope::Team(p),
        PrincipalKind::User | PrincipalKind::Svc => PrincipalScope::Account(p),
        _ => return Err(stored(format!("a policy scoped to {p}"))),
    })
}

fn effect_str(e: Effect) -> &'static str {
    match e {
        Effect::Permit => "permit",
        Effect::Forbid => "forbid",
    }
}

fn action_str(a: Act) -> &'static str {
    match a {
        Act::Take => "take",
        Act::Obey => "obey",
    }
}

/// Every version of the policies in `out`, newest first, set on each.
async fn add_history(conn: &mut PgConnection, out: &mut [Policy]) -> Result<()> {
    let ids: Vec<Uuid> = out.iter().map(|p| p.id.uuid()).collect();
    let rows = sqlx::query(
        "select id, version, source, by, at from policy_versions
         where id = any($1) order by id, version desc",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    let mut by_id: HashMap<Uuid, Vec<PolicyVersion>> = HashMap::new();
    for r in &rows {
        by_id.entry(r.get("id")).or_default().push(PolicyVersion {
            version: u64::try_from(r.get::<i64, _>("version")).unwrap_or(0),
            source: r.get("source"),
            by: principal(r.get("by"))?,
            at: Timestamp::new(r.get::<OffsetDateTime, _>("at")),
        });
    }
    for p in out {
        p.history = by_id.remove(&p.id.uuid()).unwrap_or_default();
    }
    Ok(())
}

/// A policy at its latest version, retired or not.
pub async fn get(conn: &mut PgConnection, id: Id, history: bool) -> Result<Option<Policy>> {
    let row = sqlx::query(concat!("select ", columns!(), from!(), " where h.id = $1"))
        .bind(id.uuid())
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else { return Ok(None) };
    let mut p = [from_row(&row)?];
    if history {
        add_history(conn, &mut p).await?;
    }
    let [p] = p;
    Ok(Some(p))
}

/// The policies among `ids`, each at its latest version; one query.
pub async fn get_all(conn: &mut PgConnection, ids: &[Id]) -> Result<Vec<Policy>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = ids.iter().map(Id::uuid).collect();
    let rows = sqlx::query(concat!(
        "select ",
        columns!(),
        from!(),
        " where h.id = any($1)"
    ))
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    rows.iter().map(from_row).collect()
}

/// Policies matching `q`, ordered by path then ID. At most 2000 are read;
/// the caller filters what it may see.
pub async fn list(conn: &mut PgConnection, q: &PoliciesQuery) -> Result<Vec<Policy>> {
    let rows = sqlx::query(concat!(
        "select ",
        columns!(),
        from!(),
        " where ($1::text is null or h.index_key = $1 or starts_with(h.index_key, $1 || '/'))
           and ($2::text is null or v.by = $2)
           and ($3 or h.retired_at is null)
         order by h.index_key, h.id limit 2000"
    ))
    .bind(q.under.as_ref().map(ChannelPath::as_str))
    .bind(q.writer.as_ref().map(ToString::to_string))
    .bind(q.retired)
    .fetch_all(&mut *conn)
    .await?;
    let mut out = rows.iter().map(from_row).collect::<Result<Vec<_>>>()?;
    if q.history {
        add_history(conn, &mut out).await?;
    }
    Ok(out)
}

fn locked(tx: &Tx) -> Result<()> {
    if tx.holds(&channel()) {
        Ok(())
    } else {
        Err(Error::internal("a policy write without the policies lock"))
    }
}

async fn event(
    tx: &mut Tx,
    by: &Actor,
    kind: EventKind,
    p: &Policy,
    extra: serde_json::Value,
) -> Result<()> {
    let mut data = json!({
        "version": p.version, "effect": p.effect, "action": p.action,
        "path": p.path, "principal": p.principal,
    });
    if let (Some(d), Some(e)) = (data.as_object_mut(), extra.as_object()) {
        d.extend(e.clone());
    }
    tx.append(NewEvent {
        channel: &channel(),
        kind,
        subject: p.id.to_string(),
        actor: by,
        data,
    })
    .await?;
    Ok(())
}

fn mentions(v: &Vetted) -> Vec<String> {
    v.mentions.iter().map(ToString::to_string).collect()
}

/// Stores a new policy at version 1. The caller vetted `source` into `v`
/// and checked who may write it. `kept_by` is the shorthand's key, for one
/// that a shorthand writes ([`super::kept`]).
pub async fn create(
    tx: &mut Tx,
    by: &Actor,
    v: &Vetted,
    source: &str,
    kept_by: Option<&str>,
) -> Result<Policy> {
    locked(tx)?;
    let id = Uuid::now_v7();
    sqlx::query(
        "insert into policies (id, version, index_key, effect, action, principal, created_by,
             kept_by, mentions)
         values ($1, 1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(v.index_key())
    .bind(effect_str(v.effect))
    .bind(action_str(v.action))
    .bind(scope_string(&v.principal))
    .bind(by.principal.to_string())
    .bind(kept_by)
    .bind(mentions(v))
    .execute(&mut **tx)
    .await?;
    sqlx::query("insert into policy_versions (id, version, source, by) values ($1, 1, $2, $3)")
        .bind(id)
        .bind(source)
        .bind(by.principal.to_string())
        .execute(&mut **tx)
        .await?;
    let p = get(
        tx,
        Id::from_uuid(IdKind::Policy, id).map_err(stored)?,
        false,
    )
    .await?
    .ok_or_else(|| Error::internal("a policy just written is missing"))?;
    event(tx, by, EventKind::PolicyWritten, &p, json!({})).await?;
    Ok(p)
}

/// Stores `source` as the next version of a live policy. The same source
/// as the current version changes nothing. The caller checked that the
/// policy is live, and who may write the old and the new.
pub async fn replace(
    tx: &mut Tx,
    by: &Actor,
    current: &Policy,
    v: &Vetted,
    source: &str,
) -> Result<Policy> {
    locked(tx)?;
    if current.source == source {
        return Ok(current.clone());
    }
    let version = i64::try_from(current.version).unwrap_or(i64::MAX) + 1;
    sqlx::query("insert into policy_versions (id, version, source, by) values ($1, $2, $3, $4)")
        .bind(current.id.uuid())
        .bind(version)
        .bind(source)
        .bind(by.principal.to_string())
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "update policies set version = $2, index_key = $3, effect = $4, action = $5,
             principal = $6, mentions = $7 where id = $1",
    )
    .bind(current.id.uuid())
    .bind(version)
    .bind(v.index_key())
    .bind(effect_str(v.effect))
    .bind(action_str(v.action))
    .bind(scope_string(&v.principal))
    .bind(mentions(v))
    .execute(&mut **tx)
    .await?;
    let p = get(tx, current.id, false)
        .await?
        .ok_or_else(|| Error::internal("a policy just written is missing"))?;
    event(tx, by, EventKind::PolicyWritten, &p, json!({})).await?;
    Ok(p)
}

/// Marks a live policy retired. Its versions stay.
pub async fn retire(
    tx: &mut Tx,
    by: &Actor,
    current: &Policy,
    reason: Option<&str>,
) -> Result<Policy> {
    locked(tx)?;
    sqlx::query(
        "update policies set retired_at = now(), retired_by = $2
         where id = $1 and retired_at is null",
    )
    .bind(current.id.uuid())
    .bind(by.principal.to_string())
    .execute(&mut **tx)
    .await?;
    let p = get(tx, current.id, false)
        .await?
        .ok_or_else(|| Error::internal("a policy just retired is missing"))?;
    event(
        tx,
        by,
        EventKind::PolicyRetired,
        &p,
        json!({ "reason": reason }),
    )
    .await?;
    Ok(p)
}

/// The live policy a shorthand keeps under `key`.
pub async fn live_kept(conn: &mut PgConnection, key: &str) -> Result<Option<Policy>> {
    let row = sqlx::query(concat!(
        "select ",
        columns!(),
        from!(),
        " where h.kept_by = $1 and h.retired_at is null"
    ))
    .bind(key)
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// The live policies whose key starts with `prefix`.
pub async fn live_kept_under(conn: &mut PgConnection, prefix: &str) -> Result<Vec<Policy>> {
    let rows = sqlx::query(concat!(
        "select ",
        columns!(),
        from!(),
        " where starts_with(h.kept_by, $1) and h.retired_at is null order by h.id"
    ))
    .bind(prefix)
    .fetch_all(conn)
    .await?;
    rows.iter().map(from_row).collect()
}

/// The live permits given to `p` alone: scoped to it, or kept under
/// `prefix`.
pub async fn given_to(
    conn: &mut PgConnection,
    p: &Principal,
    prefix: Option<&str>,
) -> Result<Vec<Policy>> {
    let rows = sqlx::query(concat!(
        "select ",
        columns!(),
        from!(),
        " where h.retired_at is null and h.effect = 'permit'
            and (h.principal = $1 or starts_with(h.kept_by, $2)) order by h.id"
    ))
    .bind(p.to_string())
    .bind(prefix)
    .fetch_all(conn)
    .await?;
    rows.iter().map(from_row).collect()
}

/// The live policies kept under `prefix` that name `p`.
pub async fn mentioning(
    conn: &mut PgConnection,
    p: &Principal,
    prefix: &str,
) -> Result<Vec<Policy>> {
    let rows = sqlx::query(concat!(
        "select ",
        columns!(),
        from!(),
        " where h.retired_at is null and h.mentions @> array[$1::text]
            and starts_with(h.kept_by, $2) order by h.id"
    ))
    .bind(p.to_string())
    .bind(prefix)
    .fetch_all(conn)
    .await?;
    rows.iter().map(from_row).collect()
}

/// Whether a live policy names `p`, in its scope or its conditions.
pub async fn is_mentioned(conn: &mut PgConnection, p: &Principal) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "select exists (select from policies
                        where retired_at is null and mentions @> array[$1::text])",
    )
    .bind(p.to_string())
    .fetch_one(conn)
    .await?)
}

/// Works out `mentions` for the policies stored before the column.
pub async fn fill_mentions(tx: &mut Tx) -> Result<()> {
    locked(tx)?;
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "select h.id, v.source from policies h
             join policy_versions v on v.id = h.id and v.version = h.version
         where h.mentions is null",
    )
    .fetch_all(&mut **tx)
    .await?;
    for (id, source) in rows {
        let named = stafet_policy::vet(&source)
            .map(|v| mentions(&v))
            .unwrap_or_default();
        sqlx::query("update policies set mentions = $2 where id = $1")
            .bind(id)
            .bind(named)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// A live policy with what finds it: the key it is stored under and the
/// principal its scope names.
#[derive(Debug, Clone)]
pub struct Relevant {
    pub key: String,
    pub principal: Option<String>,
    pub policy: StoredPolicy,
}

/// The live policies stored under any of `keys` whose scope names one of
/// `who`, or nobody in particular. One query.
pub async fn relevant(
    conn: &mut PgConnection,
    keys: &[String],
    who: &std::collections::BTreeSet<String>,
) -> Result<Vec<Relevant>> {
    let who: Vec<&String> = who.iter().collect();
    scoped(conn, keys, Some(&who)).await
}

async fn scoped(
    conn: &mut PgConnection,
    keys: &[String],
    who: Option<&[&String]>,
) -> Result<Vec<Relevant>> {
    let rows = sqlx::query(
        "select h.id, h.version, h.index_key, h.principal, v.source
         from policies h join policy_versions v on v.id = h.id and v.version = h.version
         where h.retired_at is null and h.index_key = any($1)
           and ($2::text[] is null or h.principal is null or h.principal = any($2))
         order by h.index_key, h.id",
    )
    .bind(keys)
    .bind(who)
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(Relevant {
                key: r.get("index_key"),
                principal: r.get("principal"),
                policy: StoredPolicy {
                    id: Id::from_uuid(IdKind::Policy, r.get("id"))
                        .map_err(stored)?
                        .to_string(),
                    version: u32::try_from(r.get::<i64, _>("version")).unwrap_or(u32::MAX),
                    source: r.get("source"),
                },
            })
        })
        .collect()
}

/// The live policies a decision about a task in `channel` must weigh: those
/// stored under `channel` or any ancestor, and those that name no path.
/// One query. A policy at `payments` is in scope for `payments/refunds`
/// and not for `payments-eu`: keys are whole segments.
pub async fn in_scope(conn: &mut PgConnection, channel: &ChannelPath) -> Result<Vec<StoredPolicy>> {
    let rows = scoped(conn, &stafet_policy::keys_in_scope(channel), None).await?;
    Ok(rows.into_iter().map(|r| r.policy).collect())
}

/// Whom the live `permit`s of `take` in scope for `channel` name: the
/// agents, accounts and teams that may be allowed to take a task there.
/// Candidates only: Cedar has no inverse lookup, so each one is then run
/// through the decision. The always-on default (an agent takes what its
/// owner posted) names nobody and is not here. One query.
pub async fn agents_permitted_under(
    conn: &mut PgConnection,
    channel: &ChannelPath,
) -> Result<Vec<PrincipalScope>> {
    let rows: Vec<Option<String>> = sqlx::query_scalar(
        "select distinct principal from policies
         where retired_at is null and effect = 'permit' and action = 'take'
           and index_key = any($1) and principal is not null
         order by principal",
    )
    .bind(stafet_policy::keys_in_scope(channel))
    .fetch_all(conn)
    .await?;
    rows.into_iter().flatten().map(|s| scope_from(&s)).collect()
}
