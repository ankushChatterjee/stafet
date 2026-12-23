//! Agents chosen by a pattern: the one matching rule wherever some of what
//! is already someone's is picked by name (`docs/09_access.md`).

use std::{fmt, str::FromStr};

use crate::{Invalid, Principal};

const ANY: &str = "*";
const MAX: usize = 200;

/// `agent:web/fixer`, `agent:web/*` or `agent:*`. A name is parts between
/// `/`, and a part may be `*`: one part in the middle, everything below at
/// the end. It says which of some agents are meant, and gives no right to any.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AgentPattern(String);

impl AgentPattern {
    fn parts(&self) -> Vec<&str> {
        self.0.split('/').collect()
    }

    pub fn matches(&self, agent: &Principal) -> bool {
        fn go(pattern: &[&str], name: &[&str]) -> bool {
            match (pattern, name) {
                ([], []) => true,
                ([], _) | (_, []) => false,
                ([ANY], _) => true,
                ([p, ps @ ..], [n, ns @ ..]) => (*p == ANY || p == n) && go(ps, ns),
            }
        }
        let name: Vec<_> = agent.name().split('/').collect();
        agent.is_named_agent() && go(&self.parts(), &name)
    }

    /// Whether some agent matches both.
    pub fn overlaps(&self, other: &Self) -> bool {
        fn go(a: &[&str], b: &[&str]) -> bool {
            match (a, b) {
                ([], []) => true,
                ([], _) | (_, []) => false,
                // The end of either takes all that is left of the other.
                ([ANY], _) | (_, [ANY]) => true,
                ([x, a @ ..], [y, b @ ..]) => (*x == ANY || *y == ANY || x == y) && go(a, b),
            }
        }
        go(&self.parts(), &other.parts())
    }

    /// The one agent it names, if it is no pattern.
    pub fn exact(&self) -> Option<Principal> {
        (!self.0.contains('*'))
            .then(|| Principal::agent(&self.0).ok())
            .flatten()
    }
}

impl fmt::Display for AgentPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "agent:{}", self.0)
    }
}

impl FromStr for AgentPattern {
    type Err = Invalid;

    fn from_str(s: &str) -> Result<Self, Invalid> {
        let name = s.strip_prefix("agent:").ok_or_else(|| {
            Invalid::new(format!(
                "{s:?} is not an agent, such as agent:web/fixer, or a pattern, such as agent:web/*"
            ))
        })?;
        if name == "open" {
            return Err(Invalid::new("agent:open is no agent: name one, or agent:*"));
        }
        if name.len() > MAX {
            return Err(Invalid::new(format!("a pattern is 1 to {MAX} characters")));
        }
        if name.split('/').any(|p| p != ANY && p.contains('*')) {
            return Err(Invalid::new(format!(
                "{s:?}: `*` stands for a whole part between slashes, as in agent:web/*"
            )));
        }
        // Otherwise it is held to what a name is.
        Principal::agent(&name.replace('*', "x"))?;
        Ok(Self(name.to_owned()))
    }
}

crate::string_serde!(AgentPattern, "an agent or a pattern such as agent:web/*");

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn p(s: &str) -> AgentPattern {
        format!("agent:{s}").parse().unwrap()
    }
    fn a(s: &str) -> Principal {
        Principal::agent(s).unwrap()
    }

    #[test]
    fn a_star_is_a_whole_part_or_all_below() {
        for (pat, yes, no) in [
            ("web/fixer", vec!["web/fixer"], vec!["web", "web/fixer/x"]),
            (
                "web/*",
                vec!["web/a", "web/a/b"],
                vec!["web", "web-eu/a", "x/web/a"],
            ),
            ("*", vec!["a", "a/b"], vec!["open"]),
            (
                "*/reviewer",
                vec!["a/reviewer"],
                vec!["reviewer", "a/b/reviewer", "a/reviewer/x"],
            ),
            (
                "a/*/c/*",
                vec!["a/b/c/d", "a/b/c/d/e"],
                vec!["a/b/c", "a/c/d"],
            ),
        ] {
            for n in yes {
                assert!(p(pat).matches(&a(n)), "{pat} {n}");
            }
            for n in no {
                assert!(!p(pat).matches(&a(n)), "{pat} {n}");
            }
        }
        for bad in [
            "agent:",
            "agent:web*",
            "agent:web/",
            "agent:/web",
            "agent:a//b",
            "agent:**",
            "agent:a b",
            "agent:web/*x",
            "agent:a:b",
            "agent:open",
            "user:*",
            "*",
            "web/*",
        ] {
            assert!(bad.parse::<AgentPattern>().is_err(), "{bad}");
        }
    }

    fn name() -> impl Strategy<Value = String> {
        prop::collection::vec("[ab]", 1..4).prop_map(|v| v.join("/"))
    }
    fn pattern() -> impl Strategy<Value = AgentPattern> {
        prop::collection::vec("[ab*]", 1..4).prop_map(|v| p(&v.join("/")))
    }

    proptest! {
        #[test]
        fn a_name_that_matches_both_means_they_overlap(x in pattern(), y in pattern(), n in name()) {
            prop_assert_eq!(x.overlaps(&y), y.overlaps(&x));
            if x.matches(&a(&n)) && y.matches(&a(&n)) {
                prop_assert!(x.overlaps(&y));
            }
        }

        #[test]
        fn an_exact_one_matches_only_itself(x in name(), n in name()) {
            prop_assert_eq!(p(&x).matches(&a(&n)), x == n);
            prop_assert_eq!(p(&x).exact(), Some(a(&x)));
        }
    }
}
