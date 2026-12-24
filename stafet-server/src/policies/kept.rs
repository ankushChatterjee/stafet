//! Policies written for people by a shorthand: `takes_from` in an agent's
//! declaration, `stafet join`, and a webhook that names an agent. Each has
//! a key (`policies.kept_by`), and at most one live policy per key, so the
//! shorthand finds the policy it wrote and replaces or retires that one.
//! They go through the same checks and the same store as `POST /policies`.

use sqlx::{PgConnection, Row};
use stafet_kernel::{Actor, Ctx, Error, Result, Tx};
use stafet_policy::{PrincipalScope, Vetted, Writer, may_write, takes_from_policy, vet};
use stafet_proto::{ChannelPath, Principal, PrincipalKind, Resource, Verb, api::policies::Policy};

use super::store;

fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored: {e}"))
}

/// A shorthand that cannot be a policy, such as `takes_from: [everyone]`.
fn unwritable(e: impl std::fmt::Display) -> Error {
    Error::invalid(e.to_string()).with_hint("docs/20_policies.md says what a policy may name")
}

fn takes_from_key(agent: &Principal) -> String {
    format!("takes_from:{agent}")
}

pub fn join_prefix(path: &ChannelPath) -> String {
    format!("join:{path}:")
}

pub fn join_key(path: &ChannelPath, agent: &Principal) -> String {
    format!("{}{agent}", join_prefix(path))
}

/// The prefix of a hook's keys: `hook:NAME:take` and `hook:NAME:obey`.
fn hook_prefix(hook: &Principal) -> String {
    format!("{hook}:")
}

/// `owner`, writing for itself.
fn as_owner(owner: &Principal, by: &Actor) -> Actor {
    Actor {
        principal: owner.clone(),
        via: by.via,
        account: Some(owner.clone()),
        attempt: by.attempt.clone(),
    }
}

/// Makes the live policy of `key` say `source`, once `may` allows it.
/// Nothing is asked and nothing changes when it already does.
pub async fn keep(
    tx: &mut Tx,
    by: &Actor,
    key: &str,
    source: &str,
    may: impl FnOnce(&Vetted) -> Result<()>,
) -> Result<Policy> {
    let current = store::live_kept(tx, key).await?;
    if let Some(p) = current.as_ref().filter(|p| p.source == source) {
        return Ok(p.clone());
    }
    let v = vet(source).map_err(unwritable)?;
    may(&v)?;
    match current {
        Some(p) => store::replace(tx, by, &p, &v, source).await,
        None => store::create(tx, by, &v, source, Some(key)).await,
    }
}

/// Retires the live policy of `key`, if there is one.
pub async fn end(tx: &mut Tx, by: &Actor, key: &str, reason: &str) -> Result<()> {
    if let Some(p) = store::live_kept(tx, key).await? {
        store::retire(tx, by, &p, Some(reason)).await?;
    }
    Ok(())
}

/// The policy a declaration's `takes_from` is: written, replaced, or
/// retired when the list is empty. The agent's owner is its writer.
pub async fn takes_from(
    tx: &mut Tx,
    by: &Actor,
    agent: &Principal,
    owner: &Principal,
    authors: &[Principal],
) -> Result<()> {
    let key = takes_from_key(agent);
    let by = as_owner(owner, by);
    if authors.is_empty() {
        return end(tx, &by, &key, "takes_from is empty").await;
    }
    let source = takes_from_policy(agent, authors).map_err(unwritable)?;
    keep(tx, &by, &key, &source, |v| owner_may(v, owner)).await?;
    Ok(())
}

fn owner_may(v: &Vetted, owner: &Principal) -> Result<()> {
    let w = Writer {
        accounts: vec![owner.clone()],
        ..Writer::default()
    };
    may_write(v, &w, Some(owner)).map_err(Error::forbidden)
}

/// The policies a hook that names `agent` is, once `may` allows each: it
/// takes what the hook posts under `path`, and with `instructions` also
/// obeys it. Others the hook had are retired. `false` when one was not the
/// caller's to write; it is then not there.
pub async fn hook(
    tx: &mut Tx,
    by: &Actor,
    hook: &Principal,
    wanted: Option<(&Principal, &ChannelPath, bool)>,
    may: impl Fn(&Vetted) -> Result<()>,
) -> Result<bool> {
    let sources = match wanted {
        Some((agent, path, instructions)) => {
            stafet_policy::webhook_policies(agent, hook, path, instructions).map_err(unwritable)?
        }
        None => vec![],
    };
    let mut all = true;
    for (i, act) in ["take", "obey"].into_iter().enumerate() {
        let key = format!("{}{act}", hook_prefix(hook));
        let Some(source) = sources.get(i) else {
            end(tx, by, &key, "the hook changed").await?;
            continue;
        };
        let live = store::live_kept(tx, &key).await?;
        if live.is_some_and(|p| p.source == *source) {
            continue;
        }
        if may(&vet(source).map_err(unwritable)?).is_ok() {
            keep(tx, by, &key, source, |_| Ok(())).await?;
        } else {
            end(tx, by, &key, "the hook changed").await?;
            all = false;
        }
    }
    Ok(all)
}

/// Ends what policies give to the name `p`, whose holder is being removed:
/// the permits for it alone, those its hook wrote, and its place in
/// `takes_from` lists. A `forbid` about it, and any other policy that
/// mentions it, stays, and keeps the name in use (`access::names`): made
/// again by anyone but an admin, it would escape the one or gain by the
/// other.
pub async fn release(tx: &mut Tx, by: &Actor, p: &Principal) -> Result<()> {
    let why = format!("{p} was removed");
    let hooks = (p.kind() == PrincipalKind::Hook).then(|| hook_prefix(p));
    for policy in store::given_to(tx, p, hooks.as_deref()).await? {
        store::retire(tx, by, &policy, Some(&why)).await?;
    }
    let lists = store::mentioning(tx, p, "takes_from:").await?;
    for policy in lists {
        let Some(agent) = policy
            .kept_by
            .as_deref()
            .and_then(|k| k.strip_prefix("takes_from:"))
            .and_then(|a| a.parse::<Principal>().ok())
        else {
            continue;
        };
        let row = sqlx::query(
            "select owner, decl -> 'takes_from' as authors from agents where name = $1",
        )
        .bind(agent.to_string())
        .fetch_optional(&mut **tx)
        .await?;
        let Some(row) = row else { continue };
        let owner: Principal = row.get::<String, _>("owner").parse().map_err(stored)?;
        let authors: Vec<Principal> = serde_json::from_value(row.get("authors"))?;
        let named = vet(&policy.source).map(|v| v.mentions).unwrap_or_default();
        let mut listed: Vec<Principal> =
            authors.into_iter().filter(|a| named.contains(a)).collect();
        // Changed by hand since: it says something the list does not.
        if takes_from_policy(&agent, &listed).ok().as_deref() != Some(policy.source.as_str()) {
            continue;
        }
        listed.retain(|a| a != p);
        takes_from(tx, by, &agent, &owner, &listed).await?;
    }
    Ok(())
}

/// Once per database: writes the policies that say what a board made before
/// them already did. An agent's `takes_from`, as far as its `instruct`
/// grants still hold; each `channel_members` row; and a hook's `for`. All
/// in one transaction, under the lock every policy write takes, so copies
/// starting together do it once. Nothing it reads is changed: the last
/// release still runs on it.
pub async fn backfill(ctx: &Ctx) -> Result<()> {
    let channel = store::channel();
    let mut tx = ctx.begin([&channel]).await?;
    let new = sqlx::query(
        "insert into policy_backfills (what) values ('stage 5') on conflict do nothing",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if new == 0 {
        return Ok(());
    }
    store::fill_mentions(&mut tx).await?;
    let system = Actor::system();
    let (mut lists, mut joins, mut hooks) = (0, 0, 0);

    let rows = sqlx::query(
        "select a.name, a.owner, a.decl -> 'takes_from' as authors,
                array(select g.principal from grants g
                      where g.verb = 'instruct' and g.resource = a.name) as granted
         from agents a where jsonb_array_length(coalesce(a.decl -> 'takes_from', '[]')) > 0
         order by a.name",
    )
    .fetch_all(&mut *tx)
    .await?;
    for r in rows {
        let agent: Principal = r.get::<String, _>("name").parse().map_err(stored)?;
        let owner: Principal = r.get::<String, _>("owner").parse().map_err(stored)?;
        let granted: Vec<String> = r.get("granted");
        let authors: Vec<Principal> = serde_json::from_value(r.get("authors"))?;
        // A name removed since took its grant with it.
        let authors: Vec<Principal> = authors
            .into_iter()
            .filter(|a| granted.contains(&a.to_string()))
            .collect();
        if authors.is_empty() {
            continue;
        }
        if !owner.is_account() {
            tracing::warn!(%agent, %owner, "no account owns it, so its takes_from is not a policy; apply it again");
            continue;
        }
        let by = as_owner(&owner, &system);
        let source = if authors.iter().any(|a| a.kind() == PrincipalKind::Everyone) {
            // No longer a list anyone can apply, but what this board does.
            anyone_policy(&agent)
        } else {
            takes_from_policy(&agent, &authors).map_err(stored)?
        };
        match keep(&mut tx, &by, &takes_from_key(&agent), &source, |v| {
            owner_may(v, &owner)
        })
        .await
        {
            Ok(_) => lists += 1,
            Err(e) => {
                tracing::warn!(%agent, error = %e, "its takes_from is not a policy; apply it again")
            }
        }
    }

    // A member removed from the directory since is not one any more, even
    // if its name was registered again.
    let rows = sqlx::query(
        "select m.channel, m.agent, a.owner from channel_members m join agents a on a.name = m.agent
         where not exists (select from events e where e.channel = $1 and e.kind = 'agent.removed'
                             and e.subject = m.agent and e.at > m.at)
         order by m.channel, m.agent",
    )
    .bind(crate::directory::CHANNEL)
    .fetch_all(&mut *tx)
    .await?;
    for r in rows {
        let agent: Principal = r.get::<String, _>("agent").parse().map_err(stored)?;
        let owner: Principal = r.get::<String, _>("owner").parse().map_err(stored)?;
        let path: ChannelPath = r.get::<String, _>("channel").parse().map_err(stored)?;
        if !owner.is_account() {
            continue;
        }
        let source = stafet_policy::join_policy(&agent, &path).map_err(stored)?;
        let by = as_owner(&owner, &system);
        keep(&mut tx, &by, &join_key(&path, &agent), &source, |v| {
            owner_may(v, &owner)
        })
        .await?;
        joins += 1;
    }

    let rows = sqlx::query(
        "select h.name, h.channel, h.assignee, h.created_by, a.owner
         from hooks h join agents a on a.name = h.assignee where h.makes = 'task' order by h.name",
    )
    .fetch_all(&mut *tx)
    .await?;
    for r in rows {
        let agent: Principal = r.get::<String, _>("assignee").parse().map_err(stored)?;
        let owner: Principal = r.get::<String, _>("owner").parse().map_err(stored)?;
        let maker: Principal = r.get::<String, _>("created_by").parse().map_err(stored)?;
        let path: ChannelPath = r.get::<String, _>("channel").parse().map_err(stored)?;
        let name = Principal::hook(&r.get::<String, _>("name")).map_err(stored)?;
        // What a delivery checked until now.
        let instructs = stafet_kernel::Policy::load_own(&mut tx, &maker)
            .await?
            .can(Verb::Instruct, &Resource::agent(&agent)?)
            .allowed;
        if instructs && owner.is_account() {
            let by = as_owner(&owner, &system);
            hook(&mut tx, &by, &name, Some((&agent, &path, false)), |v| {
                owner_may(v, &owner)
            })
            .await?;
            hooks += 1;
        }
    }

    let by_hand: i64 = sqlx::query_scalar(
        "select count(*) from grants where verb = 'instruct'
           and created_by <> 'directory' and created_by not like 'join:%'",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if lists + joins + hooks > 0 {
        tracing::info!(
            lists,
            joins,
            hooks,
            "wrote what agents already took as policies"
        );
    }
    if by_hand > 0 {
        tracing::warn!(
            by_hand,
            "instruct grants written by hand are not read any more; their agents' owners write policies instead"
        );
    }
    Ok(())
}

/// What `takes_from: [everyone]` said.
fn anyone_policy(agent: &Principal) -> String {
    // `takes_from_policy` escapes the name; its condition is dropped.
    let one = takes_from_policy(agent, std::slice::from_ref(agent)).unwrap_or_default();
    let scope = one.split("\nwhen {").next().unwrap_or_default();
    format!("{scope};")
}

/// The agent a vetted policy's `principal == Agent` scope names.
pub fn agent_of(v: &Vetted) -> Option<&Principal> {
    match &v.principal {
        PrincipalScope::Agent(a) => Some(a),
        _ => None,
    }
}

/// The agents joined to `path` itself, oldest first: whom, by whom, when,
/// and the policy that is the join.
pub async fn joined(
    conn: &mut PgConnection,
    path: &ChannelPath,
) -> Result<Vec<stafet_proto::api::log::Member>> {
    let prefix = join_prefix(path);
    let mut out: Vec<_> = store::live_kept_under(conn, &prefix)
        .await?
        .iter()
        .filter_map(|p| member(&prefix, p))
        .collect();
    out.sort_by_key(|m| (m.at, m.agent.clone()));
    Ok(out)
}

pub fn member(prefix: &str, p: &Policy) -> Option<stafet_proto::api::log::Member> {
    Some(stafet_proto::api::log::Member {
        agent: p.kept_by.as_deref()?.strip_prefix(prefix)?.parse().ok()?,
        by: p.created_by.clone(),
        at: p.created_at,
        policy: p.id,
    })
}
