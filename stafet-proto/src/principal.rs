use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{ChannelPath, Invalid};

/// What a principal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrincipalKind {
    User,
    Team,
    Agent,
    Runner,
    Hook,
    /// Anyone signed in. Has no name.
    Everyone,
}

impl PrincipalKind {
    pub const ALL: [PrincipalKind; 6] = [
        Self::User,
        Self::Team,
        Self::Agent,
        Self::Runner,
        Self::Hook,
        Self::Everyone,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Team => "team",
            Self::Agent => "agent",
            Self::Runner => "runner",
            Self::Hook => "hook",
            Self::Everyone => "everyone",
        }
    }
}

/// Who did something, or may: `kind:name`, or `everyone`. Agent names may
/// contain `/` (`agent:web/web-fixer`); other names may not.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Principal {
    kind: PrincipalKind,
    name: String,
}

/// Longest principal name.
const MAX_NAME: usize = 200;

impl Principal {
    pub const EVERYONE: Principal = Principal {
        kind: PrincipalKind::Everyone,
        name: String::new(),
    };

    pub fn new(kind: PrincipalKind, name: &str) -> Result<Self, Invalid> {
        if kind == PrincipalKind::Everyone {
            return if name.is_empty() {
                Ok(Self::EVERYONE)
            } else {
                Err(Invalid::new("`everyone` takes no name"))
            };
        }
        check_name(kind.as_str(), name, kind == PrincipalKind::Agent)?;
        Ok(Self {
            kind,
            name: name.to_owned(),
        })
    }

    pub fn user(name: &str) -> Result<Self, Invalid> {
        Self::new(PrincipalKind::User, name)
    }
    pub fn team(name: &str) -> Result<Self, Invalid> {
        Self::new(PrincipalKind::Team, name)
    }
    pub fn agent(name: &str) -> Result<Self, Invalid> {
        Self::new(PrincipalKind::Agent, name)
    }
    pub fn runner(name: &str) -> Result<Self, Invalid> {
        Self::new(PrincipalKind::Runner, name)
    }
    pub fn hook(name: &str) -> Result<Self, Invalid> {
        Self::new(PrincipalKind::Hook, name)
    }

    /// `agent:open`, the assignee of a task posted without `for`: nobody
    /// yet. The board offers it to agents, and the first allowed claim
    /// takes it (`docs/06_handoff.md`).
    pub fn open() -> Self {
        Self {
            kind: PrincipalKind::Agent,
            name: "open".to_owned(),
        }
    }

    pub fn kind(&self) -> PrincipalKind {
        self.kind
    }

    /// The part after `kind:`; empty for `everyone`.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_agent(&self) -> bool {
        self.kind == PrincipalKind::Agent
    }

    pub fn is_user(&self) -> bool {
        self.kind == PrincipalKind::User
    }

    pub fn is_open(&self) -> bool {
        self.is_agent() && self.name == "open"
    }

    /// An agent a task can be for: not `agent:open`.
    pub fn is_named_agent(&self) -> bool {
        self.is_agent() && !self.is_open()
    }
}

fn check_name(what: &str, name: &str, slashes: bool) -> Result<(), Invalid> {
    if name.is_empty() || name.len() > MAX_NAME {
        return Err(Invalid::new(format!(
            "a {what} name is 1 to {MAX_NAME} characters; {name:?} has {}",
            name.len()
        )));
    }
    if slashes && name.split('/').any(str::is_empty) {
        return Err(Invalid::new(format!(
            "{what} name {name:?} has an empty segment"
        )));
    }
    if let Some(c) = name.chars().find(|&c| {
        !(c.is_ascii_alphanumeric()
            || matches!(c, '.' | '_' | '-' | '@' | '+')
            || (slashes && c == '/'))
    }) {
        let allowed = if slashes { ", '+' and '/'" } else { " and '+'" };
        return Err(Invalid::new(format!(
            "{what} name {name:?} has {c:?}; names use letters, digits, '.', '_', '-', '@'{allowed}"
        )));
    }
    Ok(())
}

impl fmt::Display for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            PrincipalKind::Everyone => f.write_str("everyone"),
            k => write!(f, "{}:{}", k.as_str(), self.name),
        }
    }
}

impl FromStr for Principal {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        if s == "everyone" {
            return Ok(Self::EVERYONE);
        }
        let Some((kind, name)) = s.split_once(':') else {
            return Err(Invalid::new(format!(
                "{s:?} is not a principal: expected kind:name, such as user:ada or agent:web/fixer"
            )));
        };
        let kind = PrincipalKind::ALL
            .into_iter()
            .find(|k| *k != PrincipalKind::Everyone && k.as_str() == kind)
            .ok_or_else(|| {
                Invalid::new(format!(
                    "{s:?} has an unknown kind {kind:?}; kinds are user, team, agent, runner and hook"
                ))
            })?;
        Self::new(kind, name)
    }
}

crate::string_serde!(Principal, "a principal such as user:ada");

/// What may be done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verb {
    Read,
    Post,
    Label,
    /// On a channel, implies read, post and label there.
    Manage,
    /// On an agent: whose words are instructions to it.
    Instruct,
    /// On a secret.
    Use,
    /// On a pool: which runners may run its agents.
    Host,
}

impl Verb {
    pub const ALL: [Verb; 7] = [
        Self::Read,
        Self::Post,
        Self::Label,
        Self::Manage,
        Self::Instruct,
        Self::Use,
        Self::Host,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Post => "post",
            Self::Label => "label",
            Self::Manage => "manage",
            Self::Instruct => "instruct",
            Self::Use => "use",
            Self::Host => "host",
        }
    }
}

impl fmt::Display for Verb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Verb {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        Self::ALL.into_iter().find(|v| v.as_str() == s).ok_or_else(|| {
            Invalid::new(format!(
                "{s:?} is not a verb; verbs are read, post, label, manage, instruct, use and host"
            ))
        })
    }
}

/// What a grant is on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Resource {
    /// A channel and everything under it.
    Channel(ChannelPath),
    /// Every channel.
    AllChannels,
    /// An agent, named as its principal's name (`web/web-fixer`).
    Agent(String),
    Secret(String),
    Pool(String),
}

impl Resource {
    pub fn agent(p: &Principal) -> Result<Self, Invalid> {
        if !p.is_agent() {
            return Err(Invalid::new(format!("{p} is not an agent")));
        }
        Ok(Self::Agent(p.name().to_owned()))
    }

    /// Whether a grant on `self` reaches `other`.
    pub fn covers(&self, other: &Resource) -> bool {
        match (self, other) {
            (Self::AllChannels, Self::Channel(_) | Self::AllChannels) => true,
            (Self::Channel(a), Self::Channel(b)) => a.covers(b),
            (a, b) => a == b,
        }
    }
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel(c) => write!(f, "channel:{c}"),
            Self::AllChannels => f.write_str("channel:*"),
            Self::Agent(n) => write!(f, "agent:{n}"),
            Self::Secret(n) => write!(f, "secret:{n}"),
            Self::Pool(n) => write!(f, "pool:{n}"),
        }
    }
}

impl FromStr for Resource {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        let Some((kind, name)) = s.split_once(':') else {
            return Err(Invalid::new(format!(
                "{s:?} is not a resource: expected channel:, agent:, secret: or pool: and a name"
            )));
        };
        match kind {
            "channel" if name == "*" => Ok(Self::AllChannels),
            "channel" => Ok(Self::Channel(name.parse()?)),
            "agent" => {
                check_name("agent", name, true)?;
                Ok(Self::Agent(name.to_owned()))
            }
            "secret" => {
                check_secret_name(name)?;
                Ok(Self::Secret(name.to_owned()))
            }
            "pool" => {
                check_name("pool", name, false)?;
                Ok(Self::Pool(name.to_owned()))
            }
            _ => Err(Invalid::new(format!(
                "{s:?} has an unknown resource kind {kind:?}; kinds are channel, agent, secret and pool"
            ))),
        }
    }
}

crate::string_serde!(Resource, "a resource such as channel:web");

/// A secret's name: letters, digits, `_`, `-` and `.`, as an environment
/// variable or a vault path would allow.
pub fn check_secret_name(name: &str) -> Result<(), Invalid> {
    if name.is_empty() || name.len() > MAX_NAME {
        return Err(Invalid::new(format!(
            "a secret name is 1 to {MAX_NAME} characters"
        )));
    }
    if let Some(c) = name
        .chars()
        .find(|&c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    {
        return Err(Invalid::new(format!(
            "secret name {name:?} has {c:?}; names use letters, digits, '_', '-' and '.'"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principals_round_trip() {
        for s in [
            "user:ada@acme.com",
            "agent:web/web-fixer",
            "team:web",
            "everyone",
            "hook:pagerduty",
        ] {
            let p: Principal = s.parse().unwrap();
            assert_eq!(p.to_string(), s);
            let j = serde_json::to_string(&p).unwrap();
            assert_eq!(serde_json::from_str::<Principal>(&j).unwrap(), p);
        }
    }

    #[test]
    fn principals_refused() {
        for s in [
            "ada",
            "user:",
            "user:a/b",
            "agent:a//b",
            "agent:/a",
            "robot:x",
            "everyone:x",
            "user:a b",
        ] {
            let e = s.parse::<Principal>().unwrap_err();
            assert!(!e.0.is_empty(), "{s}");
        }
    }

    #[test]
    fn resources() {
        let all: Resource = "channel:*".parse().unwrap();
        let web: Resource = "channel:web".parse().unwrap();
        let rev: Resource = "channel:web/reviews".parse().unwrap();
        assert!(all.covers(&rev) && web.covers(&rev) && !rev.covers(&web));
        assert!(!all.covers(&"agent:x".parse().unwrap()));
        assert_eq!(
            "secret:GITHUB_TOKEN"
                .parse::<Resource>()
                .unwrap()
                .to_string(),
            "secret:GITHUB_TOKEN"
        );
        for bad in ["channel:", "thing:x", "secret:a b", "pool:a/b", "web"] {
            assert!(bad.parse::<Resource>().is_err(), "{bad}");
        }
    }

    #[test]
    fn verbs_as_json() {
        assert_eq!(
            serde_json::to_string(&Verb::Instruct).unwrap(),
            "\"instruct\""
        );
        assert!(serde_json::from_str::<Verb>("\"own\"").is_err());
    }
}
