//! The doors into stafet-helper and stafet-bridge: each starts, and acts
//! as the identity the CLI would.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_testkit::TestServer;

#[tokio::test(flavor = "multi_thread")]
async fn mcp_serves_the_board_as_the_login() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "post", "arguments": {"channel": "web", "text": "from mcp"}}}),
    ];
    let stdin: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let o = p.run_in(&["mcp"], &stdin).await.ok();
    let answers: Vec<Value> = o
        .stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let by_id = |id: u64| answers.iter().find(|a| a["id"] == id).unwrap();
    assert_eq!(by_id(2)["result"]["tools"].as_array().unwrap().len(), 10);
    assert_eq!(by_id(3)["result"]["isError"], false, "{}", o.stdout);
    let read = p.run(&["--json", "read", "web"]).await.ok().json();
    assert_eq!(read["messages"][0]["text"], "from mcp");
    assert_eq!(read["messages"][0]["author"], "user:admin");
}

#[tokio::test(flavor = "multi_thread")]
async fn helper_and_acp_refuse_what_they_cannot_run() {
    let m = Machine::new();
    let h = m.run(&["helper", "start"]).await;
    assert_eq!(h.code, 2, "{}", h.all());
    assert!(
        h.stderr.starts_with("error: cannot start the helper: "),
        "{}",
        h.stderr
    );
    let a = m.run(&["acp", "nope"]).await;
    assert_eq!(a.code, 2, "{}", a.all());
    assert!(a.stderr.contains("no harness \"nope\""), "{}", a.stderr);
}

/// The bridge's scripted ACP agent, built now: cargo does not build
/// another crate's examples for this one's tests.
fn scripted_agent() -> String {
    let target = std::path::Path::new(BIN).parent().unwrap();
    let path = target.join("examples/scripted_acp_agent");
    {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let ok = std::process::Command::new(cargo)
            .args([
                "build",
                "-q",
                "-p",
                "stafet-bridge",
                "--example",
                "scripted_acp_agent",
            ])
            .status()
            .unwrap()
            .success();
        assert!(ok, "building the scripted ACP agent");
    }
    path.display().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_takes_the_policy_and_harnesses_the_runner_passes() {
    let agent = scripted_agent();
    let harnesses = json!({"scripted": [agent, "permit"]}).to_string();
    let with = |policy: Option<&str>| {
        let m = Machine::new().with("STAFET_ACP_HARNESSES", &harnesses);
        match policy {
            Some(p) => m.with("STAFET_ACP_POLICY", p),
            None => m,
        }
    };
    let o = with(Some(r#"{"delete": "allow"}"#))
        .run(&["acp", "scripted"])
        .await;
    assert_eq!(
        (o.code, o.stdout.trim()),
        (0, "permission: y"),
        "{}",
        o.all()
    );
    let o = with(Some(r#"{"default": "deny"}"#))
        .run(&["acp", "scripted"])
        .await;
    assert_eq!(
        (o.code, o.stdout.trim()),
        (0, "permission: n"),
        "{}",
        o.all()
    );
    // No policy: deleting asks a person, and here there is no board to ask.
    let o = with(None).run(&["acp", "scripted"]).await;
    assert_eq!(o.code, 1, "{}", o.all());
    assert!(o.stderr.contains("needs approval"), "{}", o.stderr);
    let o = with(Some(r#"{"delete": "maybe"}"#))
        .run(&["acp", "scripted"])
        .await;
    assert_eq!(o.code, 2, "{}", o.all());
    assert!(o.stderr.contains("STAFET_ACP_POLICY"), "{}", o.stderr);
}
