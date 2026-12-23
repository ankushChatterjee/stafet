//! The sandbox: Seatbelt (`sandbox-exec`) on macOS, bubblewrap on Linux.
//!
//! On macOS the agent may read the system and its own places, may write
//! only its workspace and its home, cannot read the runner's state folder,
//! the user's home, temporary files or another attempt's, and with `network: board` may connect only to the
//! loopback ports of its proxy and the board's relay.
//!
//! On Linux the agent sees the system's programs, its own places and
//! nothing else of the disk, and no process but its own. With
//! `network: board` it has a network with nothing in it but those ports
//! ([`bridge`](super::bridge)).

use std::{collections::BTreeSet, path::PathBuf};

use super::Kind;

use super::{Bridge, Isolation, Places, SOCKETS, real};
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
    /// The program that is first in a Linux sandbox: `stafet`.
    stafet: PathBuf,
}

impl Sandbox {
    pub fn new(
        network: Network,
        read: Vec<PathBuf>,
        write: Vec<PathBuf>,
        stafet: PathBuf,
    ) -> Result<Self> {
        if !cfg!(any(target_os = "macos", target_os = "linux")) {
            return Err(Error::Isolation("no sandbox on this system".into()));
        }
        Ok(Self {
            network,
            read,
            write,
            stafet,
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
        // The user's home, everyone's temporary files, and what the other
        // attempts work on.
        let temp = ["/tmp", "/var/tmp", "/var/folders"].map(PathBuf::from);
        let attempts = at.home.ancestors().nth(2).map(PathBuf::from);
        let hidden = temp
            .into_iter()
            .chain([std::env::temp_dir()])
            .chain(std::env::var_os("HOME").map(PathBuf::from))
            .chain(attempts);
        for p in hidden.filter(|p| real(p).parent().is_some()) {
            s.push_str(&format!("(deny file-read* (subpath {}))\n", q(&p)));
        }
        // git and others look up every folder above the one they are in. They
        // may see that it is there, not what is in it.
        let own = [&at.workspace, &at.home].into_iter().chain(&at.package);
        let own = own.chain(&self.write).chain(&self.read).map(|p| real(p));
        let above: BTreeSet<PathBuf> = own
            .flat_map(|p| p.ancestors().skip(1).map(PathBuf::from).collect::<Vec<_>>())
            .collect();
        for p in above {
            s.push_str(&format!("(allow file-read-metadata (literal {}))\n", q(&p)));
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
        // `TERM` goes to the whole group, and bwrap would die of it and take
        // the agent along before its grace is over. So bwrap ignores it.
        let mut a: Vec<String> = [
            "/bin/sh",
            "-c",
            r#"trap "" TERM; exec "$@""#,
            "sh",
            "bwrap",
            "--die-with-parent",
            "--unshare-all",
        ]
        .map(String::from)
        .into();
        let s = |p: &std::path::Path| real(p).to_string_lossy().into_owned();
        for sys in ["/usr", "/bin", "/lib", "/lib64", "/sbin", "/etc"] {
            a.extend(["--ro-bind-try".into(), sys.into(), sys.into()]);
        }
        a.extend(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].map(String::from));
        let mut enter = vec![ENTER.to_owned(), "sandbox-enter".into()];
        match self.network {
            Network::Open => {
                a.push("--share-net".into());
                // Often a link to a file in /run, which is not here.
                let dns = s(std::path::Path::new("/etc/resolv.conf"));
                if !dns.starts_with("/etc/") {
                    a.extend(["--ro-bind-try".into(), dns.clone(), dns]);
                }
            }
            Network::Board => {
                a.extend(["--ro-bind".into(), s(&sockets(at)), SOCKETS.into()]);
                for p in &at.ports {
                    enter.extend(["--port".into(), p.to_string()]);
                }
            }
        }
        a.extend(["--ro-bind".into(), s(&self.stafet), ENTER.into()]);
        let write = [&at.workspace, &at.home].into_iter().chain(&self.write);
        for p in write.clone() {
            a.extend(["--bind".into(), s(p), s(p)]);
        }
        let read = at.package.iter().chain(&self.read);
        for p in read.clone() {
            a.extend(["--ro-bind".into(), s(p), s(p)]);
        }
        let state = real(&at.state_dir);
        if write.chain(read).any(|p| state.starts_with(real(p))) {
            a.extend(["--tmpfs".into(), s(&state)]);
        }
        // So a write to a place that is not there fails, and is not lost.
        a.extend(["--remount-ro", "/"].map(String::from));
        a.extend(["--chdir".into(), s(&launch.cwd), "--".into()]);
        enter.push("--".into());
        a.extend(enter);
        a.extend(launch.argv);
        Launch { argv: a, ..launch }
    }
}

/// `stafet` inside a Linux sandbox.
const ENTER: &str = "/run/stafet/stafet";

/// The socket files of an attempt, beside its home, where it cannot look.
fn sockets(at: &Places) -> PathBuf {
    at.home.with_file_name("ports")
}

/// An SBPL string literal.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Isolation for Sandbox {
    fn kind(&self) -> Kind {
        Kind::Sandbox
    }

    fn needs_relay(&self) -> bool {
        self.network == Network::Board
    }

    fn connect(&self, at: &Places) -> Result<Option<Bridge>> {
        if !cfg!(target_os = "linux") || self.network == Network::Open {
            return Ok(None);
        }
        Ok(Some(Bridge::start(&sockets(at), &at.ports)?))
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
