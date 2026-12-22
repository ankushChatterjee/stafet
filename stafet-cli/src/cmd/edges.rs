//! The edges: `hook` (outside senders post into a channel) and
//! `subscription` (the board's events to an outside URL). Each shows its
//! signing secret once, when made.

use clap::{Subcommand, ValueEnum};
use serde_json::json;
use stafet_proto::{
    ChannelPath, EventKind, Principal,
    api::edges::{HookMakes, HookScheme, HookSet, PutHook, PutSubscription},
};

use super::identity::show_once;
use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, print_table},
};

#[derive(Subcommand)]
pub enum HookCmd {
    /// Make or change a hook; a new one shows its URL and secret once.
    #[command(
        after_help = "example:\n  stafet hook set alerts --channel ops --makes task --for agent:ops/triage --scheme pagerduty"
    )]
    Set {
        name: String,
        #[arg(long)]
        channel: ChannelPath,
        #[arg(long, value_enum, default_value_t = Makes::Post)]
        makes: Makes,
        /// Who a task it makes is for.
        #[arg(long = "for", value_name = "PRINCIPAL")]
        assignee: Option<Principal>,
        /// Have the agent `--for` names follow what the deliveries say.
        /// Without it, it reads them as data. Its owner's to give.
        #[arg(long, requires = "assignee")]
        instructions: bool,
        #[arg(long = "label", value_name = "KEY=VALUE")]
        labels: Vec<String>,
        /// How senders sign: standard, github, pagerduty or token.
        #[arg(long, value_enum, default_value_t = Scheme::Standard)]
        scheme: Scheme,
    },
    /// List hooks.
    #[command(after_help = "example:\n  stafet hook list")]
    List,
    /// Remove a hook; its URL stops working.
    #[command(after_help = "example:\n  stafet hook remove alerts")]
    Remove { name: String },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Makes {
    Post,
    Task,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Scheme {
    Standard,
    Github,
    Pagerduty,
    Token,
}

#[derive(Subcommand)]
pub enum SubscriptionCmd {
    /// Send events to a URL; a new one shows its signing secret once.
    #[command(
        after_help = "example:\n  stafet subscription set deploys --to https://ci.example.com/stafet --kinds task.completed --under web"
    )]
    Set {
        name: String,
        /// Where to send. Not `--url`, which names the server.
        #[arg(long = "to", value_name = "URL")]
        receiver: String,
        /// Event kinds, comma-separated.
        #[arg(long)]
        kinds: String,
        #[arg(long)]
        under: Option<ChannelPath>,
    },
    /// List subscriptions.
    #[command(after_help = "example:\n  stafet subscription list")]
    List,
    /// Stop sending to a subscription.
    #[command(after_help = "example:\n  stafet subscription remove deploys")]
    Remove { name: String },
}

pub async fn hook(ctx: &Ctx, cmd: HookCmd) -> Result<()> {
    let c = ctx.client()?;
    match cmd {
        HookCmd::Set {
            name,
            channel,
            makes,
            assignee,
            instructions,
            labels,
            scheme,
        } => {
            let h = PutHook {
                channel,
                makes: match makes {
                    Makes::Post => HookMakes::Post,
                    Makes::Task => HookMakes::Task,
                },
                assignee,
                labels: input::labels(&labels)?,
                scheme: match scheme {
                    Scheme::Standard => HookScheme::Standard,
                    Scheme::Github => HookScheme::Github,
                    Scheme::Pagerduty => HookScheme::Pagerduty,
                    Scheme::Token => HookScheme::Token,
                },
                instructions,
            };
            let made = match c.hooks().put(&name, &h).await.doing("set the hook")? {
                HookSet::Created(made) => made,
                HookSet::Changed(hook) => {
                    if ctx.out.json {
                        ctx.out.doc(&json!({ "hook": hook }));
                    } else {
                        println!(
                            "hook {} changed; its URL and secret are as before",
                            hook.name
                        );
                    }
                    return Ok(());
                }
            };
            let url = format!(
                "{}/v1/hooks/{}/deliver",
                c.url().as_str().trim_end_matches('/'),
                made.key
            );
            if !ctx.out.json {
                println!("hook {}  {url}", made.hook.name);
            }
            let doc = json!({ "hook": made.hook, "url": url });
            show_once(ctx, "its signing secret", &made.secret, None, doc)
        }
        HookCmd::List => {
            let all = c.hooks().list().await.doing("list hooks")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.hooks.is_empty() {
                println!("no hooks");
            }
            let rows: Vec<_> = all
                .hooks
                .iter()
                .map(|h| {
                    vec![
                        h.name.to_string(),
                        h.channel.to_string(),
                        format!("{:?}", h.makes).to_lowercase(),
                        format!("{:?}", h.scheme).to_lowercase(),
                        ago(h.updated_at),
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        HookCmd::Remove { name } => {
            c.hooks().delete(&name).await.doing("remove the hook")?;
            removed(ctx, &name);
            if !ctx.out.json {
                println!("ended    every grant, key, token and team place it had");
            }
            Ok(())
        }
    }
}

pub async fn subscription(ctx: &Ctx, cmd: SubscriptionCmd) -> Result<()> {
    let c = ctx.client()?;
    match cmd {
        SubscriptionCmd::Set {
            name,
            receiver: url,
            kinds,
            under,
        } => {
            let kinds = kinds
                .split(',')
                .filter(|k| !k.is_empty())
                .map(|k| {
                    k.parse::<EventKind>()
                        .map_err(|_| Fail::misuse(format!("{k:?} is not an event kind")))
                })
                .collect::<Result<Vec<_>>>()?;
            let s = PutSubscription { url, kinds, under };
            let made = c
                .subscriptions()
                .put(&name, &s)
                .await
                .doing("set the subscription")?;
            match &made.secret {
                Some(secret) => {
                    let doc = json!({ "subscription": made.subscription });
                    show_once(ctx, "its signing secret", secret, None, doc)
                }
                None => {
                    if ctx.out.json {
                        ctx.out.doc(&made);
                    } else {
                        println!("changed  {}", made.subscription.name);
                    }
                    Ok(())
                }
            }
        }
        SubscriptionCmd::List => {
            let all = c.subscriptions().list().await.doing("list subscriptions")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.subscriptions.is_empty() {
                println!("no subscriptions");
            }
            let rows: Vec<_> = all
                .subscriptions
                .iter()
                .map(|s| {
                    let kinds = s
                        .kinds
                        .iter()
                        .map(|k| k.as_str())
                        .collect::<Vec<_>>()
                        .join(",");
                    vec![s.name.clone(), s.url.clone(), kinds, ago(s.updated_at)]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        SubscriptionCmd::Remove { name } => {
            c.subscriptions()
                .delete(&name)
                .await
                .doing("remove the subscription")?;
            removed(ctx, &name);
            Ok(())
        }
    }
}

fn removed(ctx: &Ctx, name: &str) {
    if ctx.out.json {
        ctx.out.doc(&json!({ "removed": name }));
    } else {
        println!("removed  {name}");
    }
}
