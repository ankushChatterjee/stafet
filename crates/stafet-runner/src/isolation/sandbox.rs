//! The sandbox: Seatbelt (`sandbox-exec`) on macOS, bubblewrap on Linux.
//!
//! On macOS the agent may read the system and its own places, may write
//! only its workspace and its home, cannot read the runner's state folder
//! or the user's home, and with `network: board` may connect only to the
//! loopback ports of its proxy and the board's relay.
//!
//! The Linux path is written but has not been run: no Linux machine was at
//! hand. It cannot limit the network to some ports, so it takes only
//! `network: open`.

use std::path::PathBuf;

use stafet_proto::api::secrets::Isolation as Reported;

use super::{Isolation, Places, real};
use crate::{
    config::Network,
    error::{Error, Result},
    supervisor::Launch,
};

#[derive(Debug)]
pub struct Sandbox {
    network: Network,
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
}

impl Sandbox {
    pub fn new(network: Network, read: Vec<PathBuf>, write: Vec<PathBuf>) -> Result<Self> {
        if cfg!(target_os = "linux") && network == Network::Board {
            return Err(Error::Isolation(
                "bubblewrap cannot limit the network to the board; set network: open".into(),
            ));
        }
        if !cfg!(any(target_os = "macos", target_os = "linux")) {
            return Err(Error::Isolation("no sandbox on this system".into()));
        }
        Ok(Self {
            network,
            read,
            write,
        })
    }

    /// The Seatbelt profile for one attempt. Later rules win, so the
    /// allows for the agent's own places come after the broad denies, and
    /// the state folder is denied again last.
    pub fn profile(&self, at: &Places) -> String {
        let q = |p: &std::path::Path| quote(&real(p).to_string_lossy());
        let mut s = String::from("(version 1)\n(allow default)\n");
        match self.network {
            Network::Open => {}
            Network::Board => {
                s.push_str("(deny network*)\n");
                for port in &at.ports {
                    s.push_str(&format!(
                        "(allow network-outbound (remote ip \"localhost:{port}\"))\n"
                    ));
                }
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            s.push_str(&format!(
                "(deny file-read* (subpath {}))\n",
                q(std::path::Path::new(&home))
            ));
        }
        s.push_str("(deny file-write* (subpath \"/\"))\n");
        s.push_str("(allow file-write* (literal \"/dev/null\") (literal \"/dev/tty\") (regex #\"^/dev/fd/\"))\n");
        s.push_str(&format!(
            "(allow file-read* file-write* (subpath {}) (subpath {}))\n",
            q(&at.workspace),
            q(&at.home)
        ));
        for p in &self.write {
            s.push_str(&format!(
                "(allow file-read* file-write* (subpath {}))\n",
                q(p)
            ));
        }
        for p in at.package.iter().chain(&self.read) {
            s.push_str(&format!("(allow file-read* (subpath {}))\n", q(p)));
        }
        s.push_str(&format!(
            "(deny file-read* file-write* (subpath {}))\n",
            q(&at.state_dir)
        ));
        s.push_str("(deny process-info* (target others))\n");
        s
    }

    fn bwrap(&self, launch: Launch, at: &Places) -> Launch {
        let mut a: Vec<String> = ["bwrap", "--die-with-parent", "--unshare-all", "--share-net"]
            .map(String::from)
            .into();
        for sys in ["/usr", "/bin", "/lib", "/lib64", "/sbin", "/etc"] {
            a.extend(["--ro-bind-try".into(), sys.into(), sys.into()]);
        }
        a.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(String::from));
        let s = |p: &std::path::Path| real(p).to_string_lossy().into_owned();
        for p in [&at.workspace, &at.home].into_iter().chain(&self.write) {
            a.extend(["--bind".into(), s(p), s(p)]);
        }
        for p in at.package.iter().chain(&self.read) {
            a.extend(["--ro-bind".into(), s(p), s(p)]);
        }
        a.extend(["--chdir".into(), s(&launch.cwd), "--".into()]);
        a.extend(launch.argv);
        Launch { argv: a, ..launch }
    }
}

/// An SBPL string literal.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Isolation for Sandbox {
    fn kind(&self) -> Reported {
        Reported::Sandbox
    }

    fn needs_relay(&self) -> bool {
        self.network == Network::Board
    }

    fn wrap(&self, launch: Launch, at: &Places) -> Result<Launch> {
        if cfg!(target_os = "linux") {
            return Ok(self.bwrap(launch, at));
        }
        // The profile sits beside the home, where the agent cannot write it.
        let file = at
            .home
            .parent()
            .ok_or_else(|| Error::Isolation("the agent's home has no parent".into()))?
            .join("sandbox.sb");
        std::fs::write(&file, self.profile(at))?;
        let mut argv = vec![
            "/usr/bin/sandbox-exec".to_owned(),
            "-f".into(),
            file.to_string_lossy().into_owned(),
        ];
        argv.extend(launch.argv);
        Ok(Launch { argv, ..launch })
    }
}
