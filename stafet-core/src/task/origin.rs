//! A task's origin: the account at the start of the chain that led to it
//! (`docs/04_tasks.md#origin`). Set by the board from who posted, never by
//! a client, and fixed from then on. A chain of tasks has one origin: a
//! task made while working on another has that task's.

use stafet_proto::Principal;

/// Who posted a task, as the board found them. Each carries what the board
/// loaded about them, so the rule below is a plain function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poster<'a> {
    /// A person or a service account.
    Account(&'a Principal),
    /// An agent's own API key, outside any claim; `owner` is the account
    /// that owns it (`None`: none does).
    Agent { owner: Option<&'a Principal> },
    /// An attempt token; `parent` is the origin of the task its claim is
    /// on (`None`: that task has none).
    Attempt { parent: Option<&'a Principal> },
    /// A hook; `maker` is the account that made it.
    Hook { maker: Option<&'a Principal> },
}

/// The origin of a task posted by `poster`: always an account or nothing,
/// and for an attempt exactly its parent's, so it never widens down a chain.
pub fn origin_of(poster: Poster<'_>) -> Option<Principal> {
    let account = |p: Option<&Principal>| p.filter(|p| p.is_account()).cloned();
    match poster {
        Poster::Account(a) => account(Some(a)),
        Poster::Agent { owner } => account(owner),
        Poster::Hook { maker } => account(maker),
        Poster::Attempt { parent } => account(parent),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn pool() -> Vec<Principal> {
        [
            "user:ada",
            "svc:ci",
            "team:web",
            "agent:fixer",
            "hook:gh",
            "everyone",
        ]
        .iter()
        .map(|s| s.parse().unwrap())
        .collect()
    }

    fn who() -> impl Strategy<Value = Option<Principal>> {
        (0..=6usize).prop_map(|i| pool().get(i).cloned())
    }

    proptest! {
        #[test]
        fn a_child_has_its_parents_origin(parent in who()) {
            let got = origin_of(Poster::Attempt { parent: parent.as_ref() });
            prop_assert_eq!(got, parent.filter(Principal::is_account));
        }

        #[test]
        fn an_origin_is_an_account_or_nothing(a in who(), b in who(), c in who(), d in who()) {
            for p in [
                Poster::Agent { owner: a.as_ref() },
                Poster::Attempt { parent: b.as_ref() },
                Poster::Hook { maker: c.as_ref() },
                Poster::Account(d.as_ref().unwrap_or(&pool()[3])),
            ] {
                prop_assert!(origin_of(p).is_none_or(|o| o.is_account()));
            }
        }

        #[test]
        fn what_an_agent_posts_outside_a_claim_is_its_owners(owner in who()) {
            prop_assert_eq!(
                origin_of(Poster::Agent { owner: owner.as_ref() }),
                owner.filter(Principal::is_account)
            );
        }
    }

    #[test]
    fn a_person_and_a_hooks_maker_are_their_own() {
        let ada: Principal = "user:ada".parse().unwrap();
        assert_eq!(origin_of(Poster::Account(&ada)), Some(ada.clone()));
        assert_eq!(origin_of(Poster::Hook { maker: Some(&ada) }), Some(ada));
        assert_eq!(origin_of(Poster::Hook { maker: None }), None);
        assert_eq!(origin_of(Poster::Agent { owner: None }), None);
    }
}
