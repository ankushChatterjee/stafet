//! Channel rules: who may start a thread.

use stafet_proto::Principal;

/// Whether `who`, a member of `teams`, may start a thread or a task in a
/// channel whose posters are `posters`. No posters: anyone who may post.
pub fn may_start_thread(posters: &[Principal], who: &Principal, teams: &[Principal]) -> bool {
    posters.is_empty() || posters.iter().any(|p| p == who || teams.contains(p))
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
}
