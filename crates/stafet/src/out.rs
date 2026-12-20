//! Output for a person at a terminal, or one JSON document for a program.
//! Plain text: lowercase phrases, columns separated by two spaces, no
//! colour, times relative to now.

use serde::Serialize;
use stafet_proto::Timestamp;

/// How a command prints.
#[derive(Debug, Clone, Copy)]
pub struct Out {
    pub json: bool,
}

impl Out {
    /// The command's one document, when `--json` was given.
    pub fn doc(&self, v: &impl Serialize) {
        match serde_json::to_string_pretty(v) {
            Ok(s) => println!("{s}"),
            Err(e) => eprintln!("error: cannot encode the answer: {e}"),
        }
    }

    /// One line per value, for a stream such as `tail`.
    pub fn line(&self, v: &impl Serialize) {
        if let Ok(s) = serde_json::to_string(v) {
            println!("{s}");
        }
    }

    /// A short fact, such as `posted  msg_…`. Says nothing with `--json`.
    pub fn say(&self, s: impl AsRef<str>) {
        if !self.json {
            println!("{}", s.as_ref());
        }
    }
}

/// Rows of columns, each padded to its widest cell except the last.
pub fn table<R: AsRef<[String]>>(rows: &[R]) -> String {
    let mut widths: Vec<usize> = vec![];
    for r in rows {
        for (i, c) in r.as_ref().iter().enumerate() {
            let w = c.chars().count();
            match widths.get_mut(i) {
                Some(x) => *x = (*x).max(w),
                None => widths.push(w),
            }
        }
    }
    let mut out = String::new();
    for r in rows {
        let cells = r.as_ref();
        let mut line = String::new();
        for (i, c) in cells.iter().enumerate() {
            line.push_str(c);
            if i + 1 < cells.len() {
                let pad = widths[i] - c.chars().count() + 2;
                line.extend(std::iter::repeat_n(' ', pad));
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Prints rows as a table; nothing for none.
pub fn print_table<R: AsRef<[String]>>(rows: &[R]) {
    print!("{}", table(rows));
}

/// Subject and value pairs, aligned.
pub fn pairs(rows: &[(&str, String)]) {
    let rows: Vec<[String; 2]> = rows
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| [(*k).to_owned(), v.clone()])
        .collect();
    print_table(&rows);
}

/// `3m ago`, `in 2h`, `just now`, against the local clock. For people
/// only: nothing decides on it.
pub fn ago(t: Timestamp) -> String {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    rel(t.unix_seconds() - now)
}

/// A signed number of seconds from now, in words.
pub fn rel(secs: i64) -> String {
    let n = secs.unsigned_abs();
    if n < 5 {
        return "just now".into();
    }
    let span = if n < 60 {
        format!("{n}s")
    } else if n < 3600 {
        format!("{}m", n / 60)
    } else if n < 48 * 3600 {
        format!("{}h", n / 3600)
    } else {
        format!("{}d", n / 86400)
    };
    if secs < 0 {
        format!("{span} ago")
    } else {
        format!("in {span}")
    }
}

/// A span of seconds, `90s`, `5m`, `2h`.
pub fn span(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    rel(secs as i64).trim_start_matches("in ").to_owned()
}

/// The first line of a text, cut to `max` characters.
pub fn first_line(s: &str, max: usize) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    if line.chars().count() <= max {
        return line.to_owned();
    }
    let mut cut: String = line.chars().take(max.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_line_up() {
        let t = table(&[
            ["a".to_string(), "x".into(), "end".into()],
            ["long".into(), "y".into(), "".into()],
        ]);
        assert_eq!(t, "a     x  end\nlong  y\n");
    }

    #[test]
    fn relative_times() {
        assert_eq!(rel(-2), "just now");
        assert_eq!(rel(-30), "30s ago");
        assert_eq!(rel(-180), "3m ago");
        assert_eq!(rel(7200), "in 2h");
        assert_eq!(rel(-3 * 86400), "3d ago");
        assert_eq!(span(300), "5m");
        assert_eq!(span(2), "2s");
    }

    #[test]
    fn long_lines_are_cut() {
        assert_eq!(first_line("hello\nworld", 10), "hello");
        assert_eq!(first_line("abcdefghijkl", 8), "abcde...");
    }
}
