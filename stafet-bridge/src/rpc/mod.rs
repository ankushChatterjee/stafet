//! JSON-RPC 2.0 over a newline-delimited byte stream, both directions at
//! once: MCP and ACP each run on it. Requests from the peer run
//! concurrently, each with its own cancellation; our requests to the peer
//! wait for their answers by ID. One message per line, never a batch.

mod lines;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{Semaphore, mpsc, oneshot},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// An error object, sent or received.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} ({code})")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("no method {method}"))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

/// Why a request we sent got no result.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("the peer answered with an error: {0}")]
    Rpc(RpcError),
    #[error("the connection closed")]
    Closed,
    #[error("no answer within {0:?}")]
    Timeout(Duration),
}

/// What runs the peer's requests and notifications.
pub trait Handler: Send + Sync + 'static {
    /// Runs one request. Dropped without an answer if `cancel` fires.
    fn request(
        &self,
        peer: &Peer,
        method: &str,
        params: Value,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Value, RpcError>>;

    /// Runs one notification, in the order they arrived. Keep it quick;
    /// spawn anything slow.
    fn notification(&self, _peer: &Peer, _method: &str, _params: Value) {}
}

/// Bounds on what a peer can make us hold.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Longest message, in bytes.
    pub max_line: usize,
    /// Peer requests running at once. Past it, we stop reading.
    pub max_concurrent: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line: 8 << 20,
            max_concurrent: 32,
        }
    }
}

type Pending = Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>;

struct Inner {
    out: mpsc::Sender<String>,
    pending: Pending,
    next_id: AtomicU64,
    /// Peer requests in flight, by their ID's JSON text.
    incoming: Mutex<HashMap<String, CancellationToken>>,
    closed: CancellationToken,
}

/// Our side of a connection: send requests and notifications, cancel
/// the peer's requests. Cheap to clone.
#[derive(Clone)]
pub struct Peer {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Peer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Peer").finish_non_exhaustive()
    }
}

impl Peer {
    /// Sends a request and waits for its answer, however long.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, CallError> {
        let (id, rx) = self.start(method, params).await?;
        let r = tokio::select! {
            r = rx => r.map_err(|_| CallError::Closed),
            () = self.inner.closed.cancelled() => Err(CallError::Closed),
        };
        self.forget(id);
        r?.map_err(CallError::Rpc)
    }

    /// As [`Peer::request`], giving up after `d`. A late answer is dropped.
    pub async fn request_timeout(
        &self,
        method: &str,
        params: Value,
        d: Duration,
    ) -> Result<Value, CallError> {
        match tokio::time::timeout(d, self.request(method, params)).await {
            Ok(r) => r,
            Err(_) => Err(CallError::Timeout(d)),
        }
    }

    async fn start(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, RpcError>>), CallError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.inner.pending).insert(id, tx);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(e) = self.send(msg).await {
            self.forget(id);
            return Err(e);
        }
        Ok((id, rx))
    }

    fn forget(&self, id: u64) {
        lock(&self.inner.pending).remove(&id);
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), CallError> {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
    }

    /// Stops the peer's request `id`, which then gets no answer. Answers
    /// whether it was running.
    pub fn cancel_incoming(&self, id: &Value) -> bool {
        match lock(&self.inner.incoming).remove(&id.to_string()) {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    /// Fires when the peer's side of the stream ends.
    pub fn closed(&self) -> CancellationToken {
        self.inner.closed.clone()
    }

    async fn send(&self, msg: Value) -> Result<(), CallError> {
        // serde_json escapes newlines inside strings, so one value is one line.
        let line = msg.to_string();
        self.inner
            .out
            .send(line)
            .await
            .map_err(|_| CallError::Closed)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A running connection. `reader` ends when the peer's stream does.
pub struct Connection {
    pub peer: Peer,
    pub reader: JoinHandle<()>,
    pub writer: JoinHandle<()>,
}

/// Starts reading from `input` and writing to `output`, calling `handler`
/// for what the peer sends.
pub fn connect<R, W>(input: R, output: W, handler: Arc<dyn Handler>, limits: Limits) -> Connection
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, rx) = mpsc::channel(256);
    let inner = Arc::new(Inner {
        out: tx,
        pending: Mutex::default(),
        next_id: AtomicU64::new(1),
        incoming: Mutex::default(),
        closed: CancellationToken::new(),
    });
    let peer = Peer { inner };
    let writer = tokio::spawn(write_loop(output, rx, peer.inner.closed.clone()));
    let reader = tokio::spawn(read_loop(input, peer.clone(), handler, limits));
    Connection {
        peer,
        reader,
        writer,
    }
}

async fn write_loop<W: AsyncWrite + Unpin>(
    mut w: W,
    mut rx: mpsc::Receiver<String>,
    closed: CancellationToken,
) {
    while let Some(line) = rx.recv().await {
        let ok = w.write_all(line.as_bytes()).await.is_ok()
            && w.write_all(b"\n").await.is_ok()
            && w.flush().await.is_ok();
        if !ok {
            closed.cancel();
            return;
        }
    }
}

async fn read_loop<R: AsyncRead + Unpin>(
    input: R,
    peer: Peer,
    handler: Arc<dyn Handler>,
    limits: Limits,
) {
    let mut r = BufReader::new(input);
    let slots = Arc::new(Semaphore::new(limits.max_concurrent.max(1)));
    loop {
        let frame = match lines::next(&mut r, limits.max_line).await {
            Ok(f) => f,
            Err(e) => {
                tracing::debug!(error = %e, "reading from the peer failed");
                break;
            }
        };
        let line = match frame {
            lines::Frame::Eof => break,
            lines::Frame::TooLong => {
                let e = RpcError::new(INVALID_REQUEST, "message too large");
                let _ = peer.send(error_msg(Value::Null, &e)).await;
                continue;
            }
            lines::Frame::Line(l) => l,
        };
        match serde_json::from_slice::<Value>(&line) {
            Ok(Value::Object(m)) => dispatch(&peer, &handler, &slots, m).await,
            Ok(_) => {
                let e = RpcError::new(INVALID_REQUEST, "a message is one JSON object");
                let _ = peer.send(error_msg(Value::Null, &e)).await;
            }
            Err(_) => {
                let e = RpcError::new(PARSE_ERROR, "not JSON");
                let _ = peer.send(error_msg(Value::Null, &e)).await;
            }
        }
    }
    peer.inner.closed.cancel();
    lock(&peer.inner.pending).clear();
}

fn error_msg(id: Value, e: &RpcError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

async fn dispatch(
    peer: &Peer,
    handler: &Arc<dyn Handler>,
    slots: &Arc<Semaphore>,
    mut m: serde_json::Map<String, Value>,
) {
    let id = m.remove("id");
    let method = m.remove("method");
    let params = m.remove("params").unwrap_or(Value::Null);
    match (method, id) {
        (Some(Value::String(method)), None) => handler.notification(peer, &method, params),
        (Some(Value::String(method)), Some(id)) if id.is_string() || id.is_number() => {
            let key = id.to_string();
            let token = CancellationToken::new();
            let fresh = {
                let mut inc = lock(&peer.inner.incoming);
                let fresh = !inc.contains_key(&key);
                if fresh {
                    inc.insert(key.clone(), token.clone());
                }
                fresh
            };
            if !fresh {
                let e = RpcError::new(INVALID_REQUEST, "that request ID is in use");
                let _ = peer.send(error_msg(id, &e)).await;
                return;
            }
            let Ok(permit) = slots.clone().acquire_owned().await else {
                return;
            };
            let fut = handler.request(peer, &method, params, token.clone());
            let peer = peer.clone();
            tokio::spawn(async move {
                let r = tokio::select! {
                    r = fut => Some(r),
                    () = token.cancelled() => None,
                };
                lock(&peer.inner.incoming).remove(&key);
                if let Some(r) = r {
                    let msg = match r {
                        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
                        Err(e) => error_msg(id, &e),
                    };
                    let _ = peer.send(msg).await;
                }
                drop(permit);
            });
        }
        (None, Some(id)) if m.contains_key("result") || m.contains_key("error") => {
            let Some(n) = id.as_u64() else { return };
            let Some(tx) = lock(&peer.inner.pending).remove(&n) else {
                return;
            };
            let r = match (m.remove("result"), m.remove("error")) {
                (_, Some(e)) => Err(serde_json::from_value(e)
                    .unwrap_or_else(|_| RpcError::internal("the peer sent a malformed error"))),
                (Some(v), None) => Ok(v),
                (None, None) => Ok(Value::Null),
            };
            let _ = tx.send(r);
        }
        (_, id) => {
            let e = RpcError::new(INVALID_REQUEST, "not a request, notification or response");
            let id = id.filter(|i| i.is_string() || i.is_number());
            let _ = peer.send(error_msg(id.unwrap_or(Value::Null), &e)).await;
        }
    }
}

#[cfg(test)]
mod tests;
