//! Who may do what: `grant`, `revoke`, `grants`, `can`, `team`, `trust`.

use std::collections::BTreeMap;

use clap::{Args, Subcommand};
use serde_json::{Value, json};
use stafet_proto::{
    Principal, Resource, Verb,
    api::access::{
        CanRequest, Conditions, DeleteGrant, Grant, GrantsQuery, PutGrant, PutTeam, PutTrustRule,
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
    after_help = "examples:\n  stafet grant team:web post channel:web\n  stafet grant agent:web/fixer use secret:GITHUB_TOKEN --host api.github.com"
)]
pub struct GrantArgs {
    principal: Principal,
    /// read, post, label, manage, instruct, use or host.
    verb: Verb,
    /// channel:NAME, channel:*, agent:NAME, secret:NAME or pool:NAME.
    resource: Resource,
    #[command(flatten)]
    conditions: Cond,
}

/// The limits of a `use` grant on a secret.
#[derive(Args, Default)]
struct Cond {
    /// A host the secret may be sent to, or `*.name`; repeat for more.
    #[arg(long = "host")]
    hosts: Vec<String>,
    #[arg(long = "method")]
    methods: Vec<String>,
    /// A path prefix, such as `/repos/acme/`.
    #[arg(long = "path")]
    paths: Vec<String>,
    #[arg(long = "pool")]
    pools: Vec<String>,
    /// Hand the value itself to the agent, rather than a proxy.
    #[arg(long)]
    expose: bool,
    /// Allow a kept secret to an agent that is not isolated.
    #[arg(long)]
    allow_unisolated: bool,
}

impl Cond {
    fn into_conditions(self) -> Option<Conditions> {
        let c = Conditions {
            hosts: self.hosts,
            methods: self.methods,
            paths: self.paths,
            pools: self.pools,
            expose: self.expose,
            allow_unisolated: self.allow_unisolated,
        };
        (c != Conditions::default()).then_some(c)
    }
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

/// Ask whether you may do something: exit 0 yes, 1 no.
#[derive(Args)]
#[command(after_help = "example:\n  stafet can post channel:web")]
pub struct CanArgs {
    verb: Verb,
    resource: Resource,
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
    /// Map an outside workload token to an agent.
    #[command(
        after_help = "example:\n  stafet trust set ci --issuer https://token.actions.githubusercontent.com \\\n    --audience stafet --subject 'repo:acme/web:*' --principal agent:web/ci"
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
        conditions: a.conditions.into_conditions(),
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

fn conditions(c: &Option<Conditions>) -> String {
    let Some(c) = c else { return String::new() };
    let mut parts = vec![];
    for (k, v) in [
        ("host", &c.hosts),
        ("method", &c.methods),
        ("path", &c.paths),
        ("pool", &c.pools),
    ] {
        if !v.is_empty() {
            parts.push(format!("{k} {}", v.join(",")));
        }
    }
    if c.expose {
        parts.push("exposed".into());
    }
    if c.allow_unisolated {
        parts.push("unisolated".into());
    }
    parts.join("; ")
}

fn grant_row(g: &Grant) -> Vec<String> {
    vec![
        g.principal.to_string(),
        g.verb.to_string(),
        g.resource.to_string(),
        conditions(&g.conditions),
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

pub async fn can(ctx: &Ctx, a: CanArgs) -> Result<()> {
    let r = CanRequest {
        verb: a.verb,
        resource: a.resource.clone(),
        principal: None,
    };
    let got = ctx.client()?.access().can(&r).await.doing("ask")?;
    if ctx.out.json {
        ctx.out.doc(&got);
    } else if got.allowed {
        println!("yes");
        for c in &got.conditions {
            let s = conditions(&Some(c.clone()));
            if !s.is_empty() {
                println!("  {s}");
            }
        }
    }
    if got.allowed {
        Ok(())
    } else {
        Err(Fail::error(
            "not_allowed",
            format!("you may not {} {}", a.verb, a.resource),
        ))
    }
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
