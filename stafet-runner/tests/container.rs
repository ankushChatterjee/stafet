//! The container, really run by the machine's Docker. Skipped where Docker
//! or the image is missing: a test downloads nothing.

mod common;

use std::{collections::BTreeMap, os::unix::fs::MetadataExt, process::Command, time::Duration};

use common::*;
use stafet_runner::{
    isolation::{Container, Isolation, Places},
    supervisor::{Exit, Launch, Process},
};

const IMAGE: &str = "debian:bookworm-slim";

fn docker(args: &[&str]) -> Option<String> {
    let o = Command::new("docker").args(args).output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

fn places(d: &Dirs, name: &str) -> Option<Places> {
    if docker(&["image", "inspect", IMAGE]).is_none() {
        eprintln!("skipped: no Docker with {IMAGE}");
        return None;
    }
    let p = |s: &str| {
        let x = d.path(s);
        std::fs::create_dir_all(&x).unwrap();
        x
    };
    let at = Places {
        workspace: p("ws"),
        package: Some(p("pkg")),
        home: p("home"),
        state_dir: p("private"),
        ports: vec![],
        name: format!("{name}-{}", std::process::id()),
    };
    std::fs::write(d.path("pkg/AGENT.md"), "instructions").unwrap();
    std::fs::write(d.path("private/canary"), "not-for-agents").unwrap();
    Some(at)
}

fn start(at: &Places, script: &str) -> Process {
    let env = BTreeMap::from([
        ("PATH".into(), std::env::var("PATH").unwrap()),
        ("HOME".into(), at.home.display().to_string()),
        ("GREETING".into(), "hello".into()),
    ]);
    let launch = Launch {
        argv: sh(script),
        env,
        cwd: at.workspace.clone(),
    };
    let w = Container::new("docker".into(), IMAGE.into())
        .wrap(launch, at)
        .unwrap();
    Process::spawn(&w, vec![], 4096).unwrap()
}

#[tokio::test]
async fn an_agent_works_in_a_container_and_its_files_are_the_runners() {
    let d = Dirs::new();
    let Some(at) = places(&d, "works") else {
        return;
    };
    let script = format!(
        "echo \"$GREETING\" > made && echo x > \"$HOME/h\" && cat {pkg}/AGENT.md
         echo x > {pkg}/AGENT.md && echo package-written
         cat {state}/canary && echo state-read
         exit 7",
        pkg = at.package.as_ref().unwrap().display(),
        state = at.state_dir.display()
    );
    let mut p = start(&at, &script);
    assert_eq!(p.wait().await, Exit::Code(7), "{}", p.output.stderr());
    p.stop(Duration::from_secs(2)).await;
    assert_eq!(p.output.stdout(), "instructions", "{}", p.output.stderr());
    let made = at.workspace.join("made");
    assert_eq!(std::fs::read_to_string(&made).unwrap(), "hello\n");
    // Another user's files would stay behind when the workspace is removed.
    let us = std::fs::metadata(&at.workspace).unwrap().uid();
    for f in [made, at.home.join("h")] {
        assert_eq!(std::fs::metadata(&f).unwrap().uid(), us, "{f:?}");
    }
}

#[tokio::test]
async fn stopping_it_lets_the_agent_tidy_up_and_leaves_no_container() {
    let d = Dirs::new();
    let Some(at) = places(&d, "stops") else {
        return;
    };
    let mut p = start(
        &at,
        "trap 'echo tidy > tidied; exit 3' TERM; echo up; while :; do sleep 0.05; done",
    );
    let from = std::time::Instant::now();
    while p.output.stdout().is_empty() {
        assert!(from.elapsed().as_secs() < 20, "{}", p.output.stderr());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    p.stop(Duration::from_secs(10)).await;
    Container::new("docker".into(), IMAGE.into()).cleanup(&at);
    assert!(at.workspace.join("tidied").exists());
    let name = format!("name=stafet-{}", at.name);
    assert_eq!(docker(&["ps", "-aq", "--filter", &name]).unwrap(), "");
}
