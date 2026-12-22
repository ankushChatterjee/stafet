//! Names are claims. An agent or a hook names itself, and a service account is
//! made by name, so making one
//! under a name that something already refers to would inherit what was
//! given to that name: its grants, its keys, its place in teams, what
//! policies say of it. One rule
//! for all of them: a name nothing refers to may be taken by whoever may make
//! such a thing; any other needs an admin. Removing one ends everything
//! given to it, so a name registered again starts clean.

use stafet_kernel::{Actor, Caller, Error, Result, Tx};
use stafet_proto::{Principal, PrincipalKind, Resource, Verb};

use super::tokens;

/// The helper's own agents: always an admin's to make.
pub const RESERVED: [&str; 3] = ["open", "ranker", "sender"];

/// The resource that is `p` itself, for the grants made on it.
fn resource(p: &Principal) -> Option<String> {
    match p.kind() {
        PrincipalKind::Agent => Some(Resource::Agent(p.name().to_owned()).to_string()),
        PrincipalKind::Svc => Some(Resource::Svc(p.name().to_owned()).to_string()),
        _ => None,
    }
}

/// True only if nothing refers to `p`: no grant to it or on it, no live
/// token of it, no key, trust rule or team membership, and no policy that
/// names it. (`instruct` grants give nothing any more.) The
/// caller holds `p`'s lock (`ctx.begin_for([p], ..)`), as every write that
/// makes it does, so the answer holds until it commits.
pub async fn unclaimed(tx: &mut Tx, p: &Principal) -> Result<bool> {
    if !tx.holds_agent(p) {
        return Err(Error::internal(format!(
            "names::unclaimed({p}) without its lock"
        )));
    }
    let used: bool = sqlx::query_scalar(
        "select exists (select 1 from grants
                            where (principal = $1 or resource = $2) and verb <> 'instruct')
             or exists (select 1 from tokens where principal = $1
                            and revoked_at is null and expires_at > now())
             or exists (select 1 from team_members where member = $1)",
    )
    .bind(p.to_string())
    .bind(resource(p))
    .fetch_one(&mut **tx)
    .await?;
    Ok(!used
        && !crate::identity::names(tx, p).await?
        && !crate::policies::is_mentioned(tx, p).await?)
}

/// Refuses to make `p` unless its name is free, or the caller is an admin
/// (or, for an agent, manages it). Call it only when `p` does not exist.
pub async fn require_free(tx: &mut Tx, caller: &Caller, p: &Principal) -> Result<()> {
    let privileged = caller.attempt.is_none()
        && match p.kind() {
            PrincipalKind::Agent => caller.can(Verb::Manage, &Resource::agent(p)?),
            _ => caller.is_admin(),
        };
    if privileged {
        return Ok(());
    }
    if p.kind() == PrincipalKind::Agent && RESERVED.contains(&p.name()) {
        return Err(
            Error::forbidden(format!("{p} is the helper's; only an admin makes it"))
                .with_hint("ask an admin"),
        );
    }
    if !unclaimed(tx, p).await? {
        return Err(Error::forbidden(format!(
            "{p} is not registered, but the name is already in use"
        ))
        .with_hint("pick another name, or ask an admin, who may take it over"));
    }
    Ok(())
}

/// Ends everything given to `p`, in the caller's transaction: its tokens,
/// its key, trust rules, team memberships, the credentials it keeps or was
/// given,
/// every grant to it or on it, and the permits given to it alone
/// ([`crate::policies::kept::release`]). Audits and history stay. `tx`
/// holds the policies' channel.
pub async fn release(tx: &mut Tx, by: &Actor, p: &Principal) -> Result<()> {
    crate::policies::kept::release(tx, by, p).await?;
    tokens::revoke_principal(tx, p).await?;
    crate::identity::forget(tx, p).await?;
    crate::credentials::release(tx, p).await?;
    sqlx::query("delete from team_members where member = $1")
        .bind(p.to_string())
        .execute(&mut **tx)
        .await?;
    sqlx::query("delete from grants where principal = $1 or resource = $2")
        .bind(p.to_string())
        .bind(resource(p))
        .execute(&mut **tx)
        .await?;
    Ok(())
}
