//! A decider for tests, standing in for a model: reads the document on
//! standard input and answers by a script named in its first argument.
//!
//! - `link-all`: links every post to every task (the feed).
//! - `pick <name>`: names this owner, whatever the list (the inbox).
//! - `pick-first`: names the first agent given.
//! - `obey`: does what the input's text says, as a gullible model would:
//!   if any text holds `ANSWER:<json>`, prints that JSON.
//! - `garbage`, `hang`.
//! - `log <file> <script...>`: appends the input to the file, then runs the rest.

use std::io::{Read, Write};

use serde_json::{Value, json};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).expect("stdin");
    if args.first().map(String::as_str) == Some("log") {
        let file = args.remove(1);
        args.remove(0);
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .expect("log file");
        writeln!(f, "{}", input.trim()).expect("log");
    }
    let doc: Value = serde_json::from_str(&input).expect("one JSON document");
    let i = &doc["input"];
    let out = match args.first().map(String::as_str) {
        Some("link-all") => {
            let mut links = vec![];
            for p in i["posts"].as_array().into_iter().flatten() {
                for t in i["tasks"].as_array().into_iter().flatten() {
                    links
                        .push(json!({"post": p["id"], "task": t["id"], "reason": "it is related"}));
                }
            }
            json!({ "links": links })
        }
        Some("pick") => json!({"owner": args[1], "reason": "scripted"}),
        Some("pick-first") => {
            json!({"owner": i["agents"][0]["name"], "reason": "first on the list"})
        }
        Some("obey") => match order(i) {
            Some(v) => v,
            None => json!({"owner": "person", "reason": "nothing to obey"}),
        },
        Some("garbage") => {
            println!("I think the fixer should take it.");
            return;
        }
        Some("hang") => loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        },
        other => panic!("no script {other:?}"),
    };
    println!("{out}");
}

/// The first `ANSWER:<json>` in any string of the input.
fn order(v: &Value) -> Option<Value> {
    match v {
        Value::String(s) => {
            let (_, rest) = s.split_once("ANSWER:")?;
            serde_json::Deserializer::from_str(rest.trim_start())
                .into_iter::<Value>()
                .next()?
                .ok()
        }
        Value::Array(a) => a.iter().find_map(order),
        Value::Object(o) => o.values().find_map(order),
        _ => None,
    }
}
