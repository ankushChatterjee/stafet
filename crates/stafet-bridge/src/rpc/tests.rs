use std::sync::atomic::AtomicUsize;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, duplex};

use super::*;

/// Answers `echo` at once, `slow` after its `ms`, and counts `note`s.
#[derive(Default)]
struct Echo {
    notes: AtomicUsize,
}

impl Handler for Echo {
    fn request(
        &self,
        _peer: &Peer,
        method: &str,
        params: Value,
        _cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<Value, RpcError>> {
        let method = method.to_owned();
        Box::pin(async move {
            match method.as_str() {
                "echo" => Ok(params),
                "slow" => {
                    let ms = params["ms"].as_u64().unwrap_or(0);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    Ok(params)
                }
                m => Err(RpcError::method_not_found(m)),
            }
        })
    }

    fn notification(&self, _peer: &Peer, method: &str, _params: Value) {
        if method == "note" {
            self.notes.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn pair() -> (Connection, Connection, Arc<Echo>) {
    let (a, b) = duplex(1 << 16);
    let (ar, aw) = tokio::io::split(a);
    let (br, bw) = tokio::io::split(b);
    let echo = Arc::new(Echo::default());
    let left = connect(ar, aw, echo.clone(), Limits::default());
    let right = connect(br, bw, echo.clone(), Limits::default());
    (left, right, echo)
}

#[tokio::test]
async fn both_sides_ask_and_answer_concurrently() {
    let (l, r, _) = pair();
    let slow = {
        let p = l.peer.clone();
        tokio::spawn(async move { p.request("slow", json!({"ms": 300})).await })
    };
    // Asked after the slow one, answered before it.
    let t = std::time::Instant::now();
    let v = l.peer.request("echo", json!({"x": 1})).await.unwrap();
    assert_eq!(v, json!({"x": 1}));
    assert!(t.elapsed() < Duration::from_millis(250));
    let back = r
        .peer
        .request("echo", json!("from the right"))
        .await
        .unwrap();
    assert_eq!(back, json!("from the right"));
    assert_eq!(slow.await.unwrap().unwrap(), json!({"ms": 300}));
    let err = l.peer.request("nope", json!({})).await.unwrap_err();
    assert!(matches!(err, CallError::Rpc(e) if e.code == METHOD_NOT_FOUND));
}

#[tokio::test]
async fn a_cancelled_request_gets_no_answer() {
    let (a, b) = duplex(1 << 16);
    let (ar, aw) = tokio::io::split(a);
    let server = connect(ar, aw, Arc::new(Echo::default()), Limits::default());
    let (br, mut bw) = tokio::io::split(b);
    let mut lines = tokio::io::BufReader::new(br).lines();
    bw.write_all(
        b"{\"jsonrpc\":\"2.0\",\"id\":\"s\",\"method\":\"slow\",\"params\":{\"ms\":200}}\n",
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(server.peer.cancel_incoming(&json!("s")));
    bw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"echo\",\"params\":2}\n")
        .await
        .unwrap();
    let first = lines.next_line().await.unwrap().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&first).unwrap()["id"], 2);
    let more = tokio::time::timeout(Duration::from_millis(400), lines.next_line()).await;
    assert!(
        more.is_err(),
        "the cancelled request was answered: {more:?}"
    );
}

#[tokio::test]
async fn garbage_is_answered_and_reading_goes_on() {
    let (a, b) = duplex(1 << 16);
    let (ar, aw) = tokio::io::split(a);
    let echo = Arc::new(Echo::default());
    let limits = Limits {
        max_line: 64,
        max_concurrent: 4,
    };
    let _server = connect(ar, aw, echo.clone(), limits);
    let (br, mut bw) = tokio::io::split(b);
    let mut lines = tokio::io::BufReader::new(br).lines();
    let long = format!("{{\"x\":\"{}\"}}\n", "y".repeat(100));
    for l in [
        "not json\n",
        "[1,2]\n",
        &long,
        "{\"jsonrpc\":\"2.0\",\"method\":\"note\"}\n",
    ] {
        bw.write_all(l.as_bytes()).await.unwrap();
    }
    bw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"echo\",\"params\":9}\n")
        .await
        .unwrap();
    let mut codes = vec![];
    loop {
        let v: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        if v["id"] == 9 {
            assert_eq!(v["result"], 9);
            break;
        }
        codes.push(v["error"]["code"].as_i64().unwrap());
    }
    assert_eq!(codes, [PARSE_ERROR, INVALID_REQUEST, INVALID_REQUEST]);
    assert_eq!(echo.notes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn closing_fails_what_waits() {
    let (a, b) = duplex(1 << 16);
    let (ar, aw) = tokio::io::split(a);
    let c = connect(ar, aw, Arc::new(Echo::default()), Limits::default());
    let p = c.peer.clone();
    let waiting = tokio::spawn(async move { p.request("echo", json!(1)).await });
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(b);
    let r = waiting.await.unwrap();
    assert!(matches!(r, Err(CallError::Closed)), "{r:?}");
    let t = c
        .peer
        .request_timeout("echo", json!(1), Duration::from_millis(50))
        .await;
    assert!(t.is_err());
}
