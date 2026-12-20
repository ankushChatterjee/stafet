//! Channel rules: who may start a thread, and who may join an agent.

use stafet_proto::{Principal, api::log::JoinPolicy};

/// Whether `who`, a member of `teams`, may start a thread or a task in a
/// channel whose posters are `posters`. No posters: anyone who may post.
pub fn may_start_thread(posters: &[Principal], who: &Principal, teams: &[Principal]) -> bool {
    posters.is_empty() || posters.iter().any(|p| p == who || teams.contains(p))
}

/// Who asks to join an agent to a channel, as the board found them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Joiner {
    /// Manages the channel.
    pub manages_channel: bool,
    /// Is of the agent's owner, manages the agent, or is a runner that may
    /// host it.
    pub speaks_for_agent: bool,
}

/// Whether the join goes ahead. Joining gives the agent the channel's
/// posts and its posters' instructions, so the agent's side must agree
/// (its owner, or a runner that may host it), and the channel's side must
/// too: its manager, or an open channel.
pub fn may_join(policy: JoinPolicy, j: Joiner) -> Result<(), &'static str> {
    if !j.speaks_for_agent && !j.manages_channel {
        return Err(
            "only the agent's owner, a runner that may host it, or the channel's manager joins it",
        );
    }
    if !j.speaks_for_agent {
        // A manager may not volunteer someone else's agent.
        return Err("the agent's owner, or a runner that may host it, joins it");
    }
    if policy == JoinPolicy::Closed && !j.manages_channel {
        return Err("the channel is closed to joins: its manager joins agents");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Principal {
        s.parse().unwrap()
    }

    #[test]
    fn only_posters_start_threads_when_there_are_posters() {
        let posters = [p("agent:orchestrator"), p("team:leads")];
        assert!(may_start_thread(&[], &p("user:ada"), &[]));
        assert!(may_start_thread(&posters, &p("agent:orchestrator"), &[]));
        assert!(may_start_thread(
            &posters,
            &p("user:bo"),
            &[p("team:leads")]
        ));
        assert!(!may_start_thread(&posters, &p("agent:worker"), &[]));
        assert!(!may_start_thread(
            &posters,
            &p("user:ada"),
            &[p("team:web")]
        ));
    }

    #[test]
    fn a_join_needs_the_agents_side_and_the_channels() {
        let both = Joiner {
            manages_channel: true,
            speaks_for_agent: true,
        };
        let agent_side = Joiner {
            manages_channel: false,
            speaks_for_agent: true,
        };
        let channel_side = Joiner {
            manages_channel: true,
            speaks_for_agent: false,
        };
        let neither = Joiner {
            manages_channel: false,
            speaks_for_agent: false,
        };
        assert!(may_join(JoinPolicy::Open, agent_side).is_ok());
        assert!(may_join(JoinPolicy::Closed, agent_side).is_err());
        assert!(may_join(JoinPolicy::Closed, both).is_ok());
        assert!(may_join(JoinPolicy::Open, channel_side).is_err());
        assert!(may_join(JoinPolicy::Open, neither).is_err());
    }
}
