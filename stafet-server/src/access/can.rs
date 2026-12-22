//! `POST /can`: may this subject do this to that. Grants decide `read`,
//! `post`, `label` and `manage`; policies decide `take` and `obey`. A
//! question is answered only to whoever could find the answer out: who may
//! ask about whom is here, and what an answer names is what its reader may
//! read.

use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
};
use stafet_core::Decision;
use stafet_kernel::{Caller, Ctx, Error, Result};
use stafet_proto::{
    Id, IdKind, Principal, PrincipalKind, Resource, Verb,
    api::{
        access::{CanRequest, CanResponse},
        authzen::{
            Asked, CanBody, EvaluationContext, EvaluationRequest, EvaluationResponse, TaskAsked,
            Verdict,
        },
        policies::PolicyAction,
    },
};

use super::accounts;
use crate::{
    directory,
    policies::{self, gate::Ask},
    route::ranker,
    tasks,
};

pub(super) async fn can(
    State(ctx): State<Ctx>,
    caller: Caller,
    stafet_kernel::Json(q): stafet_kernel::Json<CanBody>,
) -> Result<Response> {
    Ok(match q {
        CanBody::Evaluation(q) => Json(evaluate(&ctx, &caller, &q).await?).into_response(),
        CanBody::Deprecated(CanRequest {
            verb,
            resource,
            principal,
        }) => {
            let who = principal.as_ref().unwrap_or(&caller.principal);
            let d = by_grants(&ctx, &caller, who, verb, &resource).await?;
            Json(CanResponse { allowed: d.allowed }).into_response()
        }
    })
}

async fn evaluate(ctx: &Ctx, caller: &Caller, q: &EvaluationRequest) -> Result<EvaluationResponse> {
    let subject = q.subject.as_principal()?;
    match q.asked()? {
        Asked::Policy(action) => {
            by_policies(ctx, caller, &subject, action, &q.resource.as_task()?).await
        }
        Asked::Grant(verb) => {
            let resource = q.resource.as_resource()?;
            let d = by_grants(ctx, caller, &subject, verb, &resource).await?;
            let (verdict, may) = if d.allowed {
                (Verdict::Allow, "may")
            } else {
                (Verdict::NoGrant, "may not")
            };
            Ok(EvaluationResponse {
                decision: d.allowed,
                context: EvaluationContext {
                    verdict,
                    reason: format!("{subject} {may} {verb} {resource}"),
                    deciding: vec![],
                    applied: vec![],
                    words: None,
                },
            })
        }
    }
}

async fn by_grants(
    ctx: &Ctx,
    caller: &Caller,
    who: &Principal,
    verb: Verb,
    resource: &Resource,
) -> Result<Decision> {
    if *who == caller.principal {
        return Ok(caller.decide(verb, resource));
    }
    // Who may read what is the ranker's question; it answers nothing more,
    // and only to the ranker and admins.
    let ranker = caller.principal == ranker() && caller.attempt.is_none();
    if !(ranker || caller.is_admin()) {
        return Err(Error::forbidden(
            "only agent:ranker and admins may ask about another principal",
        ));
    }
    if verb != Verb::Read {
        return Err(Error::invalid(
            "about another principal, only read may be asked",
        ));
    }
    let mut conn = ctx.conn().await?;
    Ok(accounts::acting(&mut conn, who).await?.can(verb, resource))
}

async fn by_policies(
    ctx: &Ctx,
    caller: &Caller,
    agent: &Principal,
    action: PolicyAction,
    task: &TaskAsked,
) -> Result<EvaluationResponse> {
    if !agent.is_named_agent() {
        return Err(Error::invalid(format!(
            "{agent} is not an agent: only an agent takes a task"
        )));
    }
    let mut conn = ctx.conn().await?;
    let owner = directory::owners(&mut conn, std::slice::from_ref(agent))
        .await?
        .remove(agent);
    if !may_ask_about(caller, agent, owner.as_ref()) {
        return Err(
            Error::forbidden(format!("you may not ask what {agent} may take"))
                .with_hint("the agent, its owner and admins may"),
        );
    }
    let stored;
    let ask = match task {
        TaskAsked::Existing(id) => {
            stored = tasks::load(&mut conn, *id)
                .await?
                .filter(|t| tasks::visible(caller, t))
                .ok_or_else(|| Error::not_found(format!("no task {id}")))?;
            Ask::task(&stored)
        }
        TaskAsked::New(n) => {
            if !caller.can_on_channel(Verb::Read, &n.channel) {
                return Err(Error::not_found(format!("no channel {}", n.channel)));
            }
            if matches!(
                n.author.kind(),
                PrincipalKind::Team | PrincipalKind::Everyone
            ) {
                return Err(Error::invalid(format!("{} posts no task", n.author)));
            }
            // Nothing is stored under it.
            let id = Id::new(IdKind::Message);
            match &n.origin {
                Some(o) if !o.is_account() => {
                    return Err(Error::invalid(format!(
                        "{o} is not an account: an origin is a user: or a svc:"
                    )));
                }
                Some(o) => Ask::new(id, &n.channel, &n.author, Some(o)),
                None => Ask::message(id, &n.channel, &n.author),
            }
        }
    };
    let d = policies::gate::may_take(&mut conn, agent, &ask).await?;
    let readable = policies::readable(&mut conn, caller, &d.in_scope).await?;
    Ok(d.answer(action, |p| readable.contains(&p.id)))
}

/// The agent itself, the account that owns it, whoever manages that service
/// account, and admins.
fn may_ask_about(caller: &Caller, agent: &Principal, owner: Option<&Principal>) -> bool {
    caller.principal == *agent
        || caller.is_admin()
        || owner.is_some_and(|o| {
            *o == caller.principal
                || (o.kind() == PrincipalKind::Svc
                    && Resource::svc(o).is_ok_and(|r| caller.can(Verb::Manage, &r)))
        })
}
