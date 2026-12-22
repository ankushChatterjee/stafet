//! Whose words steer an agent.

use stafet_proto::Principal;

/// `Message.trusted` for `reader`: `None` when the reader is not an agent.
/// An agent's own words are trusted. Anyone else's are when the policies
/// would let the agent take a task made of them, and say its words are
/// instructions: `takes` is `Some(true)` for that, `Some(false)` when it
/// could take the task but its words are data, `None` when it could not.
pub fn trusted(author: &Principal, reader: &Principal, takes: Option<bool>) -> Option<bool> {
    if !reader.is_agent() {
        return None;
    }
    Some(author == reader || takes == Some(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Principal {
        s.parse().unwrap()
    }

    #[test]
    fn only_words_an_agent_would_take_as_instructions_are_trusted() {
        let (ada, fixer) = (p("user:ada"), p("agent:web/fixer"));
        assert_eq!(trusted(&ada, &fixer, Some(true)), Some(true));
        // Takes the work, reads the words as data: a hook's task.
        assert_eq!(trusted(&p("hook:gh"), &fixer, Some(false)), Some(false));
        assert_eq!(trusted(&ada, &fixer, None), Some(false));
        // Its own, whatever the policies say.
        assert_eq!(trusted(&fixer, &fixer, None), Some(true));
        // Not an agent: the question does not arise.
        assert_eq!(trusted(&ada, &p("user:bob"), Some(true)), None);
    }
}
