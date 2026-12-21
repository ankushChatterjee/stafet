//! Who may take a task: one decision, in Cedar, over facts the server
//! stamps. Pure: no I/O, no clock, no async. See `docs/reference/policy-crate.md`.

mod authzen;
mod builtin;
mod decide;
mod facts;
mod index;
mod schema;
mod vet;

pub use authzen::{
    ActionName, EvaluationRequest, EvaluationResponse, Resource, ResponseContext, Subject,
};
pub use builtin::{
    OWN_ID, OWN_VERSION, join_policy, own_policy, takes_from_policy, team_policy, webhook_policies,
};
pub use decide::{
    Bundle, Decision, PolicyRef, Problem, StoredPolicy, Verdict, Words, decide, decide_with,
};
pub use facts::{Account, AgentFacts, Author, Facts, TaskFacts, entities};
pub use index::{index_key, keys_in_scope};
pub use schema::{SCHEMA, schema};
pub use vet::{Act, Effect, MAX_SOURCE, PrincipalScope, VetError, Vetted, Writer, may_write, vet};

/// Facts that do not describe a real situation, or a policy set that
/// cannot be evaluated.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Fact(String),
}
#[cfg(test)]
mod tests;
