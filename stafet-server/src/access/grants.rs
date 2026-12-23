//! Grants and teams as functions other features call inside their own
//! transactions.

use sqlx::{PgConnection, Row};
use stafet_kernel::{ADMIN_TEAM, Error, Result};
use stafet_proto::{
    Principal, PrincipalKind, Resource, Verb,
    api::access::{Grant, Team},
};

/// Refuses a grant an agent or a hook may not hold (`read`, `post`,
/// `label` and `manage` go to accounts, teams and `everyone`), and any new
/// `instruct`, which policies replaced.
fn may_hold(g: &Grant) -> Result<()> {
    stafet_core::may_hold(&g.principal, g.verb).map_err(|why| {
        Error::invalid(why).with_hint(if g.verb == Verb::Instruct {
            "the agent's owner says whose tasks it takes: takes_from in its agent.yaml, \
             `stafet join`, or a policy (docs/20_policies.md)"
        } else {
            "grant it to the agent's owner account, a team or everyone: an agent acts with \
             its owner's rights"
        })
    })
}

/// Adds or replaces a grant.
pub async fn put(conn: &mut PgConnection, g: &Grant, by: &Principal) -> Result<()> {
    may_hold(g)?;
    sqlx::query(
        "insert into grants (principal, verb, resource, created_by)
         values ($1, $2, $3, $4)
         on conflict (principal, verb, resource)
         do update set created_by = excluded.created_by",
    )
    .bind(g.principal.to_string())
    .bind(g.verb.as_str())
    .bind(g.resource.to_string())
    .bind(by.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

/// Removes a grant; true if there was one.
pub async fn delete(conn: &mut PgConnection, g: &Grant) -> Result<bool> {
    let n = sqlx::query("delete from grants where principal = $1 and verb = $2 and resource = $3")
        .bind(g.principal.to_string())
        .bind(g.verb.as_str())
        .bind(g.resource.to_string())
        .execute(conn)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Adds a grant that `writer` keeps, unless the same grant is already
/// there: one written by hand stays as it is. True if added. `writer` is
/// not a principal, so no caller can write a grant that looks like its.
pub async fn add_kept(conn: &mut PgConnection, g: &Grant, writer: &str) -> Result<bool> {
    may_hold(g)?;
    let n = sqlx::query(
        "insert into grants (principal, verb, resource, created_by) values ($1, $2, $3, $4)
         on conflict do nothing",
    )
    .bind(g.principal.to_string())
    .bind(g.verb.as_str())
    .bind(g.resource.to_string())
    .bind(writer)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Removes the grants of `verb` on `resource` that `writer` wrote, except
/// those to a principal in `keep`. Grants written by anyone else stay.
pub async fn remove_kept(
    conn: &mut PgConnection,
    verb: Verb,
    resource: &Resource,
    writer: &str,
    keep: &[Principal],
) -> Result<u64> {
    let keep: Vec<String> = keep.iter().map(ToString::to_string).collect();
    Ok(sqlx::query(
        "delete from grants where verb = $1 and resource = $2 and created_by = $3
           and principal <> all($4)",
    )
    .bind(verb.as_str())
    .bind(resource.to_string())
    .bind(writer)
    .bind(&keep)
    .execute(conn)
    .await?
    .rows_affected())
}

/// Grants on `resource` or anything under it (`channel:web/*`: only what is
/// under it), and to `principal`.
pub async fn list(
    conn: &mut PgConnection,
    resource: Option<&Resource>,
    principal: Option<&Principal>,
) -> Result<Vec<Grant>> {
    let (under, itself) = match resource {
        Some(Resource::Below(c)) => (Some(format!("channel:{c}")), false),
        r => (r.map(ToString::to_string), true),
    };
    let rows = sqlx::query(
        "select principal, verb, resource from grants
         -- `host` and `use` grants, and anything on a secret, are unused
         -- since the identity rework: the rows stay and are ignored.
         where verb not in ('host', 'use') and resource not like 'secret:%'
           and ($1::text is null or ($3 and resource = $1) or starts_with(resource, $1 || '/'))
           and ($2::text is null or principal = $2)
         order by resource, principal, verb",
    )
    .bind(under)
    .bind(principal.map(ToString::to_string))
    .bind(itself)
    .fetch_all(conn)
    .await?;
    rows.iter().map(grant).collect()
}

fn grant(r: &sqlx::postgres::PgRow) -> Result<Grant> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored grant: {e}"));
    Ok(Grant {
        principal: r.get::<String, _>("principal").parse().map_err(bad)?,
        verb: r.get::<String, _>("verb").parse().map_err(bad)?,
        resource: r.get::<String, _>("resource").parse().map_err(bad)?,
    })
}

/// Replaces a team's members.
pub async fn put_team(conn: &mut PgConnection, team: &Team) -> Result<()> {
    if team.name.kind() != PrincipalKind::Team {
        return Err(Error::invalid(format!("{} is not a team", team.name)));
    }
    if let Some(m) = team
        .members
        .iter()
        .find(|m| m.kind() == PrincipalKind::Team)
    {
        return Err(Error::invalid(format!("{m} is a team; teams do not nest")));
    }
    let name = team.name.name();
    sqlx::query(
        "insert into teams (name, idp_group) values ($1, $2)
         on conflict (name) do update set idp_group = excluded.idp_group, updated_at = now()",
    )
    .bind(name)
    .bind(&team.idp_group)
    .execute(&mut *conn)
    .await?;
    let members: Vec<String> = team.members.iter().map(ToString::to_string).collect();
    sqlx::query("delete from team_members where team = $1 and member <> all($2)")
        .bind(name)
        .bind(&members)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "insert into team_members (team, member) select $1, unnest($2::text[])
         on conflict do nothing",
    )
    .bind(name)
    .bind(&members)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn team(conn: &mut PgConnection, name: &str) -> Result<Option<Team>> {
    let row = sqlx::query(
        "select t.name, t.idp_group,
            array(select member from team_members m where m.team = t.name order by member) as members
         from teams t where t.name = $1",
    )
    .bind(name)
    .fetch_optional(conn)
    .await?;
    row.map(|r| team_from(&r)).transpose()
}

pub async fn teams(conn: &mut PgConnection) -> Result<Vec<Team>> {
    let rows = sqlx::query(
        "select t.name, t.idp_group,
            array(select member from team_members m where m.team = t.name order by member) as members
         from teams t order by t.name",
    )
    .fetch_all(conn)
    .await?;
    rows.iter().map(team_from).collect()
}

fn team_from(r: &sqlx::postgres::PgRow) -> Result<Team> {
    let bad = |e: stafet_proto::Invalid| Error::internal(format!("stored team: {e}"));
    Ok(Team {
        name: Principal::team(&r.get::<String, _>("name")).map_err(bad)?,
        idp_group: r.get("idp_group"),
        members: r
            .get::<Vec<String>, _>("members")
            .into_iter()
            .map(|m| m.parse())
            .collect::<Result<_, _>>()
            .map_err(bad)?,
    })
}

/// The admin team, made empty on first start; true if this call made it.
pub(crate) async fn create_admin_team(conn: &mut PgConnection) -> Result<bool> {
    let made = sqlx::query("insert into teams (name) values ($1) on conflict do nothing")
        .bind(ADMIN_TEAM)
        .execute(conn)
        .await?
        .rows_affected();
    Ok(made == 1)
}

/// Makes `member`'s place in teams tied to a provider's group match the
/// groups its latest ID token named. Teams without a group are untouched.
pub async fn sync_idp_groups(
    conn: &mut PgConnection,
    member: &Principal,
    groups: &[String],
) -> Result<()> {
    sqlx::query(
        "insert into team_members (team, member)
         select name, $1 from teams where idp_group = any($2)
         on conflict do nothing",
    )
    .bind(member.to_string())
    .bind(groups)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "delete from team_members where member = $1 and team in (
             select name from teams where idp_group is not null and idp_group <> all($2))",
    )
    .bind(member.to_string())
    .bind(groups)
    .execute(conn)
    .await?;
    Ok(())
}
