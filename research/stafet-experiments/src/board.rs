//! A board for an experiment: a Postgres cluster of its own, a relay to it
//! that can be cut, N `stafet serve` copies, and a balancer in front that
//! every client uses. The first copy writes the bootstrap invite; the
//! harness signs in with it and keeps an admin API key.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::json;

use crate::{
    api::Api,
    free_port,
    net::Relay,
    pg::Pg,
    proc::{Proc, Spec, stafet},
};

pub const ADMIN: &str = "user:exp";

pub struct Board {
    pub dir: PathBuf,
    pub home: PathBuf,
    pub pg: Pg,
    pub db_relay: Relay,
    pub lb: Relay,
    pub servers: Vec<Proc>,
    /// Each copy's own port, behind the balancer.
    pub ports: Vec<u16>,
    pub url: String,
    pub admin: Api,
}

pub struct Options<'a> {
    pub copies: usize,
    pub env: &'a [(&'a str, String)],
    pub max_connections: u32,
    /// Servers reach Postgres through the relay that can be cut.
    pub through_relay: bool,
}

impl Board {
    pub async fn start(dir: &Path, o: Options<'_>) -> Self {
        let home = dir.join("home");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let pg = Pg::start(&dir.join("pg"), free_port(), o.max_connections);
        pg.create_db("stafet");
        let db_relay = Relay::start(vec![SocketAddr::from(([127, 0, 0, 1], pg.port))]).await;
        let ports: Vec<u16> = (0..o.copies).map(|_| free_port()).collect();
        let backends = ports
            .iter()
            .map(|p| SocketAddr::from(([127, 0, 0, 1], *p)))
            .collect();
        let lb = Relay::start(backends).await;
        let url = format!("http://{}", lb.addr);
        let key = dir.join("master-key");
        stafet(&home, &[], &["keys", "new", key.to_str().unwrap()])
            .await
            .expect("a master key");
        let db_port = if o.through_relay {
            db_relay.addr.port()
        } else {
            pg.port
        };
        let db_url = format!("postgres://stafet@127.0.0.1:{db_port}/stafet");
        let invite = dir.join("bootstrap-invite");
        let mut servers = vec![];
        for (i, port) in ports.iter().enumerate() {
            let mut env = vec![
                ("STAFET_DATABASE_URL".into(), db_url.clone()),
                ("STAFET_LISTEN".into(), format!("127.0.0.1:{port}")),
                ("STAFET_PUBLIC_URL".into(), url.clone()),
                ("STAFET_MASTER_KEY_FILE".into(), key.display().to_string()),
                ("STAFET_DEV".into(), "1".into()),
                ("STAFET_BOOTSTRAP_ADMIN".into(), ADMIN.into()),
                ("STAFET_BOOTSTRAP_FILE".into(), invite.display().to_string()),
                (
                    "STAFET_FILES".into(),
                    dir.join("files").display().to_string(),
                ),
                ("RUST_LOG".into(), "warn".into()),
                // Load comes from few IDs here, and is what is measured.
                ("STAFET_RATE".into(), "0".into()),
            ];
            env.extend(o.env.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
            let mut p = Proc::new(Spec {
                name: format!("server{i}"),
                program: crate::stafet_bin(),
                args: vec!["serve".into()],
                env,
                log_dir: logs.clone(),
            });
            p.start();
            servers.push(p);
            // The first copy migrates and writes the invite alone.
            if i == 0 {
                wait_ready(&format!("http://127.0.0.1:{port}")).await;
            }
        }
        for port in &ports {
            wait_ready(&format!("http://127.0.0.1:{port}")).await;
        }
        let url_s = url.clone();
        stafet(
            &home,
            &[],
            &[
                "login",
                "--url",
                &url_s,
                "--invite",
                invite.to_str().unwrap(),
            ],
        )
        .await
        .expect("login");
        let key_file = dir.join("admin.key");
        stafet(
            &home,
            &[],
            &[
                "api-key",
                "new",
                ADMIN,
                "--name",
                "experiment",
                "--ttl",
                "2d",
                "--out",
                key_file.to_str().unwrap(),
            ],
        )
        .await
        .expect("an admin key");
        let token = std::fs::read_to_string(&key_file).unwrap();
        let admin = Api::new(&url, &token);
        Self {
            dir: dir.to_owned(),
            home,
            pg,
            db_relay,
            lb,
            servers,
            ports,
            url,
            admin,
        }
    }

    /// An API key for `principal`, made by the admin.
    pub async fn key(&self, principal: &str) -> String {
        let a = self
            .admin
            .post(
                "/api-keys",
                &json!({"principal": principal, "ttl": 172_800, "name": "experiment"}),
            )
            .await
            .expect("an API key");
        assert!(a.ok(), "api key for {principal}: {} {}", a.status, a.body);
        a.body["token"].as_str().expect("a token").to_owned()
    }

    pub fn db_url(&self) -> String {
        self.pg.url("stafet")
    }

    /// Stops every copy and starts it again.
    pub async fn restart(&mut self) {
        self.stop().await;
        for s in &mut self.servers {
            s.start();
        }
        for port in &self.ports {
            wait_ready(&format!("http://127.0.0.1:{port}")).await;
        }
    }

    pub async fn stop(&mut self) {
        for s in &mut self.servers {
            s.interrupt(Duration::from_secs(5)).await;
        }
    }
}

/// Waits until `GET /readyz` answers 200.
pub async fn wait_ready(base: &str) {
    // reqwest builds its default client with whatever provider the process
    // installed; with the helper crate in the build there is none by default.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let http = reqwest::Client::new();
    for _ in 0..600 {
        if let Ok(r) = http.get(format!("{base}/readyz")).send().await
            && r.status().is_success()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{base} never became ready");
}
