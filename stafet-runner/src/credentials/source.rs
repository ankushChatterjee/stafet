//! Where a credential's value comes from: its own environment, a file, or
//! a command's output (so Vault is `[vault, kv, get, …]`).

use std::{path::PathBuf, process::Stdio};

use stafet_client::credential::BoxFuture;
use stafet_proto::api::Redacted;

use crate::{
    config::CredentialSource,
    error::{Error, Result},
};

pub trait ValueSource: Send + Sync {
    fn get<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Redacted>>;
}

/// One of the runner's environment variables. Note that on macOS any
/// process of the same user can read another's starting environment, so
/// a file or a command keeps a value better.
#[derive(Debug)]
pub struct EnvSource(pub String);

impl ValueSource for EnvSource {
    fn get<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(async move {
            std::env::var(&self.0)
                .map(Redacted::new)
                .map_err(|_| Error::credential(name, format!("{} is not set", self.0)))
        })
    }
}

#[derive(Debug)]
pub struct FileSource(pub PathBuf);

impl ValueSource for FileSource {
    fn get<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(async move {
            let v = tokio::fs::read_to_string(&self.0)
                .await
                .map_err(|e| Error::credential(name, format!("{}: {e}", self.0.display())))?;
            Ok(Redacted::new(v.trim_end_matches(['\n', '\r'])))
        })
    }
}

/// Standard output, less a trailing newline. Its error output is not kept:
/// it may echo the value.
#[derive(Debug)]
pub struct CommandSource(pub Vec<String>);

impl ValueSource for CommandSource {
    fn get<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(async move {
            let (prog, args) = self
                .0
                .split_first()
                .ok_or_else(|| Error::credential(name, "empty command"))?;
            let out = tokio::process::Command::new(prog)
                .args(args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .await
                .map_err(|e| Error::credential(name, format!("{prog}: {e}")))?;
            if !out.status.success() {
                return Err(Error::credential(
                    name,
                    format!("{prog} failed: {}", out.status),
                ));
            }
            let v = String::from_utf8(out.stdout)
                .map_err(|_| Error::credential(name, "the value is not UTF-8"))?;
            Ok(Redacted::new(v.trim_end_matches(['\n', '\r'])))
        })
    }
}

pub fn from_config(c: &CredentialSource) -> Box<dyn ValueSource> {
    match c {
        CredentialSource::Env(env) => Box::new(EnvSource(env.clone())),
        CredentialSource::File(file) => Box::new(FileSource(file.clone())),
        CredentialSource::Command(command) => Box::new(CommandSource(command.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn file_and_command() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v");
        std::fs::write(&f, "s3cret\n").unwrap();
        assert_eq!(FileSource(f).get("X").await.unwrap().expose(), "s3cret");
        let c = CommandSource(vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf 'abc\\n'".into(),
        ]);
        assert_eq!(c.get("X").await.unwrap().expose(), "abc");
        let bad = CommandSource(vec![
            "/bin/sh".into(),
            "-c".into(),
            "echo leak >&2; exit 3".into(),
        ]);
        let e = bad.get("X").await.unwrap_err().to_string();
        assert!(!e.contains("leak"), "{e}");
        assert!(
            EnvSource("STAFET_TEST_SURELY_UNSET".into())
                .get("X")
                .await
                .is_err()
        );
    }
}
