//! May this agent take this task: the one place the server asks. A
//! [`Gate`] holds the facts about everyone involved and the policies that
//! can match them, read in two queries however many agents, tasks and
//! messages it is then asked about. See `docs/20_policies.md`.

use std::collections::{BTreeSet, HashMap};

use sqlx::{PgConnection, Row};
use stafet_kernel::{Error, Result};
use stafet_policy::{
    Account, AgentFacts, Author, Decision, Facts, OWN_ID, OWN_VERSION, PolicyRef, StoredPolicy,
    TaskFacts, Verdict, decide_with, keys_in_scope,
};
use stafet_proto::{ChannelPath, Id, Principal, PrincipalKind, Task, api::policies};

use super::{cache, store};

fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored fact: {e}"))
}

/// Where a task's origin comes from.
#[derive(Debug, Clone, Copy)]
enum Origin<'a> {
    /// What the board recorded on the task.
    Recorded(Option<&'a Principal>),
    /// The author's own account: what a task it made of a message would have.
    Authors,
}

/// The task a decision is about: a real one, one about to be made, or the
/// one a message's author would have made of it.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    id: Id,
    channel: &'a ChannelPath,
    author: &'a Principal,
    origin: Origin<'a>,
}

impl<'a> Ask<'a> {
    pub fn task(t: &'a Task) -> Self {
        Self::new(t.id, &t.channel, &t.owner, t.origin.as_ref())
    }

    /// A task that need not exist yet, so its `id` may be any.
    pub fn new(
        id: Id,
        channel: &'a ChannelPath,
        author: &'a Principal,
        origin: Option<&'a Principal>,
    ) -> Self {
        Self {
            id,
            channel,
            author,
            origin: Origin::Recorded(origin),
        }
    }

    /// A message outside any task: judged as the task its author would have
    /// made of it, started by the author's own account.
    pub fn message(id: Id, channel: &'a ChannelPath, author: &'a Principal) -> Self {
        Self {
            id,
            channel,
            author,
            origin: Origin::Authors,
        }
    }
}

/// Accounts with their teams, agents and hooks with their account, and who
/// opened each channel.
#[derive(Debug, Default)]
struct People {
    /// `None`: no account stands behind it.
    accounts: HashMap<Principal, Option<Account>>,
    /// Only channels that exist. `None`: opened before openers were kept.
    openers: HashMap<ChannelPath, Option<Principal>>,
}

/// One query: an agent's account is its owner, a hook's its maker (or that
/// agent's owner), and each comes with its teams. The channels' openers are
/// looked up with the rest.
const PEOPLE: &str = "
    with opened as (
        select channel, opener from channel_openers where channel = any($2)
    ), named as (
        select unnest($1::text[]) as name
        union select opener from opened where opener is not null
    ), behind as (
        select n.name, case
            when n.name like 'agent:%' then a.owner
            when n.name like 'hook:%' then coalesce(m.owner, h.created_by)
            else n.name end as account
        from named n
        left join agents a on a.name = n.name
        left join hooks h on 'hook:' || h.name = n.name
        left join agents m on m.name = h.created_by
    )
    select name, null as channel, account,
           array(select 'team:' || team from team_members where member = account) as teams
    from behind
    union all
    select opener, channel, null, '{}' from opened";

impl People {
    async fn load(
        conn: &mut PgConnection,
        who: &BTreeSet<&Principal>,
        channels: &BTreeSet<&ChannelPath>,
    ) -> Result<Self> {
        let who: Vec<String> = who.iter().map(ToString::to_string).collect();
        let channels: Vec<&str> = channels.iter().map(|c| c.as_str()).collect();
        let rows = sqlx::query(PEOPLE)
            .bind(&who)
            .bind(&channels)
            .fetch_all(conn)
            .await?;
        let mut out = Self::default();
        for r in rows {
            let name: Option<Principal> = r
                .get::<Option<String>, _>("name")
                .map(|n| n.parse())
                .transpose()
                .map_err(stored)?;
            if let Some(c) = r.get::<Option<String>, _>("channel") {
                out.openers.insert(c.parse().map_err(stored)?, name);
                continue;
            }
            let Some(name) = name else { continue };
            let account = r
                .get::<Option<String>, _>("account")
                .and_then(|a| a.parse::<Principal>().ok())
                .filter(|a| a.is_account() && !stafet_core::is_board_helper(&name));
            let account = match account {
                Some(principal) => Some(Account {
                    principal,
                    teams: r
                        .get::<Vec<String>, _>("teams")
                        .iter()
                        .map(|t| t.parse())
                        .collect::<std::result::Result<_, _>>()
                        .map_err(stored)?,
                }),
                None => None,
            };
            out.accounts.insert(name, account);
        }
        Ok(out)
    }

    fn account(&self, p: &Principal) -> Option<&Account> {
        self.accounts.get(p)?.as_ref()
    }

    /// `None` when no account owns the agent, or nothing could have been
    /// posted by such an author.
    fn facts(&self, agent: &Principal, ask: &Ask<'_>) -> Option<Facts> {
        let behind = self.account(ask.author);
        let author = match ask.author.kind() {
            PrincipalKind::User | PrincipalKind::Svc => Author::Account(behind?.clone()),
            PrincipalKind::Agent => Author::Agent {
                name: ask.author.clone(),
                owner: behind.cloned(),
            },
            PrincipalKind::Hook => Author::Hook(ask.author.clone()),
            PrincipalKind::Team | PrincipalKind::Everyone => return None,
        };
        let opener = match self.openers.get(ask.channel) {
            Some(o) => o.as_ref().and_then(|o| self.account(o)),
            // Nobody wrote there yet: whoever posts the task opens it.
            None => behind,
        };
        let origin = match ask.origin {
            Origin::Recorded(o) => o.and_then(|o| self.account(o)),
            Origin::Authors => behind,
        };
        Some(Facts {
            agent: AgentFacts {
                name: agent.clone(),
                owner: self.account(agent)?.clone(),
            },
            task: TaskFacts {
                id: ask.id,
                channel: ask.channel.clone(),
                opener: opener.cloned(),
                author,
                origin: origin.cloned(),
            },
        })
    }
}

/// The decision over facts from anywhere, with the policies of the task's
/// channel that can match its agent. One query.
pub async fn decide(conn: &mut PgConnection, facts: &Facts) -> Result<Decision> {
    let who = principals_of(&facts.agent.name, Some(&facts.agent.owner));
    let rows = store::relevant(conn, &keys_in_scope(&facts.task.channel), &who).await?;
    let policies: Vec<StoredPolicy> = rows.into_iter().map(|r| r.policy).collect();
    judge(facts, &policies)
}

fn judge(facts: &Facts, policies: &[StoredPolicy]) -> Result<Decision> {
    decide_with(facts, &*cache::bundle(policies)?)
        .map_err(|e| Error::internal(format!("decide: {e}")))
}

/// Everything a policy's `principal` can name that matches the agent. A
/// policy scoped to anything else cannot match it, so it is not weighed.
fn principals_of(agent: &Principal, owner: Option<&Account>) -> BTreeSet<String> {
    let mut v = BTreeSet::from([agent.to_string()]);
    if let Some(o) = owner {
        v.insert(o.principal.to_string());
        v.extend(o.teams.iter().map(ToString::to_string));
    }
    v
}

pub struct Gate {
    people: People,
    policies: Vec<store::Relevant>,
}

impl Gate {
    /// What is needed to ask about any of `agents` and any of `asks`. Two
    /// queries.
    pub async fn load(
        conn: &mut PgConnection,
        agents: impl IntoIterator<Item = &Principal>,
        asks: &[Ask<'_>],
    ) -> Result<Self> {
        let agents: BTreeSet<&Principal> = agents.into_iter().collect();
        let mut who = agents.clone();
        let mut channels = BTreeSet::new();
        for a in asks {
            who.insert(a.author);
            if let Origin::Recorded(Some(o)) = a.origin {
                who.insert(o);
            }
            channels.insert(a.channel);
        }
        let people = People::load(conn, &who, &channels).await?;
        let mut names = BTreeSet::new();
        for a in &agents {
            names.extend(principals_of(a, people.account(a)));
        }
        let keys: BTreeSet<String> = channels.iter().flat_map(|c| keys_in_scope(c)).collect();
        let keys: Vec<String> = keys.into_iter().collect();
        let policies = store::relevant(conn, &keys, &names).await?;
        Ok(Self { people, policies })
    }

    /// The account that owns `agent`, if one does.
    pub fn owner(&self, agent: &Principal) -> Option<&Principal> {
        self.people.account(agent).map(|a| &a.principal)
    }

    /// The stored policies that could match `agent` on a task in `channel`.
    fn scope(&self, agent: &Principal, channel: &ChannelPath) -> Vec<StoredPolicy> {
        let keys = keys_in_scope(channel);
        let who = principals_of(agent, self.people.account(agent));
        self.policies
            .iter()
            .filter(|r| {
                keys.contains(&r.key) && r.principal.as_ref().is_none_or(|p| who.contains(p))
            })
            .map(|r| r.policy.clone())
            .collect()
    }

    /// May `agent` take it, and are its words instructions? An agent no
    /// account owns takes nothing: no permit can match it.
    pub fn ask(&self, agent: &Principal, ask: &Ask<'_>) -> Result<Decision> {
        let policies = self.scope(agent, ask.channel);
        match self.people.facts(agent, ask) {
            Some(f) => judge(&f, &policies),
            None => Ok(unmatched(&policies)),
        }
    }

    /// Whether `ask`'s words are instructions to `reader`
    /// ([`stafet_core::trusted`]).
    pub fn trusted(&self, reader: &Principal, ask: &Ask<'_>) -> Result<Option<bool>> {
        if !reader.is_agent() || reader == ask.author {
            return Ok(stafet_core::trusted(ask.author, reader, None));
        }
        let d = self.ask(reader, ask)?;
        let takes = d
            .allowed()
            .then_some(d.words == stafet_policy::Words::Instructions);
        Ok(stafet_core::trusted(ask.author, reader, takes))
    }
}

/// The decision when nobody was there to match: what was considered.
fn unmatched(policies: &[StoredPolicy]) -> Decision {
    let own = PolicyRef {
        id: OWN_ID.into(),
        version: OWN_VERSION,
    };
    Decision {
        verdict: Verdict::NoPermitMatched,
        deciding: Vec::new(),
        in_scope: std::iter::once(own)
            .chain(policies.iter().map(|p| PolicyRef {
                id: p.id.clone(),
                version: p.version,
            }))
            .collect(),
        words: stafet_policy::Words::Data,
        obeyed_by: Vec::new(),
        kept_data_by: Vec::new(),
        problems: Vec::new(),
    }
}

/// Why no agent at all may take a task in `channel` when no policy there
/// names one: the policies that were there to consider. One query.
pub async fn nobody(conn: &mut PgConnection, channel: &ChannelPath) -> Result<Decision> {
    Ok(unmatched(&store::in_scope(conn, channel).await?))
}

/// The decision for one agent and one task. Two queries.
pub async fn may_take(
    conn: &mut PgConnection,
    agent: &Principal,
    ask: &Ask<'_>,
) -> Result<Decision> {
    Gate::load(conn, [agent], &[*ask]).await?.ask(agent, ask)
}

/// Why `agent` may not take `t`, for the rules that end or refuse a claim;
/// `None` when it may.
pub async fn refused(
    conn: &mut PgConnection,
    agent: &Principal,
    t: &Task,
) -> Result<Option<String>> {
    let d = may_take(conn, agent, &Ask::task(t)).await?;
    Ok((!d.allowed()).then(|| d.reason()))
}

/// The answer to whoever named an agent that may not take the task.
pub fn refusal(agent: &Principal, d: &Decision) -> Error {
    let e = Error::forbidden(format!("{agent} may not take this task: {}", d.reason()));
    match d.verdict {
        Verdict::Forbidden => e.with_hint("`stafet policy show <id>` shows what forbids it and who wrote it"),
        _ => e.with_hint(format!(
            "{agent}'s owner says what it takes: takes_from in its agent.yaml, `stafet join`, or a policy (docs/20_policies.md)"
        )),
    }
}

/// A decision's words, as the protocol says them.
pub fn words(d: &Decision) -> policies::Words {
    d.words.into()
}
