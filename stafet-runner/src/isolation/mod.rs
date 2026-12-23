//! What an agent can reach on the machine. Each kind wraps the agent's
//! command line; the supervisor starts whatever it answers.

mod bridge;
mod container;
mod sandbox;

use std::path::{Path, PathBuf};

use crate::{
    config::{IsolationConfig, Network},
    error::{Error, Result},
    supervisor::Launch,
};

/// How an agent is kept apart from its runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    None,
    Container,
    Sandbox,
}

impl Kind {
    /// Whether a proxied credential may sit beside the agent without the
    /// credential's own `allow_unisolated`.
    pub fn is_isolated(self) -> bool {
        !matches!(self, Self::None)
    }
}

pub use bridge::{Bridge, SOCKETS, enter};
pub use container::Container;
pub use sandbox::Sandbox;

/// Where one attempt's things are.
#[derive(Debug, Clone)]
pub struct Places {
    pub workspace: PathBuf,
    pub package: Option<PathBuf>,
    /// The agent's own `HOME`, empty at the start.
    pub home: PathBuf,
    /// The runner's state folder: never readable by an isolated agent.
    pub state_dir: PathBuf,
    /// Loopback ports it may connect to: its proxy and the board's relay.
    pub ports: Vec<u16>,
    /// Unique to the attempt, for names such as a container's.
    pub name: String,
}

pub trait Isolation: Send + Sync {
    /// How far the agent is kept from the runner.
    fn kind(&self) -> Kind;

    /// Whether the agent must reach the board through the runner's relay
    /// because it may not connect out itself.
    fn needs_relay(&self) -> bool;

    /// Opens the way to `at.ports`, where the agent's network has none.
    /// It is there for as long as the answer is kept.
    fn connect(&self, _at: &Places) -> Result<Option<Bridge>> {
        Ok(None)
    }

    fn wrap(&self, launch: Launch, at: &Places) -> Result<Launch>;

    /// Called after the process group is stopped, for what lives outside it.
    fn cleanup(&self, _at: &Places) {}
}

/// Runs the command as it is, as the runner's user.
#[derive(Debug, Default)]
pub struct NoIsolation;

impl Isolation for NoIsolation {
    fn kind(&self) -> Kind {
        Kind::None
    }

    fn needs_relay(&self) -> bool {
        false
    }

    fn wrap(&self, launch: Launch, _: &Places) -> Result<Launch> {
        Ok(launch)
    }
}

/// The isolation `runner.yaml` asks for. `stafet` is this program.
pub fn from_config(c: &IsolationConfig, stafet: PathBuf) -> Result<Box<dyn Isolation>> {
    Ok(match c {
        IsolationConfig::None => Box::new(NoIsolation),
        IsolationConfig::Sandbox {
            network,
            read,
            write,
        } => Box::new(Sandbox::new(*network, read.clone(), write.clone(), stafet)?),
        IsolationConfig::Container {
            engine,
            image,
            network,
        } => {
            if *network == Network::Board {
                return Err(Error::Isolation(
                    "a container cannot yet be limited to the board and its proxy; \
                     set network: open, or use a sandbox"
                        .into(),
                ));
            }
            Box::new(Container::new(engine.clone(), image.clone()))
        }
    })
}

/// A path as the kernel sees it, which is what a sandbox profile matches:
/// on macOS `/tmp` is `/private/tmp`.
pub(crate) fn real(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}
