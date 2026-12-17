//! The oracle: random task sequences run on Stafet and on Vercel's board,
//! the answers normalised and compared (docs/16_testing.md).
//!
//! The shared subset is one owner and two workers acting on a few tasks:
//! create with needs, claim, renew, complete, fail, release, block (by the
//! holder or the owner), unblock, cancel, reopen, assign and set needs,
//! with the newest or an older claim token, so fencing is exercised.
//! After every step both boards' tasks are read and compared. Each
//! sequence comes from a seed, so any difference is replayed by its seed,
//! and shrunk to the fewest steps that still show it.

mod board;
mod expected;
mod stafet;

use std::{future::Future, time::Duration};

use serde::Serialize;

pub use board::{Board, BoardProcess};
pub use expected::Expected;
pub use stafet::Stafet;

/// Steps of the shared subset. Tasks are named by the order they were
/// made in, workers by 0 or 1.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Create { worker: u8, needs: Vec<usize> },
    Claim { worker: u8, task: usize },
    Renew { task: usize, old: bool },
    Complete { task: usize, old: bool },
    Fail { task: usize, old: bool },
    Release { task: usize, old: bool },
    HolderBlock { task: usize, old: bool },
    OwnerBlock { task: usize },
    Unblock { task: usize },
    Cancel { task: usize },
    Reopen { task: usize },
    Assign { task: usize, worker: u8 },
    SetNeeds { task: usize, needs: Vec<usize> },
}

impl Op {
    fn task(&self) -> Option<usize> {
        match self {
            Op::Create { .. } => None,
            Op::Claim { task, .. }
            | Op::Renew { task, .. }
            | Op::Complete { task, .. }
            | Op::Fail { task, .. }
            | Op::Release { task, .. }
            | Op::HolderBlock { task, .. }
            | Op::OwnerBlock { task }
            | Op::Unblock { task }
            | Op::Cancel { task }
            | Op::Reopen { task }
            | Op::Assign { task, .. }
            | Op::SetNeeds { task, .. } => Some(*task),
        }
    }
}

/// What a refusal means, across both boards' codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// A claim that is over: `stale_claim` here, `claim_lost` there.
    Stale,
    /// Not in a state that allows it.
    WrongState,
    /// A claim that got nothing: `{task: null}` here, a 409 naming why there.
    NotClaimed,
    Invalid,
    Forbidden,
    Other(String),
}

/// A step's answer, normalised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Res {
    Ok,
    Err(Class),
    /// The step names a task or token this run does not have.
    Nothing,
}

/// A task as both boards can say it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    pub state: String,
    pub epoch: u64,
    pub worker: Option<u8>,
    pub holder: Option<u8>,
    pub needs: Vec<usize>,
}

/// One board under test.
pub trait Adapter {
    /// Starts a sequence: a fresh channel, no tasks.
    fn begin(&mut self, seed: u64) -> impl Future<Output = Result<(), String>> + Send;
    fn apply(&mut self, op: &Op) -> impl Future<Output = Result<Res, String>> + Send;
    /// Every task of the sequence, in the order made.
    fn views(&mut self) -> impl Future<Output = Result<Vec<View>, String>> + Send;
}

/// A sequence of steps from `seed`.
pub fn generate(seed: u64) -> Vec<Op> {
    let mut r = fastrand::Rng::with_seed(seed);
    let len = r.usize(6..=24);
    let mut made = 0usize;
    let mut ops = vec![];
    for _ in 0..len {
        let pick = if made == 0 { 0 } else { r.u8(0..30) };
        let t = if made == 0 { 0 } else { r.usize(0..made) };
        let old = r.u8(0..5) == 0;
        let worker = r.u8(0..2);
        let some = |r: &mut fastrand::Rng| -> Vec<usize> {
            (0..made).filter(|_| r.u8(0..4) == 0).take(2).collect()
        };
        let op = match pick {
            0..=2 if made < 5 => {
                let needs = some(&mut r);
                made += 1;
                Op::Create { worker, needs }
            }
            0..=7 => Op::Claim { worker, task: t },
            8..=9 => Op::Renew { task: t, old },
            10..=13 => Op::Complete { task: t, old },
            14..=15 => Op::Fail { task: t, old },
            16..=17 => Op::Release { task: t, old },
            18 => Op::HolderBlock { task: t, old },
            19 => Op::OwnerBlock { task: t },
            20..=21 => Op::Unblock { task: t },
            22 => Op::Cancel { task: t },
            23..=24 => Op::Reopen { task: t },
            25..=26 => Op::Assign { task: t, worker },
            _ => {
                let needs = some(&mut r).into_iter().filter(|n| *n != t).collect();
                Op::SetNeeds { task: t, needs }
            }
        };
        ops.push(op);
    }
    ops
}

/// One difference nothing on the list explains.
#[derive(Debug, Clone, Serialize)]
pub struct Difference {
    pub seed: u64,
    /// The fewest steps found that still show it; the last is where.
    pub steps: Vec<Op>,
    pub stafet: Res,
    pub board: Res,
    pub stafet_views: Vec<View>,
    pub board_views: Vec<View>,
}

#[derive(Debug, Default, Serialize)]
pub struct OracleReport {
    pub sequences: usize,
    pub steps: usize,
    /// Sequences with no difference the list does not explain.
    pub agreed: usize,
    /// Sequences that stopped early at an expected difference that leaves
    /// the two boards holding different tasks.
    pub stopped: usize,
    /// How often each expected difference was seen.
    pub expected: Vec<(String, usize)>,
    pub unexpected: Vec<Difference>,
}

/// How a sequence went.
enum Seq {
    Agreed {
        steps: usize,
        stopped: bool,
        seen: Vec<&'static str>,
    },
    Differed {
        at: usize,
        d: Box<Difference>,
        seen: Vec<&'static str>,
    },
}

/// Both boards' views, read until they agree or `settle` passes: Stafet
/// readies a dependent in a sweep after the write, the board in it.
async fn settled<S: Adapter, B: Adapter>(
    s: &mut S,
    b: &mut B,
    settle: Duration,
) -> Result<(Vec<View>, Vec<View>), String> {
    let end = tokio::time::Instant::now() + settle;
    loop {
        let (vs, vb) = (s.views().await?, b.views().await?);
        if vs == vb || tokio::time::Instant::now() >= end {
            return Ok((vs, vb));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn run_seq<S: Adapter, B: Adapter>(
    s: &mut S,
    b: &mut B,
    seed: u64,
    ops: &[Op],
    list: &[Expected],
) -> Result<Seq, String> {
    s.begin(seed).await?;
    b.begin(seed).await?;
    let mut seen = vec![];
    for (i, op) in ops.iter().enumerate() {
        let before = s.views().await?;
        let rs = s.apply(op).await?;
        let rb = b.apply(op).await?;
        let (vs, vb) = settled(s, b, Duration::from_secs(3)).await?;
        let task_before = op.task().and_then(|t| before.get(t));
        let differ = rs != rb || vs != vb;
        let why = differ.then(|| list.iter().find(|e| e.explains(op, task_before, &rs, &rb)));
        match why {
            Some(Some(e)) => {
                seen.push(e.name);
                if e.diverges {
                    return Ok(Seq::Agreed {
                        steps: i + 1,
                        stopped: true,
                        seen,
                    });
                }
                if vs == vb {
                    continue;
                }
            }
            None if vs == vb => continue,
            _ => {}
        }
        let d = Difference {
            seed,
            steps: ops[..=i].to_vec(),
            stafet: rs,
            board: rb,
            stafet_views: vs,
            board_views: vb,
        };
        return Ok(Seq::Differed {
            at: i,
            d: Box::new(d),
            seen,
        });
    }
    Ok(Seq::Agreed {
        steps: ops.len(),
        stopped: false,
        seen,
    })
}

/// The fewest steps of `d` that still show an unexplained difference,
/// found by dropping one step at a time. A step that names a task no
/// longer made answers [`Res::Nothing`] on both.
async fn shrink<S: Adapter, B: Adapter>(
    s: &mut S,
    b: &mut B,
    mut d: Difference,
    list: &[Expected],
) -> Result<Difference, String> {
    let mut i = 0;
    let mut tries = 0;
    while i + 1 < d.steps.len() && tries < 60 {
        tries += 1;
        let mut fewer = d.steps.clone();
        fewer.remove(i);
        match run_seq(s, b, d.seed, &fewer, list).await? {
            Seq::Differed { d: smaller, .. } => d = *smaller,
            Seq::Agreed { .. } => i += 1,
        }
    }
    Ok(d)
}

/// Runs the sequence of each seed on both boards, and reports every
/// difference the list does not explain.
pub async fn compare<S: Adapter, B: Adapter>(
    s: &mut S,
    b: &mut B,
    seeds: impl IntoIterator<Item = u64>,
) -> Result<OracleReport, String> {
    let list = expected::all();
    let mut report = OracleReport {
        expected: list.iter().map(|e| (e.name.to_owned(), 0)).collect(),
        ..OracleReport::default()
    };
    for seed in seeds {
        let ops = generate(seed);
        report.sequences += 1;
        let (steps, seen) = match run_seq(s, b, seed, &ops, &list).await? {
            Seq::Agreed {
                steps,
                stopped,
                seen,
            } => {
                report.agreed += 1;
                report.stopped += usize::from(stopped);
                (steps, seen)
            }
            Seq::Differed { at, d, seen } => {
                report.unexpected.push(shrink(s, b, *d, &list).await?);
                (at + 1, seen)
            }
        };
        report.steps += steps;
        for name in seen {
            if let Some(e) = report.expected.iter_mut().find(|(n, _)| n == name) {
                e.1 += 1;
            }
        }
    }
    Ok(report)
}

/// Each expected difference's name and reason.
pub fn reasons() -> Vec<(&'static str, &'static str)> {
    expected::all().iter().map(|e| (e.name, e.why)).collect()
}

/// The newest claim token of a task, or the one before it.
fn token_of<T: Clone>(tokens: &[Vec<T>], task: usize, old: bool) -> Option<T> {
    let ts = tokens.get(task)?;
    match (old, ts.len()) {
        (_, 0) => None,
        (true, n) if n >= 2 => Some(ts[n - 2].clone()),
        (_, n) => Some(ts[n - 1].clone()),
    }
}
