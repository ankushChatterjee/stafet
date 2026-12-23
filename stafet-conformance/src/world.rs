//! What a scenario works in: fresh channels, callers with their own API
//! keys, agents, grants and the server's clock, all named after the run.
//! The admin credential makes them; [`cleanup`] takes back what it can.
//! Channels cannot be removed, so each run writes under its own
//! `cf/<run>`, and a rerun never meets the last one's.

use std::{
    fmt::Display,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use stafet_client::{Client, StaticToken};
use stafet_proto::{
    AgentCard, ChannelPath, Id, Limits, Principal, Resource, Task, Timestamp, Verb,
    api::{
        Reason, Redacted,
        access::{DeleteGrant, PutGrant, PutTeam},
        directory::PutAgent,
        identity::{ApiKeyRequest, PutServiceAccount},
        log::PostMessage,
        tasks::{ClaimRequest, CreateTask, StateFilter, TasksQuery},
    },
};

use crate::{
    check::{Check, fail, ok},
    raw::Raw,
};

/// Someone calling the server: a principal and a client with its token.
#[derive(Clone)]
pub struct Actor {
    pub principal: Principal,
    pub client: Client,
    token: Redacted,
}

impl Actor {
    /// For raw requests. Never print it.
    pub fn token(&self) -> &str {
        self.token.expose()
    }
}

impl std::fmt::Debug for Actor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Actor({})", self.principal)
    }
}

/// What a run made, to take back at its end.
#[derive(Default)]
struct Made {
    keys: Vec<Id>,
    agents: Vec<Principal>,
    grants: Vec<DeleteGrant>,
    teams: Vec<String>,
    /// Service accounts that own the run's agents.
    accounts: Vec<String>,
}

pub(crate) struct Shared {
    admin: Actor,
    raw: Raw,
    run: String,
    lease_secs: Option<u64>,
    made: Mutex<Made>,
    /// Each agent the run made, and the service account that owns it: an
    /// agent acts with its owner's rights, so what it may do is granted there.
    owners: Mutex<std::collections::HashMap<Principal, Principal>>,
    next: AtomicU32,
}

/// One scenario's view of the run: its own channels under the run's.
#[derive(Clone)]
pub struct World {
    s: Arc<Shared>,
    scope: String,
}

/// A run's ID: lowercase, short, and different each time.
fn run_id() -> String {
    let t = time::OffsetDateTime::now_utc().unix_timestamp() as u64;
    format!("{:x}{:04x}", t & 0xffff_ffff, fastrand::u16(..))
}

impl Shared {
    /// Signs in as the admin and reads the server's lease from a claim.
    pub(crate) async fn open(admin: Client) -> Result<Arc<Self>, String> {
        let who = admin
            .auth()
            .whoami()
            .await
            .map_err(|e| format!("cannot sign in with the admin credential: {e}"))?;
        if !who.teams.iter().any(|t| t.to_string() == "team:admin") {
            return Err(format!("{} is not in team:admin", who.principal));
        }
        let token = admin
            .token()
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the admin client has no credential")?;
        let raw = Raw::new(&admin);
        let s = Arc::new(Self {
            admin: Actor {
                principal: who.principal,
                client: admin,
                token,
            },
            raw,
            run: run_id(),
            lease_secs: None,
            made: Mutex::default(),
            owners: Mutex::default(),
            next: AtomicU32::new(0),
        });
        let lease = World::scoped(s.clone(), "probe")
            .probe_lease()
            .await
            .map_err(|f| format!("cannot read the server's lease: {}", f.got))?;
        let mut s = Arc::into_inner(s).ok_or("the probe kept the run")?;
        s.lease_secs = Some(lease);
        Ok(Arc::new(s))
    }

    pub(crate) fn run(&self) -> &str {
        &self.run
    }

    /// Cancels what the run left open and removes its agents, grants,
    /// teams' members and keys. Best effort: a failure here is not a
    /// scenario's.
    pub(crate) async fn cleanup(&self) {
        let admin = &self.admin.client;
        let root: ChannelPath = format!("cf/{}", self.run).parse().expect("a channel");
        let mut q = TasksQuery {
            under: Some(root),
            state: Some(StateFilter::Open),
            limit: Some(200),
            ..TasksQuery::default()
        };
        while let Ok(page) = admin.tasks().list(&q).await {
            for t in &page.tasks {
                let _ = admin.tasks().cancel(&t.id, &Reason::default()).await;
            }
            match page.next {
                Some(n) => q.after = Some(n),
                None => break,
            }
        }
        let made = std::mem::take(&mut *self.made.lock().unwrap_or_else(|p| p.into_inner()));
        for g in &made.grants {
            let _ = admin.access().delete_grant(g).await;
        }
        for t in &made.teams {
            let empty = PutTeam {
                members: vec![],
                idp_group: None,
            };
            let _ = admin.access().put_team(t, &empty).await;
        }
        for a in &made.agents {
            let _ = admin.agents().delete(a).await;
        }
        for a in &made.accounts {
            let _ = admin.service_accounts().delete(a).await;
        }
        for k in &made.keys {
            let _ = admin.api_keys().delete(k).await;
        }
    }
}

impl World {
    pub(crate) fn scoped(s: Arc<Shared>, scope: &str) -> Self {
        let scope = scope
            .chars()
            .map(|c| match c {
                'a'..='z' | '0'..='9' | '-' => c,
                _ => '-',
            })
            .collect();
        Self { s, scope }
    }

    pub fn admin(&self) -> &Actor {
        &self.s.admin
    }

    pub fn raw(&self) -> &Raw {
        &self.s.raw
    }

    /// The server's lease in seconds, read from a claim at the start.
    pub fn lease_secs(&self) -> u64 {
        self.s.lease_secs.unwrap_or(300)
    }

    /// This scenario's channels: `cf/<run>/<scenario>`.
    pub fn root(&self) -> ChannelPath {
        format!("cf/{}/{}", self.s.run, self.scope)
            .parse()
            .expect("a channel")
    }

    /// A channel of this scenario's, `name` below its root.
    pub fn channel(&self, name: &str) -> ChannelPath {
        self.root().child(name).expect("a channel name")
    }

    /// A name no other caller of any run has.
    pub fn unique(&self, name: &str) -> String {
        let n = self.s.next.fetch_add(1, Ordering::Relaxed);
        format!("cf-{}-{n}-{name}", self.s.run)
    }

    /// A team name of this run's, to be emptied at its end.
    pub fn team(&self, name: &str) -> String {
        let t = self.unique(name);
        self.made().teams.push(t.clone());
        t
    }

    /// Removes `p` at the run's end, whoever registered it.
    pub fn remove_later(&self, p: &Principal) {
        self.made().agents.push(p.clone());
    }

    fn made(&self) -> std::sync::MutexGuard<'_, Made> {
        self.s.made.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The same server with `token`, such as an attempt token.
    pub fn actor(&self, principal: Principal, token: Redacted) -> Actor {
        let client = self
            .s
            .admin
            .client
            .with_credential(Arc::new(StaticToken::from(token.clone())));
        Actor {
            principal,
            client,
            token,
        }
    }

    /// An API key for `p`, made by the admin.
    pub async fn key_for(&self, p: &Principal) -> Check<Actor> {
        Ok(self.key_with_id(p).await?.0)
    }

    /// Like [`World::key_for`], with the key's ID.
    pub async fn key_with_id(&self, p: &Principal) -> Check<(Actor, Id)> {
        let req = ApiKeyRequest {
            principal: p.clone(),
            ttl: 3600,
            name: "conformance".into(),
        };
        let made = ok(
            self.s.admin.client.api_keys().create(&req).await,
            "an API key",
        )?;
        self.made().keys.push(made.key.id);
        Ok((self.actor(p.clone(), made.token), made.key.id))
    }

    /// A person with no grants.
    pub async fn user(&self, name: &str) -> Check<Actor> {
        let p = Principal::user(&self.unique(name)).map_err(|e| fail("a user name", e.0))?;
        self.key_for(&p).await
    }

    /// An agent that takes tasks from `takes_from`, one claim at a time.
    pub async fn agent(&self, name: &str, takes_from: &[&Principal]) -> Check<Actor> {
        self.agent_with(name, takes_from, Limits::default()).await
    }

    pub async fn agent_with(
        &self,
        name: &str,
        takes_from: &[&Principal],
        limits: Limits,
    ) -> Check<Actor> {
        let p = Principal::agent(&format!("cf/{}", self.unique(name)))
            .map_err(|e| fail("an agent name", e.0))?;
        // Its owner is a service account of its own with no grants, so what
        // the agent may do is what the scenario grants that account: an
        // admin's agent would read and post everywhere.
        let account = self.unique("own");
        ok(
            self.s
                .admin
                .client
                .service_accounts()
                .put(
                    &account,
                    &PutServiceAccount {
                        managers: vec![self.s.admin.principal.clone()],
                    },
                )
                .await,
            "a service account for the agent",
        )?;
        self.made().accounts.push(account.clone());
        let owner = Principal::svc(&account).map_err(|e| fail("a service account", e.0))?;
        self.s
            .owners
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(p.clone(), owner.clone());
        let decl = PutAgent {
            owner,
            card: AgentCard {
                description: "made by the conformance suite".into(),
                skills: vec![],
            },
            takes_from: takes_from.iter().map(|p| (*p).clone()).collect(),
            limits,
            run: None,
            source: None,
            wants: vec![],
        };
        ok(
            self.s.admin.client.agents().put(&p, &decl).await,
            "registering an agent",
        )?;
        self.made().agents.push(p.clone());
        self.key_for(&p).await
    }

    /// Grants `verb` on `channel` and on every channel below it.
    pub async fn grant_tree(&self, p: &Principal, verb: Verb, channel: impl Display) -> Check {
        self.grant(p, verb, format!("channel:{channel}")).await?;
        self.grant(p, verb, format!("channel:{channel}/*")).await
    }

    /// Grants `verb` on `resource` (`channel:…`) to `p`. For an agent this
    /// run made, the grant goes to its owner, which is whose rights it acts
    /// with.
    pub async fn grant(&self, p: &Principal, verb: Verb, resource: impl Display) -> Check {
        let owner = self
            .s
            .owners
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(p)
            .cloned();
        let p = owner.as_ref().unwrap_or(p);
        let resource: Resource = resource
            .to_string()
            .parse()
            .map_err(|e: stafet_proto::Invalid| fail("a resource", e.0))?;
        let g = PutGrant {
            principal: p.clone(),
            verb,
            resource: resource.clone(),
        };
        ok(self.s.admin.client.access().put_grant(&g).await, "a grant")?;
        self.made().grants.push(DeleteGrant {
            principal: p.clone(),
            verb,
            resource,
        });
        Ok(())
    }

    /// The server's clock: the time of a post made now.
    pub async fn now(&self) -> Check<Timestamp> {
        let m = PostMessage {
            text: "what time is it".into(),
            ..PostMessage::default()
        };
        let c = self.channel("clock");
        Ok(ok(self.s.admin.client.log().post(&c, &m).await, "a post")?.at)
    }

    /// A task by `by` in `channel` for `assignee`.
    pub async fn task(
        &self,
        by: &Actor,
        channel: &ChannelPath,
        assignee: &Principal,
    ) -> Check<Task> {
        let t = CreateTask {
            channel: channel.clone(),
            title: None,
            text: "a task from the conformance suite".into(),
            assignee: Some(assignee.clone()),
            labels: Default::default(),
            needs: vec![],
            deadline: None,
            max_attempts: None,
            budget_usd: None,
            check: None,
            data: None,
        };
        ok(by.client.tasks().create(&t).await, "making a task")
    }

    /// `agent` claims task `id`; answers the task and its holder, who acts
    /// with the attempt token.
    pub async fn claim(&self, agent: &Actor, id: &Id) -> Check<(Task, Actor)> {
        let req = ClaimRequest {
            id: Some(*id),
            ..ClaimRequest::default()
        };
        let r = ok(agent.client.tasks().claim(&req).await, "a claim")?;
        match (r.task, r.token) {
            (Some(t), Some(tok)) => Ok((t, self.actor(agent.principal.clone(), tok))),
            _ => Err(fail(
                format!("{} to claim {id}", agent.principal),
                "task: null",
            )),
        }
    }

    /// Makes a task for a fresh agent, claims it, gives it back: the
    /// server's lease is the claim's `lease_until - since`.
    async fn probe_lease(&self) -> Check<u64> {
        let admin = self.admin().clone();
        let agent = self.agent("probe", &[&admin.principal]).await?;
        let t = self.task(&admin, &self.root(), &agent.principal).await?;
        let (claimed, holder) = self.claim(&agent, &t.id).await?;
        let _ = holder
            .client
            .tasks()
            .release(&t.id, &Reason::default())
            .await;
        let h = claimed.holder.ok_or_else(|| fail("a holder", "none"))?;
        let until = h.lease_until.ok_or_else(|| fail("a lease", "none"))?;
        Ok(u64::try_from(until.unix_seconds() - h.since.unix_seconds()).unwrap_or(0))
    }
}
