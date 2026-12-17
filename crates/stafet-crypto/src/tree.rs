//! A SHA-256 of a folder's contents, to pin an agent's package. A git
//! commit is usually SHA-1, so the pin carries this as well.
//!
//! Files and symbolic links count; folders count only through what is in
//! them, as in git. Each entry is a line, in byte order of its path:
//!
//! ```text
//! f <path>\0<sha256 of the contents>\n     a file
//! x <path>\0<sha256 of the contents>\n     an executable file
//! l <path>\0<target>\n                     a link, not followed
//! ```
//!
//! The digest is of `stafet-tree-v1\n` and those lines. A `.git` entry is
//! left out, so a checkout and an export of the same tree agree.

use std::{fs, io, path::Path};

use aws_lc_rs::digest::{Context, SHA256};

use crate::hex;

/// The tree's digest, as 64 lowercase hex digits.
pub fn hash_tree(root: &Path) -> io::Result<String> {
    let mut entries = Vec::new();
    walk(root, "", &mut entries)?;
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut ctx = Context::new(&SHA256);
    ctx.update(b"stafet-tree-v1\n");
    for (path, kind, value) in entries {
        ctx.update(format!("{kind} {path}\0{value}\n").as_bytes());
    }
    Ok(hex(ctx.finish().as_ref()))
}

fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, char, String)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "a file name is not UTF-8")
        })?;
        if name == ".git" {
            continue;
        }
        if name.contains(['\n', '\0']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a file name contains a newline",
            ));
        }
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let meta = fs::symlink_metadata(entry.path())?;
        let ft = meta.file_type();
        if ft.is_dir() {
            walk(&entry.path(), &path, out)?;
        } else if ft.is_symlink() {
            let target = fs::read_link(entry.path())?;
            let target = target.to_str().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "a link target is not UTF-8")
            })?;
            out.push((path, 'l', target.to_owned()));
        } else if ft.is_file() {
            let kind = if executable(&meta) { 'x' } else { 'f' };
            out.push((path, kind, hash_file(&entry.path())?));
        }
    }
    Ok(())
}

fn hash_file(path: &Path) -> io::Result<String> {
    use io::Read;
    let mut f = fs::File::open(path)?;
    let mut ctx = Context::new(&SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(hex(ctx.finish().as_ref()))
}

#[cfg(unix)]
fn executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("stafet-tree-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(d.join("agent.yaml"), "name: x\n").unwrap();
        fs::write(d.join("sub/AGENT.md"), "hello\n").unwrap();
        d
    }

    #[test]
    fn matches_a_hand_computed_digest() {
        let d = scratch("known");
        let line = |k: char, p: &str, c: &[u8]| format!("{k} {p}\0{}\n", hex(&crate::sha256(c)));
        let expected = [
            "stafet-tree-v1\n".to_owned(),
            line('f', "agent.yaml", b"name: x\n"),
            line('f', "sub/AGENT.md", b"hello\n"),
        ]
        .concat();
        assert_eq!(
            hash_tree(&d).unwrap(),
            hex(&crate::sha256(expected.as_bytes()))
        );
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn any_change_changes_it_and_git_does_not() {
        let d = scratch("change");
        let h = hash_tree(&d).unwrap();
        assert_eq!(hash_tree(&d).unwrap(), h);
        fs::create_dir_all(d.join(".git")).unwrap();
        fs::write(d.join(".git/HEAD"), "ref").unwrap();
        assert_eq!(hash_tree(&d).unwrap(), h, ".git is left out");
        fs::write(d.join("sub/AGENT.md"), "hellO\n").unwrap();
        let edited = hash_tree(&d).unwrap();
        assert_ne!(edited, h);
        fs::rename(d.join("sub/AGENT.md"), d.join("sub/AGENT2.md")).unwrap();
        assert_ne!(hash_tree(&d).unwrap(), edited, "a rename counts");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let before = hash_tree(&d).unwrap();
            let f = d.join("agent.yaml");
            fs::set_permissions(&f, fs::Permissions::from_mode(0o755)).unwrap();
            assert_ne!(hash_tree(&d).unwrap(), before, "the executable bit counts");
            std::os::unix::fs::symlink("agent.yaml", d.join("link")).unwrap();
            assert_ne!(hash_tree(&d).unwrap(), before);
        }
        fs::remove_dir_all(d).unwrap();
    }
}
