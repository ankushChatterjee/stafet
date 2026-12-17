//! `fs/read_text_file` and `fs/write_text_file`, confined to the
//! workspace. A path is checked after symlinks are resolved, and the file
//! written is opened without following a link, so neither a link inside
//! the workspace nor `..` reaches outside it.

use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::rpc::RpcError;

/// Largest file read or written, in bytes.
pub const MAX_FILE: u64 = 16 << 20;

/// The workspace root, resolved once.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn new(root: &Path) -> std::io::Result<Self> {
        Ok(Self {
            root: root.canonicalize()?,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn inside(&self, p: &Path) -> Result<(), RpcError> {
        if p.starts_with(&self.root) {
            Ok(())
        } else {
            Err(outside(p))
        }
    }

    /// An absolute path with no `..`, whose real location is inside.
    pub fn check_existing(&self, path: &Path) -> Result<PathBuf, RpcError> {
        plain(path)?;
        let real = path
            .canonicalize()
            .map_err(|e| RpcError::invalid_params(format!("{}: {e}", path.display())))?;
        self.inside(&real)?;
        Ok(real)
    }

    pub fn read(&self, params: Value) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            path: PathBuf,
            line: Option<usize>,
            limit: Option<usize>,
        }
        let p: P = parse(params)?;
        let real = self.check_existing(&p.path)?;
        let len = std::fs::metadata(&real).map_err(io)?.len();
        if len > MAX_FILE {
            return Err(RpcError::invalid_params("the file is over 16 MB"));
        }
        let text = std::fs::read_to_string(&real).map_err(io)?;
        let content = match (p.line, p.limit) {
            (None, None) => text,
            (line, limit) => {
                let skip = line.unwrap_or(1).saturating_sub(1);
                let take = limit.unwrap_or(usize::MAX);
                text.split_inclusive('\n').skip(skip).take(take).collect()
            }
        };
        Ok(json!({"content": content}))
    }

    pub fn write(&self, params: Value) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        struct P {
            path: PathBuf,
            content: String,
        }
        let p: P = parse(params)?;
        plain(&p.path)?;
        if p.content.len() as u64 > MAX_FILE {
            return Err(RpcError::invalid_params("the content is over 16 MB"));
        }
        let (Some(parent), Some(name)) = (p.path.parent(), p.path.file_name()) else {
            return Err(outside(&p.path));
        };
        // The nearest folder that exists must be inside before any is made.
        let mut existing = parent;
        while !existing.exists() {
            existing = existing.parent().ok_or_else(|| outside(&p.path))?;
        }
        self.inside(&existing.canonicalize().map_err(io)?)?;
        std::fs::create_dir_all(parent).map_err(io)?;
        let real_parent = parent.canonicalize().map_err(io)?;
        self.inside(&real_parent)?;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(real_parent.join(name))
            .map_err(io)?;
        f.write_all(p.content.as_bytes()).map_err(io)?;
        Ok(json!({}))
    }
}

/// Absolute, and no `..` or `.` to resolve.
fn plain(p: &Path) -> Result<(), RpcError> {
    if !p.is_absolute() {
        return Err(RpcError::invalid_params(format!(
            "{} is not an absolute path",
            p.display()
        )));
    }
    if p.components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(outside(p));
    }
    Ok(())
}

fn outside(p: &Path) -> RpcError {
    RpcError::invalid_params(format!("{} is outside the workspace", p.display()))
}

fn io(e: std::io::Error) -> RpcError {
    RpcError::internal(e.to_string())
}

pub(crate) fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, RpcError> {
    serde_json::from_value(v).map_err(|e| RpcError::invalid_params(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn setup() -> (tempfile::TempDir, tempfile::TempDir, Workspace) {
        let ws = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("secret"), "s3cret").unwrap();
        let w = Workspace::new(ws.path()).unwrap();
        (ws, elsewhere, w)
    }

    #[test]
    fn reads_and_writes_inside() {
        let (_ws, _e, w) = setup();
        let f = w.root().join("a/b/c.txt");
        w.write(json!({"path": f, "content": "one\ntwo\nthree\n"}))
            .unwrap();
        let all = w.read(json!({"path": f})).unwrap();
        assert_eq!(all["content"], "one\ntwo\nthree\n");
        let some = w.read(json!({"path": f, "line": 2, "limit": 1})).unwrap();
        assert_eq!(some["content"], "two\n");
    }

    #[test]
    fn nothing_outside_is_read_or_written() {
        let (ws, e, w) = setup();
        let root = w.root().to_path_buf();
        symlink(e.path(), root.join("out")).unwrap();
        symlink(e.path().join("secret"), root.join("leak")).unwrap();
        let tries = [
            json!({"path": e.path().join("secret")}),
            json!({"path": root.join("out/secret")}),
            json!({"path": root.join("leak")}),
            json!({"path": root.join("../x")}),
            json!({"path": "relative.txt"}),
        ];
        for t in tries {
            assert!(w.read(t.clone()).is_err(), "read {t}");
            let mut wr = t.clone();
            wr["content"] = json!("pwned");
            assert!(w.write(wr).is_err(), "write {t}");
        }
        assert!(
            w.write(json!({"path": root.join("out/new/file"), "content": "x"}))
                .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(e.path().join("secret")).unwrap(),
            "s3cret"
        );
        assert!(!e.path().join("new").exists());
        drop(ws);
    }
}
