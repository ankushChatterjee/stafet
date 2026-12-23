use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{ChannelPath, Invalid};

/// What a principal is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrincipalKind {
    User,
    Team,
    Agent,
    /// A service account: a machine's or a pipeline's identity, made by an
    /// admin and run by the accounts that manage it.
    Svc,
    Hook,
    /// Anyone signed in. Has no name.
    Everyone,
}

impl PrincipalKind {
    pub const ALL: [PrincipalKind; 6] = [
        Self::User,
        Self::Team,
        Self::Agent,
        Self::Svc,
        Self::Hook,
        Self::Everyone,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Team => "team",
            Self::Agent => "agent",
            Self::Svc => "svc",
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
    pub fn svc(name: &str) -> Result<Self, Invalid> {
        Self::new(PrincipalKind::Svc, name)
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

    /// A person or a service account: who is responsible for what runs.
    pub fn is_account(&self) -> bool {
        matches!(self.kind, PrincipalKind::User | PrincipalKind::Svc)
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
                    "{s:?} has an unknown kind {kind:?}; kinds are user, team, agent, svc and hook"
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
}

impl Verb {
    pub const ALL: [Verb; 5] = [
        Self::Read,
        Self::Post,
        Self::Label,
        Self::Manage,
        Self::Instruct,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Post => "post",
            Self::Label => "label",
            Self::Manage => "manage",
            Self::Instruct => "instruct",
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
        Self::ALL
            .into_iter()
            .find(|v| v.as_str() == s)
            .ok_or_else(|| {
                Invalid::new(format!(
                    "{s:?} is not a verb; verbs are read, post, label and manage"
                ))
            })
    }
}

/// What a grant is on.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Resource {
    /// One channel, and none below it.
    Channel(ChannelPath),
    /// Every channel below one, at any depth, and not that one (`web/*`).
    Below(ChannelPath),
    /// Every channel.
    AllChannels,
    /// An agent, named as its principal's name (`web/web-fixer`).
    Agent(String),
    /// A service account, named as its principal's name (`ci`).
    Svc(String),
}

impl Resource {
    pub fn agent(p: &Principal) -> Result<Self, Invalid> {
        if !p.is_agent() {
            return Err(Invalid::new(format!("{p} is not an agent")));
        }
        Ok(Self::Agent(p.name().to_owned()))
    }

    pub fn svc(p: &Principal) -> Result<Self, Invalid> {
        if p.kind() != PrincipalKind::Svc {
            return Err(Invalid::new(format!("{p} is not a service account")));
        }
        Ok(Self::Svc(p.name().to_owned()))
    }

    /// Whether a grant on `self` reaches `other`.
    pub fn covers(&self, other: &Resource) -> bool {
        match (self, other) {
            (Self::AllChannels, Self::Channel(_) | Self::Below(_) | Self::AllChannels) => true,
            (Self::Below(a), Self::Channel(b)) => a != b && a.covers(b),
            (Self::Below(a), Self::Below(b)) => a.covers(b),
            (a, b) => a == b,
        }
    }
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channel(c) => write!(f, "channel:{c}"),
            Self::Below(c) => write!(f, "channel:{c}/*"),
            Self::AllChannels => f.write_str("channel:*"),
            Self::Agent(n) => write!(f, "agent:{n}"),
            Self::Svc(n) => write!(f, "svc:{n}"),
        }
    }
}

impl FromStr for Resource {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        let Some((kind, name)) = s.split_once(':') else {
            return Err(Invalid::new(format!(
                "{s:?} is not a resource: expected channel:, agent: or svc: and a name"
            )));
        };
        match kind {
            "channel" if name == "*" => Ok(Self::AllChannels),
            "channel" => match name.strip_suffix("/*") {
                Some(above) => Ok(Self::Below(above.parse()?)),
                None => Ok(Self::Channel(name.parse()?)),
            },
            "agent" => {
                check_name("agent", name, true)?;
                Ok(Self::Agent(name.to_owned()))
            }
            "svc" => {
                check_name("svc", name, false)?;
                Ok(Self::Svc(name.to_owned()))
            }
            _ => Err(Invalid::new(format!(
                "{s:?} has an unknown resource kind {kind:?}; kinds are channel, agent and svc"
            ))),
        }
    }
}

crate::string_serde!(Resource, "a resource such as channel:web");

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
            "svc:ci-bot",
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
            "runner:mbp",
            "svc:a/b",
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
        let below: Resource = "channel:web/*".parse().unwrap();
        let deep: Resource = "channel:web/reviews/*".parse().unwrap();
        let near: Resource = "channel:webhooks".parse().unwrap();
        assert_eq!(below.to_string(), "channel:web/*");
        assert!(all.covers(&rev) && all.covers(&below) && !below.covers(&all));
        assert!(web.covers(&web) && !web.covers(&rev) && !web.covers(&below));
        assert!(below.covers(&rev) && below.covers(&deep) && below.covers(&below));
        assert!(!below.covers(&web) && !below.covers(&near) && !deep.covers(&below));
        assert!(!deep.covers(&rev) && !rev.covers(&deep));
        assert!(!all.covers(&"agent:x".parse().unwrap()));
        for bad in [
            "channel:",
            "channel:/*",
            "channel:*/*",
            "channel:*/reviews",
            "channel:web*",
            "channel:web/*/reviews",
            "thing:x",
            // Secrets left the protocol; a `use` grant is gone with them.
            "secret:GITHUB_TOKEN",
            "svc:a/b",
            "pool:x",
            "web",
        ] {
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
        assert!(serde_json::from_str::<Verb>("\"use\"").is_err());
    }
}
