//! A decision as `POST /can` answers it: the AuthZEN evaluation response,
//! naming only the policies its reader may read.

use stafet_proto::api::{
    authzen::{self, EvaluationContext, EvaluationResponse, PolicyRef},
    policies::{PolicyAction, Words as ProtoWords},
};

use crate::decide::{Decision, Verdict, Words, say};

fn verdict(v: Verdict) -> authzen::Verdict {
    match v {
        Verdict::Allow => authzen::Verdict::Allow,
        Verdict::Forbidden => authzen::Verdict::Forbidden,
        Verdict::NoPermitMatched => authzen::Verdict::NoPermitMatched,
        Verdict::PolicyError => authzen::Verdict::PolicyError,
    }
}

impl From<Words> for ProtoWords {
    fn from(w: Words) -> Self {
        match w {
            Words::Instructions => Self::Instructions,
            Words::Data => Self::Data,
        }
    }
}

impl Decision {
    /// The answer to `action`. A policy `may_read` says no to is left out
    /// of every list. Where the reason would have named it, the reason says
    /// there were policies the reader may not read, and not which.
    ///
    /// An agent may `obey` what it may take and whose words are
    /// instructions to it.
    pub fn answer(
        &self,
        action: PolicyAction,
        may_read: impl Fn(&PolicyRef) -> bool,
    ) -> EvaluationResponse {
        let failed = || self.problems.iter().map(|p| p.policy.clone()).collect();
        let (v, deciding): (Verdict, Vec<PolicyRef>) = match (self.verdict, action, self.words) {
            (Verdict::Allow, PolicyAction::Obey, Words::Data) => (
                if self.kept_data_by.is_empty() {
                    Verdict::NoPermitMatched
                } else {
                    Verdict::Forbidden
                },
                self.kept_data_by.clone(),
            ),
            (Verdict::Allow, PolicyAction::Obey, Words::Instructions)
                if !self.obeyed_by.is_empty() =>
            {
                (Verdict::Allow, self.obeyed_by.clone())
            }
            (Verdict::PolicyError, ..) => (Verdict::PolicyError, failed()),
            (v, ..) => (v, self.deciding.clone()),
        };
        let decision = v == Verdict::Allow;
        let readable = |all: &[PolicyRef]| -> Vec<PolicyRef> {
            all.iter().filter(|p| may_read(p)).cloned().collect()
        };
        let named = if v == Verdict::NoPermitMatched {
            &self.in_scope
        } else {
            &deciding
        };
        let shown = readable(named);
        EvaluationResponse {
            decision,
            context: EvaluationContext {
                verdict: verdict(v),
                reason: say(v, &shown, shown.len() < named.len()),
                applied: if decision {
                    Vec::new()
                } else {
                    readable(&self.in_scope)
                },
                deciding: readable(&deciding),
                words: self.allowed().then(|| self.words.into()),
            },
        }
    }
}
