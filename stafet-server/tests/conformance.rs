//! The conformance suite (docs/16) against an in-process server with a
//! 3 s lease, so the lease scenarios run too. Every scenario must pass.
//! And the oracle, run by hand since it needs Vercel's board built beside
//! this repo: `cargo test -p stafet-server --test conformance -- --ignored`.

mod common;
mod support;

use std::time::Duration;

use stafet_client::{Client, StaticToken};
use stafet_conformance::{Options, Outcome};
use stafet_testkit::TestServer;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_scenario_passes() {
    // With a master key, or the hook scenarios have nothing to check.
    let key = support::master_key_file();
    let k = key.clone();
    let server = TestServer::start_custom(features(3), move |c| {
        quick(c);
        c.master_key_file = Some(k);
    })
    .await;
    let admin = server.admin().await;
    let client = Client::builder(&server.url)
        .credential(StaticToken::new(admin.token.clone()))
        .insecure_http(true)
        .build()
        .expect("a client");
    let opts = Options {
        only: std::env::var("CONFORMANCE_ONLY")
            .map(|s| s.split(',').map(str::to_owned).collect())
            .unwrap_or_default(),
        timeout: Duration::from_secs(60),
        ..Options::default()
    };
    let report = stafet_conformance::run(client, stafet_conformance::scenarios(), opts)
        .await
        .expect("the suite runs");
    let mut bad = vec![];
    for s in &report.scenarios {
        match &s.outcome {
            Outcome::Pass => {}
            Outcome::Skip { reason } => bad.push(format!("{}: skipped: {reason}", s.name)),
            Outcome::Fail(f) => bad.push(format!(
                "{}: expected {}, got {}",
                s.name, f.expected, f.got
            )),
        }
    }
    eprintln!(
        "{} passed, {} failed, {} skipped",
        report.passed(),
        report.failed(),
        report.skipped()
    );
    let _ = std::fs::remove_file(key);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Random task sequences on this server and on a local board, compared.
/// `ORACLE_SEEDS` is how many (300), `ORACLE_SEED` replays one, and
/// `BOARD_CLI` is the board's `dist/cli.mjs`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs node and Vercel's board built at BOARD_CLI"]
async fn the_oracle_finds_no_unexpected_difference() {
    use stafet_conformance::oracle::{Board, BoardProcess, Stafet, compare};
    let cli = std::env::var("BOARD_CLI")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_default();
            format!("{home}/codespace/board/packages/board/dist/cli.mjs").into()
        });
    if !cli.exists() {
        eprintln!("skipped: no board CLI at {}", cli.display());
        return;
    }
    let seeds: Vec<u64> = match std::env::var("ORACLE_SEED") {
        Ok(one) => vec![one.parse().expect("a seed")],
        Err(_) => {
            let n = std::env::var("ORACLE_SEEDS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(300);
            (1..=n).collect()
        }
    };
    // A lease longer than any sequence, as the board's.
    let server = server(300).await;
    let admin = server.admin().await;
    let client = Client::builder(&server.url)
        .credential(StaticToken::new(admin.token.clone()))
        .insecure_http(true)
        .build()
        .expect("a client");
    let board = BoardProcess::start(&cli).await.expect("the board starts");
    let mut s = Stafet::new(client).await.expect("the Stafet side");
    let mut b = Board::new(&board);
    let report = compare(&mut s, &mut b, seeds)
        .await
        .expect("the oracle runs");
    s.finish().await;
    drop(board);
    eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
    assert!(
        report.unexpected.is_empty(),
        "{} unexpected differences",
        report.unexpected.len()
    );
}

use common::{features, quick, server};
