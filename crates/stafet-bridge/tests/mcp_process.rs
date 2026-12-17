//! `stafet mcp` as a real process: every line on its standard output is a
//! JSON-RPC message, and it exits when its input ends.

use std::{process::Stdio, time::Duration};

use serde_json::{Value, json};
use stafet_client::fake::{FakeBoard, Reply};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn bin() -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|d| d.join("examples").join("mcp_stdio"))
        .find(|p| p.is_file())
        .expect("the mcp_stdio example; `cargo test -p stafet-bridge` builds it")
}

#[tokio::test]
async fn stdout_carries_only_protocol() {
    let board = FakeBoard::start().await;
    board.on("POST", "/channels/web/messages", |_| Reply::hang_up());
    let mut child = tokio::process::Command::new(bin())
        .env_clear()
        .env("STAFET_URL", board.url())
        .env("STAFET_TOKEN", "stf_a_x")
        .env("RUST_LOG", "trace")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                      "io.modelcontextprotocol/clientCapabilities": {}});
    let msgs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"_meta": meta}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"_meta": meta,
               "name": "post", "arguments": {"channel": "web", "text": "hi"}}}),
    ];
    for m in msgs {
        stdin.write_all(format!("{m}\n").as_bytes()).await.unwrap();
    }
    stdin.write_all(b"garbage\n").await.unwrap();
    drop(stdin);
    let out = tokio::time::timeout(Duration::from_secs(60), async {
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut all = vec![];
        while let Some(l) = lines.next_line().await.unwrap() {
            all.push(l);
        }
        all
    })
    .await
    .expect("it exits when its input ends");
    let parsed: Vec<Value> = out
        .iter()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|_| panic!("not JSON: {l}")))
        .collect();
    assert!(parsed.iter().all(|v| v["jsonrpc"] == "2.0"));
    let ids: Vec<_> = parsed.iter().map(|v| v["id"].clone()).collect();
    for id in [json!(1), json!(2), json!(3), Value::Null] {
        assert!(ids.contains(&id), "{id} missing from {out:?}");
    }
    let call = parsed.iter().find(|v| v["id"] == 3).unwrap();
    assert_eq!(call["result"]["isError"], true, "{call}");
}
