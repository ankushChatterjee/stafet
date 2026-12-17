use std::time::Instant;

use serde::Deserialize;

use super::*;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pick {
    owner: String,
}

impl Answer<Vec<String>> for Pick {
    fn schema() -> Value {
        json!({"type": "object", "properties": {"owner": {"type": "string"}}, "required": ["owner"]})
    }
    fn check(&self, names: &Vec<String>) -> Result<(), String> {
        if names.contains(&self.owner) {
            Ok(())
        } else {
            Err(format!("{} is not one of the names given", self.owner))
        }
    }
}

fn decider(script: &str, timeout: u64, concurrency: usize) -> Decider {
    let c = DeciderConfig {
        command: Some(vec!["sh".into(), "-c".into(), script.into()]),
        rules: None,
        timeout,
        max_output: 4096,
        concurrency,
        env: vec![],
    };
    Decider::new(&c).unwrap()
}

fn names() -> Vec<String> {
    vec!["agent:a".into(), "agent:b".into()]
}

#[tokio::test]
async fn a_checked_answer_comes_back() {
    let d = decider(r#"cat >/dev/null; echo '{"owner": "agent:b"}'"#, 5, 1);
    let p: Pick = d.decide("pick", &names()).await.unwrap();
    assert_eq!(p.owner, "agent:b");
}

#[tokio::test]
async fn a_bad_answer_is_asked_again_with_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("docs");
    // First call: an owner not on the list. Second: the right one, but only
    // if the document says what was wrong.
    let script = format!(
        r#"cat >> {log}; echo >> {log}
           if grep -q 'agent:evil is not one of' {log}; then echo '{{"owner":"agent:a"}}';
           else echo '{{"owner":"agent:evil"}}'; fi"#,
        log = log.display()
    );
    let d = decider(&script, 5, 1);
    let p: Pick = d.decide("pick", &names()).await.unwrap();
    assert_eq!(p.owner, "agent:a");
    let docs = std::fs::read_to_string(&log).unwrap();
    assert_eq!(docs.lines().count(), 2);
}

#[tokio::test]
async fn garbage_twice_is_an_error() {
    for script in [
        "echo 'I think agent:a should do it'",
        r#"echo '{"owner": "agent:zzz"}'"#,
        r#"echo '{"owner": "agent:a", "also": "rm -rf /"}'"#,
        r#"echo '{"owner": "agent:a"}{"owner": "agent:b"}'"#,
    ] {
        let r = decider(script, 5, 1)
            .decide::<_, Pick>("pick", &names())
            .await;
        assert!(matches!(r, Err(DecideError::Invalid(_))), "{script}: {r:?}");
    }
}

#[tokio::test]
async fn limits_hold() {
    let t = Instant::now();
    let r = decider("sleep 30", 1, 1)
        .decide::<_, Pick>("p", &names())
        .await;
    assert_eq!(r.unwrap_err(), DecideError::Timeout(Duration::from_secs(1)));
    assert!(t.elapsed() < Duration::from_secs(5));
    let r = decider("yes", 5, 1).decide::<_, Pick>("p", &names()).await;
    assert_eq!(r.unwrap_err(), DecideError::TooLarge(4096));
    let r = decider("echo nope >&2; exit 3", 5, 1)
        .decide::<_, Pick>("p", &names())
        .await;
    assert_eq!(r.unwrap_err(), DecideError::Exit(Some(3), "nope".into()));
}

#[tokio::test]
async fn the_environment_is_clean() {
    // Cargo sets it for the test process; the decider must not inherit it.
    assert!(std::env::var("CARGO_MANIFEST_DIR").is_ok());
    let d = decider(
        r#"if [ -n "$CARGO_MANIFEST_DIR" ]; then echo '{"owner":"agent:b"}';
           else echo '{"owner":"agent:a"}'; fi"#,
        5,
        1,
    );
    let p: Pick = d.decide("p", &names()).await.unwrap();
    assert_eq!(p.owner, "agent:a", "the decider saw our environment");
}

#[tokio::test]
async fn concurrency_is_limited() {
    let d = std::sync::Arc::new(decider(r#"sleep 0.4; echo '{"owner":"agent:a"}'"#, 5, 1));
    let t = Instant::now();
    let n = names();
    let (a, b) = tokio::join!(d.decide::<_, Pick>("p", &n), d.decide::<_, Pick>("p", &n));
    a.unwrap();
    b.unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(800),
        "{:?}",
        t.elapsed()
    );
}
