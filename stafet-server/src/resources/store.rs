use std::collections::BTreeMap;

use serde_json::{Value, json};
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_kernel::{Caller, Error, NewEvent, Result, Tx};
use stafet_proto::{
    ChannelPath, EventKind, Timestamp, Verb,
    resources::{
        MAX_RESOURCES, Object, Patch, SetBy, Shared, check, has_secret, merge, moves_secret,
        variable,
    },
};
use uuid::Uuid;

use crate::log;

struct Set {
    object: Object,
    secret: Option<Uuid>,
    from: SetBy,
}

fn read(r: &PgRow) -> Result<(String, Set)> {
    let row = Set {
        object: serde_json::from_value(r.get("object"))?,
        secret: r.get("secret"),
        from: SetBy {
            channel: r.get::<String, _>("channel").parse()?,
            by: r.get::<String, _>("set_by").parse()?,
            at: Timestamp::new(r.get("set_at")),
        },
    };
    Ok((r.get("name"), row))
}

/// What applies in `channel`: for each name, the nearest channel's.
async fn rows(conn: &mut PgConnection, channel: &ChannelPath) -> Result<BTreeMap<String, Set>> {
    let paths: Vec<String> = channel
        .ancestors_and_self()
        .map(|c| c.to_string())
        .collect();
    sqlx::query(
        "select distinct on (name) channel, name, object, secret, set_by, set_at
         from channel_resources where channel = any($1) order by name, length(channel) desc",
    )
    .bind(&paths)
    .fetch_all(conn)
    .await?
    .iter()
    .map(read)
    .collect()
}

pub async fn all(conn: &mut PgConnection, channel: &ChannelPath) -> Result<Shared> {
    let mut out = Shared::default();
    for (name, r) in rows(conn, channel).await? {
        out.resources.insert(name.clone(), r.object);
        out.from.insert(name, r.from);
    }
    Ok(out)
}

/// The secrets of what applies in `channel`, each with its object and its
/// place in the credential store.
pub async fn secrets(
    conn: &mut PgConnection,
    channel: &ChannelPath,
) -> Result<BTreeMap<String, (Object, Uuid)>> {
    Ok(rows(conn, channel)
        .await?
        .into_iter()
        .filter_map(|(name, r)| Some((name, (r.object, r.secret?))))
        .collect())
}

/// Merges `patch` into what `channel` itself shares; `tx` holds its lock.
/// Anyone may add a name. What another set, here or above, is changed by
/// whoever manages the channel. Answers the place of each secret given.
pub(crate) async fn change(
    tx: &mut Tx,
    caller: &Caller,
    channel: &ChannelPath,
    patch: &Patch,
) -> Result<Vec<(String, Uuid)>> {
    log::store::refuse_closed(tx, channel).await?;
    let manages = caller.can_on_channel(Verb::Manage, channel);
    let mut now = rows(tx, channel).await?;
    let mut given = vec![];
    let mut changed = serde_json::Map::new();
    for (name, p) in patch {
        let old = now.get(name);
        if let Some(o) = old
            && o.from.by != caller.principal
            && !manages
        {
            return Err(Error::forbidden(format!(
                "{name} is set by {} in {}",
                o.from.by, o.from.channel
            ))
            .with_hint("whoever set it, or manages this channel, changes it"));
        }
        // Both would be one variable to the agent, so the second would
        // stand in for the first.
        if let Some(twin) = now
            .keys()
            .find(|n| *n != name && variable(n) == variable(name))
        {
            return Err(Error::invalid(format!("{name} is too like {twin}")));
        }
        let own = old.filter(|o| o.from.channel == *channel);
        let Some(p) = p else {
            let Some(own) = own else { continue };
            drop_secret(tx, own.secret).await?;
            sqlx::query("delete from channel_resources where channel = $1 and name = $2")
                .bind(channel.as_str())
                .bind(name)
                .execute(&mut **tx)
                .await?;
            changed.insert(name.clone(), Value::Null);
            now.remove(name);
            continue;
        };
        let was = own.map(|o| o.object.clone()).unwrap_or_default();
        let mut object = was.clone();
        merge(&mut object, p);
        check(name, &object)?;
        let gives = has_secret(p);
        if !gives && object == was {
            continue;
        }
        let moved = moves_secret(&was, &object);
        if has_secret(&object) && moved && !gives {
            return Err(Error::invalid(format!(
                "resource {name}: give its secret again to change where it goes"
            )));
        }
        let held = own.and_then(|o| o.secret);
        // A new place, so a value kept for the old url is never read for
        // the new one while its own is on the way.
        let secret = match held {
            Some(id) if has_secret(&object) && !moved => Some(id),
            _ => gives.then(Uuid::new_v4),
        };
        if secret != held {
            drop_secret(tx, held).await?;
        }
        if gives && let Some(id) = secret {
            given.push((name.clone(), id));
        }
        let at = sqlx::query(
            "insert into channel_resources (channel, name, object, secret, set_by)
             values ($1, $2, $3, $4, $5)
             on conflict (channel, name) do update
                 set object = $3, secret = $4, set_by = $5, set_at = now()
             returning set_at",
        )
        .bind(channel.as_str())
        .bind(name)
        .bind(Value::Object(object.clone()))
        .bind(secret)
        .bind(caller.principal.to_string())
        .fetch_one(&mut **tx)
        .await?;
        changed.insert(name.clone(), Value::Object(object.clone()));
        let from = SetBy {
            channel: channel.clone(),
            by: caller.principal.clone(),
            at: Timestamp::new(at.get("set_at")),
        };
        now.insert(
            name.clone(),
            Set {
                object,
                secret,
                from,
            },
        );
    }
    if now.values().filter(|r| r.from.channel == *channel).count() > MAX_RESOURCES {
        return Err(Error::invalid(format!(
            "a channel shares at most {MAX_RESOURCES} resources"
        )));
    }
    if !changed.is_empty() {
        tx.append(NewEvent {
            channel,
            kind: EventKind::ChannelResourcesSet,
            subject: channel.to_string(),
            actor: &caller.actor(),
            data: json!(changed),
        })
        .await?;
    }
    Ok(given)
}

/// Forgets what `channel` and all under it share, as it closes.
pub async fn forget(conn: &mut PgConnection, channel: &ChannelPath) -> Result<()> {
    sqlx::query(
        "with gone as (delete from channel_resources
                       where channel = $1 or starts_with(channel, $1 || '/') returning secret)
         insert into removed_credentials (id) select secret from gone where secret is not null",
    )
    .bind(channel.as_str())
    .execute(conn)
    .await?;
    Ok(())
}

/// Leaves word for the server that runs the store to remove the value.
async fn drop_secret(conn: &mut PgConnection, id: Option<Uuid>) -> Result<()> {
    if let Some(id) = id {
        sqlx::query("insert into removed_credentials (id) values ($1)")
            .bind(id)
            .execute(conn)
            .await?;
    }
    Ok(())
}
