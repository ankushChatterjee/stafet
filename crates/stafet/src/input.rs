//! Reading what a person gives: text from an argument or standard input,
//! `key=value` labels, durations, and values that must never be arguments.

use std::{
    io::{IsTerminal, Read},
    path::Path,
};

use stafet_proto::{Labels, api::Redacted};

use crate::fail::{Fail, Result};

/// The text given, or standard input when it is absent or `-`.
pub fn text(arg: Option<String>, what: &str) -> Result<String> {
    match arg {
        Some(t) if t != "-" => Ok(t),
        _ => {
            let stdin = std::io::stdin();
            if stdin.is_terminal() {
                return Err(Fail::misuse(format!("give the {what}, or pipe it in")));
            }
            let mut s = String::new();
            stdin.lock().read_to_string(&mut s)?;
            let s = s.trim_end().to_owned();
            if s.is_empty() {
                return Err(Fail::misuse(format!("the {what} is empty")));
            }
            Ok(s)
        }
    }
}

/// A value that must not show in `ps` or in shell history: read from a
/// file, from standard input (`-`), or typed at a prompt that does not
/// echo.
pub fn secret(from: Option<&Path>, prompt: &str) -> Result<Redacted> {
    let raw = match from {
        Some(p) if p == Path::new("-") => read_stdin()?,
        Some(p) => std::fs::read_to_string(p)
            .map_err(|e| Fail::misuse(format!("cannot read {}: {e}", p.display())))?,
        None if std::io::stdin().is_terminal() => rpassword::prompt_password(prompt)?,
        None => read_stdin()?,
    };
    let v = raw.trim_end_matches(['\r', '\n']).to_owned();
    if v.is_empty() {
        return Err(Fail::misuse("the value is empty"));
    }
    Ok(Redacted::new(v))
}

fn read_stdin() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().lock().read_to_string(&mut s)?;
    Ok(s)
}

/// `key=value` pairs.
pub fn labels(pairs: &[String]) -> Result<Labels> {
    pairs
        .iter()
        .map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .ok_or_else(|| Fail::misuse(format!("label {p:?} should be key=value")))
        })
        .collect()
}

/// `30`, `90s`, `45m`, `2h`, `7d`, as seconds.
pub fn duration(s: &str) -> Result<u64> {
    let t = s.trim();
    let split = t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (n, unit) = t.split_at(split);
    let n: u64 = n
        .parse()
        .map_err(|_| Fail::misuse(format!("{s:?} is not a duration; use 90s, 45m, 2h or 7d")))?;
    let mult = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(Fail::misuse(format!("{s:?}: use s, m, h or d"))),
    };
    Ok(n * mult)
}

/// For clap: a duration argument.
pub fn parse_duration(s: &str) -> std::result::Result<u64, String> {
    duration(s).map_err(|f| f.headline)
}

/// A JSON value given on the command line.
pub fn json(s: &str) -> Result<serde_json::Value> {
    serde_json::from_str(s).map_err(|e| Fail::misuse(format!("--data is not JSON: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_labels() {
        assert_eq!(duration("90").unwrap(), 90);
        assert_eq!(duration("45m").unwrap(), 2700);
        assert_eq!(duration("7d").unwrap(), 604800);
        assert!(duration("soon").is_err());
        let l = labels(&["a=1".into(), "b=x=y".into()]).unwrap();
        assert_eq!(l["b"], "x=y");
        assert!(labels(&["a".into()]).is_err());
    }
}
