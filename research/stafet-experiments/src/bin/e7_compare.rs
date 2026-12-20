//! E7: Stafet beside Vercel's board, the same work on both. See
//! docs/16_testing.md, "Compared with Vercel's board".
//!
//! `e7_compare --part ops|claims|drain|idle|crash --system
//! stafet|board-pg|board-pg4|board-sqlite [--runs N]`. `STAFET_BIN` is a
//! release build, `BOARD_DIST` the board's `dist`.

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant, SystemTime},
};

use reqwest::{Client, Method};
use serde_json::{Value, json};
use stafet_experiments::{
    arg, arg_or,
    board::{Board, Options},
    free_port,
    net::Relay,
    pg::Pg,
    proc::{Proc, Spec, cpu},
    root, run_dir,
    stats::{mean_ci, percentile, show},
};

const AGENTS: usize = 10;
const TOKEN: &str = "bench-token";

#[derive(Clone)]
struct Claimed {
    id: String,
    token: String,
    epoch: u64,
}

/// One HTTP client of either system, as one of its agents or its owner.
#[derive(Clone)]
struct Target {
    http: Client,
    base: String,
    stafet: bool,
    owner: String,
    agents: Arc<Vec<String>>,
}

impl Target {
    async fn send(
        &self,
        m: Method,
        path: &str,
        token: &str,
        agent: Option<usize>,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let mut r = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(token);
        if let Some(a) = agent.filter(|_| !self.stafet) {
            r = r.header("x-board-profile", format!("a{a}"));
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let r = r.send().await.map_err(|e| e.without_url().to_string())?;
        let status = r.status();
        let text = r.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{path} {status} {text}"));
        }
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }

    async fn post(&self, channel: &str, text: &str) -> Result<String, String> {
        let (path, body) = if self.stafet {
            (
                format!("/channels/{channel}/messages"),
                json!({"text": text}),
            )
        } else {
            (
                "/messages".into(),
                json!({"channel": channel, "text": text}),
            )
        };
        let v = self
            .send(Method::POST, &path, &self.owner, None, Some(body))
            .await?;
        id_in(if self.stafet { &v } else { &v["message"] })
    }

    async fn read(&self, id: &str) -> Result<Value, String> {
        self.send(
            Method::GET,
            &format!("/messages/{id}"),
            &self.owner,
            None,
            None,
        )
        .await
    }

    async fn create(&self, channel: &str, text: &str, agent: usize) -> Result<String, String> {
        let who = if self.stafet {
            format!("agent:load/a{agent}")
        } else {
            format!("bench:user:owner+a{agent}")
        };
        let body = json!({"channel": channel, "text": text, "for": who});
        let v = self
            .send(Method::POST, "/tasks", &self.owner, None, Some(body))
            .await?;
        id_in(if self.stafet { &v } else { &v["task"] })
    }

    fn token(&self, agent: usize) -> &str {
        if self.stafet {
            &self.agents[agent]
        } else {
            &self.owner
        }
    }

    async fn claim(&self, agent: usize, wait: u32) -> Result<Option<Claimed>, String> {
        let mut body = json!({"wait": wait});
        if !self.stafet {
            body["channel"] = json!("load/");
        }
        let v = self
            .send(
                Method::POST,
                "/tasks/claim",
                self.token(agent),
                Some(agent),
                Some(body),
            )
            .await?;
        if v["task"].is_null() {
            return Ok(None);
        }
        let claim = if self.stafet { &v } else { &v["claim"] };
        Ok(Some(Claimed {
            id: id_in(&v["task"])?,
            token: claim["token"].as_str().ok_or("no token")?.into(),
            epoch: claim["epoch"].as_u64().unwrap_or(0),
        }))
    }

    async fn complete(&self, agent: usize, c: &Claimed) -> Result<(), String> {
        let path = format!("/tasks/{}/complete", c.id);
        if self.stafet {
            let body = json!({"text": "done"});
            self.send(Method::POST, &path, &c.token, None, Some(body))
                .await?;
        } else {
            let body = json!({"epoch": c.epoch, "token": c.token, "result": "done"});
            self.send(Method::POST, &path, &self.owner, Some(agent), Some(body))
                .await?;
        }
        Ok(())
    }
}

fn id_in(v: &Value) -> Result<String, String> {
    v["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("no id in {v}"))
}

enum Kept {
    Stafet(Box<Board>),
    Board { pg: Option<Pg>, _lb: Relay },
}

struct System {
    target: Target,
    procs: Vec<Proc>,
    kept: Kept,
    dir: PathBuf,
}

impl System {
    async fn start(name: &str, label: &str) -> Self {
        let dir = run_dir(&format!("e7-{name}-{label}"));
        let http = Client::builder()
            .pool_max_idle_per_host(2000)
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap();
        if name == "stafet" {
            return Self::stafet(dir, http).await;
        }
        let copies = if name == "board-pg4" { 4 } else { 1 };
        let sqlite = name == "board-sqlite";
        let (pg, store) = if sqlite {
            (None, dir.join("store").display().to_string())
        } else {
            let pg = Pg::start(&dir.join("pg"), free_port(), 300);
            pg.create_db("board");
            let url = pg.url("board");
            (Some(pg), url)
        };
        let ports: Vec<u16> = (0..copies).map(|_| free_port()).collect();
        let lb = Relay::start(
            ports
                .iter()
                .map(|p| SocketAddr::from(([127, 0, 0, 1], *p)))
                .collect(),
        )
        .await;
        let base = format!("http://{}/api/board", lb.addr);
        let mut procs = vec![];
        for (i, port) in ports.iter().enumerate() {
            let mut p = Proc::new(Spec {
                name: format!("board{i}"),
                program: "node".into(),
                args: vec![
                    root()
                        .join("research/stafet-experiments/board/serve.mjs")
                        .display()
                        .to_string(),
                    if sqlite { "sqlite" } else { "pg" }.into(),
                    port.to_string(),
                    base.clone(),
                ],
                env: vec![
                    (
                        "BOARD_DIST".into(),
                        std::env::var("BOARD_DIST").expect("BOARD_DIST"),
                    ),
                    ("BOARD_STORE".into(), store.clone()),
                    ("BENCH_TOKEN".into(), TOKEN.into()),
                    ("NODE_ENV".into(), "production".into()),
                ],
                log_dir: dir.clone(),
            });
            p.start();
            up(&http, *port).await;
            procs.push(p);
        }
        let target = Target {
            http,
            base,
            stafet: false,
            owner: TOKEN.into(),
            agents: Arc::default(),
        };
        Self {
            target,
            procs,
            kept: Kept::Board { pg, _lb: lb },
            dir,
        }
    }

    async fn stafet(dir: PathBuf, http: Client) -> Self {
        let mut b = Board::start(
            &dir,
            Options {
                copies: 1,
                env: &[],
                max_connections: 300,
                through_relay: false,
            },
        )
        .await;
        let a = &b.admin;
        let put = async |path: String, body: Value| {
            let r = a.put(&path, &body).await.expect("setup");
            assert!(r.ok(), "{path} {} {}", r.status, r.body);
        };
        put("/teams/load".into(), json!({"members": ["user:exp"]})).await;
        let mut agents = vec![];
        for i in 0..AGENTS {
            let name = format!("agent:load/a{i}");
            put(
                format!("/agents/{name}"),
                json!({"owner": "team:load", "card": {"description": "load", "skills": []},
                       "takes_from": ["team:load"], "limits": {"concurrent": 1000}}),
            )
            .await;
            agents.push(b.key(&name).await);
        }
        let target = Target {
            http,
            base: format!("{}/v1", b.url),
            stafet: true,
            owner: b.admin.token().to_owned(),
            agents: Arc::new(agents),
        };
        let procs = std::mem::take(&mut b.servers);
        Self {
            target,
            procs,
            kept: Kept::Stafet(Box::new(b)),
            dir,
        }
    }

    /// CPU seconds so far of the system's own processes, and of Postgres.
    fn cpu(&self) -> (f64, f64, u64) {
        let (mut own, mut rss, mut pg) = (0.0, 0, 0.0);
        for p in &self.procs {
            let (c, r, g) = cpu(p.pid().unwrap_or(0), &self.dir.join("pg"));
            own += c;
            rss += r;
            pg = g;
        }
        (own, pg, rss)
    }

    fn analyze(&self) {
        let (pg, db) = match &self.kept {
            Kept::Stafet(b) => (&b.pg, "stafet"),
            Kept::Board { pg: Some(pg), .. } => (pg, "board"),
            Kept::Board { .. } => return,
        };
        pg.psql(db, "vacuum analyze").expect("analyze");
    }

    async fn restart(&mut self) {
        for p in &mut self.procs {
            p.kill9().await;
        }
        for p in &mut self.procs {
            p.start();
        }
        let until = Instant::now() + Duration::from_secs(30);
        while self.target.post("load/up", "up").await.is_err() {
            assert!(Instant::now() < until, "it did not come back");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn stop(mut self) {
        for p in &mut self.procs {
            p.kill9().await;
        }
        match &self.kept {
            Kept::Stafet(b) => b.pg.destroy(),
            Kept::Board { pg: Some(pg), .. } => pg.destroy(),
            Kept::Board { .. } => {}
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn up(http: &Client, port: u16) {
    let until = Instant::now() + Duration::from_secs(30);
    while http
        .get(format!("http://127.0.0.1:{port}/api/board"))
        .send()
        .await
        .is_err()
    {
        assert!(Instant::now() < until, "the board did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// C5: one request at a time, 300 rounds after 30 to warm up.
async fn ops(s: &System) -> Value {
    let t = &s.target;
    let mut ms: HashMap<&str, Vec<f64>> = HashMap::new();
    for i in 0..330 {
        let agent = i % AGENTS;
        let mut at = Instant::now();
        let mut lap = |name| {
            if i >= 30 {
                ms.entry(name)
                    .or_default()
                    .push(at.elapsed().as_secs_f64() * 1e3);
            }
            at = Instant::now();
        };
        let id = t.post("load/chat", "hello there").await.unwrap();
        lap("post");
        t.read(&id).await.unwrap();
        lap("read");
        t.create("load/work", "do it", agent).await.unwrap();
        lap("create");
        let c = t.claim(agent, 0).await.unwrap().expect("a ready task");
        lap("claim");
        t.complete(agent, &c).await.unwrap();
        lap("complete");
    }
    let mut out = json!({});
    for (k, v) in &ms {
        out[format!("{k}_p50_ms")] = json!(percentile(v, 50.0));
        out[format!("{k}_p99_ms")] = json!(percentile(v, 99.0));
    }
    out
}

/// C1: tasks at a steady rate to one waiting worker for each agent.
async fn claims(s: &System, rate: f64, secs: u64) -> Value {
    let stop = Arc::new(AtomicBool::new(false));
    let claimed: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let done = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let mut workers = vec![];
    for a in 0..AGENTS {
        let (t, stop, claimed, done, errors) = (
            s.target.clone(),
            stop.clone(),
            claimed.clone(),
            done.clone(),
            errors.clone(),
        );
        workers.push(tokio::spawn(async move {
            while !stop.load(Relaxed) {
                match t.claim(a, 10).await {
                    Ok(Some(c)) => {
                        claimed.lock().unwrap().insert(c.id.clone(), Instant::now());
                        match t.complete(a, &c).await {
                            Ok(()) => done.fetch_add(1, Relaxed),
                            Err(_) => errors.fetch_add(1, Relaxed),
                        };
                    }
                    Ok(None) => {}
                    Err(_) => {
                        errors.fetch_add(1, Relaxed);
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let began = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / rate));
    let mut posts = vec![];
    let mut n = 0;
    while began.elapsed() < Duration::from_secs(secs) {
        tick.tick().await;
        let t = s.target.clone();
        posts.push(tokio::spawn(async move {
            let id = t.create(&format!("load/c{}", n % 8), "t", n % AGENTS).await;
            (id, Instant::now())
        }));
        n += 1;
    }
    let in_window = done.load(Relaxed);
    let mut made = vec![];
    for p in posts {
        match p.await.unwrap() {
            (Ok(id), at) => made.push((id, at)),
            _ => {
                errors.fetch_add(1, Relaxed);
            }
        }
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    stop.store(true, Relaxed);
    for w in workers {
        w.abort();
    }
    let claimed = claimed.lock().unwrap();
    let ms: Vec<f64> = made
        .iter()
        .filter_map(|(id, at)| Some((id, at, claimed.get(id)?)))
        .map(|(_, at, c)| c.saturating_duration_since(*at).as_secs_f64() * 1e3)
        .collect();
    json!({"p50_ms": percentile(&ms, 50.0), "p99_ms": percentile(&ms, 99.0),
           "per_s": in_window as f64 / secs as f64, "made": made.len(),
           "claimed": ms.len(), "errors": errors.load(Relaxed)})
}

/// C2, C3: a full queue, and `workers` that take and finish for `secs`, each
/// asking again when it is told to try again.
async fn drain(s: &System, secs: u64, workers: usize) -> Value {
    let queue: usize = if s.target.stafet { 20_000 } else { 1_500 };
    let fill = Instant::now();
    let next = Arc::new(AtomicU64::new(0));
    let mut fillers = vec![];
    for _ in 0..16 {
        let (t, next) = (s.target.clone(), next.clone());
        fillers.push(tokio::spawn(async move {
            loop {
                let i = next.fetch_add(1, Relaxed) as usize;
                if i >= queue {
                    break;
                }
                while t
                    .create(&format!("load/c{}", i % 8), "t", i % workers)
                    .await
                    .is_err()
                {}
            }
        }));
    }
    for f in fillers {
        f.await.unwrap();
    }
    let create_per_s = queue as f64 / fill.elapsed().as_secs_f64();
    // Rows this new have no statistics yet: what autovacuum does within a minute.
    s.analyze();
    let (done, errors) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let until = Instant::now() + Duration::from_secs(secs);
    let (c0, p0, _) = s.cpu();
    let began = Instant::now();
    let mut running = vec![];
    for a in 0..workers {
        let (t, done, errors) = (s.target.clone(), done.clone(), errors.clone());
        running.push(tokio::spawn(async move {
            while Instant::now() < until {
                match t.claim(a, 0).await {
                    Ok(Some(c)) => {
                        while t.complete(a, &c).await.is_err() {
                            errors.fetch_add(1, Relaxed);
                            if Instant::now() >= until {
                                return;
                            }
                        }
                        done.fetch_add(1, Relaxed);
                    }
                    Ok(None) => break,
                    Err(_) => {
                        errors.fetch_add(1, Relaxed);
                    }
                }
            }
        }));
    }
    for w in running {
        w.await.unwrap();
    }
    let took = began.elapsed().as_secs_f64();
    let (c1, p1, rss) = s.cpu();
    let n = done.load(Relaxed) as f64;
    json!({"per_s": n / took, "create_per_s": create_per_s, "done": n,
           "emptied": n as usize >= queue, "errors": errors.load(Relaxed),
           "cpu_ms_per_task": (c1 - c0) * 1e3 / n, "pg_cpu_ms_per_task": (p1 - p0) * 1e3 / n,
           "rss_mb": rss as f64 / 1e6})
}

/// C6: 500 waiting claims and nothing to do, for 30 s.
async fn idle(s: &System) -> Value {
    let mut waiting = vec![];
    for i in 0..500 {
        let t = s.target.clone();
        waiting.push(tokio::spawn(async move {
            loop {
                if t.claim(i % AGENTS, 25).await.is_err() {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    let (c0, p0, _) = s.cpu();
    let at = Instant::now();
    tokio::time::sleep(Duration::from_secs(30)).await;
    let (c1, p1, rss) = s.cpu();
    let secs = at.elapsed().as_secs_f64();
    for w in waiting {
        w.abort();
    }
    json!({"cpu_pct": (c1 - c0) / secs * 100.0, "pg_cpu_pct": (p1 - p0) / secs * 100.0,
           "rss_mb": rss as f64 / 1e6})
}

/// C4: 20 writers, `kill -9` in the middle, and every acknowledged post read back.
async fn crash(s: &mut System) -> Value {
    let acked: Arc<Mutex<Vec<String>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let mut writers = vec![];
    for _ in 0..20 {
        let (t, acked, stop) = (s.target.clone(), acked.clone(), stop.clone());
        writers.push(tokio::spawn(async move {
            while !stop.load(Relaxed) {
                match t.post("load/crash", "keep me").await {
                    Ok(id) => acked.lock().unwrap().push(id),
                    Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(4)).await;
    let at = Instant::now();
    s.restart().await;
    let back_ms = at.elapsed().as_secs_f64() * 1e3;
    tokio::time::sleep(Duration::from_secs(2)).await;
    stop.store(true, Relaxed);
    for w in writers {
        w.await.unwrap();
    }
    let acked = acked.lock().unwrap().clone();
    let mut lost = 0;
    for id in &acked {
        lost += u32::from(s.target.read(id).await.is_err());
    }
    json!({"acked": acked.len(), "lost": lost, "back_ms": back_ms})
}

#[tokio::main]
async fn main() {
    let part = arg("part").expect("--part");
    let name = arg("system").expect("--system");
    let runs: usize = arg_or("runs", 3);
    let mut each: Vec<Value> = vec![];
    let mut run = 0;
    while each.len() < runs {
        let mut s = System::start(&name, &format!("{part}-{run}")).await;
        let (wall, awake) = (SystemTime::now(), Instant::now());
        let mut out = match part.as_str() {
            "ops" => ops(&s).await,
            "drain" => drain(&s, 20, arg_or("workers", AGENTS)).await,
            "idle" => idle(&s).await,
            "crash" => crash(&mut s).await,
            "claims" => claims(&s, arg_or("rate", 5.0), 20).await,
            other => panic!("no part {other}"),
        };
        // A laptop that slept in the middle measured its sleep: run it again.
        let slept = wall
            .elapsed()
            .unwrap_or_default()
            .saturating_sub(awake.elapsed());
        s.stop().await;
        run += 1;
        if slept > Duration::from_secs(1) {
            println!("{name} {part} slept {slept:?}, not counted: {out}");
            continue;
        }
        out["run"] = json!(run);
        println!("{name} {part} {out}");
        each.push(out);
    }
    let keys: Vec<String> = each[0].as_object().unwrap().keys().cloned().collect();
    let mut sum = json!({});
    for k in keys.iter().filter(|k| *k != "run") {
        let xs: Vec<f64> = each.iter().filter_map(|v| v[k].as_f64()).collect();
        if !xs.is_empty() {
            println!("{name} {part} {k} {}", show(&xs));
            sum[k] = json!(mean_ci(&xs));
        }
    }
    let file = root().join("target/experiments/results").join(format!(
        "e7-{part}-{name}{}.json",
        arg("rate")
            .or(arg("workers"))
            .map(|r| format!("-{r}"))
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let all = json!({"system": name, "part": part, "mean_ci": sum, "each": each});
    std::fs::write(&file, serde_json::to_string_pretty(&all).unwrap()).unwrap();
}
