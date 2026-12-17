//! A Postgres cluster of the experiment's own: `initdb` in a folder of its
//! own and its own port, so the shared development database is never
//! touched, and it can be stopped hard and started again.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Clone)]
pub struct Pg {
    pub port: u16,
    dir: PathBuf,
    bin: PathBuf,
}

/// Postgres's binaries: `STAFET_PG_BIN`, else the first found, as
/// `scripts/db.sh` looks.
pub fn bin() -> PathBuf {
    if let Some(b) = std::env::var_os("STAFET_PG_BIN") {
        return b.into();
    }
    let mut dirs: Vec<PathBuf> = vec![];
    for pat in [
        "/opt/homebrew/opt",
        "/usr/local/opt",
        "/usr/lib/postgresql",
        "/Users/Shared/DBngin/postgresql",
    ] {
        if let Ok(rd) = std::fs::read_dir(pat) {
            for e in rd.flatten() {
                dirs.push(e.path().join("bin"));
            }
        }
    }
    dirs.push("/Applications/Postgres.app/Contents/Versions/latest/bin".into());
    dirs.into_iter()
        .find(|d| d.join("initdb").exists() && d.join("pg_ctl").exists())
        .expect("no Postgres binaries: set STAFET_PG_BIN")
}

fn run(c: &mut Command) -> Result<(), String> {
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

impl Pg {
    /// Makes a cluster in `dir` and starts it on `port`.
    pub fn start(dir: &Path, port: u16, max_connections: u32) -> Self {
        let bin = bin();
        let pg = Self {
            port,
            dir: dir.to_owned(),
            bin,
        };
        run(Command::new(pg.bin.join("initdb"))
            .args(["-D"])
            .arg(&pg.dir)
            .args(["-U", "stafet", "-A", "trust", "-E", "UTF8", "--locale=C"]))
        .expect("initdb");
        pg.set_options(max_connections);
        pg.up().expect("pg start");
        pg
    }

    fn set_options(&self, max_connections: u32) {
        let conf = format!(
            "\nport = {}\nlisten_addresses = '127.0.0.1'\nunix_socket_directories = ''\n\
             max_connections = {max_connections}\nshared_buffers = 128MB\n\
             track_activities = on\n",
            self.port
        );
        let p = self.dir.join("postgresql.conf");
        let mut s = std::fs::read_to_string(&p).expect("postgresql.conf");
        s.push_str(&conf);
        std::fs::write(p, s).expect("postgresql.conf");
    }

    /// Starts it and waits until it answers.
    pub fn up(&self) -> Result<(), String> {
        run(Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&self.dir)
            .args(["-w", "-t", "60", "-l"])
            .arg(self.dir.join("log"))
            .arg("start"))
    }

    /// Stops it at once, as a crash would.
    pub fn crash(&self) -> Result<(), String> {
        run(Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&self.dir)
            .args(["-m", "immediate", "stop"]))
    }

    pub fn url(&self, db: &str) -> String {
        format!("postgres://stafet@127.0.0.1:{}/{db}", self.port)
    }

    pub fn psql(&self, db: &str, sql: &str) -> Result<String, String> {
        let out = Command::new(self.bin.join("psql"))
            .args(["-qAt", &self.url(db), "-c", sql])
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }

    pub fn create_db(&self, name: &str) {
        self.psql("postgres", &format!("create database {name}"))
            .expect("create database");
    }

    /// Stops it and removes its folder.
    pub fn destroy(&self) {
        let _ = run(Command::new(self.bin.join("pg_ctl"))
            .arg("-D")
            .arg(&self.dir)
            .args(["-m", "fast", "stop"]));
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
