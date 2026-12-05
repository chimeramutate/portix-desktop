//! Finding files, as the Flutter app does: a filter over the local listing,
//! and a breadth-first search below a remote folder (`findRemoteEntries`).

use std::collections::{HashSet, VecDeque};
use std::future::Future;

use super::*;

pub const MAX_RESULTS: usize = 120;
const MAX_DEPTH: usize = 12;
const MAX_DIRS: usize = 600;
/// Caches, dependency folders and pseudo file systems: slow to walk, rarely the target.
const SKIPPED: [&str; 25] = [
    ".cache", ".cargo", ".git", ".gradle", ".local", ".npm", ".rustup", ".venv", ".tox", ".m2", ".pub-cache",
    "__pycache__", "Library", "cache", "dev", "node_modules", "proc", "run", "sys", "tmp", "vendor", "target",
    "build", "dist", ".next",
];

/// A remote search: `rows` is None while it runs.
pub struct RemoteFind {
    pub rows: Option<Vec<Entry>>,
    /// "Showing first 120 matches." or the error that stopped it.
    pub note: Option<(String, bool)>,
    pub seq: u64,
}

/// `/base: query` searches below `/base`; anything else is a query below `dir`.
pub fn parse_find(raw: &str, dir: &str) -> (String, String) {
    let raw = raw.trim();
    match raw.split_once(':') {
        Some((base, query)) if raw.starts_with('/') && !base.is_empty() => (base.trim().to_owned(), query.trim().to_owned()),
        _ => (dir.to_owned(), raw.to_owned()),
    }
}

/// The local filter: the name contains `query`, ignoring case. `..` always stays.
pub fn local_match(e: &Entry, query: &str) -> bool {
    e.name == ".." || e.name.to_lowercase().contains(&query.trim().to_lowercase())
}

fn skip(e: &Entry, base: &str) -> bool {
    let p = e.path.as_str();
    if p == "/" || p == base {
        return false;
    }
    SKIPPED.contains(&e.name.as_str()) || ["/proc", "/sys", "/dev", "/run"].iter().any(|r| p == *r || p.starts_with(&format!("{r}/")))
}

/// Folders that look like a hit go first, then visible ones.
fn priority(e: &Entry, query: &str) -> i32 {
    let mut score = 100;
    if e.name.to_lowercase().contains(query) || e.path.to_lowercase().contains(query) {
        score -= 60;
    }
    if !e.name.starts_with('.') {
        score -= 10;
    }
    score
}

/// Entries below `base` whose name or path contains `query`, ignoring case.
/// Bounded by `MAX_RESULTS`, `MAX_DEPTH` and `MAX_DIRS`; a folder that fails
/// to list is skipped, except `base` itself.
// ponytail: one folder at a time; list a few in parallel (Flutter does 6) if big trees feel slow.
pub async fn find_below<F, Fut>(list: F, base: &str, query: &str) -> anyhow::Result<Vec<Entry>>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = anyhow::Result<Vec<Entry>>>,
{
    let query = query.to_lowercase();
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    let mut queue = VecDeque::from([(base.to_owned(), 0)]);
    while let Some((dir, depth)) = queue.pop_front() {
        if out.len() >= MAX_RESULTS || visited.len() >= MAX_DIRS {
            break;
        }
        if depth > MAX_DEPTH || !visited.insert(dir.clone()) {
            continue;
        }
        let entries = match list(dir).await {
            Ok(v) => v,
            Err(e) if depth == 0 => return Err(e),
            Err(_) => continue,
        };
        let mut folders = Vec::new();
        for e in entries {
            if out.len() >= MAX_RESULTS {
                break;
            }
            if format!("{}\n{}", e.name, e.path).to_lowercase().contains(&query) {
                out.push(e.clone());
            }
            if e.is_dir && !skip(&e, base) {
                folders.push(e);
            }
        }
        folders.sort_by_key(|e| priority(e, &query));
        for f in folders {
            if visited.len() + queue.len() >= MAX_DIRS {
                break;
            }
            queue.push_back((f.path, depth + 1));
        }
    }
    Ok(out)
}

impl Workspace {
    /// Enter in a find box. Local filters as you type, so only remote runs here.
    pub(super) fn run_find(&mut self, tab: u64, remote: bool, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        if !remote {
            return;
        }
        let raw = t.remote.find_input.read(cx).text();
        let (base, query) = parse_find(&raw, &t.remote.dir);
        if query.is_empty() {
            return self.clear_find(tab, remote, cx);
        }
        let sftp_id = t.sftp_id.clone();
        t.remote.find_seq += 1;
        let seq = t.remote.find_seq;
        t.remote.find = Some(RemoteFind { rows: None, note: None, seq });
        cx.notify();
        let id = sftp_id.clone();
        let task = runtime().spawn(async move {
            let base = sftp::sftp_resolve(id.clone(), base).await?;
            let list = |path: String| {
                let id = id.clone();
                async move { Ok(sftp::sftp_list(id, path).await?.into_iter().map(Entry::from).collect()) }
            };
            find_below(list, &base, &query).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.into()));
            let _ = this.update(cx, |this, cx| {
                let Some(t) = this.files.iter_mut().find(|t| t.id == tab && t.sftp_id == sftp_id) else { return };
                let Some(find) = t.remote.find.as_mut().filter(|f| f.seq == seq) else { return };
                match result {
                    Ok(rows) => {
                        find.note = (rows.len() >= MAX_RESULTS).then(|| (format!("Showing first {MAX_RESULTS} matches."), false));
                        find.rows = Some(rows);
                    }
                    Err(e) => {
                        find.note = Some((sftp_error(e).to_string(), true));
                        find.rows = Some(Vec::new());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Escape or × in a find box: the plain listing again.
    pub(super) fn clear_find(&mut self, tab: u64, remote: bool, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(tab, remote) else { return };
        pane.find = None;
        pane.find_input.update(cx, |i, cx| {
            i.clear();
            cx.notify();
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn e(path: &str, dir: bool) -> Entry {
        let name = files::base_name(path);
        Entry { name, path: path.into(), is_dir: dir, size: 0, modified: 0, mode: None, owner: None }
    }

    fn run(tree: &HashMap<&str, Vec<Entry>>, base: &str, query: &str) -> anyhow::Result<Vec<String>> {
        let list = |path: String| {
            let r = tree.get(path.as_str()).cloned().ok_or_else(|| anyhow::anyhow!("no such folder"));
            async move { r }
        };
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        Ok(rt.block_on(find_below(list, base, query))?.into_iter().map(|e| e.path).collect())
    }

    #[test]
    fn parse_find_splits_base_only_for_absolute_paths() {
        assert_eq!(parse_find("/var/log: nginx", "/home"), ("/var/log".into(), "nginx".into()));
        assert_eq!(parse_find("nginx", "/home"), ("/home".into(), "nginx".into()));
        assert_eq!(parse_find("a:b", "/home"), ("/home".into(), "a:b".into()));
    }

    #[test]
    fn local_match_ignores_case_and_keeps_parent() {
        assert!(local_match(&e("/h/Report.CSV", false), "report"));
        assert!(!local_match(&e("/h/notes.txt", false), "report"));
        assert!(local_match(&Entry { name: "..".into(), ..e("/", true) }, "zzz"));
    }

    #[test]
    fn finds_below_base_and_skips_dependency_folders() {
        let tree = HashMap::from([
            ("/app", vec![e("/app/src", true), e("/app/node_modules", true), e("/app/config.yml", false)]),
            ("/app/src", vec![e("/app/src/config.rs", false), e("/app/src/main.rs", false)]),
            ("/app/node_modules", vec![e("/app/node_modules/config.js", false)]),
        ]);
        assert_eq!(run(&tree, "/app", "CONFIG").unwrap(), ["/app/config.yml", "/app/src/config.rs"]);
    }

    #[test]
    fn base_error_fails_but_subfolder_errors_are_skipped() {
        let tree = HashMap::from([("/a", vec![e("/a/locked", true), e("/a/x.log", false)])]);
        assert_eq!(run(&tree, "/a", "log").unwrap(), ["/a/x.log"]);
        assert!(run(&tree, "/missing", "log").is_err());
    }

    #[test]
    fn stops_at_max_results() {
        let files: Vec<Entry> = (0..200).map(|i| e(&format!("/d/f{i}.txt"), false)).collect();
        let tree = HashMap::from([("/d", files)]);
        assert_eq!(run(&tree, "/d", "txt").unwrap().len(), MAX_RESULTS);
    }
}
