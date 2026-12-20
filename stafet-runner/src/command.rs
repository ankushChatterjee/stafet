//! The agent's command line. `harness: x` is short for `[stafet, acp, x]`,
//! and this is the only place that says so.

use std::path::Path;

use stafet_proto::AgentRun;

use crate::error::{Error, Result};

/// `run.command`, or the harness bridge in `stafet_bin` (normally this very
/// binary).
pub fn agent_command(run: &AgentRun, stafet_bin: &Path) -> Result<Vec<String>> {
    match (&run.command, &run.harness) {
        (Some(c), None) if !c.is_empty() => Ok(c.clone()),
        (None, Some(h)) if !h.is_empty() => Ok(vec![
            stafet_bin.to_string_lossy().into_owned(),
            "acp".into(),
            h.clone(),
        ]),
        (Some(_), Some(_)) => Err(Error::config("run has both command and harness; keep one")),
        _ => Err(Error::config("run needs a command or a harness")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_expands_to_the_bridge() {
        let run = AgentRun {
            harness: Some("claude-code".into()),
            ..Default::default()
        };
        assert_eq!(
            agent_command(&run, Path::new("/usr/local/bin/stafet")).unwrap(),
            ["/usr/local/bin/stafet", "acp", "claude-code"]
        );
        let run = AgentRun {
            command: Some(vec!["./fix".into(), "--fast".into()]),
            ..Default::default()
        };
        assert_eq!(
            agent_command(&run, Path::new("x")).unwrap(),
            ["./fix", "--fast"]
        );
        let both = AgentRun {
            command: Some(vec!["a".into()]),
            harness: Some("b".into()),
            ..Default::default()
        };
        assert!(agent_command(&both, Path::new("x")).is_err());
        assert!(agent_command(&AgentRun::default(), Path::new("x")).is_err());
    }
}
