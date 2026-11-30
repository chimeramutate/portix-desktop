use std::io;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    pub mode: Option<u32>,
}

impl From<portix_ssh::domain::sftp::RemoteFileEntry> for Entry {
    fn from(e: portix_ssh::domain::sftp::RemoteFileEntry) -> Self {
        Entry {
            name: e.name,
            path: e.path,
            is_dir: e.is_directory,
            size: e.size_bytes,
            modified: e.modified_unix_seconds,
            mode: Some(e.mode),
        }
    }
}

pub fn sort_entries(v: &mut Vec<Entry>) {
    v.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase()));
}

pub fn with_parent(mut v: Vec<Entry>, dir: &str, remote: bool) -> Vec<Entry> {
    let parent = if remote {
        (dir != "/").then(|| parent_remote(dir))
    } else {
        Path::new(dir).parent().map(|p| p.to_string_lossy().into_owned())
    };
    if let Some(path) = parent {
        v.insert(0, Entry { name: "..".into(), path, is_dir: true, size: 0, modified: 0, mode: None });
    }
    v
}

pub fn size_label(e: &Entry) -> String {
    if e.is_dir || e.size == 0 { "-".into() } else { crate::status_footer::bytes_label(e.size) }
}

fn local_tm(t: i64) -> libc::tm {
    let t = t as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    tm
}

pub fn date_label(unix: i64, now: i64) -> String {
    if unix <= 0 {
        return "-".into();
    }
    let (d, n) = (local_tm(unix), local_tm(now));
    if (d.tm_year, d.tm_yday) == (n.tm_year, n.tm_yday) {
        return format!("Today {:02}:{:02}", d.tm_hour, d.tm_min);
    }
    // mktime normalises day 0 / Jan 0 into the previous day, even across a year boundary.
    let mut y = n;
    y.tm_mday -= 1;
    y.tm_isdst = -1;
    unsafe { libc::mktime(&mut y) };
    if (d.tm_year, d.tm_yday) == (y.tm_year, y.tm_yday) {
        return "Yesterday".into();
    }
    format!("{:04}-{:02}-{:02}", d.tm_year + 1900, d.tm_mon + 1, d.tm_mday)
}

pub fn perm_text(mode: u32) -> String {
    "rwxrwxrwx"
        .chars()
        .enumerate()
        .map(|(i, c)| if mode & (0o400 >> i) != 0 { c } else { '-' })
        .collect()
}

pub fn parse_mode(s: &str) -> Option<u32> {
    let m = u32::from_str_radix(s, 8).ok()?;
    (m <= 0o7777 && !s.starts_with(['+', '-'])).then_some(m)
}

pub fn valid_name(s: &str) -> Result<&str, &'static str> {
    let s = s.trim();
    if s.is_empty() || s == "." || s == ".." {
        Err("Enter a valid name")
    } else if s.contains(['/', '\0']) {
        Err("Name cannot contain / or null")
    } else {
        Ok(s)
    }
}

/// Last path component, for local and remote paths alike.
pub fn base_name(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

pub fn join_remote(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

pub fn parent_remote(path: &str) -> String {
    match path.trim_end_matches('/').rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}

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
    if md.is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)
    } else if md.is_dir() {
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
    if is_protected(path, &std::env::home_dir().unwrap_or_default()) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn e(name: &str, dir: bool) -> Entry {
        Entry { name: name.into(), path: format!("/{name}"), is_dir: dir, size: 0, modified: 0, mode: None }
    }

    fn local_noon() -> i64 {
        let t = unsafe { libc::time(std::ptr::null_mut()) };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&t, &mut tm) };
        t - (tm.tm_hour as i64 * 3600 + tm.tm_min as i64 * 60 + tm.tm_sec as i64) + 12 * 3600
    }

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("portix-files-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn sort_folders_first_case_insensitive() {
        let mut v = vec![e("b.txt", false), e("A", true), e("a.txt", false), e("z", true)];
        sort_entries(&mut v);
        let names: Vec<_> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["A", "z", "a.txt", "b.txt"]);
    }

    #[test]
    fn parent_row_except_root() {
        assert!(with_parent(vec![], "/", true).is_empty());
        let v = with_parent(vec![], "/var", true);
        assert_eq!(v[0].name, "..");
        assert_eq!(v[0].path, "/");
        assert!(v[0].is_dir);
        let l = with_parent(vec![], "/a/b", false);
        assert_eq!(l[0].path, "/a");
    }

    #[test]
    fn size_label_dash_for_folders_and_empty() {
        let mut x = e("f", true);
        x.size = 10;
        assert_eq!(size_label(&x), "-");
        let mut y = e("f", false);
        assert_eq!(size_label(&y), "-");
        y.size = 1536;
        assert_eq!(size_label(&y), "1.5 KB");
    }

    #[test]
    fn date_label_today_yesterday_date() {
        let now = local_noon();
        assert!(date_label(now - 60, now).starts_with("Today "));
        assert_eq!(date_label(now - 86_400, now), "Yesterday");
        let d = date_label(now - 10 * 86_400, now);
        let b = d.as_bytes();
        assert!(d.len() == 10 && b[4] == b'-' && b[7] == b'-' && d.chars().filter(|c| c.is_ascii_digit()).count() == 8, "{d}");
        assert_eq!(date_label(0, now), "-");
    }

    #[test]
    fn perm_and_mode() {
        assert_eq!(perm_text(0o755), "rwxr-xr-x");
        assert_eq!(perm_text(0o100644), "rw-r--r--");
        assert_eq!(parse_mode("755"), Some(0o755));
        assert_eq!(parse_mode("0644"), Some(0o644));
        assert_eq!(parse_mode("9"), None);
        assert_eq!(parse_mode(""), None);
        assert_eq!(parse_mode("10000"), None);
    }

    #[test]
    fn valid_name_rules() {
        assert_eq!(valid_name("a.txt"), Ok("a.txt"));
        assert_eq!(valid_name(" x "), Ok("x"));
        for bad in ["", ".", "..", "a/b", "a\0b"] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn remote_paths() {
        assert_eq!(join_remote("/", "a"), "/a");
        assert_eq!(join_remote("/x/", "a"), "/x/a");
        assert_eq!(join_remote("/x", "a"), "/x/a");
        assert_eq!(parent_remote("/x/y"), "/x");
        assert_eq!(parent_remote("/x"), "/");
        assert_eq!(parent_remote("/"), "/");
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
}
