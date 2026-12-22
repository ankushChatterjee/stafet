//! What the experiments share: a Postgres cluster of their own, the
//! `stafet` binary run as processes, TCP relays that can be cut, a small
//! JSON client and the arithmetic of the results. See
//! `docs/16_testing.md`.

pub mod api;
pub mod board;
pub mod load;
pub mod net;
pub mod pg;
pub mod proc;
pub mod stats;

use std::path::PathBuf;

/// The checkout's root.
pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the checkout")
}

/// The `stafet` binary under test: `STAFET_BIN`, else `target/debug/stafet`.
pub fn stafet_bin() -> PathBuf {
    std::env::var_os("STAFET_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| root().join("target/debug/stafet"))
}

/// A fresh folder for one run's files, under `target/experiments`.
pub fn run_dir(name: &str) -> PathBuf {
    let d = root()
        .join("target/experiments")
        .join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("a run folder");
    d
}

/// A port nothing listens on now.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("a free port")
}

/// `--name value` from the command line.
pub fn arg(name: &str) -> Option<String> {
    let mut it = std::env::args();
    while let Some(a) = it.next() {
        if a == format!("--{name}") {
            return it.next();
        }
    }
    None
}

pub fn arg_or<T: std::str::FromStr>(name: &str, default: T) -> T {
    arg(name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// Seconds since the epoch, with fractions, by this machine's clock.
pub fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
