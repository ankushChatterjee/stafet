//! The oracle's Stafet side: an owner with manage on a channel per
//! sequence, two agents that take the owner's tasks, through stafet-client.

use std::sync::Arc;

use stafet_client::{Client, Error};
use stafet_proto::{
    ErrorCode, HoldKind, Id, Limits, Task, Verb,
    api::{
        Reason,
        log::PutChannelSettings,
        tasks::{
            AssignRequest, AssignTo, BlockRequest, ClaimRequest, CompleteRequest, CreateTask,
            FailRequest, NeedsRequest, RenewRequest, UnblockRequest,
        },
    },
};

use super::{Adapter, Class, Op, Res, View, token_of};
use crate::world::{Actor, Shared, World};

pub struct Stafet {
    shared: Arc<Shared>,
    world: World,
    boss: Actor,
    workers: [Actor; 2],
    channel: stafet_proto::ChannelPath,
    ids: Vec<Id>,
    /// Each task's claims' holders, oldest first.
    holders: Vec<Vec<Actor>>,
}

fn class(e: &Error) -> Class {
    match e.code() {
        Some(ErrorCode::StaleClaim) => Class::Stale,
        Some(ErrorCode::WrongState) => Class::WrongState,
        Some(ErrorCode::Invalid) => Class::Invalid,
        Some(ErrorCode::Forbidden) => Class::Forbidden,
        Some(c) => Class::Other(c.as_str().to_owned()),
        None => Class::Other(e.to_string()),
    }
}

fn res<T>(r: Result<T, Error>) -> Res {
    match r {
        Ok(_) => Res::Ok,
        Err(e) => Res::Err(class(&e)),
    }
}

impl Stafet {
    /// Makes the owner and workers once; each sequence gets a channel.
    pub async fn new(admin: Client) -> Result<Self, String> {
        let shared = Shared::open(admin).await?;
        let world = World::scoped(shared.clone(), "oracle");
        let f = |e: crate::Failure| format!("oracle setup: expected {}, got {}", e.expected, e.got);
        let boss = world.user("owner").await.map_err(f)?;
        world
            .grant(
                &boss.principal,
                Verb::Manage,
                format!("channel:{}", world.root()),
            )
            .await
            .map_err(f)?;
        let limits = Limits {
            concurrent: Some(1000),
            ..Limits::default()
        };
        let w0 = world
            .agent_with("w0", &[&boss.principal], limits.clone())
            .await
            .map_err(f)?;
        let w1 = world
            .agent_with("w1", &[&boss.principal], limits)
            .await
            .map_err(f)?;
        // No start clock fires while a sequence runs.
        let s = PutChannelSettings {
            person: None,
            start_deadline: Some(86_400),
            ..Default::default()
        };
        world
            .admin()
            .client
            .log()
            .put_settings(&world.root(), &s)
            .await
            .map_err(|e| e.to_string())?;
        let channel = world.channel("none");
        Ok(Self {
            shared,
            world,
            boss,
            workers: [w0, w1],
            channel,
            ids: vec![],
            holders: vec![],
        })
    }

    /// Takes back the run's keys, grants and agents.
    pub async fn finish(self) {
        self.shared.cleanup().await;
    }

    fn worker_of(&self, p: &stafet_proto::Principal) -> Option<u8> {
        self.workers
            .iter()
            .position(|w| w.principal == *p)
            .map(|i| i as u8)
    }

    fn needs(&self, idx: &[usize]) -> Option<Vec<Id>> {
        idx.iter().map(|i| self.ids.get(*i).copied()).collect()
    }

    fn view(&self, t: &Task) -> View {
        let holder = t
            .holder
            .as_ref()
            .filter(|_| t.state == stafet_proto::TaskState::Claimed);
        View {
            state: t.state.as_str().to_owned(),
            epoch: t.epoch,
            worker: self.worker_of(&t.assignee),
            holder: holder.and_then(|h| self.worker_of(&h.agent)),
            needs: t
                .needs
                .iter()
                .filter_map(|n| self.ids.iter().position(|i| i == n))
                .collect(),
        }
    }
}

impl Adapter for Stafet {
    async fn begin(&mut self, seed: u64) -> Result<(), String> {
        self.channel = self
            .world
            .channel(&format!("s{seed}-{}", fastrand::u32(..)));
        self.ids.clear();
        self.holders.clear();
        Ok(())
    }

    async fn apply(&mut self, op: &Op) -> Result<Res, String> {
        let tasks = self.boss.client.tasks();
        let id = |t: &usize| self.ids.get(*t).copied();
        let holder = |t: &usize, old: &bool| token_of(&self.holders, *t, *old);
        let r = match op {
            Op::Create { worker, needs } => {
                let Some(needs) = self.needs(needs) else {
                    return Ok(Res::Nothing);
                };
                let c = CreateTask {
                    channel: self.channel.clone(),
                    title: None,
                    text: "oracle".into(),
                    assignee: Some(self.workers[*worker as usize].principal.clone()),
                    labels: Default::default(),
                    needs,
                    deadline: None,
                    max_attempts: Some(100),
                    budget_usd: None,
                    check: None,
                    data: None,
                };
                match tasks.create(&c).await {
                    Ok(t) => {
                        self.ids.push(t.id);
                        self.holders.push(vec![]);
                        Res::Ok
                    }
                    Err(e) => Res::Err(class(&e)),
                }
            }
            Op::Claim { worker, task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                let w = &self.workers[*worker as usize];
                let req = ClaimRequest {
                    id: Some(id),
                    ..ClaimRequest::default()
                };
                match w.client.tasks().claim(&req).await {
                    Ok(c) => match (c.task, c.token) {
                        (Some(_), Some(token)) => {
                            let h = self.world.actor(w.principal.clone(), token);
                            self.holders[*task].push(h);
                            Res::Ok
                        }
                        _ => Res::Err(Class::NotClaimed),
                    },
                    Err(e) => Res::Err(class(&e)),
                }
            }
            Op::Renew { task, old }
            | Op::Complete { task, old }
            | Op::Fail { task, old }
            | Op::Release { task, old }
            | Op::HolderBlock { task, old } => {
                let (Some(id), Some(h)) = (id(task), holder(task, old)) else {
                    return Ok(Res::Nothing);
                };
                let t = h.client.tasks();
                match op {
                    Op::Renew { .. } => res(t.renew(&id, &RenewRequest::default()).await),
                    Op::Complete { .. } => res(t
                        .complete(
                            &id,
                            &CompleteRequest {
                                text: "done".into(),
                                ..CompleteRequest::default()
                            },
                        )
                        .await),
                    Op::Fail { .. } => res(t
                        .fail(
                            &id,
                            &FailRequest {
                                text: "no".into(),
                                retry: false,
                                kind: None,
                            },
                        )
                        .await),
                    Op::Release { .. } => res(t.release(&id, &Reason::default()).await),
                    _ => res(t
                        .block(
                            &id,
                            &BlockRequest {
                                request: None,
                                kind: HoldKind::Question,
                                text: "which?".into(),
                            },
                        )
                        .await),
                }
            }
            Op::OwnerBlock { task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                res(tasks
                    .block(
                        &id,
                        &BlockRequest {
                            request: None,
                            kind: HoldKind::Question,
                            text: "which?".into(),
                        },
                    )
                    .await)
            }
            Op::Unblock { task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                res(tasks.unblock(&id, &UnblockRequest::default()).await)
            }
            Op::Cancel { task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                res(tasks
                    .cancel(
                        &id,
                        &Reason {
                            reason: Some("stop".into()),
                        },
                    )
                    .await)
            }
            Op::Reopen { task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                res(tasks.reopen(&id, &Reason::default()).await)
            }
            Op::Assign { task, worker } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                let to = AssignTo::Principal(self.workers[*worker as usize].principal.clone());
                res(tasks.assign(&id, &AssignRequest { to, reason: None }).await)
            }
            Op::SetNeeds { task, needs } => {
                let (Some(id), Some(needs)) = (id(task), self.needs(needs)) else {
                    return Ok(Res::Nothing);
                };
                res(tasks.needs(&id, &NeedsRequest { needs }).await)
            }
        };
        Ok(r)
    }

    async fn views(&mut self) -> Result<Vec<View>, String> {
        let mut out = vec![];
        for id in &self.ids {
            let t = self
                .boss
                .client
                .tasks()
                .get(id)
                .await
                .map_err(|e| format!("reading {id}: {e}"))?;
            out.push(self.view(&t));
        }
        Ok(out)
    }
}
