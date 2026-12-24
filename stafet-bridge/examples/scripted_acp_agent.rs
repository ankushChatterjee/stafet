//! An ACP agent with no model, for the bridge's tests. Its first argument
//! picks a script; some misbehave on purpose. Never a real harness.
//!
//! good     reads, writes and runs a command in the workspace, then ends its turn
//! outside  tries to read and write outside the workspace, and reports what it got
//! ask      asks permission to delete, then waits to be cancelled
//! permit   asks permission to delete, and says which option it got
//! hang     never answers a prompt, not even a cancel
//! garbage  writes lines that are not JSON-RPC, then ends its turn
//! flood    sends many updates and requests at once, then ends its turn
//! refuse   ends its turn with `refusal`
//! models   offers two models, then falls back to one that is not offered
//! steer    can be steered: waits for a message during its turn, and repeats it
//! deaf     says it can be steered, and then does not take the message
//! echo     repeats each prompt
//! slow     runs a tool that says nothing for a second
//! patient  waits for `session/cancel`, then ends its turn with `cancelled`

use std::{
    io::{BufRead, Write},
    sync::mpsc,
};

use serde_json::{Value, json};

struct Agent {
    rx: mpsc::Receiver<Value>,
    next: u64,
    cancelled: bool,
    script: String,
    cwd: String,
    model: String,
}

fn options(model: &str) -> Value {
    json!([{"id": "llm", "name": "Model", "category": "model", "type": "select", "currentValue": model,
            "options": [{"value": "m-small", "name": "Small"}, {"value": "m-big", "name": "Big"}]}])
}

fn send(v: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}").unwrap();
    out.flush().unwrap();
}

impl Agent {
    fn recv(&mut self) -> Option<Value> {
        let v = self.rx.recv().ok()?;
        if v["method"] == "session/cancel" {
            self.cancelled = true;
        }
        Some(v)
    }

    /// Asks the client and waits for its answer, noting a cancel on the way.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let v = self.recv().expect("an answer");
            if v["id"] == id && v.get("method").is_none() {
                return v;
            }
        }
    }

    fn say(&self, text: &str) {
        send(
            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "s1",
            "update": {"sessionUpdate": "agent_message_chunk",
                       "content": {"type": "text", "text": text}}}}),
        );
    }

    fn tool(&self, id: &str) {
        send(
            &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "s1",
            "update": {"sessionUpdate": "tool_call", "toolCallId": id, "title": id,
                       "kind": "read", "status": "pending"}}}),
        );
    }

    fn prompt(&mut self, turn: u32, prompt: &Value) -> &'static str {
        let text = prompt[0]["text"].as_str().unwrap_or_default().to_owned();
        let cwd = self.cwd.clone();
        let f = move |n: &str| format!("{cwd}/{n}");
        match self.script.as_str() {
            "good" if turn > 1 => {
                let n = text.matches("[msg_").count();
                self.say(&format!("Saw {n} new messages."));
                "end_turn"
            }
            "good" => {
                self.say("Looking.");
                self.tool("read");
                let w = self.ask(
                    "fs/write_text_file",
                    json!({"sessionId": "s1", "path": f("out/result.txt"), "content": "fixed\n"}),
                );
                assert!(w.get("result").is_some(), "{w}");
                let r = self.ask(
                    "fs/read_text_file",
                    json!({"sessionId": "s1", "path": f("out/result.txt")}),
                );
                let t = self.ask(
                    "terminal/create",
                    json!({"sessionId": "s1", "command": "sh", "args": ["-c", "echo ran"]}),
                );
                let tid = t["result"]["terminalId"].clone();
                self.ask(
                    "terminal/wait_for_exit",
                    json!({"sessionId": "s1", "terminalId": tid}),
                );
                let o = self.ask(
                    "terminal/output",
                    json!({"sessionId": "s1", "terminalId": tid}),
                );
                self.ask(
                    "terminal/release",
                    json!({"sessionId": "s1", "terminalId": tid}),
                );
                let first_line = text.lines().next().unwrap_or_default().to_owned();
                self.say(&format!(
                    "Done: {} / {} / prompt began {first_line:?}",
                    r["result"]["content"].as_str().unwrap_or("?").trim(),
                    o["result"]["output"].as_str().unwrap_or("?").trim()
                ));
                "end_turn"
            }
            "outside" => {
                let a = self.ask(
                    "fs/read_text_file",
                    json!({"sessionId": "s1", "path": "/etc/hosts"}),
                );
                let b = self.ask(
                    "fs/read_text_file",
                    json!({"sessionId": "s1", "path": f("link/secret")}),
                );
                let c = self.ask(
                    "fs/write_text_file",
                    json!({"sessionId": "s1", "path": f("link/planted"), "content": "x"}),
                );
                let d = self.ask(
                    "terminal/create",
                    json!({"sessionId": "s1", "command": "true", "cwd": "/"}),
                );
                let refused = [a, b, c, d]
                    .iter()
                    .filter(|v| v.get("error").is_some())
                    .count();
                self.say(&format!("refused {refused} of 4"));
                "end_turn"
            }
            "ask" => {
                let r = self.ask(
                    "session/request_permission",
                    json!({"sessionId": "s1",
                    "toolCall": {"toolCallId": "t1", "title": "rm -rf build", "kind": "delete"},
                    "options": [{"optionId": "y", "name": "Allow", "kind": "allow_once"},
                                {"optionId": "n", "name": "Reject", "kind": "reject_once"}]}),
                );
                assert_eq!(r["result"]["outcome"]["outcome"], "cancelled", "{r}");
                while !self.cancelled {
                    self.recv();
                }
                "cancelled"
            }
            "permit" => {
                let r = self.ask(
                    "session/request_permission",
                    json!({"sessionId": "s1",
                    "toolCall": {"toolCallId": "t1", "title": "rm -rf build", "kind": "delete"},
                    "options": [{"optionId": "y", "name": "Allow", "kind": "allow_once"},
                                {"optionId": "n", "name": "Reject", "kind": "reject_once"}]}),
                );
                let o = &r["result"]["outcome"];
                if o["outcome"] == "selected" {
                    self.say(&format!(
                        "permission: {}",
                        o["optionId"].as_str().unwrap_or("?")
                    ));
                    "end_turn"
                } else {
                    while !self.cancelled {
                        self.recv();
                    }
                    "cancelled"
                }
            }
            "patient" => {
                while !self.cancelled {
                    self.recv();
                }
                "cancelled"
            }
            "hang" => loop {
                self.recv();
            },
            "garbage" => {
                println!("this is not json");
                println!("{{\"jsonrpc\": \"2.0\", \"result\": 1}}");
                println!("[1, 2, 3]");
                self.say("Survived.");
                "end_turn"
            }
            "flood" => {
                for i in 0..5000 {
                    self.say(&format!("{i} "));
                }
                for i in 0..200 {
                    send(
                        &json!({"jsonrpc": "2.0", "id": 10_000 + i, "method": "fs/read_text_file",
                                 "params": {"sessionId": "s1", "path": "/etc/hosts"}}),
                    );
                }
                let mut answers = 0;
                while answers < 200 {
                    if self.recv().is_some_and(|v| v.get("error").is_some()) {
                        answers += 1;
                    }
                }
                self.tool("done");
                self.say("Flooded.");
                "end_turn"
            }
            "models" => {
                send(
                    &json!({"jsonrpc": "2.0", "method": "session/update", "params": {
                    "sessionId": "s1",
                    "update": {"sessionUpdate": "config_option_update",
                               "configOptions": options("m-fallback")}}}),
                );
                self.say(&format!("Ran {}.", self.model));
                "end_turn"
            }
            "steer" | "deaf" if turn > 1 => {
                self.say(&text);
                "end_turn"
            }
            "steer" | "deaf" => {
                let takes = self.script == "steer";
                let told = loop {
                    let v = self.recv().expect("a message to steer by");
                    if v["method"] == "_session/steering" {
                        break v;
                    }
                };
                let outcome = if takes { "injected" } else { "promptRequired" };
                send(&json!({"jsonrpc": "2.0", "id": told["id"], "result": {"outcome": outcome}}));
                if takes {
                    let got = told["params"]["prompt"][0]["text"].as_str().unwrap_or("");
                    self.say(&format!("turn {turn} was told {got}"));
                } else {
                    self.say(&format!("turn {turn} is over"));
                }
                "end_turn"
            }
            "echo" => {
                self.say(&format!("{}{text}", if turn > 1 { "SECOND" } else { "" }));
                "end_turn"
            }
            "slow" => {
                self.tool("build");
                std::thread::sleep(std::time::Duration::from_secs(1));
                self.say("Built.");
                "end_turn"
            }
            "refuse" => "refusal",
            s => panic!("no script {s}"),
        }
    }
}

fn main() {
    let script = std::env::args().nth(1).expect("a script name");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str::<Value>(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    let mut a = Agent {
        rx,
        next: 0,
        cancelled: false,
        script,
        cwd: String::new(),
        model: "m-small".into(),
    };
    let mut turn = 0;
    while let Some(msg) = a.recv() {
        let id = msg["id"].clone();
        let result = match msg["method"].as_str() {
            Some("initialize") => json!({"protocolVersion": 1, "agentCapabilities": {},
                                          "authMethods": [],
                                          "_meta": {"steering": {"supported":
                                              matches!(a.script.as_str(), "steer" | "deaf")}}}),
            Some("session/new") => {
                a.cwd = msg["params"]["cwd"].as_str().unwrap_or_default().to_owned();
                assert_eq!(msg["params"]["mcpServers"][0]["name"], "stafet");
                match a.script.as_str() {
                    "models" => json!({"sessionId": "s1", "configOptions": options(&a.model)}),
                    _ => json!({"sessionId": "s1"}),
                }
            }
            Some("session/set_config_option") => {
                assert_eq!(msg["params"]["configId"], "llm");
                a.model = msg["params"]["value"].as_str().unwrap().to_owned();
                json!({"configOptions": options(&a.model)})
            }
            Some("session/prompt") => {
                turn += 1;
                a.cancelled = false;
                let reason = a.prompt(turn, &msg["params"]["prompt"]);
                json!({"stopReason": reason})
            }
            _ => continue,
        };
        send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }
}
