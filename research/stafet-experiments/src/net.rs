//! A TCP relay the experiment controls. In front of several servers it is
//! a balancer: each new connection goes to the next one that answers. In
//! front of Postgres it is a cable to cut: `cut` closes every connection
//! through it and refuses new ones for a while.

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
};

struct State {
    backends: Vec<SocketAddr>,
    next: AtomicUsize,
    refuse_until: Mutex<Option<Instant>>,
    cuts: watch::Sender<u64>,
}

pub struct Relay {
    pub addr: SocketAddr,
    state: Arc<State>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    pub async fn start(backends: Vec<SocketAddr>) -> Self {
        Self::on(0, backends).await
    }

    pub async fn on(port: u16, backends: Vec<SocketAddr>) -> Self {
        let l = TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("a relay port");
        let addr = l.local_addr().expect("an address");
        let state = Arc::new(State {
            backends,
            next: AtomicUsize::new(0),
            refuse_until: Mutex::new(None),
            cuts: watch::channel(0).0,
        });
        let st = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = l.accept().await else {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                };
                let refusing = st
                    .refuse_until
                    .lock()
                    .unwrap()
                    .is_some_and(|t| Instant::now() < t);
                if refusing {
                    drop(sock);
                    continue;
                }
                tokio::spawn(pipe(st.clone(), sock));
            }
        });
        Self { addr, state, task }
    }

    /// Closes every connection now and refuses new ones for `d`.
    pub fn cut(&self, d: Duration) {
        *self.state.refuse_until.lock().unwrap() = Some(Instant::now() + d);
        self.state.cuts.send_modify(|n| *n += 1);
    }
}

async fn pipe(st: Arc<State>, mut sock: TcpStream) {
    let mut cuts = st.cuts.subscribe();
    let n = st.backends.len();
    let first = st.next.fetch_add(1, Ordering::Relaxed);
    let mut up = None;
    for i in 0..n {
        let b = st.backends[(first + i) % n];
        if let Ok(Ok(s)) = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(b)).await
        {
            up = Some(s);
            break;
        }
    }
    let Some(mut up) = up else { return };
    let _ = sock.set_nodelay(true);
    let _ = up.set_nodelay(true);
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut sock, &mut up) => {}
        _ = cuts.changed() => {}
    }
}
