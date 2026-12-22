//! Stafet's runner: claims tasks for the agents it hosts and runs each as
//! a supervised process. What it does and why: `docs/13_runner.md`.
//!
//! Each pluggable part is one trait: [`PackageSource`], [`Workspace`],
//! [`Isolation`], [`ValueSource`] and [`Spend`].

mod agent_file;
mod attempt;
mod audit;
mod command;
pub mod config;
pub mod credentials;
mod error;
pub mod isolation;
pub mod orphans;
pub mod package;
mod prepare;
pub mod proxy;
pub mod relay;
mod renew;
mod runner;
pub mod spend;
pub mod supervisor;
pub mod workspace;

pub use agent_file::{AgentFile, FILE_NAME as AGENT_FILE, pin_from_git};
pub use attempt::Ended;
pub use audit::Audit;
pub use command::agent_command;
pub use config::{Agents, RunnerConfig};
pub use credentials::ValueSource;
pub use error::{Error, Result};
pub use isolation::Isolation;
pub use package::PackageSource;
pub use runner::{Parts, Runner, run_claim, upstream_client};
pub use spend::Spend;
pub use workspace::Workspace;
