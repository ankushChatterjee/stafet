//! Random operations against the server and against the pure model in
//! `stafet-core`, side by side: after every operation the two agree on
//! whether it was allowed, and on the whole task when it was.

mod common;

use std::collections::BTreeMap;

use common::*;
use serde_json::{Value, json};
use stafet_core::{self as core, Actor, AgentCtx, Command};
use stafet_proto::{
    ChannelPath, ErrorCode, Id, Limits, Principal, Task, TaskState, Timestamp,
    api::log::ChannelSettings,
};
use stafet_testkit::{Resp, TestCaller};

const AGENTS: [&str; 3] = ["agent:a", "agent:b", "agent:c"];
const LIMIT: u32 = 2;

/// A small deterministic generator, so a failure can be replayed by seed.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn p(s: &str) -> Principal {
    s.parse().unwrap()
}

/// The model's context for a change made at the server's `now`.
fn ctx(
    now: Timestamp,
    by: Option<Actor>,
    t: &Task,
    model: &BTreeMap<Id, Task>,
    digests: &BTreeMap<String, String>,
) -> core::Ctx {
    let mut c = core::Ctx::new(now, by);
    c.channel = ChannelSettings {
        person: Some(p("user:ada")),
        ..ChannelSettings::default()
    };
    if t.assignee.is_named_agent() {
        let live = model
            .values()
            .filter(|x| {
                x.state == TaskState::Claimed
                    && x.holder.as_ref().is_some_and(|h| h.agent == t.assignee)
            })
            .count();
        c.agent = Some(AgentCtx {
            limits: Limits {
                concurrent: Some(LIMIT),
                ..Limits::default()
            },
            live_claims: live as u32,
            version: digests.get(&t.assignee.to_string()).map(|d| (1, d.clone())),
            ..AgentCtx::default()
        });
    }
    c
}

fn code(r: &Resp) -> ErrorCode {
    serde_json::from_value(r.body["error"]["code"].clone()).unwrap_or(ErrorCode::Unknown)
}

/// A token for a claim, kept after the claim ends so stale ones are tried too.
struct Token {
    caller: TestCaller,
    epoch: u64,
}

#[tokio::test]
async fn random_operations_agree_with_the_model() {
    // No ranker runs, and an open task never gets old enough to be
    // claimed without one: claiming one is refused on both sides.
    stafet_server::route::set_timing(stafet_core::route::Timing {
        degraded_secs: 100_000,
        ..Default::default()
    });
    let s = server(300).await;
    let mut digests = BTreeMap::new();
    for a in ["a", "b", "c"] {
        let r = agent(&s, a, &["user:ada"], LIMIT).await;
        // A claim records the version it started with: the model is told which.
        digests.insert(
            format!("agent:{a}"),
            r.body["digest"].as_str().unwrap().to_owned(),
        );
    }
    let ada = poster(&s, "user:ada", "m").await;
    ada.put("/channels/m/settings", &json!({"person": "user:ada"}))
        .await;
    let mut agents = BTreeMap::new();
    for a in AGENTS {
        agents.insert(a, s.caller(a).await);
    }
    let channel: ChannelPath = "m".parse().unwrap();
    let mut model: BTreeMap<Id, Task> = BTreeMap::new();
    let mut tokens: BTreeMap<Id, Vec<Token>> = BTreeMap::new();
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    let (mut allowed, mut refused) = (0, 0);

    for step in 0..2000 {
        if model.len() < 6 && (model.is_empty() || rng.below(10) == 0) {
            let who = AGENTS[rng.below(3)];
            let r = ada
                .post("/tasks", &json!({"channel": "m", "text": "t", "for": who}))
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
            let got: Task = serde_json::from_value(r.body).unwrap();
            let new = core::NewTask {
                id: got.id,
                channel: channel.clone(),
                title: "t".into(),
                text: got.text.clone(),
                owner: p("user:ada"),
                origin: Some(p("user:ada")),
                assignee: p(who),
                needs: vec![],
                deadline: None,
                max_attempts: None,
                budget_usd: None,
                check: None,
            };
            let mut c = core::Ctx::new(got.created_at, None);
            c.channel.person = Some(p("user:ada"));
            let want = core::create(new, &c).unwrap().task;
            assert_eq!(got, want, "step {step}: create");
            model.insert(got.id, got);
            continue;
        }
        let ids: Vec<Id> = model.keys().copied().collect();
        let id = ids[rng.below(ids.len())];
        let t = model[&id].clone();
        let path = |a: &str| format!("/tasks/{id}/{a}");
        // Who acts, the request, and the command the model gets.
        let (caller, actor, path, body, cmd): (TestCaller, Actor, String, Value, Command) =
            match rng.below(13) {
                0..=2 => {
                    let who = if rng.below(4) == 0 {
                        p(AGENTS[rng.below(3)])
                    } else {
                        t.assignee.clone()
                    };
                    let Some(c) = agents.get(who.to_string().as_str()) else {
                        continue;
                    };
                    let a = Actor {
                        principal: who,
                        via: None,
                        // An agent claiming for itself is for its owner.
                        account: Some(p("user:admin")),
                        attempt: None,
                        manages: false,
                    };
                    (
                        c.clone(),
                        a,
                        "/tasks/claim".into(),
                        json!({"id": id}),
                        Command::Claim { ran: None },
                    )
                }
                n @ 3..=7 => {
                    let Some(list) = tokens.get(&id) else {
                        continue;
                    };
                    // Mostly the newest token, sometimes a stale one.
                    let tok = if rng.below(4) == 0 {
                        &list[rng.below(list.len())]
                    } else {
                        &list[list.len() - 1]
                    };
                    let a = Actor {
                        principal: tok.caller.principal.clone(),
                        via: None,
                        account: None,
                        attempt: Some(tok.epoch),
                        manages: false,
                    };
                    let (action, body, cmd) = match n {
                        3 => (
                            "renew",
                            json!({"spent_usd": 0.25}),
                            Command::Renew {
                                spent_usd: Some(0.25),
                                harness: None,
                                model: None,
                            },
                        ),
                        4 => (
                            "complete",
                            json!({"text": "ok"}),
                            Command::Complete {
                                text: "ok".into(),
                                data: None,
                                check: None,
                            },
                        ),
                        5 => {
                            let retry = rng.below(2) == 0;
                            (
                                "fail",
                                json!({"text": "no", "retry": retry}),
                                Command::Fail {
                                    text: "no".into(),
                                    retry,
                                    kind: None,
                                },
                            )
                        }
                        6 => ("release", json!({}), Command::Release { reason: None }),
                        _ => (
                            "pass",
                            json!({"reason": "no"}),
                            Command::Pass {
                                reason: "no".into(),
                            },
                        ),
                    };
                    (tok.caller.clone(), a, path(action), body, cmd)
                }
                n => {
                    let a = Actor {
                        principal: p("user:ada"),
                        via: None,
                        account: None,
                        attempt: None,
                        manages: true,
                    };
                    let (action, body, cmd) = match n {
                        8 => (
                            "block",
                            json!({"kind": "approval", "text": "wait"}),
                            Command::Block {
                                hold: stafet_proto::Hold {
                                    request: None,
                                    kind: stafet_proto::HoldKind::Approval,
                                    text: "wait".into(),
                                },
                            },
                        ),
                        9 => ("unblock", json!({}), Command::Unblock { text: None }),
                        10 => {
                            let to = ["agent:a", "agent:b", "agent:c", "person"][rng.below(4)];
                            (
                                "assign",
                                json!({"to": to}),
                                Command::Assign {
                                    to: to.parse().unwrap(),
                                    reason: None,
                                },
                            )
                        }
                        11 => (
                            "preempt",
                            json!({"reason": "x"}),
                            Command::Preempt { reason: "x".into() },
                        ),
                        _ if rng.below(2) == 0 => {
                            ("cancel", json!({}), Command::Cancel { reason: None })
                        }
                        _ => ("reopen", json!({}), Command::Reopen { reason: None }),
                    };
                    (ada.clone(), a, path(action), body, cmd)
                }
            };
        let claiming = matches!(cmd, Command::Claim { .. });
        let r = caller.post(&path, &body).await;
        let got: Result<Task, ErrorCode> = match (claiming, r.status) {
            (true, 200) if r.body["task"].is_null() => Err(ErrorCode::Unknown),
            (true, 200) => Ok(serde_json::from_value(r.body["task"].clone()).unwrap()),
            // A renewal answers its lease; the task is read back.
            (false, 200) if path.ends_with("renew") => Ok(task_of(&ada, &id).await),
            (false, 200) => Ok(serde_json::from_value(r.body.clone()).unwrap()),
            _ => Err(code(&r)),
        };
        // The model runs at the server's clock: the time of the change.
        let now = got.as_ref().map_or(t.updated_at, |g| g.updated_at);
        let want = core::apply(
            &t,
            cmd,
            &ctx(now, Some(actor.clone()), &t, &model, &digests),
        );
        match (want, got) {
            (Ok(w), Ok(g)) => {
                assert_eq!(g, w.task, "step {step}: {path} {body}");
                if claiming {
                    let tok = r.body["token"].as_str().unwrap().to_owned();
                    tokens.entry(id).or_default().push(Token {
                        caller: caller.with_token(actor.principal.clone(), tok),
                        epoch: g.epoch,
                    });
                }
                model.insert(id, g);
                allowed += 1;
            }
            // The board answers "nothing for you" to a claim, whatever the reason.
            (Err(_), Err(ErrorCode::Unknown)) if claiming => refused += 1,
            (Err(w), Err(g)) => {
                assert_eq!(g, w.code, "step {step}: {path} {body}: {}", w.message);
                refused += 1;
            }
            (w, g) => panic!("step {step}: {path} {body}: model {w:?}, server {g:?}"),
        }
    }
    for (id, want) in &model {
        assert_eq!(&task_of(&ada, id).await, want);
    }
    eprintln!("{allowed} changes allowed and {refused} refused, the same on both");
    assert!(allowed > 300 && refused > 300);
}

async fn task_of(c: &TestCaller, id: &Id) -> Task {
    serde_json::from_value(task(c, &id.to_string()).await).unwrap()
}
