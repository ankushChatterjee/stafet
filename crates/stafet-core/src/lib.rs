//! The rules, as pure functions. A feature loads what a rule needs, calls
//! it, and stores what it answers; nothing here reads a clock or a database.

pub mod grants;
pub mod task;
pub mod trust;

pub use grants::{Caller, Decision, Membership, decide};
pub use task::{
    Actor, AgentCtx, Command, Ctx, NewTask, Refusal, TaskEvent, Transition, apply, create,
    creates_cycle, fire, is_live, next_due,
};
pub use trust::trusted;
