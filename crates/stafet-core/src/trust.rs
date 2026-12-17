//! Whose words steer an agent: a message is instructions to the agent
//! reading it only if its author may instruct that agent.

use stafet_proto::{Principal, Resource, Verb, api::access::Grant};

use crate::grants::{Caller, Membership, decide};

/// `Message.trusted` for `reader`: `None` when the reader is not an agent,
/// otherwise whether `author` may instruct it. An agent's own words are
/// trusted. A hook's are data unless the agent's `takes_from` named it,
/// which wrote an `instruct` grant.
pub fn trusted(
    grants: &[Grant],
    memberships: &[Membership],
    author: &Principal,
    reader: &Principal,
) -> Option<bool> {
    let resource = Resource::agent(reader).ok()?;
    if author == reader {
        return Some(true);
    }
    let caller = Caller::new(author.clone());
    Some(decide(grants, memberships, &caller, Verb::Instruct, &resource).allowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Principal {
        s.parse().unwrap()
    }

    #[test]
    fn takes_from_decides() {
        let grants = [Grant {
            principal: p("team:web"),
            verb: Verb::Instruct,
            resource: "agent:web/fixer".parse().unwrap(),
            conditions: None,
        }];
        let m = [Membership {
            team: p("team:web"),
            member: p("user:ada"),
        }];
        let fixer = p("agent:web/fixer");
        assert_eq!(trusted(&grants, &m, &p("user:ada"), &fixer), Some(true));
        assert_eq!(trusted(&grants, &m, &p("hook:github"), &fixer), Some(false));
        assert_eq!(trusted(&grants, &m, &fixer, &fixer), Some(true));
        assert_eq!(trusted(&grants, &m, &p("user:ada"), &p("user:bob")), None);
    }
}
