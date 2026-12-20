//! E16: does the task scorer favor options by position?
//!
//! Why: in E15 the eight workers had word-for-word the same card, yet
//! `w1` was ranked first for all 17 tasks and wave 1 was always w1, w2, w4.
//! The ranker sends the options in name order (`order by a.name`).
//!
//! Hypothesis, stated before the run: with identical option text, the score
//! depends on the option's position, not its name. Predictions:
//!   P1. In the ranker's own order (w1..w8) the mean score falls with
//!       position, and position 0 scores clearly above position 7.
//!   P2. Reversed (w8..w1), w8 is first and w1 last: the favor follows
//!       the position, not the name.
//!   P3. With the names a..h in the ranker's order, position 0 still leads.
//!   P4. In random orders, no name is favored: each name's mean score is
//!       within noise of the others.
//! If P2 fails (w1 stays on top when moved to the end), the name matters.
//!
//! Result of the first run: P2 failed. Scores follow the key, not the
//! position (A, B and D give the same mean per name), so E and F were added:
//! unrelated words as keys, in two opposite orders.
//!
//! Calls the real `Gemini` scorer, the ranker's question and its wording,
//! over three task briefs. Costs under 25k input tokens in all.
//!
//! `e16_position [--key-file PATH] [--shuffles N]`

use std::path::PathBuf;

use stafet_helper::ranker::{Gemini, Scorer};

const CARD: &str = "A gridcalc worker: builds one Python module at a time, with its tests.";
const OTHER: &str =
    "None of these agents does this kind of work: it needs a person, or an agent not listed.";

const TASKS: [(&str, &str); 3] = [
    (
        "Build gridcalc/refs.py and tests/test_refs.py",
        "Build gridcalc/refs.py (new file) and tests/test_refs.py. Standard library only.\n\nColumns and rows are 0-based integers; A1 is (0, 0), B3 is (1, 2). Columns go A..Z, AA, AB.. up to ZZ, AAA. Provide parse_ref, format_ref and parse_range, and raise RefError on bad input.",
    ),
    (
        "Build gridcalc/lexer.py and tests/test_lexer.py",
        "Build gridcalc/lexer.py (new file) and tests/test_lexer.py. Standard library only.\n\ntokenize(text) returns a list of Token(kind, text, pos). Kinds: NUMBER, STRING, NAME, REF, OP, LPAREN, RPAREN, COMMA, COLON. Raise FormulaError with the position on an unterminated string or an unknown character.",
    ),
    (
        "Build gridcalc/functions/stats.py and tests/test_stats.py",
        "Build gridcalc/functions/stats.py (new file) and tests/test_stats.py. Standard library only.\n\nRegister AVERAGE, MEDIAN, COUNT, COUNTA and STDEV with the registry in gridcalc/functions/registry.py. Ranges skip text and empty cells; AVERAGE of nothing is DIV0; STDEV of fewer than two numbers is DIV0.",
    ),
];

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == &format!("--{name}"))
        .and_then(|i| a.get(i + 1).cloned())
}

/// One call: the options in `keys` order, then `other`. Returns each key's
/// score in the order sent.
async fn ask(g: &Gemini, task: (&str, &str), keys: &[String]) -> Vec<f64> {
    let input = format!(
        "Channel: swarms/gridcalc\nLabels: \nTitle: {}\n\n{}",
        task.0, task.1
    );
    let instructions =
        "Which agent should do the task in the input? Pick other if none of them should.";
    let mut options: Vec<(String, String)> =
        keys.iter().map(|k| (k.clone(), CARD.to_owned())).collect();
    options.push(("other".into(), OTHER.into()));
    let sc = g
        .choice(&input, instructions, &options)
        .await
        .expect("the scorer answered");
    keys.iter()
        .map(|k| sc.p.get(k).copied().unwrap_or(0.0))
        .collect()
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

#[tokio::main]
async fn main() {
    let key_file = arg("key-file").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var("HOME").expect("HOME")).join(".config/stafet/gemini.key")
    });
    let shuffles: u64 = arg("shuffles").and_then(|s| s.parse().ok()).unwrap_or(4);
    let g = Gemini::new(
        key_file,
        "gemini-decision-2".into(),
        std::time::Duration::from_secs(30),
        None,
        "e16".into(),
    )
    .expect("a scorer");

    let names: Vec<String> = (1..=8).map(|i| format!("w{i}")).collect();
    let letters: Vec<String> = "abcdefgh".chars().map(|c| c.to_string()).collect();
    let mut rev = names.clone();
    rev.reverse();

    let report = |label: &str, runs: Vec<(Vec<String>, Vec<f64>)>| {
        let mut by_pos = vec![vec![]; 8];
        let mut by_name: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
        for (keys, p) in &runs {
            for (i, (k, s)) in keys.iter().zip(p).enumerate() {
                by_pos[i].push(*s);
                by_name.entry(k.clone()).or_default().push(*s);
            }
        }
        let top_pos: Vec<usize> = runs
            .iter()
            .map(|(_, p)| {
                p.iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map(|x| x.0)
                    .unwrap()
            })
            .collect();
        println!("\n{label}  ({} calls)", runs.len());
        println!(
            "  mean score by position 0..7  {}",
            by_pos
                .iter()
                .map(|v| format!("{:.3}", mean(v)))
                .collect::<Vec<_>>()
                .join(" ")
        );
        println!(
            "  mean score by name           {}",
            by_name
                .iter()
                .map(|(k, v)| format!("{k}={:.3}", mean(v)))
                .collect::<Vec<_>>()
                .join(" ")
        );
        println!("  position of the top option   {top_pos:?}");
    };

    let words: Vec<String> = [
        "otter", "maple", "quartz", "falcon", "tundra", "ember", "pixel", "harbor",
    ]
    .iter()
    .map(|w| (*w).to_owned())
    .collect();
    let mut words_rev = words.clone();
    words_rev.reverse();
    let mut forward = vec![];
    let mut word_runs = vec![];
    let mut word_rev_runs = vec![];
    let mut reverse = vec![];
    let mut lettered = vec![];
    let mut random = vec![];
    for (ti, t) in TASKS.iter().enumerate() {
        forward.push((names.clone(), ask(&g, *t, &names).await));
        reverse.push((rev.clone(), ask(&g, *t, &rev).await));
        lettered.push((letters.clone(), ask(&g, *t, &letters).await));
        word_runs.push((words.clone(), ask(&g, *t, &words).await));
        word_rev_runs.push((words_rev.clone(), ask(&g, *t, &words_rev).await));
        for s in 0..shuffles {
            let mut k = names.clone();
            fastrand::Rng::with_seed(100 * ti as u64 + s).shuffle(&mut k);
            random.push((k.clone(), ask(&g, *t, &k).await));
        }
    }
    report("A. ranker's order: w1..w8", forward);
    report("B. reversed: w8..w1", reverse);
    report("C. names a..h in order", lettered);
    report("D. random orders of w1..w8", random);
    report("E. unrelated words, one order", word_runs);
    report("F. the same words, reversed", word_rev_runs);
}
