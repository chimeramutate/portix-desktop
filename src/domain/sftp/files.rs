//! Files and folders as the panes show them: entries, their order, labels,
//! permissions, names and remote paths. No disk or network here.

use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    pub mode: Option<u32>,
    /// Remote only: the owning user, as the server names it.
    pub owner: Option<String>,
}

pub fn sort_entries(v: &mut Vec<Entry>) {
    v.sort_by_key(|e| (!e.is_dir, e.name.to_lowercase()));
}

/// A column the panes sort by, from a click on its head.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Name,
    Size,
    Modified,
    Permissions,
    Owner,
}

impl SortBy {
    /// Sizes and dates start biggest and newest first; names and permissions A to Z.
    pub fn starts_descending(self) -> bool {
        matches!(self, SortBy::Size | SortBy::Modified)
    }
}

/// `..` stays on top and folders before files in either direction; ties go by name.
pub fn sort_view(v: &mut [&Entry], by: SortBy, descending: bool) {
    v.sort_by(|a, b| {
        let group = |e: &Entry| (e.name != "..", !e.is_dir);
        let key = match by {
            SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortBy::Size => a.size.cmp(&b.size),
            SortBy::Modified => a.modified.cmp(&b.modified),
            SortBy::Permissions => a.mode.cmp(&b.mode),
            SortBy::Owner => a.owner.cmp(&b.owner),
        };
        let key = if descending { key.reverse() } else { key };
        group(a).cmp(&group(b)).then(key).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn with_parent(mut v: Vec<Entry>, dir: &str, remote: bool) -> Vec<Entry> {
    let parent = if remote {
        (dir != "/").then(|| parent_remote(dir))
    } else {
        Path::new(dir).parent().map(|p| p.to_string_lossy().into_owned())
    };
    if let Some(path) = parent {
        v.insert(0, Entry { name: "..".into(), path, is_dir: true, size: 0, modified: 0, mode: None, owner: None });
    }
    v
}

pub fn size_label(e: &Entry) -> String {
    if e.is_dir || e.size == 0 { "-".into() } else { bytes_label(e.size) }
}

pub fn date_label(unix: i64, now: i64) -> String {
    if unix <= 0 {
        return "-".into();
    }
    use chrono::{Local, TimeZone};
    let (Some(d), Some(n)) = (Local.timestamp_opt(unix, 0).single(), Local.timestamp_opt(now, 0).single()) else {
        return "-".into();
    };
    if d.date_naive() == n.date_naive() {
        return d.format("Today %H:%M").to_string();
    }
    if n.date_naive().pred_opt() == Some(d.date_naive()) {
        return "Yesterday".into();
    }
    d.format("%Y-%m-%d").to_string()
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

/// Whether a single listing-entry name is safe to turn into a local path on
/// any platform. SFTP already checks this server-side; S3 and WebDAV do not,
/// so the storage backends filter their listings through this. `\` and `:`
/// are rejected everywhere, not just on Windows: a storage path uses `/`
/// alone, so a name carrying a Windows separator or drive can only be an
/// attempt to escape the download folder on a Windows client.
pub fn safe_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':', '\0'])
}

pub fn parent_remote(path: &str) -> String {
    match path.trim_end_matches('/').rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].into(),
    }
}

pub fn bytes_label(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    let precision = if value >= 10. || unit == 0 { 0 } else { 1 };
    format!("{value:.precision$} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorting_keeps_parent_and_folders_on_top() {
        let e = |name: &str, is_dir: bool, size: u64, modified: i64| Entry { name: name.into(), path: name.into(), is_dir, size, modified, mode: None, owner: None };
        let all = [e("..", true, 0, 0), e("b.txt", false, 10, 3), e("src", true, 0, 1), e("a.log", false, 30, 2), e("docs", true, 0, 5)];
        let names = |by, desc| {
            let mut v: Vec<&Entry> = all.iter().collect();
            sort_view(&mut v, by, desc);
            v.iter().map(|e| e.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(SortBy::Name, false), ["..", "docs", "src", "a.log", "b.txt"]);
        assert_eq!(names(SortBy::Name, true), ["..", "src", "docs", "b.txt", "a.log"]);
        assert_eq!(names(SortBy::Size, true), ["..", "docs", "src", "a.log", "b.txt"]);
        assert_eq!(names(SortBy::Modified, true), ["..", "docs", "src", "b.txt", "a.log"]);
        assert!(SortBy::Modified.starts_descending() && !SortBy::Name.starts_descending());
    }

    fn e(name: &str, dir: bool) -> Entry {
        Entry { name: name.into(), path: format!("/{name}"), is_dir: dir, size: 0, modified: 0, mode: None, owner: None }
    }

    fn local_noon() -> i64 {
        use chrono::{Local, TimeZone};
        let noon = Local::now().date_naive().and_hms_opt(12, 0, 0).unwrap();
        Local.from_local_datetime(&noon).earliest().unwrap().timestamp()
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
    fn safe_remote_name_blocks_traversal() {
        // Normal names pass.
        assert!(safe_remote_name("report.pdf"));
        assert!(safe_remote_name("a b (final).txt"));
        // Escapes a storage backend must never hand to a local join.
        assert!(!safe_remote_name(""));
        assert!(!safe_remote_name("."));
        assert!(!safe_remote_name(".."));
        assert!(!safe_remote_name("a/b"));
        assert!(!safe_remote_name("..\\..\\Startup\\x.bat"));
        assert!(!safe_remote_name("C:\\Windows\\x.dll"));
        assert!(!safe_remote_name("x\0y"));
    }

    #[test]
    fn bytes_label_units() {
        assert_eq!(bytes_label(0), "0 B");
        assert_eq!(bytes_label(1536), "1.5 KB");
        assert_eq!(bytes_label(8 << 30), "8.0 GB");
        assert_eq!(bytes_label(512), "512 B");
        assert_eq!(bytes_label(16 << 30), "16 GB");
    }
}
