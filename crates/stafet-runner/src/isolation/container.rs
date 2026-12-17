//! A container, through the Docker or Podman command line. The agent sees
//! its workspace and package at the same paths as on the host. Values
//! reach it as `-e NAME` from the CLI's own environment, never in argv,
//! where any user could read them.
//!
//! Only the arguments are tested, with a fake `docker` that records them;
//! this has not run against a real daemon.

use std::process::Command;

use stafet_proto::api::secrets::Isolation as Reported;

use super::{Isolation, Places, real};
use crate::{error::Result, supervisor::Launch};

#[derive(Debug)]
pub struct Container {
    engine: String,
    image: String,
}

/// Variables the CLI itself needs to find its daemon.
const ENGINE_ENV: [&str; 4] = [
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_CONFIG",
    "CONTAINER_HOST",
];

impl Container {
    pub fn new(engine: String, image: String) -> Self {
        Self { engine, image }
    }

    fn name(at: &Places) -> String {
        format!("stafet-{}", at.name)
    }
}

impl Isolation for Container {
    fn kind(&self) -> Reported {
        Reported::Container
    }

    fn needs_relay(&self) -> bool {
        // Host networking: the agent reaches the relay and proxy on loopback.
        false
    }

    fn wrap(&self, launch: Launch, at: &Places) -> Result<Launch> {
        let s = |p: &std::path::Path| real(p).to_string_lossy().into_owned();
        let mut a = vec![
            self.engine.clone(),
            "run".into(),
            "--rm".into(),
            "-i".into(),
            "--name".into(),
            Self::name(at),
            "--network".into(),
            "host".into(),
            "--init".into(),
            "-v".into(),
            format!("{}:{}", s(&at.workspace), s(&at.workspace)),
            "-v".into(),
            format!("{}:{}", s(&at.home), s(&at.home)),
        ];
        if let Some(p) = &at.package {
            a.extend(["-v".into(), format!("{}:{}:ro", s(p), s(p))]);
        }
        a.extend(["-w".into(), s(&launch.cwd)]);
        for k in launch.env.keys() {
            a.extend(["-e".into(), k.clone()]);
        }
        a.push(self.image.clone());
        a.extend(launch.argv);
        let mut env = launch.env;
        for k in ENGINE_ENV {
            if let Ok(v) = std::env::var(k) {
                env.entry(k.into()).or_insert(v);
            }
        }
        Ok(Launch {
            argv: a,
            env,
            cwd: launch.cwd,
        })
    }

    /// Stopping the CLI does not always stop the container; this does.
    fn cleanup(&self, at: &Places) {
        let _ = Command::new(&self.engine)
            .args(["rm", "-f", &Self::name(at)])
            .output();
    }
}
