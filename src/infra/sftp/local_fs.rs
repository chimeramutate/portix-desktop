//! The local disk for the Local pane: listing, creating, copying, renaming
//! and deleting, never following symlinks and never deleting home or above.

use std::io;
use std::path::Path;

use crate::domain::sftp::files::Entry;

pub fn list_local(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for ent in std::fs::read_dir(dir)? {
        if let Ok(e) = local_entry(&ent?.path()) {
            out.push(e);
        }
    }
    Ok(out)
}

/// One local file or folder; symlinks are not followed.
pub fn local_entry(path: &Path) -> io::Result<Entry> {
    let md = std::fs::symlink_metadata(path)?;
    let modified = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    Ok(Entry {
        name: path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned()),
        path: path.to_string_lossy().into_owned(),
        is_dir: md.is_dir(),
        size: md.len(),
        modified,
        mode: None,
        owner: None,
    })
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn already(p: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", p.display()))
}

pub fn create_local(dir: &Path, name: &str, folder: bool) -> io::Result<()> {
    let p = dir.join(name);
    if folder {
        std::fs::create_dir(&p)
    } else {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map(drop)
    }
}

pub fn copy_local(from: &Path, to: &Path) -> io::Result<()> {
    if exists(to) {
        return Err(already(to));
    }
    let md = std::fs::symlink_metadata(from)?;
    #[cfg(unix)]
    if md.is_symlink() {
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
    }
    // Windows: making links needs admin rights, so a link is copied as what it points at.
    #[cfg(windows)]
    if md.is_symlink() {
        return std::fs::copy(from, to).map(drop);
    }
    if md.is_dir() {
        if to.starts_with(from) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "cannot copy a folder into itself"));
        }
        std::fs::create_dir(to)?;
        for ent in std::fs::read_dir(from)? {
            let ent = ent?;
            copy_local(&ent.path(), &to.join(ent.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(drop)
    }
}

/// `/`, `home`, and every folder that contains `home` (e.g. `/Users`).
pub fn is_protected(path: &Path, home: &Path) -> bool {
    path == Path::new("/") || home.starts_with(path)
}

pub fn remove_local(path: &Path) -> io::Result<()> {
    if is_protected(path, &crate::infra::ssh::backend::home().unwrap_or_default()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing to delete this folder"));
    }
    if std::fs::symlink_metadata(path)?.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
}

pub fn rename_local(from: &Path, to: &Path) -> io::Result<()> {
    if exists(to) {
        return Err(already(to));
    }
    std::fs::rename(from, to)
}

/// Private keys in `dir` that have a `<name>.pub` next to them, sorted, as full paths.
pub fn list_keypairs(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_none_or(|x| x != "pub") && p.is_file())
        .filter(|p| {
            let mut s = p.clone().into_os_string();
            s.push(".pub");
            Path::new(&s).is_file()
        })
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("portix-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    #[test]
    fn local_ops_roundtrip() {
        let d = tmp("ops");
        create_local(&d, "dir", true).unwrap();
        create_local(&d, "f.txt", false).unwrap();
        assert!(create_local(&d, "dir", true).is_err());
        assert!(create_local(&d, "f.txt", false).is_err());
        std::fs::write(d.join("dir/n.txt"), "hi").unwrap();
        copy_local(&d.join("dir"), &d.join("dir2")).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("dir2/n.txt")).unwrap(), "hi");
        assert!(copy_local(&d.join("dir"), &d.join("dir2")).is_err());
        assert!(rename_local(&d.join("f.txt"), &d.join("dir")).is_err());
        rename_local(&d.join("f.txt"), &d.join("g.txt")).unwrap();
        remove_local(&d.join("dir2")).unwrap();
        assert!(!d.join("dir2").exists());
        let mut names: Vec<_> = list_local(&d).unwrap().into_iter().map(|x| x.name).collect();
        names.sort();
        assert_eq!(names, ["dir", "g.txt"]);
        let l = list_local(&d).unwrap();
        assert!(l.iter().all(|x| x.mode.is_none()));
        std::fs::remove_dir_all(&d).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn remove_local_does_not_follow_symlinks() {
        let d = tmp("link");
        std::fs::create_dir(d.join("real")).unwrap();
        std::fs::write(d.join("real/keep"), "x").unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("ln")).unwrap();
        remove_local(&d.join("ln")).unwrap();
        assert!(d.join("real/keep").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn protects_root_home_and_its_ancestors() {
        let home = Path::new("/Users/someone");
        for p in ["/", "/Users", "/Users/", "/Users/someone", "/Users/someone/"] {
            assert!(is_protected(Path::new(p), home), "{p}");
        }
        for p in ["/Users/someone/docs", "/Users/other", "/tmp/x", "/Users/some"] {
            assert!(!is_protected(Path::new(p), home), "{p}");
        }
    }
    #[test]
    fn list_keypairs_needs_pub() {
        let dir = std::env::temp_dir().join(format!("portix-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["k1", "k1.pub", "k2", "known_hosts"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let got = list_keypairs(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, [dir.join("k1").to_string_lossy().into_owned()]);
    }
}
