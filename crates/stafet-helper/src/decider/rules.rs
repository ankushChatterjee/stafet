//! `decider: { rules: rules.yaml }`: the inbox without a model. The first
//! rule whose channel and labels match names the owner; anything else goes
//! to the channel's person.
//!
//! ```yaml
//! rules:
//!   - channel: incidents        # this channel and below
//!     labels: { kind: bug }     # all must be set to these values
//!     assign: agent:web/fixer
//! ```

use serde::Deserialize;
use stafet_proto::{ChannelPath, Labels, Principal};

use crate::Error;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    #[serde(default)]
    pub channel: Option<ChannelPath>,
    #[serde(default)]
    pub labels: Labels,
    pub assign: Principal,
}

impl Rules {
    pub fn load(path: &std::path::Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("{}: {e}", path.display())))?;
        serde_norway::from_str(&text).map_err(|e| Error::Config(format!("{}: {e}", path.display())))
    }

    /// The owner for a task in `channel` with `labels`, among `allowed`.
    pub fn pick<'a>(
        &'a self,
        channel: &ChannelPath,
        labels: &Labels,
        allowed: &[Principal],
    ) -> Option<&'a Principal> {
        self.rules
            .iter()
            .filter(|r| r.channel.as_ref().is_none_or(|c| c.covers(channel)))
            .filter(|r| r.labels.iter().all(|(k, v)| labels.get(k) == Some(v)))
            .map(|r| &r.assign)
            .find(|a| allowed.contains(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_matching_allowed_rule_wins() {
        let r: Rules = serde_norway::from_str(
            "rules:\n\
             - { channel: incidents, labels: { kind: bug }, assign: 'agent:fixer' }\n\
             - { channel: incidents, assign: 'agent:triage' }\n",
        )
        .unwrap();
        let fixer: Principal = "agent:fixer".parse().unwrap();
        let triage: Principal = "agent:triage".parse().unwrap();
        let ch: ChannelPath = "incidents/checkout".parse().unwrap();
        let bug: Labels = [("kind".into(), "bug".into())].into();
        let all = [fixer.clone(), triage.clone()];
        assert_eq!(r.pick(&ch, &bug, &all), Some(&fixer));
        assert_eq!(r.pick(&ch, &Labels::new(), &all), Some(&triage));
        assert_eq!(
            r.pick(&ch, &bug, std::slice::from_ref(&triage)),
            Some(&triage)
        );
        assert_eq!(r.pick(&"web".parse().unwrap(), &bug, &all), None);
    }

    #[test]
    fn the_example_file_loads() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/deciders/rules.yaml");
        assert_eq!(Rules::load(&p).unwrap().rules.len(), 3);
    }
}
