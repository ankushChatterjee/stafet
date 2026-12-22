//! docs/04: making, listing, claiming and changing tasks, and who may.

use stafet_proto::{
    ErrorCode, EventKind, HoldKind, Id, Limits, Principal, TaskState, Verb,
    api::{
        Reason,
        log::{EventsQuery, PostMessage, PutChannelSettings, ThreadQuery},
        tasks::{
            BatchTask, ClaimRequest, CompleteRequest, CreateBatch, CreateTask, FailRequest,
            NeedRef, RenewRequest, StateFilter, TasksQuery, UnblockRequest,
        },
    },
};

use crate::{
    Scenario,
    check::{Check, ensure, eq, fail, ok, refused},
    world::{Actor, World},
};

pub(super) fn new_task(w: &World, assignee: Option<&Principal>) -> CreateTask {
    CreateTask {
        channel: w.channel("t"),
        title: None,
        text: "do the thing".into(),
        assignee: assignee.cloned(),
        labels: Default::default(),
        needs: vec![],
        deadline: None,
        max_attempts: None,
        budget_usd: None,
        check: None,
        data: None,
    }
}

/// A boss who may post, and an agent that takes the boss's tasks.
pub(super) async fn boss_and_agent(w: &World, limits: Limits) -> Check<(Actor, Actor)> {
    let boss = w.user("boss").await?;
    w.grant(
        &boss.principal,
        Verb::Manage,
        format!("channel:{}", w.root()),
    )
    .await?;
    let agent = w.agent_with("worker", &[&boss.principal], limits).await?;
    Ok((boss, agent))
}

pub(super) fn done(text: &str) -> CompleteRequest {
    CompleteRequest {
        text: text.into(),
        ..CompleteRequest::default()
    }
}

pub(super) fn reason(r: &str) -> Reason {
    Reason {
        reason: Some(r.into()),
    }
}

async fn create_defaults(w: World) -> Check {
    let boss = w.user("boss").await?;
    for verb in [Verb::Read, Verb::Post] {
        w.grant(&boss.principal, verb, format!("channel:{}", w.root()))
            .await?;
    }
    let t = ok(
        boss.client.tasks().create(&new_task(&w, None)).await,
        "a task",
    )?;
    eq(t.state, TaskState::Ready, "state")?;
    eq(&t.assignee, &Principal::open(), "assignee with no for")?;
    eq(&t.owner, &boss.principal, "owner")?;
    eq(
        (t.epoch, t.attempts, t.max_attempts),
        (0, 0, 3),
        "epoch, attempts, max_attempts",
    )?;
    // Open to offers: no agent's start clock runs yet.
    eq(t.due, None, "the start clock of an open task")?;
    let m = w.admin().client.log().message(&t.id).await?;
    eq(m.task.map(|t| t.id), Some(t.id), "the root's task")
}

async fn create_refusals(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let c = &boss.client;
    let mut t = new_task(&w, Some(&"team:web".parse().expect("p")));
    refused(
        c.tasks().create(&t).await,
        ErrorCode::Invalid,
        "a task for a team",
    )?;
    t.assignee = Some(agent.principal.clone());
    t.max_attempts = Some(0);
    refused(
        c.tasks().create(&t).await,
        ErrorCode::Invalid,
        "max_attempts 0",
    )?;
    t.max_attempts = None;
    t.budget_usd = Some(-1.0);
    refused(
        c.tasks().create(&t).await,
        ErrorCode::Invalid,
        "a negative budget",
    )?;
    t.budget_usd = None;
    t.needs = vec![Id::new(stafet_proto::IdKind::Message)];
    refused(
        c.tasks().create(&t).await,
        ErrorCode::NotFound,
        "a need that is no task",
    )?;
    t.needs = vec![];
    let other = w.agent("stranger-agent", &[]).await?;
    t.assignee = Some(other.principal.clone());
    refused(
        c.tasks().create(&t).await,
        ErrorCode::Forbidden,
        "a task for an agent that does not take its tasks",
    )?;
    // An admin may do anything but have another's agent work.
    refused(
        w.admin().client.tasks().create(&t).await,
        ErrorCode::Forbidden,
        "an admin's task for an agent that does not take it",
    )?;
    let reader = w.user("reader").await?;
    w.grant(
        &reader.principal,
        Verb::Read,
        format!("channel:{}", w.root()),
    )
    .await?;
    refused(
        reader.client.tasks().create(&new_task(&w, None)).await,
        ErrorCode::Forbidden,
        "a task by a reader",
    )?;
    let stranger = w.user("stranger").await?;
    refused(
        stranger.client.tasks().create(&new_task(&w, None)).await,
        ErrorCode::NotFound,
        "a task by a stranger",
    )?;
    // A need in a channel the poster cannot read is as if absent.
    let hidden = w
        .admin()
        .client
        .tasks()
        .create(&CreateTask {
            channel: w.channel("hidden"),
            ..new_task(&w, None)
        })
        .await?;
    let mut t = new_task(&w, None);
    t.channel = w.channel("hidden-poster");
    t.needs = vec![hidden.id];
    let poster = w.user("poster").await?;
    for verb in [Verb::Read, Verb::Post] {
        w.grant(&poster.principal, verb, format!("channel:{}", t.channel))
            .await?;
    }
    refused(
        poster.client.tasks().create(&t).await,
        ErrorCode::NotFound,
        "a need it cannot read",
    )
}

async fn batch_all_or_none(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let bt = |key: &str, needs: Vec<NeedRef>| BatchTask {
        key: Some(key.into()),
        text: format!("step {key}"),
        assignee: Some(agent.principal.clone()),
        needs,
        ..BatchTask::default()
    };
    let k = |s: &str| NeedRef::Key { key: s.into() };
    let ch = w.channel("batch");
    let ok_batch = CreateBatch {
        channel: ch.clone(),
        tasks: vec![bt("b", vec![k("a")]), bt("a", vec![])],
    };
    let made = ok(boss.client.tasks().create_batch(&ok_batch).await, "a batch")?;
    eq(made.tasks.len(), 2, "tasks made")?;
    eq(
        (made.tasks[0].state, made.tasks[1].state),
        (TaskState::Waiting, TaskState::Ready),
        "states, in the order given:",
    )?;
    eq(
        made.tasks[0].needs.clone(),
        vec![made.tasks[1].id],
        "a need by key",
    )?;
    for (bad, what) in [
        (
            vec![bt("a", vec![k("b")]), bt("b", vec![k("a")])],
            "a cycle",
        ),
        (vec![bt("a", vec![]), bt("a", vec![])], "a key used twice"),
        (vec![bt("a", vec![k("zz")])], "an unknown key"),
        (vec![], "an empty batch"),
        (
            (0..101).map(|i| bt(&i.to_string(), vec![])).collect(),
            "101 tasks",
        ),
    ] {
        let b = CreateBatch {
            channel: ch.clone(),
            tasks: bad,
        };
        refused(
            boss.client.tasks().create_batch(&b).await,
            ErrorCode::Invalid,
            what,
        )?;
    }
    // One bad task makes none.
    let mut bad = bt("z", vec![]);
    bad.assignee = Some("team:web".parse().expect("p"));
    let b = CreateBatch {
        channel: w.channel("none"),
        tasks: vec![bt("y", vec![]), bad],
    };
    refused(
        boss.client.tasks().create_batch(&b).await,
        ErrorCode::Invalid,
        "a batch with a task for a team",
    )?;
    let q = TasksQuery {
        under: Some(w.channel("none")),
        state: Some(StateFilter::All),
        ..TasksQuery::default()
    };
    eq(
        boss.client.tasks().list(&q).await?.tasks.len(),
        0,
        "tasks made by a refused batch",
    )
}

async fn list_filters(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let mut t = new_task(&w, Some(&agent.principal));
    t.text = "polish the zeppelin".into();
    t.labels = [("kind".into(), "chore".into())].into();
    let a = boss.client.tasks().create(&t).await?;
    let b = boss.client.tasks().create(&new_task(&w, None)).await?;
    boss.client.tasks().cancel(&b.id, &reason("no")).await?;
    let list = |q: TasksQuery| {
        let c = boss.client.clone();
        async move {
            c.tasks()
                .list(&q)
                .await
                .map(|p| p.tasks.iter().map(|t| t.id).collect::<Vec<_>>())
        }
    };
    let base = TasksQuery {
        under: Some(w.root()),
        ..TasksQuery::default()
    };
    eq(
        list(base.clone()).await?,
        vec![a.id],
        "open tasks by default",
    )?;
    eq(
        list(TasksQuery {
            state: Some(StateFilter::All),
            ..base.clone()
        })
        .await?,
        vec![b.id, a.id],
        "state=all, newest first",
    )?;
    eq(
        list(TasksQuery {
            assignee: Some(agent.principal.clone()),
            ..base.clone()
        })
        .await?,
        vec![a.id],
        "assignee",
    )?;
    eq(
        list(TasksQuery {
            owner: Some(boss.principal.clone()),
            state: Some(StateFilter::All),
            ..base.clone()
        })
        .await?
        .len(),
        2,
        "owner",
    )?;
    eq(
        list(TasksQuery {
            label: Some("kind=chore".into()),
            ..base.clone()
        })
        .await?,
        vec![a.id],
        "label",
    )?;
    eq(
        list(TasksQuery {
            text: Some("zeppelin".into()),
            ..base.clone()
        })
        .await?,
        vec![a.id],
        "text",
    )?;
    let page = boss
        .client
        .tasks()
        .list(&TasksQuery {
            state: Some(StateFilter::All),
            limit: Some(1),
            ..base.clone()
        })
        .await?;
    let next = page.next.ok_or_else(|| fail("a next page", "none"))?;
    eq(
        list(TasksQuery {
            state: Some(StateFilter::All),
            after: Some(next),
            ..base.clone()
        })
        .await?,
        vec![a.id],
        "the next page",
    )?;
    let s = w.user("stranger").await?;
    eq(
        s.client.tasks().list(&base).await?.tasks.len(),
        0,
        "tasks a stranger sees",
    )?;
    refused(
        s.client.tasks().get(&a.id).await,
        ErrorCode::NotFound,
        "a stranger reading a task",
    )
}

async fn claim_and_complete(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (c, holder) = w.claim(&agent, &t.id).await?;
    eq(
        (c.state, c.epoch, c.attempts),
        (TaskState::Claimed, 1, 1),
        "state, epoch, attempts after a claim:",
    )?;
    let h = c.holder.ok_or_else(|| fail("a holder", "none"))?;
    eq(&h.agent, &agent.principal, "holder")?;
    ensure(h.lease_until.is_some(), "an agent's claim has a lease", &h)?;
    let r = holder
        .client
        .tasks()
        .renew(&t.id, &RenewRequest::default())
        .await?;
    ensure(
        r.lease_until >= h.lease_until,
        "a renewal to extend the lease",
        (r.lease_until, h.lease_until),
    )?;
    let d = holder
        .client
        .tasks()
        .complete(&t.id, &done("all done"))
        .await?;
    eq(d.state, TaskState::Completed, "state")?;
    let o = d.outcome.ok_or_else(|| fail("an outcome", "none"))?;
    eq(
        (o.text.as_str(), &o.by, o.epoch),
        ("all done", &agent.principal, 1),
        "outcome text, by, epoch:",
    )?;
    let none = agent.client.tasks().claim(&ClaimRequest::default()).await?;
    eq(none.task.map(|t| t.id), None, "a claim with nothing ready")
}

async fn claim_refusals(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let other = w.agent("other", &[&boss.principal]).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let by_id = ClaimRequest {
        id: Some(t.id),
        ..ClaimRequest::default()
    };
    let r = other.client.tasks().claim(&by_id).await?;
    eq(r.task.map(|t| t.id), None, "another agent claiming it")?;
    let for_agent = ClaimRequest {
        agents: vec![agent.principal.clone()],
        ..ClaimRequest::default()
    };
    refused(
        boss.client.tasks().claim(&for_agent).await,
        ErrorCode::Forbidden,
        "a person claiming for an agent",
    )?;
    let (_, holder) = w.claim(&agent, &t.id).await?;
    refused(
        holder.client.tasks().claim(&ClaimRequest::default()).await,
        ErrorCode::Forbidden,
        "an attempt token claiming",
    )
}

async fn claim_race(w: World) -> Check {
    let limits = Limits {
        concurrent: Some(50),
        ..Limits::default()
    };
    let (boss, agent) = boss_and_agent(&w, limits).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let req = ClaimRequest {
        id: Some(t.id),
        ..ClaimRequest::default()
    };
    let all = futures::future::join_all((0..12).map(|_| {
        let (c, req) = (agent.client.clone(), req.clone());
        async move { c.tasks().claim(&req).await }
    }))
    .await;
    let won = all
        .iter()
        .filter(|r| matches!(r, Ok(c) if c.task.is_some()))
        .count();
    eq(won, 1, "claims won of twelve racing for one task")?;
    ensure(
        all.iter().all(|r| r.is_ok()),
        "the losers to answer task: null",
        all.iter().filter(|r| r.is_err()).count(),
    )
}

async fn concurrency_limit(w: World) -> Check {
    let limits = Limits {
        concurrent: Some(2),
        ..Limits::default()
    };
    let (boss, agent) = boss_and_agent(&w, limits).await?;
    for _ in 0..5 {
        boss.client
            .tasks()
            .create(&new_task(&w, Some(&agent.principal)))
            .await?;
    }
    let req = ClaimRequest {
        under: Some(w.root()),
        ..ClaimRequest::default()
    };
    let all = futures::future::join_all((0..10).map(|_| {
        let (c, req) = (agent.client.clone(), req.clone());
        async move { c.tasks().claim(&req).await }
    }))
    .await;
    let won = all
        .iter()
        .filter(|r| matches!(r, Ok(c) if c.task.is_some()))
        .count();
    eq(won, 2, "claims held by an agent with concurrent 2")
}

async fn fail_and_attempts(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let mut nt = new_task(&w, Some(&agent.principal));
    nt.max_attempts = Some(2);
    let t = boss.client.tasks().create(&nt).await?;
    let retry = FailRequest {
        text: "flaky".into(),
        retry: true,
        kind: None,
    };
    let (_, h) = w.claim(&agent, &t.id).await?;
    let f = h.client.tasks().fail(&t.id, &retry).await?;
    eq(
        (f.state, f.attempts),
        (TaskState::Ready, 1),
        "after a retried failure:",
    )?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let f = h.client.tasks().fail(&t.id, &retry).await?;
    eq(f.state, TaskState::Blocked, "state once attempts ran out")?;
    eq(f.hold.map(|h| h.kind), Some(HoldKind::Attempts), "hold")?;
    let u = boss
        .client
        .tasks()
        .unblock(&t.id, &UnblockRequest::default())
        .await?;
    eq(
        (u.state, u.attempts),
        (TaskState::Ready, 0),
        "unblock resets attempts:",
    )?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let f = h
        .client
        .tasks()
        .fail(
            &t.id,
            &FailRequest {
                text: "no".into(),
                retry: false,
                kind: None,
            },
        )
        .await?;
    eq(f.state, TaskState::Failed, "a failure without retry")?;
    let r = boss
        .client
        .tasks()
        .reopen(&t.id, &Reason::default())
        .await?;
    eq((r.state, r.attempts), (TaskState::Ready, 0), "reopen:")
}

async fn release_gives_back(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let r = h.client.tasks().release(&t.id, &Reason::default()).await?;
    eq(
        (r.state, r.attempts, r.epoch),
        (TaskState::Ready, 0, 1),
        "state, attempts, epoch after a release:",
    )?;
    let (c, _) = w.claim(&agent, &t.id).await?;
    eq(c.epoch, 2, "the next claim's epoch")
}

async fn what_ran_is_recorded(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let req = ClaimRequest {
        id: Some(t.id),
        harness: Some("loop".into()),
        ..Default::default()
    };
    let c = agent.client.tasks().claim(&req).await?;
    let (Some(held), Some(token)) = (c.task, c.token) else {
        return Err(fail("a claim", "nothing"));
    };
    let ran = held.holder.and_then(|h| h.ran);
    eq(
        ran.map(|r| (r.harness, r.model, r.reported)),
        Some((Some("loop".into()), None, false)),
        "the claim's ran",
    )?;
    let h = w.actor(agent.principal.clone(), token);
    let say = |m: &str| RenewRequest {
        model: Some(m.into()),
        ..Default::default()
    };
    refused(
        h.client.tasks().renew(&t.id, &say("two\nlines")).await,
        ErrorCode::Invalid,
        "a model name of two lines",
    )?;
    for m in ["m-1", "m-1", "m-2"] {
        h.client.tasks().renew(&t.id, &say(m)).await?;
    }
    let done = CompleteRequest {
        text: "x".into(),
        ..Default::default()
    };
    let t = h.client.tasks().complete(&t.id, &done).await?;
    let want = Some((Some("loop".to_owned()), Some("m-2".to_owned()), true));
    eq(
        t.outcome
            .and_then(|o| o.ran)
            .map(|r| (r.harness, r.model, r.reported)),
        want,
        "the outcome's ran",
    )?;
    let q = EventsQuery {
        cursor: Some("0".parse().map_err(|_| fail("a cursor", "0"))?),
        under: Some(t.channel.clone()),
        kinds: Some(EventKind::TaskRunning.as_str().into()),
        ..Default::default()
    };
    let page = w.admin().client.events().poll(&q).await?;
    let said: Vec<_> = page
        .events
        .into_iter()
        .map(|e| e.data["ran"]["model"].clone())
        .collect();
    eq(said, vec!["m-1".into(), "m-2".into()], "one event a change")
}

async fn budget_blocks(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let mut nt = new_task(&w, Some(&agent.principal));
    nt.budget_usd = Some(1.0);
    let t = boss.client.tasks().create(&nt).await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    h.client
        .tasks()
        .renew(
            &t.id,
            &RenewRequest {
                spent_usd: Some(0.5),
                progress: None,
                ..Default::default()
            },
        )
        .await?;
    let r = h
        .client
        .tasks()
        .renew(
            &t.id,
            &RenewRequest {
                spent_usd: Some(2.0),
                progress: None,
                ..Default::default()
            },
        )
        .await;
    refused(r, ErrorCode::StaleClaim, "a renewal over budget")?;
    let now = boss.client.tasks().get(&t.id).await?;
    eq(now.state, TaskState::Blocked, "state")?;
    eq(now.hold.map(|h| h.kind), Some(HoldKind::Budget), "hold")?;
    ensure(
        (now.spent_usd - 2.0).abs() < 1e-9,
        "spent_usd 2",
        now.spent_usd,
    )
}

async fn check_needs_a_runner(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let mut nt = new_task(&w, Some(&agent.principal));
    nt.check = Some(stafet_proto::Check {
        command: vec!["true".into()],
    });
    let t = boss.client.tasks().create(&nt).await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let with = CompleteRequest {
        text: "x".into(),
        data: None,
        check: Some(stafet_proto::api::tasks::CheckResult { exit: 0 }),
        if_read: false,
    };
    refused(
        h.client.tasks().complete(&t.id, &with).await,
        ErrorCode::Conflict,
        "completing a checked task claimed without a runner",
    )
}

async fn person_tasks(w: World) -> Check {
    let (boss, _) = boss_and_agent(&w, Limits::default()).await?;
    let p = w.user("person").await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&p.principal)))
        .await?;
    eq(t.due, None, "a person's task's clock")?;
    ok(
        p.client.tasks().get(&t.id).await,
        "the assigned person reading it without a grant",
    )?;
    let d = p.client.tasks().complete(&t.id, &done("did it")).await?;
    eq(
        d.state,
        TaskState::Completed,
        "completed by its person without a claim",
    )?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&p.principal)))
        .await?;
    let r = p
        .client
        .tasks()
        .claim(&ClaimRequest {
            id: Some(t.id),
            ..ClaimRequest::default()
        })
        .await?;
    let h = r
        .task
        .and_then(|t| t.holder)
        .ok_or_else(|| fail("a person's claim", "none"))?;
    eq(h.lease_until, None, "a person's claim's lease")
}

async fn attempt_token_scope(w: World) -> Check {
    let boss = w.user("boss").await?;
    w.grant(
        &boss.principal,
        Verb::Manage,
        format!("channel:{}", w.root()),
    )
    .await?;
    let agent = w.agent("bare", &[&boss.principal]).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let other = boss.client.tasks().create(&new_task(&w, None)).await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    ok(
        h.client.tasks().get(&t.id).await,
        "an attempt reading its own task",
    )?;
    ok(
        h.client.log().thread(&t.id, &ThreadQuery::default()).await,
        "an attempt reading its thread",
    )?;
    let reply = PostMessage {
        text: "progress".into(),
        thread: Some(t.id),
        ..PostMessage::default()
    };
    ok(
        h.client.log().post(&t.channel, &reply).await,
        "an attempt replying in its thread",
    )?;
    let root = PostMessage {
        text: "a new root".into(),
        ..PostMessage::default()
    };
    refused(
        h.client.log().post(&t.channel, &root).await,
        ErrorCode::NotFound,
        "an attempt posting a root where its agent may not read",
    )?;
    refused(
        h.client.tasks().get(&other.id).await,
        ErrorCode::NotFound,
        "an attempt reading another task",
    )?;
    w.grant(
        &agent.principal,
        Verb::Manage,
        format!("channel:{}", w.root()),
    )
    .await?;
    let s = PutChannelSettings {
        person: None,
        start_deadline: Some(9),
        ..Default::default()
    };
    refused(
        h.client.log().put_settings(&t.channel, &s).await,
        ErrorCode::Forbidden,
        "an attempt changing settings",
    )?;
    h.client.tasks().release(&t.id, &Reason::default()).await?;
    refused(
        h.client.auth().whoami().await,
        ErrorCode::StaleClaim,
        "an ended attempt's token on any route",
    )
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "task_create_defaults",
            "docs/02 POST /tasks: for defaults to agent:open; docs/04: ready, attempts 0 of 3, no start clock",
            &[],
            create_defaults,
        ),
        Scenario::new(
            "task_create_refusals",
            "docs/04 rules 4 and 5 and docs/02: for an agent that takes it, or a person; needs readable",
            &[],
            create_refusals,
        ),
        Scenario::new(
            "task_batch_all_or_none",
            "docs/02 POST /tasks/batch: needs by key, all or none, 1 to 100, no cycles",
            &[],
            batch_all_or_none,
        ),
        Scenario::new(
            "task_list_filters",
            "docs/04 How it is stored: GET /tasks filters, newest first, after pages, hidden dropped",
            &[],
            list_filters,
        ),
        Scenario::new(
            "claim_and_complete",
            "docs/04 rule 1: a claim raises the epoch, counts an attempt; renew extends; complete records the outcome",
            &[],
            claim_and_complete,
        ),
        Scenario::new(
            "claim_refusals",
            "docs/04: only the assignee claims; a person claims only for itself; an attempt token cannot claim",
            &[],
            claim_refusals,
        ),
        Scenario::new(
            "claim_race",
            "docs/00 piece 3: racing claims give one holder",
            &[],
            claim_race,
        ),
        Scenario::new(
            "concurrency_limit_race",
            "docs/04 rule 6: an agent holds at most limits.concurrent claims, racing included",
            &[],
            concurrency_limit,
        ),
        Scenario::new(
            "fail_and_attempts",
            "docs/04 rules 2 and 3: retry until attempts run out, then blocked; unblock and reopen reset",
            &[],
            fail_and_attempts,
        ),
        Scenario::new(
            "release_gives_back_the_attempt",
            "docs/04 rule 2: release gives the attempt back",
            &[],
            release_gives_back,
        ),
        Scenario::new(
            "what_ran_is_recorded",
            "docs/04 What ran it: from the claim, then as the attempt says; one event a change; kept with the outcome",
            &[],
            what_ran_is_recorded,
        ),
        Scenario::new(
            "budget_blocks",
            "docs/04 rule 9 and The attempt token: past budget_usd, blocked; that renewal answers 409 stale_claim",
            &[],
            budget_blocks,
        ),
        Scenario::new(
            "check_needs_a_runner",
            "docs/04 rule 8: a completion with a check is refused unless claimed through a runner",
            &[],
            check_needs_a_runner,
        ),
        Scenario::new(
            "person_tasks",
            "docs/04 rule 4 and docs/05: a person finishes without claiming; no start clock; no lease",
            &[],
            person_tasks,
        ),
        Scenario::new(
            "attempt_token_scope",
            "docs/04 The attempt token: reads its task and thread, replies there, manages nothing; ended, 409 everywhere",
            &[],
            attempt_token_scope,
        ),
    ]
}
