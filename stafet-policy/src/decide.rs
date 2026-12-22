//! May this agent take this task.

use cedar_policy::{
    Authorizer, Context, Decision as Cedar, Effect as CedarEffect, Entities, Policy, PolicyId,
    PolicySet, Request,
};
pub use stafet_proto::api::authzen::PolicyRef;

use crate::{
    Error,
    builtin::{OWN_ID, OWN_VERSION, own_policy},
    facts::{Facts, entities, task_uid, typed_uid},
    schema::action,
};

/// A policy as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPolicy {
    pub id: String,
    pub version: u32,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// A `forbid` matched.
    Forbidden,
    /// Nothing forbade it and no `permit` matched. Cedar gives no reason
    /// for this, so this crate does.
    NoPermitMatched,
    /// A `forbid` could not be read or evaluated, so nothing is allowed.
    PolicyError,
}

/// Whether the words of the task are instructions to the agent, or data
/// it is to look at. A task from a hook is data unless an `obey` permit
/// matches; every other task's words are instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Words {
    Instructions,
    Data,
}

/// A policy that could not be read or evaluated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub policy: PolicyRef,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub verdict: Verdict,
    /// On `Allow`, the satisfied permits; on `Forbidden`, the forbids.
    pub deciding: Vec<PolicyRef>,
    /// Every policy that was considered, the default included.
    pub in_scope: Vec<PolicyRef>,
    /// On `Allow`, how to treat the task's words.
    pub words: Words,
    /// The `obey` permits that made the words instructions.
    pub obeyed_by: Vec<PolicyRef>,
    /// The `obey` forbids that kept a hook's words data, those that failed
    /// among them.
    pub kept_data_by: Vec<PolicyRef>,
    /// Policies that failed. A failing `permit` only fails to permit; a
    /// failing `forbid` denies.
    pub problems: Vec<Problem>,
}

impl Decision {
    pub fn allowed(&self) -> bool {
        self.verdict == Verdict::Allow
    }

    /// One line for a person. It names at most [`NAMED`] policies: a board
    /// of many agents has one or more for each, and `in_scope` has them all.
    pub fn reason(&self) -> String {
        say(self.verdict, &self.named(), false)
    }

    /// The policies a reason names: on a refusal no policy made, those that
    /// were considered.
    fn named(&self) -> Vec<PolicyRef> {
        match self.verdict {
            Verdict::Allow | Verdict::Forbidden => self.deciding.clone(),
            Verdict::NoPermitMatched => self.in_scope.clone(),
            Verdict::PolicyError => self.problems.iter().map(|p| p.policy.clone()).collect(),
        }
    }
}

/// `verdict` in words, naming `ids`; `hidden` when some were left out
/// because the reader may not read them.
pub(crate) fn say(verdict: Verdict, ids: &[PolicyRef], hidden: bool) -> String {
    let mut named: Vec<String> = ids.iter().take(NAMED).map(|p| p.id.clone()).collect();
    if ids.len() > NAMED {
        named.push(format!("and {} more", ids.len() - NAMED));
    }
    if hidden {
        named.push("policies you may not read".into());
    }
    let named = named.join(", ");
    match verdict {
        Verdict::Allow => format!("allowed by {named}"),
        Verdict::Forbidden => format!("forbidden by {named}"),
        Verdict::NoPermitMatched => format!("no permit matched; considered {named}"),
        Verdict::PolicyError => format!("a policy failed: {named}"),
    }
}

/// The most policies [`Decision::reason`] names.
const NAMED: usize = 10;

/// Stored policies, parsed once. Parsing costs about ten times what
/// deciding does, so the server builds one per set of policies it loads
/// and keeps it until one of them changes.
#[derive(Debug, Clone)]
pub struct Bundle {
    set: PolicySet,
    in_scope: Vec<PolicyRef>,
    problems: Vec<Problem>,
    /// A policy that cannot be read might be a `forbid`.
    unreadable: bool,
}

impl Bundle {
    /// The default policy and `policies`. Hand over only the policies
    /// stored under [`crate::keys_in_scope`] of the task's channel: the
    /// cost of a decision is linear in what is evaluated.
    pub fn new(policies: &[StoredPolicy]) -> Result<Self, Error> {
        let own = StoredPolicy {
            id: OWN_ID.into(),
            version: OWN_VERSION,
            source: own_policy(),
        };
        let mut b = Bundle {
            set: PolicySet::new(),
            in_scope: Vec::new(),
            problems: Vec::new(),
            unreadable: false,
        };
        for p in std::iter::once(&own).chain(policies) {
            let r = PolicyRef {
                id: p.id.clone(),
                version: p.version,
            };
            match Policy::parse(Some(PolicyId::new(&p.id)), &p.source) {
                Ok(parsed) => b
                    .set
                    .add(parsed)
                    .map_err(|_| Error::Fact(format!("policy id {:?} appears twice", p.id)))?,
                Err(e) => {
                    b.unreadable = true;
                    b.problems.push(Problem {
                        policy: r.clone(),
                        message: e.to_string(),
                    });
                }
            }
            b.in_scope.push(r);
        }
        Ok(b)
    }

    fn version(&self, id: &str) -> PolicyRef {
        let version = self
            .in_scope
            .iter()
            .find(|r| r.id == id)
            .map_or(0, |r| r.version);
        PolicyRef {
            id: id.to_owned(),
            version,
        }
    }

    fn is_forbid(&self, id: &str) -> bool {
        self.set
            .policy(&PolicyId::new(id))
            .is_some_and(|p| p.effect() == CedarEffect::Forbid)
    }
}

/// May `facts.agent` take `facts.task`, under `policies` and the default?
/// Parses on every call; see [`Bundle`] to parse once.
pub fn decide(facts: &Facts, policies: &[StoredPolicy]) -> Result<Decision, Error> {
    decide_with(facts, &Bundle::new(policies)?)
}

pub fn decide_with(facts: &Facts, bundle: &Bundle) -> Result<Decision, Error> {
    let entities = entities(facts)?;
    let set = &bundle.set;
    let mut problems = bundle.problems.clone();
    let mut broken_forbid = bundle.unreadable;

    let take = run(facts, &entities, set, "take");
    for (id, message) in &take.errors {
        broken_forbid |= bundle.is_forbid(id);
        problems.push(Problem {
            policy: bundle.version(id),
            message: message.clone(),
        });
    }
    let deciding: Vec<PolicyRef> = take.reasons.iter().map(|i| bundle.version(i)).collect();
    let mut d = Decision {
        verdict: Verdict::NoPermitMatched,
        deciding: Vec::new(),
        in_scope: bundle.in_scope.clone(),
        words: Words::Data,
        obeyed_by: Vec::new(),
        kept_data_by: Vec::new(),
        problems,
    };
    if broken_forbid {
        d.verdict = Verdict::PolicyError;
    } else if take.allow {
        d.verdict = Verdict::Allow;
        d.deciding = deciding;
        d.words = Words::Instructions;
        if facts.author_is_hook() {
            let obey = run(facts, &entities, set, "obey");
            let forbid_failed = obey.errors.iter().any(|(id, _)| bundle.is_forbid(id));
            if obey.allow && !forbid_failed {
                d.obeyed_by = obey.reasons.iter().map(|i| bundle.version(i)).collect();
            } else {
                d.words = Words::Data;
                // With no forbid, an unsatisfied `obey` has no reasons.
                let mut kept: Vec<PolicyRef> = if obey.allow {
                    Vec::new()
                } else {
                    obey.reasons.iter().map(|i| bundle.version(i)).collect()
                };
                kept.extend(
                    obey.errors
                        .iter()
                        .filter(|(id, _)| bundle.is_forbid(id))
                        .map(|(id, _)| bundle.version(id)),
                );
                d.kept_data_by = kept;
            }
        }
    } else if !deciding.is_empty() {
        d.verdict = Verdict::Forbidden;
        d.deciding = deciding;
    }
    Ok(d)
}

struct Run {
    allow: bool,
    reasons: Vec<String>,
    errors: Vec<(String, String)>,
}

fn run(facts: &Facts, entities: &Entities, set: &PolicySet, act: &str) -> Run {
    let request = Request::new(
        typed_uid(&facts.agent.name),
        action(act),
        task_uid(&facts.task.id),
        Context::empty(),
        None,
    )
    .expect("a request without a schema");
    let r = Authorizer::new().is_authorized(&request, set, entities);
    let mut reasons: Vec<String> = r.diagnostics().reason().map(|p| p.to_string()).collect();
    reasons.sort();
    Run {
        allow: r.decision() == Cedar::Allow,
        reasons,
        errors: r
            .diagnostics()
            .errors()
            .map(|e| {
                let cedar_policy::AuthorizationError::PolicyEvaluationError(pe) = e;
                (pe.policy_id().to_string(), e.to_string())
            })
            .collect(),
    }
}
