//! `agent:ranker`: follows the log and fills every agent's For You feed
//! (`docs/06_handoff.md`). For a task revision it writes an order of the
//! agents the board allows; for a post, feed items for the agents it
//! changes things for. It gives advice only: the board decides who may
//! claim or read, when offers show, and when work goes back.
//!
//! Four stages: the gate (the board's, read with each item), direct items
//! (replies, mentions: code), scoring (the decision model, or rules from
//! `wants`), and selection (thresholds: code). No model writes text that
//! routing reads.

pub mod scorer;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Write as _,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{StreamExt, future::BoxFuture};
use serde_json::json;
use stafet_client::Client;
use stafet_proto::{
    ChannelPath, Event, EventKind, Id, IdKind, Labels, Principal,
    api::route::{
        Candidate, ItemKind, Lane, NewItem, PostRoute, PutItems, PutOffers, Ranked, Refused,
        TakeBudget, Urgency, Why,
    },
};

pub use scorer::{Gemini, Scored, Scorer};

use crate::follower::{Failure, Follower, Start};

/// Most agents a task's `choice` question names.
pub const TASK_CANDIDATES: usize = 100;
/// Most agents a post is scored against.
pub const POST_CANDIDATES: usize = 100;
/// Posts scored for a new holder when it claims.
pub const CATCHUP_POSTS: usize = 10;
/// Posts matched by rules for a new holder when it cannot be scored.
pub const CATCHUP_RULES: usize = 5;
/// Recent root posts kept for catch-up.
const RECENT: usize = 500;
const RECENT_AGE: Duration = Duration::from_secs(24 * 3600);
/// Characters of a task's or post's text the scorer reads.
const TASK_CHARS: usize = 1000;
const POST_CHARS: usize = 600;
const PROFILE_CHARS: usize = 400;

pub struct Settings {
    pub post_min: f64,
    /// Events handled at once.
    pub concurrent: usize,
    /// A JSON line per decision, for measuring the ranker.
    pub log: Option<std::path::PathBuf>,
}

struct Recent {
    id: Id,
    channel: ChannelPath,
    labels: Labels,
    text: String,
    at: Instant,
    readers: HashSet<Principal>,
}

pub struct Ranker {
    client: Client,
    scorer: Option<Arc<dyn Scorer>>,
    set: Settings,
    recent: Mutex<VecDeque<Recent>>,
    /// Who got which post already, so catch-up does not repeat it.
    given: Mutex<HashSet<(Principal, Id)>>,
    wants: Mutex<HashMap<Principal, Vec<stafet_proto::Want>>>,
    last_claim: Mutex<HashMap<Principal, Instant>>,
    turn: Mutex<HashMap<ChannelPath, usize>>,
    log: Option<Mutex<std::fs::File>>,
    /// Five failures in a minute: rules for everything for a minute.
    failures: Mutex<VecDeque<Instant>>,
    /// Task revisions that have offers, so a pass or a claim of one costs
    /// no request.
    routed: Mutex<HashSet<(Id, u64)>>,
    refused: Mutex<Option<Refused>>,
    /// Claims waiting [`CATCHUP_AFTER`] before catch-up: most claims of an
    /// open task end in a pass within seconds, and those need nothing.
    pending: Mutex<Vec<(Instant, Id, Principal)>>,
}

fn cut(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

fn labels_line(l: &Labels) -> String {
    l.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `@name` words in a text: the agent names it mentions.
/// Who a `choice` answer gives a post to: from the most likely down, while
/// the shares add up to less than 0.8, at most three, each at least
/// `floor`; nobody when `none` is the likeliest answer of all. Most posts
/// matter to one agent or none, and one question over all of them makes
/// the scorer compare, where a yes or no per agent says yes too often.
fn pick(p: &HashMap<String, f64>, keys: &[String], floor: f64) -> Vec<(usize, f64)> {
    let none = p.get("none").copied().unwrap_or(0.0);
    let mut ranked: Vec<(usize, f64)> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (i, p.get(k).copied().unwrap_or(0.0)))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    if ranked.first().is_none_or(|top| top.1 < none) {
        return vec![];
    }
    let mut out = Vec::new();
    let mut sum = 0.0;
    for (i, s) in ranked {
        if s < floor || out.len() == 3 || sum >= 0.8 {
            break;
        }
        sum += s;
        out.push((i, s));
    }
    out
}

/// A post that lands with an agent because of the task it holds changes
/// that task, so the task's author gets it too: when the author is an
/// agent the gate lets read the post and it has no item for it yet. The
/// scorer picks who does the work; whoever planned it hears from the
/// board, by rule, at no cost.
fn to_authors(items: &[NewItem], cands: &[Candidate]) -> Vec<NewItem> {
    let mut has: HashSet<&Principal> = items.iter().map(|i| &i.agent).collect();
    let mut out = Vec::new();
    for i in items.iter().filter(|i| i.kind == ItemKind::Post) {
        let Some(task) = i.about else { continue };
        let owner = cands
            .iter()
            .filter(|c| c.agent == i.agent)
            .flat_map(|c| &c.holds)
            .find(|h| h.task == task)
            .and_then(|h| h.owner.as_ref());
        let Some(owner) = owner else { continue };
        let Some(c) = cands.iter().find(|c| &c.agent == owner) else {
            continue;
        };
        if !has.insert(&c.agent) {
            continue;
        }
        out.push(NewItem {
            agent: c.agent.clone(),
            urgency: if i.urgency == Urgency::Urgent && c.trusts {
                Urgency::Urgent
            } else {
                Urgency::Routine
            },
            why: Why::Direct,
            by: None,
            ..i.clone()
        });
    }
    out
}

/// How long a claim must last before its holder gets catch-up.
const CATCHUP_AFTER: Duration = Duration::from_secs(10);

pub fn mentions(text: &str) -> HashSet<String> {
    text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | ':'))
        .filter_map(|w| w.strip_prefix('@'))
        .map(|w| w.trim_end_matches(['.', '!', '?']).to_owned())
        .filter(|w| !w.is_empty())
        .collect()
}

/// A choice option's key: the agent's name, as the API allows.
fn key_of(a: &Principal) -> String {
    a.name().chars().take(120).collect()
}

impl Ranker {
    pub fn new(
        client: Client,
        scorer: Option<Arc<dyn Scorer>>,
        set: Settings,
    ) -> Result<Self, String> {
        let log = match &set.log {
            Some(p) => Some(Mutex::new(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(p)
                    .map_err(|e| format!("the ranker's log {}: {e}", p.display()))?,
            )),
            None => None,
        };
        Ok(Self {
            client,
            scorer,
            set,
            recent: Mutex::default(),
            given: Mutex::default(),
            wants: Mutex::default(),
            last_claim: Mutex::default(),
            turn: Mutex::default(),
            log,
            failures: Mutex::default(),
            routed: Mutex::default(),
            refused: Mutex::default(),
            pending: Mutex::default(),
        })
    }

    fn by(&self) -> String {
        self.scorer
            .as_ref()
            .map_or_else(|| "rules".into(), |s| s.name())
    }

    fn record(&self, v: serde_json::Value) {
        if let Some(f) = &self.log {
            let mut f = f.lock().unwrap_or_else(|p| p.into_inner());
            let mut v = v;
            v["t_ms"] = json!(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            );
            let _ = writeln!(f, "{v}");
        }
    }

    fn tripped(&self) -> bool {
        let mut f = self.failures.lock().unwrap_or_else(|p| p.into_inner());
        while f
            .front()
            .is_some_and(|t| t.elapsed() > Duration::from_secs(60))
        {
            f.pop_front();
        }
        f.len() >= 5
    }

    fn failed(&self) {
        self.failures
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(Instant::now());
    }

    /// Takes `tokens` from the board's bucket if it has them now. It never
    /// waits: the follower handles a batch as a whole, so one job waiting
    /// for tokens would hold every other; what the bucket cannot cover is
    /// ranked by rules at once.
    async fn budget(&self, lane: Lane, tokens: u64) -> Result<bool, Failure> {
        let g = self
            .client
            .route()
            .budget(&TakeBudget {
                lane,
                tokens,
                taken: None,
            })
            .await
            .map_err(|e| Failure::from_client("taking budget", &e))?;
        if let Some(why) = g.refused {
            // Said once per reason until one is granted, not per item.
            let mut last = self.refused.lock().unwrap_or_else(|p| p.into_inner());
            if *last != Some(why) {
                match why {
                    Refused::Unset => tracing::warn!(
                        "no scorer budget is set on the board; ranking by rules \
                         (stafet budget set --tokens-per-minute N)"
                    ),
                    Refused::Day => {
                        tracing::warn!("today's scorer budget is spent; ranking by rules")
                    }
                    Refused::Tokens | Refused::Requests => {
                        tracing::debug!(?why, "scorer budget short; ranking by rules")
                    }
                }
                *last = Some(why);
            }
        } else {
            *self.refused.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
        Ok(g.granted)
    }

    /// A scored call settled against the board's limits: the difference
    /// from the estimate is charged or given back, and counts toward the
    /// day.
    async fn settle(&self, lane: Lane, est: u64, real: u64) {
        if real != est {
            let _ = self
                .client
                .route()
                .budget(&TakeBudget {
                    lane,
                    tokens: real,
                    taken: Some(est),
                })
                .await;
        }
    }

    /// The scorer, if one is set, not tripped, and the bucket has `est` now.
    async fn may_score(&self, lane: Lane, est: u64) -> Result<Option<Arc<dyn Scorer>>, Failure> {
        let Some(s) = self.scorer.clone() else {
            return Ok(None);
        };
        if self.tripped() {
            return Ok(None);
        }
        Ok(self.budget(lane, est).await?.then_some(s))
    }

    fn wants_match(c: &Candidate, channel: &ChannelPath, labels: &Labels) -> bool {
        c.wants.iter().any(|w| w.matches(channel, labels))
    }

    /// At most `n` candidates: those whose `wants` match and those
    /// mentioned first, then the rest in turn from a pointer per channel,
    /// so every agent is asked about some posts.
    fn cut_candidates(
        &self,
        mut all: Vec<Candidate>,
        n: usize,
        channel: &ChannelPath,
        labels: &Labels,
        text: &str,
    ) -> Vec<Candidate> {
        if all.len() <= n {
            return all;
        }
        let named = mentions(text);
        let (mut first, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|c| {
            Self::wants_match(c, channel, labels)
                || named.contains(c.agent.name())
                || c.holds.iter().any(|h| h.channel == *channel)
        });
        first.truncate(n);
        let room = n - first.len();
        if room > 0 && !rest.is_empty() {
            let mut turn = self.turn.lock().unwrap_or_else(|p| p.into_inner());
            let at = turn.entry(channel.clone()).or_insert(0);
            for i in 0..room.min(rest.len()) {
                first.push(rest[(*at + i) % rest.len()].clone());
            }
            *at = (*at + room) % rest.len();
        }
        first
    }

    /// Rules: `wants` 0.6, else 0, so the board shows the rest together in
    /// the last wave rather than one at a time; within a score, who claimed
    /// least recently first. Every eligible agent is in the order.
    fn rules_order(
        &self,
        cands: &[Candidate],
        channel: &ChannelPath,
        labels: &Labels,
    ) -> Vec<Ranked> {
        let last = self.last_claim.lock().unwrap_or_else(|p| p.into_inner());
        let mut v: Vec<(f64, Option<Instant>, Principal)> = cands
            .iter()
            .map(|c| {
                let s = if Self::wants_match(c, channel, labels) {
                    0.6
                } else {
                    0.0
                };
                (s, last.get(&c.agent).copied(), c.agent.clone())
            })
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        // Scores step down slightly so the order survives the board's sort.
        v.into_iter()
            .enumerate()
            .map(|(i, (s, _, agent))| Ranked {
                agent,
                score: (s - i as f64 * 1e-6).max(0.0),
            })
            .collect()
    }

    async fn route_task(&self, id: Id) -> Result<(), Failure> {
        let r = match self.client.route().task(&id).await {
            Ok(r) => r,
            Err(e) if e.code() == Some(stafet_proto::ErrorCode::NotFound) => return Ok(()),
            Err(e) => return Err(Failure::from_client("reading a task's route", &e)),
        };
        let t = &r.task;
        if r.offered {
            self.mark_routed(id, t.revision);
        }
        // A queue channel's open tasks go to whoever claims first: no offers.
        if t.state != stafet_proto::TaskState::Ready
            || !t.assignee.is_open()
            || r.offered
            || r.queue
        {
            return Ok(());
        }
        {
            let mut w = self.wants.lock().unwrap_or_else(|p| p.into_inner());
            for c in &r.candidates {
                w.insert(c.agent.clone(), c.wants.clone());
            }
        }
        let began = Instant::now();
        let n = r.candidates.len();
        let (order, other, why, tokens, est) = if n <= 1 {
            let order = r
                .candidates
                .iter()
                .map(|c| Ranked {
                    agent: c.agent.clone(),
                    score: 1.0,
                })
                .collect();
            (order, None, if n == 0 { "none" } else { "single" }, 0, 0)
        } else {
            let cands = self.cut_candidates(
                r.candidates.clone(),
                TASK_CANDIDATES,
                &t.channel,
                &r.labels,
                &r.text,
            );
            let input = format!(
                "Channel: {}\nLabels: {}\nTitle: {}\n\n{}",
                t.channel,
                labels_line(&r.labels),
                t.title,
                cut(&r.text, TASK_CHARS)
            );
            let instructions =
                "Which agent should do the task in the input? Pick other if none of them should.";
            let mut options: Vec<(String, String)> = cands
                .iter()
                .map(|c| (key_of(&c.agent), c.about.clone()))
                .collect();
            options.push((
                "other".into(),
                "None of these agents does this kind of work: it needs a person, or an agent not listed.".into(),
            ));
            let est = scorer::estimate(&input, &options, instructions);
            match self.may_score(Lane::Tasks, est).await? {
                Some(s) => match s.choice(&input, instructions, &options).await {
                    Ok(sc) => {
                        self.settle(Lane::Tasks, est, sc.tokens).await;
                        let order = cands
                            .iter()
                            .map(|c| Ranked {
                                agent: c.agent.clone(),
                                score: sc.p.get(&key_of(&c.agent)).copied().unwrap_or(0.0),
                            })
                            .collect();
                        (order, sc.p.get("other").copied(), "scorer", sc.tokens, est)
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, task = %id, "scoring a task; using rules");
                        self.failed();
                        (
                            self.rules_order(&r.candidates, &t.channel, &r.labels),
                            None,
                            "rules",
                            0,
                            est,
                        )
                    }
                },
                None => (
                    self.rules_order(&r.candidates, &t.channel, &r.labels),
                    None,
                    "rules",
                    0,
                    est,
                ),
            }
        };
        let by = if why == "scorer" {
            self.by()
        } else {
            why.to_owned()
        };
        let top: Vec<_> = {
            let mut o = order.clone();
            o.sort_by(|a: &Ranked, b| b.score.total_cmp(&a.score));
            o.into_iter()
                .take(5)
                .map(|r| json!([r.agent.name(), r.score]))
                .collect()
        };
        let put = PutOffers { order, other, by };
        let written = self.client.route().offer(&id, t.revision, &put).await;
        let offers = match written {
            Ok(o) => {
                self.mark_routed(id, t.revision);
                o
            }
            Err(e) if e.code() == Some(stafet_proto::ErrorCode::WrongState) => return Ok(()),
            Err(e) => return Err(Failure::from_client("writing offers", &e)),
        };
        self.record(json!({
            "kind": "task", "id": id.to_string(), "revision": t.revision, "why": why,
            "candidates": n, "est": est, "tokens": tokens, "ms": began.elapsed().as_millis() as u64,
            "top": top, "other": other, "returned": offers.returned,
            "wave1": offers.offers.iter().filter(|o| o.wave == 1).map(|o| o.agent.name().to_owned()).collect::<Vec<_>>(),
        }));
        Ok(())
    }

    fn mark_routed(&self, id: Id, revision: u64) {
        let mut r = self.routed.lock().unwrap_or_else(|p| p.into_inner());
        if r.len() > 100_000 {
            r.clear();
        }
        r.insert((id, revision));
    }

    fn is_routed(&self, id: Id, revision: Option<u64>) -> bool {
        revision.is_some_and(|rev| {
            self.routed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains(&(id, rev))
        })
    }

    /// An agent as a post's option: its job, and the task it is on.
    fn profile(c: &Candidate) -> String {
        let job = cut(&c.about, PROFILE_CHARS / 2);
        match c.holds.first() {
            Some(h) => format!(
                "Working now on: {} ({}) {}{} Its job: {job}",
                h.title,
                labels_line(&h.labels),
                cut(&h.text, PROFILE_CHARS / 2),
                h.part_of
                    .as_ref()
                    .map(|p| format!(" This is part of a larger task: {}.", cut(p, 120)))
                    .unwrap_or_default()
            ),
            None => format!("Idle. Its job: {job}"),
        }
    }

    async fn route_post(&self, id: Id) -> Result<(), Failure> {
        let r: PostRoute = match self.client.route().post(&id).await {
            Ok(r) => r,
            Err(e) if e.code() == Some(stafet_proto::ErrorCode::NotFound) => return Ok(()),
            Err(e) => return Err(Failure::from_client("reading a post's route", &e)),
        };
        let m = &r.message;
        if m.task.is_some() {
            return Ok(());
        }
        // The board's note of a task action (a pass, a block's question is
        // the task's own) changes hands, not anyone's work: no item.
        if m.data
            .as_ref()
            .is_some_and(|d| d.get("action").and_then(|a| a.as_str()) == Some("pass"))
        {
            return Ok(());
        }
        let mut items: Vec<NewItem> = Vec::new();
        let mut direct: HashSet<Principal> = HashSet::new();
        let trusts: HashMap<&Principal, bool> =
            r.candidates.iter().map(|c| (&c.agent, c.trusts)).collect();
        // What each item is about: a reply, its thread's task; anything
        // else, the task its agent was working on when it was routed.
        let held: HashMap<&Principal, Id> = r
            .candidates
            .iter()
            .filter_map(|c| c.holds.first().map(|h| (&c.agent, h.task)))
            .collect();
        let thread = (m.thread != m.id).then_some(m.thread);
        let item = |agent: &Principal, kind: ItemKind, urgent: bool, score: f64, why| NewItem {
            about: if kind == ItemKind::Reply {
                thread
            } else {
                held.get(agent).copied()
            },
            agent: agent.clone(),
            item: m.id,
            rev: 1,
            kind,
            urgency: if urgent {
                Urgency::Urgent
            } else {
                Urgency::Routine
            },
            score: if urgent { 1.0 } else { score },
            why,
            by: None,
        };
        let named = mentions(&m.text);
        for c in &r.candidates {
            if named.contains(c.agent.name()) {
                items.push(item(
                    &c.agent,
                    ItemKind::Mention,
                    c.trusts,
                    0.0,
                    Why::Direct,
                ));
                direct.insert(c.agent.clone());
            }
        }
        for a in &r.thread_agents {
            if direct.insert(a.clone()) {
                let urgent = trusts.get(a).copied().unwrap_or(false);
                items.push(item(a, ItemKind::Reply, urgent, 0.0, Why::Direct));
            }
        }
        let root = m.thread == m.id;
        let mut why = "direct";
        let (mut tokens, mut est, mut scored_n) = (0, 0, 0);
        let began = Instant::now();
        if root {
            {
                let mut rec = self.recent.lock().unwrap_or_else(|p| p.into_inner());
                rec.push_front(Recent {
                    id: m.id,
                    channel: m.channel.clone(),
                    labels: m.labels.clone(),
                    text: m.text.clone(),
                    at: Instant::now(),
                    readers: r.candidates.iter().map(|c| c.agent.clone()).collect(),
                });
                rec.truncate(RECENT);
            }
            let urgent_label = m.labels.get("priority").is_some_and(|p| p == "urgent");
            let pool: Vec<Candidate> = r
                .candidates
                .iter()
                .filter(|c| !direct.contains(&c.agent))
                .cloned()
                .collect();
            let cands = self.cut_candidates(pool, POST_CANDIDATES, &m.channel, &m.labels, &m.text);
            scored_n = cands.len();
            let input = format!(
                "Channel: {}\nLabels: {}\n\n{}",
                m.channel,
                labels_line(&m.labels),
                cut(&m.text, POST_CHARS)
            );
            let instructions = "Which agent needs to read the post in the input: it changes the task the agent is working on, or work the agent is responsible for? Pick none if no agent does (chatter, social news, something already resolved, or a matter for people).";
            let mut options: Vec<(String, String)> = cands
                .iter()
                .map(|c| (key_of(&c.agent), Self::profile(c)))
                .collect();
            options.push(("none".into(), "No agent needs this post.".into()));
            est = scorer::estimate(&input, &options, instructions);
            let mut answers: Option<Scored> = None;
            if !cands.is_empty()
                && let Some(s) = self.may_score(Lane::Posts, est).await?
            {
                match s.choice(&input, instructions, &options).await {
                    Ok(sc) => {
                        self.settle(Lane::Posts, est, sc.tokens).await;
                        tokens = sc.tokens;
                        answers = Some(sc);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, post = %id, "scoring a post; using rules");
                        self.failed();
                    }
                }
            }
            let by = self.by();
            match answers {
                Some(sc) => {
                    why = "scorer";
                    let keys: Vec<String> = cands.iter().map(|c| key_of(&c.agent)).collect();
                    for (i, p) in pick(&sc.p, &keys, self.set.post_min) {
                        let c = &cands[i];
                        let mut it = item(
                            &c.agent,
                            ItemKind::Post,
                            urgent_label && c.trusts,
                            p,
                            Why::Scorer,
                        );
                        it.by = Some(by.clone());
                        items.push(it);
                    }
                }
                None => {
                    why = "rules";
                    for c in &r.candidates {
                        if !direct.contains(&c.agent) && Self::wants_match(c, &m.channel, &m.labels)
                        {
                            items.push(item(
                                &c.agent,
                                ItemKind::Post,
                                urgent_label && c.trusts,
                                0.6,
                                Why::Rules,
                            ));
                        }
                    }
                }
            }
            let more = to_authors(&items, &r.candidates);
            items.extend(more);
        }
        let to: Vec<String> = items.iter().map(|i| i.agent.name().to_owned()).collect();
        {
            let mut g = self.given.lock().unwrap_or_else(|p| p.into_inner());
            for i in &items {
                g.insert((i.agent.clone(), i.item));
            }
        }
        if !items.is_empty() {
            self.client
                .route()
                .items(&PutItems { items })
                .await
                .map_err(|e| Failure::from_client("writing feed items", &e))?;
        }
        self.record(json!({
            "kind": if root { "post" } else { "reply" }, "id": id.to_string(), "why": why,
            "candidates": r.candidates.len(), "scored": scored_n, "est": est, "tokens": tokens,
            "ms": began.elapsed().as_millis() as u64, "to": to,
        }));
        Ok(())
    }

    /// A new holder's profile changed, so older posts may matter now.
    async fn catch_up(&self, task: Id, holder: Principal) -> Result<(), Failure> {
        self.last_claim
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(holder.clone(), Instant::now());
        let posts: Vec<(Id, ChannelPath, Labels, String)> = {
            let rec = self.recent.lock().unwrap_or_else(|p| p.into_inner());
            let given = self.given.lock().unwrap_or_else(|p| p.into_inner());
            rec.iter()
                .filter(|p| p.at.elapsed() < RECENT_AGE && p.readers.contains(&holder))
                .filter(|p| !given.contains(&(holder.clone(), p.id)))
                .map(|p| (p.id, p.channel.clone(), p.labels.clone(), p.text.clone()))
                .collect()
        };
        if posts.is_empty() {
            return Ok(());
        }
        let r = match self.client.route().task(&task).await {
            Ok(r) => r,
            Err(e) if e.code() == Some(stafet_proto::ErrorCode::NotFound) => return Ok(()),
            Err(e) => return Err(Failure::from_client("reading a claimed task", &e)),
        };
        let t = &r.task;
        let holds = t.state == stafet_proto::TaskState::Claimed
            && t.holder.as_ref().is_some_and(|h| h.agent == holder);
        if !holds {
            return Ok(());
        }
        let began = Instant::now();
        let scored: Vec<_> = posts.iter().take(CATCHUP_POSTS).collect();
        let input = format!(
            "An agent just started this task.\nChannel: {}\nLabels: {}\nTitle: {}\n\n{}",
            t.channel,
            labels_line(&r.labels),
            t.title,
            cut(&r.text, TASK_CHARS)
        );
        let instructions = "An agent just started the task in the input. Which earlier post must it read, because the post changes how the task should be done? Pick none if no post does.";
        let mut questions: Vec<(String, String)> = scored
            .iter()
            .enumerate()
            .map(|(i, (_, ch, lb, text))| {
                (
                    format!("p{i}"),
                    format!("#{ch} ({}): {}", labels_line(lb), cut(text, POST_CHARS)),
                )
            })
            .collect();
        questions.push(("none".into(), "None of these posts.".into()));
        let est = scorer::estimate(&input, &questions, instructions);
        let mut items = Vec::new();
        let mut why = "rules";
        let mut tokens = 0;
        let mut answers = None;
        if let Some(s) = self.may_score(Lane::Catchup, est).await? {
            match s.choice(&input, instructions, &questions).await {
                Ok(sc) => {
                    self.settle(Lane::Catchup, est, sc.tokens).await;
                    tokens = sc.tokens;
                    answers = Some(sc);
                }
                Err(e) => {
                    tracing::warn!(error = %e, task = %task, "scoring catch-up; using rules");
                    self.failed();
                }
            }
        }
        let mk = |id: Id, score: f64, why: Why, by: Option<String>| NewItem {
            about: Some(task),
            agent: holder.clone(),
            item: id,
            rev: 1,
            kind: ItemKind::Post,
            urgency: Urgency::Routine,
            score,
            why,
            by,
        };
        match answers {
            Some(sc) => {
                why = "scorer";
                let keys: Vec<String> = (0..scored.len()).map(|i| format!("p{i}")).collect();
                for (i, p) in pick(&sc.p, &keys, self.set.post_min) {
                    items.push(mk(scored[i].0, p, Why::Scorer, Some(self.by())));
                }
            }
            None => {
                let wants = self
                    .wants
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&holder)
                    .cloned()
                    .unwrap_or_default();
                for (id, ch, lb, _) in &posts {
                    if items.len() >= CATCHUP_RULES {
                        break;
                    }
                    if *ch == t.channel || wants.iter().any(|w| w.matches(ch, lb)) {
                        items.push(mk(*id, 0.6, Why::Rules, None));
                    }
                }
            }
        }
        let to: Vec<String> = items.iter().map(|i| i.item.to_string()).collect();
        {
            let mut g = self.given.lock().unwrap_or_else(|p| p.into_inner());
            for i in &items {
                g.insert((holder.clone(), i.item));
            }
        }
        if !items.is_empty() {
            self.client
                .route()
                .items(&PutItems { items })
                .await
                .map_err(|e| Failure::from_client("writing catch-up items", &e))?;
        }
        self.record(json!({
            "kind": "catchup", "id": task.to_string(), "agent": holder.name(), "why": why,
            "scored": scored.len(), "est": est, "tokens": tokens,
            "ms": began.elapsed().as_millis() as u64, "items": to,
        }));
        Ok(())
    }
}

enum Job {
    /// The task, and its revision when the event says.
    Task(Id, Option<u64>),
    Post(Id),
    CatchUp(Id, Principal),
}

fn job(e: &Event) -> Option<Job> {
    let id = Id::parse_as(IdKind::Message, &e.subject).ok()?;
    let board = e.actor == Principal::agent("stafet").ok()?
        || e.actor == Principal::agent("ranker").ok()?;
    match e.kind {
        EventKind::MessagePosted if !board => Some(Job::Post(id)),
        EventKind::TaskCreated
        | EventKind::TaskReady
        | EventKind::TaskUnblocked
        | EventKind::TaskReopened
        | EventKind::TaskAssigned
        // Back on the board with no offers for its revision: claimed
        // while the ranker was behind, then passed or let go.
        | EventKind::TaskPassed
        | EventKind::TaskReleased
        | EventKind::TaskExpired => Some(Job::Task(id, e.data["revision"].as_u64())),
        EventKind::TaskClaimed => Some(Job::CatchUp(id, e.actor.clone())),
        _ => None,
    }
}

impl Follower for Ranker {
    fn name(&self) -> String {
        "ranker".into()
    }

    fn kinds(&self) -> Vec<EventKind> {
        vec![
            EventKind::MessagePosted,
            EventKind::TaskCreated,
            EventKind::TaskReady,
            EventKind::TaskUnblocked,
            EventKind::TaskReopened,
            EventKind::TaskAssigned,
            EventKind::TaskPassed,
            EventKind::TaskReleased,
            EventKind::TaskExpired,
            EventKind::TaskClaimed,
        ]
    }

    fn batch(&self) -> (usize, Duration) {
        (50, Duration::ZERO)
    }

    fn start(&self) -> Start {
        Start::End
    }

    fn handle<'a>(&'a self, events: &'a [Event]) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            // One look per task a batch, and none at a revision with offers.
            let mut seen = HashSet::new();
            let mut jobs: Vec<Job> = Vec::new();
            {
                let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
                for j in events.iter().rev().filter_map(job) {
                    match j {
                        Job::Task(id, rev) => {
                            if !self.is_routed(id, rev) && seen.insert(id) {
                                jobs.push(Job::Task(id, rev));
                            }
                        }
                        Job::CatchUp(id, a) => {
                            pending.push((Instant::now() + CATCHUP_AFTER, id, a))
                        }
                        j => jobs.push(j),
                    }
                }
                jobs.reverse();
                let now = Instant::now();
                pending.retain(|(due, id, a)| {
                    if *due <= now {
                        jobs.push(Job::CatchUp(*id, a.clone()));
                        false
                    } else {
                        true
                    }
                });
            }
            let results: Vec<Result<(), Failure>> = futures::stream::iter(jobs)
                .map(|j| async move {
                    match j {
                        Job::Task(id, _) => self.route_task(id).await,
                        Job::Post(id) => self.route_post(id).await,
                        Job::CatchUp(id, a) => self.catch_up(id, a).await,
                    }
                })
                .buffer_unordered(self.set.concurrent.max(1))
                .collect()
                .await;
            // Every job is idempotent, so a batch with one failure is
            // handled again whole.
            results.into_iter().find(Result::is_err).unwrap_or(Ok(()))
        })
    }
}

#[cfg(test)]
mod pick_tests {
    use super::pick;
    use std::collections::HashMap;

    fn p(v: &[(&str, f64)]) -> HashMap<String, f64> {
        v.iter().map(|(k, s)| ((*k).to_owned(), *s)).collect()
    }
    fn keys() -> Vec<String> {
        ["a", "b", "c", "d", "e"].map(String::from).to_vec()
    }

    #[test]
    fn one_clear_agent_gets_it_alone() {
        let got = pick(
            &p(&[("a", 0.9), ("b", 0.05), ("none", 0.05)]),
            &keys(),
            0.15,
        );
        assert_eq!(got.iter().map(|g| g.0).collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn a_shared_post_goes_to_up_to_three_until_the_shares_reach_0_8() {
        let a = p(&[
            ("a", 0.3),
            ("b", 0.3),
            ("c", 0.25),
            ("d", 0.1),
            ("none", 0.05),
        ]);
        assert_eq!(
            pick(&a, &keys(), 0.15)
                .iter()
                .map(|g| g.0)
                .collect::<Vec<_>>(),
            [0, 1, 2]
        );
        let b = p(&[("a", 0.5), ("b", 0.35), ("c", 0.15)]);
        assert_eq!(pick(&b, &keys(), 0.15).len(), 2, "0.85 is past 0.8");
    }

    #[test]
    fn nobody_when_none_is_likeliest_or_every_share_is_small() {
        assert!(pick(&p(&[("a", 0.3), ("none", 0.6)]), &keys(), 0.15).is_empty());
        let spread = p(&[("a", 0.12), ("b", 0.12), ("c", 0.12), ("none", 0.1)]);
        assert!(pick(&spread, &keys(), 0.15).is_empty());
    }
}

#[cfg(test)]
mod author_tests {
    use super::to_authors;
    use stafet_proto::{
        Id, IdKind, Principal,
        api::route::{Candidate, Held, ItemKind, NewItem, Urgency, Why},
    };

    fn agent(n: &str) -> Principal {
        Principal::agent(n).unwrap()
    }
    fn cand(n: &str, holds: Option<(Id, Principal)>, trusts: bool) -> Candidate {
        Candidate {
            agent: agent(n),
            about: String::new(),
            wants: vec![],
            online: true,
            busy: false,
            holds: holds
                .into_iter()
                .map(|(task, owner)| Held {
                    task,
                    channel: "shop".parse().unwrap(),
                    title: "checkout".into(),
                    text: String::new(),
                    labels: Default::default(),
                    part_of: None,
                    owner: Some(owner),
                })
                .collect(),
            trusts,
        }
    }
    fn post(to: &str, about: Option<Id>, urgent: bool) -> NewItem {
        NewItem {
            agent: agent(to),
            item: Id::new(IdKind::Message),
            rev: 1,
            kind: ItemKind::Post,
            urgency: if urgent {
                Urgency::Urgent
            } else {
                Urgency::Routine
            },
            score: 0.85,
            why: Why::Scorer,
            about,
            by: Some("gemini".into()),
        }
    }

    #[test]
    fn a_post_that_changes_a_task_goes_to_its_author_too() {
        let t = Id::new(IdKind::Message);
        let cands = [
            cand("shipping", Some((t, agent("orchestrator"))), false),
            cand("orchestrator", None, true),
        ];
        let got = to_authors(&[post("shipping", Some(t), false)], &cands);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].agent, agent("orchestrator"));
        assert_eq!(got[0].about, Some(t));
        assert_eq!(got[0].why, Why::Direct);
        assert_eq!(got[0].kind, ItemKind::Post);
    }

    #[test]
    fn nobody_more_when_the_author_is_a_person_unreadable_or_has_it() {
        let t = Id::new(IdKind::Message);
        // A person made the task: the board has nobody to send it to.
        let person: Principal = "user:maya".parse().unwrap();
        let cands = [cand("shipping", Some((t, person)), false)];
        assert!(to_authors(&[post("shipping", Some(t), false)], &cands).is_empty());
        // The author may not read the post's channel: not a candidate.
        let cands = [cand("shipping", Some((t, agent("orchestrator"))), false)];
        assert!(to_authors(&[post("shipping", Some(t), false)], &cands).is_empty());
        // The scorer picked the author already.
        let cands = [
            cand("shipping", Some((t, agent("orchestrator"))), false),
            cand("orchestrator", None, true),
        ];
        let both = [
            post("shipping", Some(t), false),
            post("orchestrator", None, false),
        ];
        assert!(to_authors(&both, &cands).is_empty());
        // Not about a task the agent holds.
        assert!(to_authors(&[post("shipping", None, false)], &cands).is_empty());
    }

    #[test]
    fn urgent_for_the_author_only_if_the_poster_may_instruct_it() {
        let t = Id::new(IdKind::Message);
        let cands = |trusts| {
            [
                cand("shipping", Some((t, agent("orchestrator"))), true),
                cand("orchestrator", None, trusts),
            ]
        };
        let got = to_authors(&[post("shipping", Some(t), true)], &cands(false));
        assert_eq!(got[0].urgency, Urgency::Routine);
        let got = to_authors(&[post("shipping", Some(t), true)], &cands(true));
        assert_eq!(got[0].urgency, Urgency::Urgent);
    }
}
