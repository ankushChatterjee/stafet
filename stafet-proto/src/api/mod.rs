//! Request and response bodies, one module per area of `docs/02_protocol.md`.
//!
//! Request bodies and queries carry `deny_unknown_fields`; responses do not.

pub mod access;
pub mod authzen;
pub mod credentials;
pub mod directory;
pub mod edges;
pub mod identity;
pub mod log;
pub mod meta;
pub mod policies;
pub mod route;
pub mod routes;
pub mod tasks;

/// A string that must not be shown: a secret's value, a token. Its `Debug`
/// says only that it is redacted.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Redacted(String);

impl Redacted {
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// The value. Call it only where the value is used.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Redacted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Redacted(..)")
    }
}

/// `{"reason": ...}`, for changes whose only input is why.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reason {
    #[serde(default)]
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_hides_its_value() {
        let r = Redacted::new("hunter2");
        assert!(!format!("{r:?}").contains("hunter2"));
        assert_eq!(serde_json::to_string(&r).unwrap(), "\"hunter2\"");
    }
}
