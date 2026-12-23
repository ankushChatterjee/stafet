//! `resource`: what a channel shares, a map from a name to an object, and
//! the audit of its secrets' use. A secret's value goes from here to the
//! store and from there to a runner, never through the board.

use std::{collections::BTreeMap, path::Path};

use clap::Subcommand;
use serde_json::Value;
use stafet_proto::{
    ChannelPath, Id, Principal,
    api::{Redacted, credentials::UsesQuery},
    resources::{Object, Patch, SetBy},
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, print_table},
};

#[derive(Subcommand)]
pub enum ResourceCmd {
    /// Share something in a channel, or change it: a repo, an API, a
    /// database, anything. Every agent that works there, or in a channel
    /// below, is told of it with its task.
    ///
    /// Fields are yours to name; `FIELD=` removes one. Three mean something
    /// to Stafet. `secret=@FILE` (`@-` is stdin) is a token: it goes to the
    /// credential store, and is sent only to `url` and below it. git just
    /// works. `methods=[\"GET\"]` limits it to those. `expose=true` gives
    /// the agent the value itself, for what is not HTTPS.
    #[command(
        after_help = "examples:\n  stafet resource set swarms/shop repo url=https://github.com/acme/shop secret=@token\n  stafet resource set swarms/shop staging url=https://staging.acme.com about='reset it with POST /reset'\n  stafet resource set swarms/shop db url=postgres://db.acme.com/shop expose=true secret=@- < password\n  stafet resource set swarms/shop repo secret=@new-token"
    )]
    Set {
        channel: ChannelPath,
        name: String,
        #[arg(required = true, value_name = "FIELD=VALUE")]
        fields: Vec<String>,
    },
    /// List what a channel shares, that of the channels above it included.
    /// Never a secret's value.
    #[command(after_help = "example:\n  stafet resource list swarms/shop")]
    List { channel: ChannelPath },
    /// Stop sharing it, and remove its secret from the store.
    #[command(after_help = "example:\n  stafet resource remove swarms/shop repo")]
    Remove { channel: ChannelPath, name: String },
    /// Read who used which secret, newest first: the agent, the account,
    /// the request, and whether the proxy allowed it. Yours, a service
    /// account you manage (--account), or anyone's if you are an admin.
    #[command(
        after_help = "examples:\n  stafet resource uses\n  stafet resource uses --account svc:ci --name repo --limit 50"
    )]
    Uses {
        /// Whose runners' uses to read; yours when left out (an admin's:
        /// everyone's).
        #[arg(long)]
        account: Option<Principal>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        agent: Option<Principal>,
        #[arg(long)]
        task: Option<String>,
        /// At most this many, 1 to 1000 (the default is 100).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1000))]
        limit: Option<u32>,
    },
}

pub async fn run(ctx: &Ctx, cmd: ResourceCmd) -> Result<()> {
    match cmd {
        ResourceCmd::Set {
            channel,
            name,
            fields,
        } => {
            let (object, secret) = parse(&name, &fields)?;
            let patch = Patch::from([(name.clone(), Some(object))]);
            let secrets: BTreeMap<_, _> = secret.map(|s| (name.clone(), s)).into_iter().collect();
            let got = ctx
                .client()?
                .log()
                .share(&channel, &patch, &secrets)
                .await
                .doing("share it")?;
            if ctx.out.json {
                ctx.out.doc(&got);
            } else {
                println!("shared  {name} in #{channel}");
            }
            Ok(())
        }
        ResourceCmd::List { channel } => list(ctx, &channel).await,
        ResourceCmd::Remove { channel, name } => {
            let client = ctx.client()?;
            let now = client.log().resources(&channel).await;
            let now = now.doing("read what is shared")?;
            match now.from.get(&name) {
                Some(SetBy { channel: at, .. }) if *at == channel => {}
                Some(SetBy { channel: at, .. }) => {
                    return Err(Fail::misuse(format!("{name} is shared in #{at}"))
                        .way(format!("stafet resource remove {at} {name}")));
                }
                None => {
                    return Err(Fail::misuse(format!("#{channel} shares no {name}")));
                }
            }
            let patch = Patch::from([(name.clone(), None)]);
            let got = client.log().share(&channel, &patch, &BTreeMap::new()).await;
            let got = got.doing("stop sharing it")?;
            if ctx.out.json {
                ctx.out.doc(&got);
            } else {
                println!("removed  {name} from #{channel}");
            }
            Ok(())
        }
        ResourceCmd::Uses {
            account,
            name,
            agent,
            task,
            limit,
        } => uses(ctx, account, name, agent, task, limit).await,
    }
}

/// `FIELD=VALUE` pairs as a merge patch, and the secret's value apart.
fn parse(name: &str, fields: &[String]) -> Result<(Object, Option<Redacted>)> {
    let mut object = Object::new();
    let mut secret = None;
    for f in fields {
        let Some((k, v)) = f.split_once('=') else {
            // Not quoted: it may be a value.
            return Err(Fail::misuse(format!(
                "{name}: write each field as FIELD=VALUE"
            )));
        };
        let v = match v {
            "" => Value::Null,
            v if k == "secret" => {
                let Some(from) = v.strip_prefix('@') else {
                    return Err(Fail::misuse(
                        "a secret is not given on the command line, where others can see it",
                    )
                    .way(format!(
                        "secret=@FILE, or secret=@- to read it from stdin; {name} is unchanged"
                    )));
                };
                secret = Some(input::secret(Some(Path::new(from)), "")?);
                continue;
            }
            "true" => true.into(),
            "false" => false.into(),
            v if v.starts_with(['[', '{']) => serde_json::from_str(v)
                .map_err(|e| Fail::misuse(format!("{k} is not valid JSON: {e}")))?,
            v => v.into(),
        };
        object.insert(k.to_owned(), v);
    }
    Ok((object, secret))
}

async fn list(ctx: &Ctx, channel: &ChannelPath) -> Result<()> {
    let got = ctx.client()?.log().resources(channel).await;
    let got = got.doing("read what is shared")?;
    if ctx.out.json {
        ctx.out.doc(&got);
        return Ok(());
    }
    if got.resources.is_empty() {
        println!("nothing is shared in #{channel}");
        return Ok(());
    }
    let rows: Vec<_> = got
        .resources
        .into_iter()
        .map(|(name, object)| {
            let (at, by, when) = got.from.get(&name).map_or_else(Default::default, |f| {
                (format!("#{}", f.channel), f.by.to_string(), ago(f.at))
            });
            vec![name, Value::Object(object).to_string(), at, by, when]
        })
        .collect();
    print_table(&rows);
    Ok(())
}

async fn uses(
    ctx: &Ctx,
    account: Option<Principal>,
    credential: Option<String>,
    agent: Option<Principal>,
    task: Option<String>,
    limit: Option<u32>,
) -> Result<()> {
    let task = task
        .map(|t| Id::parse_as(stafet_proto::IdKind::Message, &t))
        .transpose()
        .map_err(|e| Fail::misuse(format!("--task: {e}")))?;
    let q = UsesQuery {
        account,
        credential,
        agent,
        task,
        limit,
    };
    let got = ctx
        .client()?
        .credentials()
        .uses(&q)
        .await
        .doing("read the audit")?;
    if ctx.out.json {
        ctx.out.doc(&got);
        return Ok(());
    }
    if got.uses.is_empty() {
        println!("no uses");
        return Ok(());
    }
    let rows: Vec<_> = got
        .uses
        .iter()
        .map(|u| {
            vec![
                ago(u.at),
                u.credential.clone(),
                u.agent.to_string(),
                u.account.to_string(),
                format!("{} {}{}", u.method, u.host, u.path),
                if u.allowed {
                    "allowed".to_owned()
                } else {
                    format!("refused: {}", u.reason.clone().unwrap_or_default())
                },
                format!("{} #{}", u.task, u.epoch),
            ]
        })
        .collect();
    print_table(&rows);
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn f(s: &[&str]) -> Vec<String> {
        s.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn fields_are_text_unless_they_are_json() {
        let (o, s) = parse(
            "r",
            &f(&[
                "url=https://a.com/?a=b",
                "v=1.10",
                "expose=true",
                "m=[\"GET\"]",
                "gone=",
            ]),
        )
        .unwrap();
        let want = json!({"url": "https://a.com/?a=b", "v": "1.10", "expose": true, "m": ["GET"], "gone": null});
        assert_eq!(Value::Object(o), want);
        assert!(s.is_none());
    }

    #[test]
    fn a_secret_comes_from_a_file_and_is_no_field() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("token");
        std::fs::write(&at, "fake-value\n").unwrap();
        let (o, s) = parse(
            "r",
            &f(&["url=https://a.com", &format!("secret=@{}", at.display())]),
        )
        .unwrap();
        assert!(!o.contains_key("secret"));
        assert!(s.unwrap().expose() == "fake-value");
        for bad in ["secret=fake-value", "fake-value"] {
            let e = parse("r", &f(&[bad])).err().map(|e| format!("{e:?}"));
            assert!(!e.unwrap().contains("fake-value"));
        }
    }
}
