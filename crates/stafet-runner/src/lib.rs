//! Stafet's runner: claims tasks for the agents it hosts and runs each as
//! a supervised process. What it does and why: `docs/13_runner.md`.
//!
//! Each pluggable part is one trait: [`PackageSource`], [`Workspace`],
//! [`Isolation`], [`SecretSource`] and [`Spend`].

mod agent_file;
mod attempt;
mod command;
pub mod config;
mod error;
pub mod identity;
pub mod isolation;
pub mod orphans;
pub mod package;
mod prepare;
pub mod proxy;
pub mod relay;
mod renew;
mod runner;
pub mod secrets;
pub mod spend;
pub mod supervisor;
pub mod workspace;

pub use agent_file::{AgentFile, FILE_NAME as AGENT_FILE, pin_from_git};
pub use attempt::Ended;
pub use command::agent_command;
pub use config::RunnerConfig;
pub use error::{Error, Result};
pub use isolation::Isolation;
pub use package::PackageSource;
pub use runner::{Parts, Runner, run_claim, upstream_client};
pub use secrets::SecretSource;
pub use spend::Spend;
pub use workspace::Workspace;
