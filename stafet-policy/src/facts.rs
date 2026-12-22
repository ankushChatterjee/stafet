//! Facts in, entities out.

use std::collections::{BTreeMap, HashMap, HashSet};

use cedar_policy::{Entities, Entity, EntityUid, RestrictedExpression};
use stafet_proto::{ChannelPath, Id, Principal, PrincipalKind};

use crate::{Error, schema::uid};

/// A person or a service account, and the teams it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub principal: Principal,
    pub teams: Vec<Principal>,
}

/// Who posted a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Author {
    Account(Account),
    /// `owner` is `None` for an agent no account owns: it is only itself.
    Agent {
        name: Principal,
        owner: Option<Account>,
    },
    Hook(Principal),
}

/// The agent that wants to take the task, and who owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFacts {
    pub name: Principal,
    pub owner: Account,
}

/// What the server stamped on the task. An `opener` or `origin` nobody
/// recorded (a channel or a task older than the record) is `None`: it is
/// equal to nobody and in no team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFacts {
    pub id: Id,
    pub channel: ChannelPath,
    pub opener: Option<Account>,
    pub author: Author,
    pub origin: Option<Account>,
}

/// Everything one decision needs. The server loads it; this crate does
/// no lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub agent: AgentFacts,
    pub task: TaskFacts,
}

impl Facts {
    pub(crate) fn author_is_hook(&self) -> bool {
        matches!(self.task.author, Author::Hook(_))
    }
}

/// The actor entity for a principal: `Actor::"user:ada"`.
pub(crate) fn actor_uid(p: &Principal) -> EntityUid {
    uid("Actor", &p.to_string())
}

pub(crate) fn kind_type(k: PrincipalKind) -> &'static str {
    match k {
        PrincipalKind::User => "User",
        PrincipalKind::Team => "Team",
        PrincipalKind::Agent => "Agent",
        PrincipalKind::Svc => "Svc",
        PrincipalKind::Hook => "Hook",
        PrincipalKind::Everyone => "Everyone",
    }
}

/// The typed entity for a principal: `User::"ada"`, `Agent::"web/fixer"`.
pub(crate) fn typed_uid(p: &Principal) -> EntityUid {
    uid(kind_type(p.kind()), p.name())
}

type Node = (
    EntityUid,
    HashMap<String, RestrictedExpression>,
    HashSet<EntityUid>,
);

#[derive(Default)]
struct Graph {
    nodes: BTreeMap<String, Node>,
}

impl Graph {
    fn put(
        &mut self,
        u: EntityUid,
        attrs: HashMap<String, RestrictedExpression>,
        parents: &[EntityUid],
    ) {
        let e = self
            .nodes
            .entry(u.to_string())
            .or_insert_with(|| (u, HashMap::new(), HashSet::new()));
        e.1.extend(attrs);
        e.2.extend(parents.iter().cloned());
    }

    fn account(&mut self, a: &Account) -> Result<(), Error> {
        if !a.principal.is_account() {
            return Err(Error::Fact(format!("{} is not an account", a.principal)));
        }
        let mut teams = Vec::new();
        for t in &a.teams {
            if t.kind() != PrincipalKind::Team {
                return Err(Error::Fact(format!("{t} is not a team")));
            }
            self.put(typed_uid(t), HashMap::new(), &[]);
            teams.push(typed_uid(t));
        }
        self.put(typed_uid(&a.principal), HashMap::new(), &teams);
        self.put(
            actor_uid(&a.principal),
            HashMap::new(),
            &[typed_uid(&a.principal)],
        );
        Ok(())
    }

    /// The actor for a fact that may be unknown. Unknown is an actor that
    /// no principal spells and that is in nothing, one per fact, so two
    /// unknowns do not equal each other. The attribute is always there: a
    /// missing one would make a `forbid` that reads it an error, which
    /// denies.
    fn known(&mut self, a: Option<&Account>, fact: &str) -> Result<EntityUid, Error> {
        match a {
            Some(a) => {
                self.account(a)?;
                Ok(actor_uid(&a.principal))
            }
            None => {
                let u = uid("Actor", &format!("unknown {fact}"));
                self.put(u.clone(), HashMap::new(), &[]);
                Ok(u)
            }
        }
    }

    /// An agent is `in` its owner, so `principal in Team::"x"` holds
    /// through the owner.
    fn agent(&mut self, name: &Principal, owner: Option<&Account>) -> Result<(), Error> {
        if !name.is_agent() {
            return Err(Error::Fact(format!("{name} is not an agent")));
        }
        let Some(owner) = owner else {
            self.put(typed_uid(name), HashMap::new(), &[]);
            self.put(actor_uid(name), HashMap::new(), &[typed_uid(name)]);
            return Ok(());
        };
        self.account(owner)?;
        let attrs = HashMap::from([(
            "owner".to_owned(),
            RestrictedExpression::new_entity_uid(actor_uid(&owner.principal)),
        )]);
        self.put(typed_uid(name), attrs, &[typed_uid(&owner.principal)]);
        self.put(actor_uid(name), HashMap::new(), &[typed_uid(name)]);
        Ok(())
    }

    fn actor_ref(&mut self, a: &Author) -> Result<EntityUid, Error> {
        match a {
            Author::Account(acc) => {
                self.account(acc)?;
                Ok(actor_uid(&acc.principal))
            }
            Author::Agent { name, owner } => {
                self.agent(name, owner.as_ref())?;
                Ok(actor_uid(name))
            }
            Author::Hook(h) => {
                if h.kind() != PrincipalKind::Hook {
                    return Err(Error::Fact(format!("{h} is not a hook")));
                }
                self.put(typed_uid(h), HashMap::new(), &[]);
                self.put(actor_uid(h), HashMap::new(), &[typed_uid(h)]);
                Ok(actor_uid(h))
            }
        }
    }
}

/// The entity set for one decision: the agent, its owner and their teams;
/// the task, the actors on it, and the channel chain from its path, each
/// channel `in` the one a segment above.
pub fn entities(facts: &Facts) -> Result<Entities, Error> {
    let mut g = Graph::default();
    g.agent(&facts.agent.name, Some(&facts.agent.owner))?;
    let t = &facts.task;
    let opener = g.known(t.opener.as_ref(), "opener")?;
    let origin = g.known(t.origin.as_ref(), "origin")?;
    let author = g.actor_ref(&t.author)?;
    let mut parent: Option<EntityUid> = None;
    for c in t.channel.ancestors_and_self() {
        let u = uid("Channel", c.as_str());
        g.put(u.clone(), HashMap::new(), parent.as_slice());
        parent = Some(u);
    }
    let attrs = HashMap::from([
        (
            "opener".to_owned(),
            RestrictedExpression::new_entity_uid(opener),
        ),
        (
            "author".to_owned(),
            RestrictedExpression::new_entity_uid(author),
        ),
        (
            "origin".to_owned(),
            RestrictedExpression::new_entity_uid(origin),
        ),
    ]);
    g.put(task_uid(&t.id), attrs, parent.as_slice());
    let es = g
        .nodes
        .into_values()
        .map(|(u, a, p)| Entity::new(u, a, p).map_err(|e| Error::Fact(e.to_string())))
        .collect::<Result<Vec<_>, _>>()?;
    Entities::from_entities(es, None).map_err(|e| Error::Fact(e.to_string()))
}

pub(crate) fn task_uid(id: &Id) -> EntityUid {
    uid("Task", &id.to_string())
}
