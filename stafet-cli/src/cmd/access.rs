//! Who may do what: `grant`, `revoke`, `grants`, `can`, `team`, `trust`.

use std::collections::BTreeMap;

use clap::{Args, Subcommand};
use serde_json::{Value, json};
use stafet_proto::{
    Principal, Resource, Verb,
    api::{
        access::{DeleteGrant, Grant, GrantsQuery, PutGrant, PutTeam, PutTrustRule},
        authzen::{EvaluationRequest, NewTask, TaskAsked},
        policies::{PolicyAction, Words},
    },
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    out::{ago, pairs, print_table},
};

/// Let a principal do something to a resource.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet grant team:web post channel:web\n  stafet grant svc:lead manage 'channel:swarms/*'\n  stafet grant user:bo manage svc:ci"
)]
pub struct GrantArgs {
    principal: Principal,
    /// read, post, label or manage.
    verb: Verb,
    /// channel:NAME, 'channel:NAME/*' for all below it, 'channel:*', agent:NAME or svc:NAME.
    resource: Resource,
}

/// Take a grant away.
#[derive(Args)]
#[command(after_help = "example:\n  stafet revoke team:web post channel:web")]
pub struct RevokeArgs {
    principal: Principal,
    verb: Verb,
    resource: Resource,
}

/// List grants on a resource or to a principal.
#[derive(Args)]
#[command(after_help = "example:\n  stafet grants --resource channel:web")]
pub struct GrantsArgs {
    #[arg(long)]
    resource: Option<Resource>,
    #[arg(long)]
    principal: Option<Principal>,
}

/// Ask whether you may do something, or an agent of yours may take a task:
/// exit 0 yes, 1 no.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet can post channel:web\n  stafet can take msg_0193… --agent agent:fixer\n  stafet can take channel:web --agent agent:fixer --author user:bo"
)]
pub struct CanArgs {
    /// read, post, label or manage; or take or obey, about an agent.
    #[arg(value_parser = parse_asked)]
    action: Asked,
    /// channel:NAME, 'channel:NAME/*', 'channel:*', agent:NAME or svc:NAME. For take and obey, a
    /// task's ID, or channel:NAME for a task not posted yet.
    resource: String,
    /// For take and obey: which agent. Without it, you, if you are one.
    #[arg(long)]
    agent: Option<Principal>,
    /// For a task not posted yet: who would post it. Without it, you.
    #[arg(long)]
    author: Option<Principal>,
    /// For a task not posted yet: the account that started the work.
    /// Without it, the author's own.
    #[arg(long)]
    origin: Option<Principal>,
}

#[derive(Clone, Copy)]
enum Asked {
    Grant(Verb),
    Policy(PolicyAction),
}

fn parse_asked(s: &str) -> std::result::Result<Asked, String> {
    if let Some(a) = PolicyAction::ALL.into_iter().find(|a| a.as_str() == s) {
        return Ok(Asked::Policy(a));
    }
    s.parse()
        .map(Asked::Grant)
        .map_err(|_| "expected read, post, label, manage, take or obey".into())
}

/// Show a team, or set its members.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet team web\n  stafet team web --member user:ada --member user:grace"
)]
pub struct TeamArgs {
    /// The team's name, without `team:`.
    name: String,
    /// Set the members to these; repeat for more.
    #[arg(long = "member")]
    members: Vec<Principal>,
    /// Members come from this identity provider group as well.
    #[arg(long)]
    idp_group: Option<String>,
}

#[derive(Subcommand)]
pub enum TrustCmd {
    /// Map an outside workload token to a service account.
    #[command(
        after_help = "example:\n  stafet trust set ci --issuer https://token.actions.githubusercontent.com \\\n    --audience stafet --subject 'repo:acme/web:*' --principal svc:ci"
    )]
    Set {
        name: String,
        #[arg(long)]
        issuer: String,
        #[arg(long)]
        audience: String,
        /// Exact, or a prefix ending in `:*` or `/*`.
        #[arg(long)]
        subject: String,
        /// A claim that must equal this JSON value: `ref="refs/heads/main"`.
        #[arg(long = "claim", value_name = "KEY=JSON")]
        claims: Vec<String>,
        #[arg(long)]
        principal: Principal,
    },
    /// Show a trust rule.
    #[command(after_help = "example:\n  stafet trust show ci")]
    Show { name: String },
    /// Remove a trust rule.
    #[command(after_help = "example:\n  stafet trust remove ci")]
    Remove { name: String },
}

pub async fn grant(ctx: &Ctx, a: GrantArgs) -> Result<()> {
    let g = PutGrant {
        principal: a.principal,
        verb: a.verb,
        resource: a.resource,
    };
    let got = ctx.client()?.access().put_grant(&g).await.doing("grant")?;
    if ctx.out.json {
        ctx.out.doc(&got);
    } else {
        println!("granted  {} {} {}", got.principal, got.verb, got.resource);
    }
    Ok(())
}

pub async fn revoke(ctx: &Ctx, a: RevokeArgs) -> Result<()> {
    let g = DeleteGrant {
        principal: a.principal.clone(),
        verb: a.verb,
        resource: a.resource.clone(),
    };
    ctx.client()?
        .access()
        .delete_grant(&g)
        .await
        .doing("revoke the grant")?;
    if ctx.out.json {
        ctx.out.doc(&json!({ "revoked": g }));
    } else {
        println!("revoked  {} {} {}", a.principal, a.verb, a.resource);
    }
    Ok(())
}

fn grant_row(g: &Grant) -> Vec<String> {
    vec![
        g.principal.to_string(),
        g.verb.to_string(),
        g.resource.to_string(),
    ]
}

pub async fn grants(ctx: &Ctx, a: GrantsArgs) -> Result<()> {
    let q = GrantsQuery {
        resource: a.resource,
        principal: a.principal,
    };
    let all = ctx
        .client()?
        .access()
        .grants(&q)
        .await
        .doing("list grants")?;
    if ctx.out.json {
        ctx.out.doc(&all);
        return Ok(());
    }
    if all.grants.is_empty() {
        println!("no grants");
    }
    let rows: Vec<_> = all.grants.iter().map(grant_row).collect();
    print_table(&rows);
    Ok(())
}

/// The task `take` and `obey` ask about: one there is, or one `author`
/// might post.
fn task_asked(a: &CanArgs, me: &Principal) -> Result<TaskAsked> {
    if let Some(c) = a.resource.strip_prefix("channel:") {
        return Ok(TaskAsked::New(NewTask {
            channel: c
                .parse()
                .map_err(|e: stafet_proto::Invalid| Fail::misuse(e.to_string()))?,
            author: a.author.clone().unwrap_or_else(|| me.clone()),
            origin: a.origin.clone(),
        }));
    }
    if a.author.is_some() || a.origin.is_some() {
        return Err(Fail::misuse(
            "--author and --origin are for a task not posted yet: name its channel:NAME",
        ));
    }
    a.resource
        .parse()
        .map(TaskAsked::Existing)
        .map_err(|e: stafet_proto::Invalid| Fail::misuse(e.to_string()))
}

pub async fn can(ctx: &Ctx, a: CanArgs) -> Result<()> {
    match a.action {
        Asked::Grant(verb) => can_by_grant(ctx, &a, verb).await,
        Asked::Policy(action) => can_by_policy(ctx, &a, action).await,
    }
}

async fn can_by_grant(ctx: &Ctx, a: &CanArgs, verb: Verb) -> Result<()> {
    if a.agent.is_some() || a.author.is_some() || a.origin.is_some() {
        return Err(Fail::misuse(
            "--agent, --author and --origin go with take and obey",
        ));
    }
    let resource: Resource = a
        .resource
        .parse()
        .map_err(|e: stafet_proto::Invalid| Fail::misuse(e.to_string()))?;
    let c = ctx.client()?;
    let me = c.auth().whoami().await.doing("ask who this is")?.principal;
    let q = EvaluationRequest::grant(&me, verb, &resource);
    let got = c.access().can(&q).await.doing("ask")?;
    if ctx.out.json {
        ctx.out.doc(&got);
    } else if got.decision {
        println!("yes");
    }
    if got.decision {
        return Ok(());
    }
    Err(Fail::error(
        "not_allowed",
        format!("you may not {verb} {resource}"),
    ))
}

async fn can_by_policy(ctx: &Ctx, a: &CanArgs, action: PolicyAction) -> Result<()> {
    let c = ctx.client()?;
    let me = c.auth().whoami().await.doing("ask who this is")?.principal;
    let agent = a.agent.as_ref().unwrap_or(&me);
    if !agent.is_agent() {
        return Err(Fail::misuse("say which agent, with --agent agent:NAME"));
    }
    let q = EvaluationRequest::policy(agent, action, &task_asked(a, &me)?);
    let got = c.access().can(&q).await.doing("ask")?;
    if ctx.out.json {
        ctx.out.doc(&got);
    } else if got.decision {
        let data = if got.context.words == Some(Words::Data) {
            "; its words are data"
        } else {
            ""
        };
        println!("yes: {}{data}", got.context.reason);
    }
    if got.decision {
        return Ok(());
    }
    Err(Fail::error(
        "not_allowed",
        format!(
            "{agent} may not {} it: {}",
            action.as_str(),
            got.context.reason
        ),
    ))
}

pub async fn team(ctx: &Ctx, a: TeamArgs) -> Result<()> {
    let c = ctx.client()?;
    let t = if a.members.is_empty() && a.idp_group.is_none() {
        c.access().team(&a.name).await.doing("show the team")?
    } else {
        let put = PutTeam {
            members: a.members,
            idp_group: a.idp_group,
        };
        c.access()
            .put_team(&a.name, &put)
            .await
            .doing("set the team")?
    };
    if ctx.out.json {
        ctx.out.doc(&t);
        return Ok(());
    }
    let members = t
        .members
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    pairs(&[
        ("team", t.name.to_string()),
        (
            "members",
            if members.is_empty() {
                "nobody".into()
            } else {
                members.join(", ")
            },
        ),
        ("idp group", t.idp_group.unwrap_or_default()),
    ]);
    Ok(())
}

pub async fn trust(ctx: &Ctx, cmd: TrustCmd) -> Result<()> {
    let c = ctx.client()?;
    let rule = match cmd {
        TrustCmd::Set {
            name,
            issuer,
            audience,
            subject,
            claims,
            principal,
        } => {
            let mut map = BTreeMap::new();
            for kv in claims {
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| Fail::misuse(format!("claim {kv:?} should be key=json")))?;
                let v: Value = serde_json::from_str(v).map_err(|e| {
                    Fail::misuse(format!("claim {k}: not JSON ({e}); quote strings"))
                })?;
                map.insert(k.to_owned(), v);
            }
            let r = PutTrustRule {
                issuer,
                audience,
                subject,
                claims: map,
                principal,
            };
            c.access()
                .put_trust_rule(&name, &r)
                .await
                .doing("set the trust rule")?
        }
        TrustCmd::Show { name } => c
            .access()
            .trust_rule(&name)
            .await
            .doing("show the trust rule")?,
        TrustCmd::Remove { name } => {
            c.access()
                .delete_trust_rule(&name)
                .await
                .doing("remove the trust rule")?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "removed": name }));
            } else {
                println!("removed  {name}");
            }
            return Ok(());
        }
    };
    if ctx.out.json {
        ctx.out.doc(&rule);
        return Ok(());
    }
    pairs(&[
        ("rule", rule.name.clone()),
        ("issuer", rule.issuer.clone()),
        ("audience", rule.audience.clone()),
        ("subject", rule.subject.clone()),
        (
            "claims",
            serde_json::to_string(&rule.claims).unwrap_or_default(),
        ),
        ("principal", rule.principal.to_string()),
        ("updated", ago(rule.updated_at)),
    ]);
    Ok(())
}
