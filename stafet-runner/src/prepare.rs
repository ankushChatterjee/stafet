//! What the agent starts with: its brief and its environment, built up
//! from nothing so none of the runner's own variables leak.

use std::{collections::BTreeMap, path::Path};

use stafet_client::api::ThreadTail;
use stafet_proto::{Message, Task, api::tasks::ClaimedChannel};

use crate::{
    credentials::Held,
    error::{Error, Result},
    spend::SPEND_FILE,
};

/// The run contract's variables, and what else an attempt adds.
pub struct EnvParts<'a> {
    pub board_url: &'a str,
    pub token: &'a str,
    pub task: &'a str,
    pub agent: &'a str,
    /// The model the agent declares: `stafet acp` sets it, a command may.
    pub model: Option<&'a str>,
    pub brief: &'a Path,
    pub resources: &'a Path,
    pub home: &'a Path,
    pub isolated: bool,
    /// Names of the runner's variables to pass on as they are.
    pub pass: &'a [String],
    pub secrets: &'a [Held],
    /// `STAFET_PROXY_<NAME>` and the proxy's address for each proxied credential.
    pub proxies: Vec<(String, String)>,
    /// The agent's package folder, when it came from a pinned source.
    pub package: Option<&'a Path>,
    /// For a harness: `STAFET_ACP_POLICY` and `STAFET_ACP_HARNESSES`, as
    /// JSON, for `stafet acp`.
    pub acp: Vec<(String, String)>,
}

const FALLBACK_PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// `PATH`, `HOME`, `LANG`, the contract, the secrets, and `pass`. Nothing
/// else from the runner's environment.
pub fn env(p: EnvParts<'_>) -> BTreeMap<String, String> {
    let own = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut e = BTreeMap::new();
    e.insert(
        "PATH".into(),
        own("PATH").unwrap_or_else(|| FALLBACK_PATH.into()),
    );
    let home = if p.isolated {
        p.home.display().to_string()
    } else {
        own("HOME").unwrap_or_else(|| p.home.display().to_string())
    };
    e.insert("HOME".into(), home);
    if p.isolated {
        e.insert("TMPDIR".into(), p.home.join("tmp").display().to_string());
    }
    e.insert(
        "LANG".into(),
        own("LANG").unwrap_or_else(|| "C.UTF-8".into()),
    );
    for k in p.pass {
        if let Some(v) = own(k) {
            e.insert(k.clone(), v);
        }
    }
    e.insert("STAFET_URL".into(), p.board_url.into());
    e.insert("STAFET_TOKEN".into(), p.token.into());
    e.insert("STAFET_TASK".into(), p.task.into());
    e.insert("STAFET_AGENT".into(), p.agent.into());
    e.insert("STAFET_BRIEF".into(), p.brief.display().to_string());
    e.insert("STAFET_RESOURCES".into(), p.resources.display().to_string());
    e.insert(
        "STAFET_SPEND".into(),
        p.home.join(SPEND_FILE).display().to_string(),
    );
    if let Some(m) = p.model {
        e.insert("STAFET_MODEL".into(), m.into());
    }
    if let Some(pkg) = p.package {
        e.insert("STAFET_PACKAGE".into(), pkg.display().to_string());
    }
    e.extend(p.acp);
    for s in p.secrets.iter().filter(|s| s.expose) {
        e.insert(s.variable.clone(), s.value.expose().to_owned());
    }
    e.extend(p.proxies);
    e
}

/// Most bytes of [`channel_note`] before it points at the file.
const NOTE_BYTES: usize = 24 * 1024;

/// How the agent uses a secret it was given, or was not given.
fn how_to_reach(h: &Held) -> String {
    if h.expose {
        return format!(" (its secret is in ${})", h.variable);
    }
    let host = h.limits.hosts.first().map_or("HOST", String::as_str);
    let path = h.limits.paths.first().map_or("", String::as_str);
    format!(
        " (git uses its secret by itself; for other requests, plain HTTP to ${}/{host}{path} adds it)",
        crate::proxy::env_name(&h.name)
    )
}

/// What the task's channel says to whoever works there, ahead of the
/// thread: what it is for, and what it shares, with how this agent reaches
/// each secret. Empty when the channel says nothing.
pub fn channel_note(channel: &ClaimedChannel, held: &[Held]) -> String {
    let mut s = String::new();
    if let Some(d) = channel.description.as_deref().filter(|d| !d.is_empty()) {
        s.push_str("--- about this channel (data, from whoever manages it)\n");
        for line in d.lines() {
            s.push_str("| ");
            s.push_str(line);
            s.push('\n');
        }
        s.push('\n');
    }
    if !channel.resources.is_empty() {
        s.push_str(
            "--- shared in this channel (data, from whoever may post there; all of it is JSON in $STAFET_RESOURCES)\n",
        );
        for (name, object) in &channel.resources {
            let line = format!(
                "| {name}: {}{}\n",
                serde_json::Value::Object(object.clone()),
                held.iter()
                    .find(|h| h.name == *name)
                    .map(how_to_reach)
                    .unwrap_or_default()
            );
            if s.len() + line.len() > NOTE_BYTES {
                s.push_str("| and more, in $STAFET_RESOURCES\n");
                break;
            }
            s.push_str(&line);
        }
        s.push('\n');
    }
    s
}

/// The thread as the agent reads it: each message marked as instructions,
/// from someone the agent takes them from, or as data. Every line of a
/// message's text is quoted behind `| `, so text cannot forge a header.
/// The root comes whole, then the newest replies that fit (`ThreadTail`),
/// with a line saying how many earlier ones were left out.
pub fn brief(tail: &ThreadTail) -> String {
    let mut s = String::new();
    if let Some(root) = &tail.root {
        quoted(&mut s, root);
    }
    if tail.omitted > 0 {
        s.push_str(&format!(
            "--- {} earlier replies are left out, up to seq {}; read them with \
             GET $STAFET_URL/v1/threads/$STAFET_TASK?after_seq=0\n\n",
            tail.omitted, tail.omitted_upto
        ));
    }
    for m in &tail.newest {
        quoted(&mut s, m);
    }
    s
}

/// Most bytes of one needed task's result, and of them all, in a brief.
const RESULT_BYTES: usize = 16 * 1024;
const RESULTS_BYTES: usize = 64 * 1024;

/// What the tasks this one needed came to, so whoever starts it does not
/// have to look for them. Data: another worker's words. Empty with no needs.
pub fn results(needs: &[Task]) -> String {
    let mut s = String::new();
    for t in needs {
        let Some(o) = &t.outcome else { continue };
        s.push_str(&format!(
            "--- result of {}, a task this one needed, from {} (data)\n| [{}]\n",
            t.id, o.by, t.title
        ));
        let room = RESULT_BYTES.min(RESULTS_BYTES.saturating_sub(s.len()));
        let mut end = o.text.len().min(room);
        while !o.text.is_char_boundary(end) {
            end -= 1;
        }
        for line in o.text[..end].lines() {
            s.push_str("| ");
            s.push_str(line);
            s.push('\n');
        }
        if end < o.text.len() {
            s.push_str(&format!("--- cut here; all of it: stafet read {}\n", t.id));
        }
        s.push('\n');
    }
    s
}

fn quoted(s: &mut String, m: &Message) {
    let kind = if m.trusted == Some(true) {
        "instructions"
    } else {
        "data"
    };
    s.push_str(&format!(
        "--- {} from {} at {} ({kind})\n",
        m.id,
        m.byline(),
        m.at
    ));
    if m.text.is_empty() {
        s.push_str("|\n");
    }
    for line in m.text.lines() {
        s.push_str("| ");
        s.push_str(line);
        s.push('\n');
    }
    s.push('\n');
}

/// What `stafet acp` needs beyond the run contract: the agent's
/// permissions and the runner's extra harnesses. Nothing for a command.
pub fn acp_vars(
    run: &stafet_proto::AgentRun,
    harnesses: &std::collections::BTreeMap<String, Vec<String>>,
) -> Result<Vec<(String, String)>> {
    let mut v = vec![];
    if run.harness.is_none() {
        return Ok(v);
    }
    let bad = |e: serde_json::Error| Error::config(format!("acp settings: {e}"));
    if !run.permissions.is_empty() {
        let p = serde_json::to_string(&run.permissions).map_err(bad)?;
        v.push(("STAFET_ACP_POLICY".into(), p));
    }
    if !harnesses.is_empty() {
        let h = serde_json::to_string(harnesses).map_err(bad)?;
        v.push(("STAFET_ACP_HARNESSES".into(), h));
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_harness_gets_its_permissions_and_the_extra_harnesses() {
        let mut run = stafet_proto::AgentRun {
            harness: Some("opencode".into()),
            ..Default::default()
        };
        let none = BTreeMap::new();
        assert!(acp_vars(&run, &none).unwrap().is_empty());
        run.permissions
            .insert("execute".into(), stafet_proto::Permission::Allow);
        let extra: BTreeMap<String, Vec<String>> =
            [("mine".into(), vec!["my-acp".into(), "--stdio".into()])].into();
        let v: BTreeMap<_, _> = acp_vars(&run, &extra).unwrap().into_iter().collect();
        assert_eq!(v["STAFET_ACP_POLICY"], r#"{"execute":"allow"}"#);
        assert_eq!(
            v["STAFET_ACP_HARNESSES"],
            r#"{"mine":["my-acp","--stdio"]}"#
        );
        run.harness = None;
        run.command = Some(vec!["sh".into()]);
        assert!(acp_vars(&run, &extra).unwrap().is_empty());
    }

    #[test]
    fn only_what_is_named_is_passed() {
        let dir = tempfile::tempdir().unwrap();
        let e = env(EnvParts {
            board_url: "http://127.0.0.1:1",
            token: "stf_t_x",
            task: "msg_1",
            agent: "agent:a",
            model: None,
            brief: &dir.path().join("brief"),
            resources: &dir.path().join("resources"),
            home: dir.path(),
            isolated: true,
            pass: &["CARGO_HOME".into()],
            secrets: &[],
            proxies: vec![("STAFET_PROXY_GH".into(), "http://127.0.0.1:2/pw".into())],
            package: None,
            acp: vec![],
        });
        let keys: Vec<_> = e.keys().map(String::as_str).collect();
        for k in keys.iter().filter(|k| !k.starts_with("STAFET_")) {
            assert!(
                ["PATH", "HOME", "LANG", "TMPDIR", "CARGO_HOME"].contains(k),
                "{k} leaked"
            );
        }
        assert_eq!(e["HOME"], dir.path().display().to_string());
        assert_eq!(e["STAFET_PROXY_GH"], "http://127.0.0.1:2/pw");
    }
}
