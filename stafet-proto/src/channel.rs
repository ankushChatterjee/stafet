use std::{fmt, str::FromStr};

use crate::Invalid;

/// A channel: `[a-z0-9._-]` segments joined by `/`, 1 to 200 characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChannelPath(String);

impl ChannelPath {
    pub const MAX_LEN: usize = 200;

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether access to `self` reaches `other`: the same path, or one
    /// under it. `web` covers `web/reviews` but not `webhooks`.
    pub fn covers(&self, other: &ChannelPath) -> bool {
        other.0 == self.0
            || (other.0.starts_with(&self.0) && other.0.as_bytes().get(self.0.len()) == Some(&b'/'))
    }

    /// The paths from the root down to and including this one, so settings
    /// can be inherited down the tree: `a`, `a/b`, `a/b/c`.
    pub fn ancestors_and_self(&self) -> impl Iterator<Item = ChannelPath> + '_ {
        self.0
            .match_indices('/')
            .map(|(i, _)| ChannelPath(self.0[..i].to_owned()))
            .chain(std::iter::once(self.clone()))
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// `self` with `segment` added below it.
    pub fn child(&self, segment: &str) -> Result<ChannelPath, Invalid> {
        format!("{}/{segment}", self.0).parse()
    }
}

impl fmt::Display for ChannelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ChannelPath {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        if s.is_empty() || s.len() > Self::MAX_LEN {
            return Err(Invalid::new(format!(
                "a channel is 1 to {} characters; {:?} has {}",
                Self::MAX_LEN,
                s,
                s.len()
            )));
        }
        for seg in s.split('/') {
            if seg.is_empty() {
                return Err(Invalid::new(format!(
                    "channel {s:?} has an empty segment; segments are joined by single slashes"
                )));
            }
            if seg == "." || seg == ".." {
                return Err(Invalid::new(format!(
                    "channel {s:?} has a {seg:?} segment, which is not allowed"
                )));
            }
            if let Some(c) = seg
                .chars()
                .find(|c| !matches!(c, 'a'..='z' | '0'..='9' | '.' | '_' | '-'))
            {
                return Err(Invalid::new(format!(
                    "channel {s:?} has {c:?}; segments use a-z, 0-9, '.', '_' and '-'"
                )));
            }
        }
        Ok(Self(s.to_owned()))
    }
}

crate::string_serde!(ChannelPath, "a channel path such as web/reviews");

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> ChannelPath {
        s.parse().unwrap()
    }

    #[test]
    fn covers_subtrees_only() {
        assert!(p("web").covers(&p("web")));
        assert!(p("web").covers(&p("web/reviews")));
        assert!(p("web").covers(&p("web/a/b")));
        assert!(!p("web").covers(&p("webhooks")));
        assert!(!p("web/reviews").covers(&p("web")));
    }

    /// A rule names a path and covers it and what is under it, by whole
    /// segments: `payments` covers `payments/refunds`, never `payments-eu`.
    /// Segments here share prefixes on purpose.
    mod prefixes {
        use proptest::prelude::*;

        use super::*;

        fn path() -> impl Strategy<Value = ChannelPath> {
            proptest::collection::vec(
                prop::sample::select(vec!["a", "ab", "a-b", "a.b", "b", "ba"]),
                1..4,
            )
            .prop_map(|s| p(&s.join("/")))
        }

        proptest! {
            #[test]
            fn covers_is_whole_segment_prefix(a in path(), b in path()) {
                let (sa, sb): (Vec<_>, Vec<_>) = (a.segments().collect(), b.segments().collect());
                let model = sb.len() >= sa.len() && sb[..sa.len()] == sa[..];
                prop_assert_eq!(a.covers(&b), model, "{} covers {}", a, b);
            }

            #[test]
            fn a_cover_is_one_of_the_ancestors(a in path(), b in path()) {
                prop_assert_eq!(a.covers(&b), b.ancestors_and_self().any(|x| x == a));
            }
        }

        #[test]
        fn a_sibling_that_starts_the_same_is_not_covered() {
            assert!(!p("payments").covers(&p("payments-eu")));
            assert!(!p("payments").covers(&p("payments.eu/refunds")));
            assert!(p("payments").covers(&p("payments/refunds")));
        }
    }

    #[test]
    fn refuses_bad_paths() {
        for bad in [
            "",
            "/web",
            "web/",
            "a//b",
            "Web",
            "a b",
            "a/../b",
            &"a".repeat(201),
        ] {
            assert!(bad.parse::<ChannelPath>().is_err(), "{bad}");
        }
        assert!("a.b_c-1/x".parse::<ChannelPath>().is_ok());
    }

    #[test]
    fn ancestors() {
        let v: Vec<_> = p("a/b/c").ancestors_and_self().map(|c| c.0).collect();
        assert_eq!(v, ["a", "a/b", "a/b/c"]);
    }
}
