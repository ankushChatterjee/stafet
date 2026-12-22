//! The rules, as pure functions. A feature loads what a rule needs, calls
//! it, and stores what it answers; nothing here reads a clock or a database.

pub mod capacity;
pub mod channel;
pub mod credential;
pub mod grants;
pub mod route;
pub mod session;
pub mod task;
pub mod trust;
pub mod version;

pub use channel::may_start_thread;
pub use credential::choose as choose_credential;
pub use grants::{
    Caller, Decision, Membership, acts_for_account, decide, decide_acting, is_board_helper,
    may_hold,
};
pub use session::{SESSION_TIMEOUT_SECS, may_apply, may_claim, may_remove, session_is_live};
pub use task::{
    Actor, AgentCtx, Command, Ctx, NewTask, Poster, Refusal, TaskEvent, Transition, apply, create,
    creates_cycle, fire, is_live, may_write_in_thread, next_due, origin_of, ran,
};
pub use trust::trusted;
