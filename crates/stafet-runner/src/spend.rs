//! What an attempt has spent, sent with each renewal so the board can stop
//! a task over its budget. Only the agent knows, so by default it says so
//! by writing a number of dollars to the file named by `STAFET_SPEND`.

use std::path::Path;

pub trait Spend: Send + Sync {
    /// The attempt's total so far, given the agent's home folder.
    fn spent(&self, home: &Path) -> Option<f64>;
}

/// The file the contract names, `$HOME/.stafet-spend` by default.
pub const SPEND_FILE: &str = ".stafet-spend";

/// Reads the number the agent last wrote. A missing or unreadable file
/// reports nothing rather than zero.
#[derive(Debug, Default)]
pub struct SpendFile;

impl Spend for SpendFile {
    fn spent(&self, home: &Path) -> Option<f64> {
        let s = std::fs::read_to_string(home.join(SPEND_FILE)).ok()?;
        s.trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_agent_wrote() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(SpendFile.spent(d.path()), None);
        std::fs::write(d.path().join(SPEND_FILE), "1.25\n").unwrap();
        assert_eq!(SpendFile.spent(d.path()), Some(1.25));
        std::fs::write(d.path().join(SPEND_FILE), "-3").unwrap();
        assert_eq!(SpendFile.spent(d.path()), None);
    }
}
