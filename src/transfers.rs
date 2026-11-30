use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use portix_ssh::api::sftp::{sftp_create_dir, sftp_download, sftp_list, sftp_resolve, sftp_upload};
use portix_ssh::domain::errors::PortixError;

use crate::files::{Entry, join_remote};

/// How long finished jobs stay in the list once nothing is left to do.
pub const CLEAR_AFTER: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Direction {
    Upload,
    Download,
}

impl Direction {
    pub fn label(self) -> &'static str {
        match self {
            Direction::Upload => "Local -> Remote",
            Direction::Download => "Remote -> Local",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed(String),
    Cancelled,
}

impl JobState {
    fn ended(&self) -> bool {
        !matches!(self, JobState::Queued | JobState::Running)
    }
}

pub struct Job {
    pub id: u64,
    pub tab: u64,
    pub name: String,
    pub direction: Direction,
    pub source: String,
    pub target_dir: String,
    pub sftp_id: String,
    /// The user confirmed replacing what is at the target; otherwise an existing target fails the job.
    pub replace: bool,
    pub state: JobState,
    pub bytes: (u64, u64),
    pub files: (usize, usize),
    pub cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Queue {
    pub jobs: Vec<Job>,
    next_id: u64,
    pub idle_since: Option<Instant>,
}

impl Queue {
    pub fn push(&mut self, tab: u64, sftp_id: String, direction: Direction, source: String, target_dir: String, replace: bool) -> u64 {
        self.next_id += 1;
        let name = source.trim_end_matches('/').rsplit(['/', '\\']).next().unwrap_or_default().to_string();
        self.jobs.push(Job {
            id: self.next_id,
            tab,
            name,
            direction,
            source,
            target_dir,
            sftp_id,
            replace,
            state: JobState::Queued,
            bytes: (0, 0),
            files: (0, 0),
            cancel: Arc::default(),
        });
        self.idle_since = None;
        self.next_id
    }

    pub fn start_next(&mut self) -> Option<&mut Job> {
        if self.jobs.iter().any(|j| j.state == JobState::Running) {
            return None;
        }
        let job = self.jobs.iter_mut().find(|j| j.state == JobState::Queued)?;
        job.state = JobState::Running;
        Some(job)
    }

    pub fn finish(&mut self, id: u64, result: Result<(), String>, now: Instant) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            j.state = match result {
                _ if j.cancel.load(Ordering::Relaxed) => JobState::Cancelled,
                Ok(()) => JobState::Done,
                Err(e) => JobState::Failed(e),
            };
        }
        self.mark_idle(now);
    }

    pub fn cancel(&mut self, id: u64) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            cancel_job(j);
        }
    }

    pub fn cancel_tab(&mut self, tab: u64) {
        self.jobs.iter_mut().filter(|j| j.tab == tab).for_each(cancel_job);
    }

    pub fn fail_session(&mut self, sftp_id: &str, msg: &str) {
        for j in self.jobs.iter_mut().filter(|j| j.sftp_id == sftp_id && j.state == JobState::Queued) {
            j.state = JobState::Failed(msg.into());
        }
    }

    pub fn clear_if_idle(&mut self, now: Instant) -> bool {
        self.mark_idle(now);
        let clear = !self.jobs.is_empty() && self.idle_since.is_some_and(|t| now.duration_since(t) >= CLEAR_AFTER);
        if clear {
            self.jobs.clear();
            self.idle_since = None;
        }
        clear
    }

    // The clock starts when the last running/queued job ends, and restarts if more work arrives.
    fn mark_idle(&mut self, now: Instant) {
        if self.jobs.iter().all(|j| j.state.ended()) {
            self.idle_since.get_or_insert(now);
        } else {
            self.idle_since = None;
        }
    }
}

fn cancel_job(j: &mut Job) {
    match j.state {
        JobState::Queued => j.state = JobState::Cancelled,
        JobState::Running => j.cancel.store(true, Ordering::Relaxed),
        _ => {}
    }
}

/// Names that already exist in `existing` (the ".." row never counts).
pub fn conflicts(names: &[String], existing: &[Entry]) -> Vec<String> {
    names.iter().filter(|n| existing.iter().any(|e| e.name != ".." && &e.name == *n)).cloned().collect()
}

/// Files and folders under `root`, depth-first, parents before children; symlinks skipped.
pub fn local_tree(root: &Path) -> std::io::Result<Vec<(PathBuf, bool)>> {
    fn walk(root: &Path, rel: &Path, out: &mut Vec<(PathBuf, bool)>) -> std::io::Result<()> {
        let mut ents = std::fs::read_dir(root.join(rel))?.collect::<Result<Vec<_>, _>>()?;
        ents.sort_by_key(|e| e.file_name());
        for ent in ents {
            let ty = ent.file_type()?;
            let rel = rel.join(ent.file_name());
            if ty.is_dir() {
                out.push((rel.clone(), true));
                walk(root, &rel, out)?;
            } else if ty.is_file() {
                out.push((rel, false));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, Path::new(""), &mut out)?;
    Ok(out)
}

pub struct JobSpec {
    pub direction: Direction,
    pub sftp_id: String,
    pub source: String,
    pub target_dir: String,
    pub replace: bool,
    pub cancel: Arc<AtomicBool>,
}

/// Runs blocking file system work off the async workers.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> anyhow::Result<T> {
    Ok(tokio::task::spawn_blocking(f).await??)
}

/// Asks the file system itself, so case-insensitive names and files made after the last listing count.
async fn local_absent(dir: String, name: String) -> anyhow::Result<()> {
    let path = Path::new(&dir).join(&name);
    let taken = blocking(move || match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        r => r.map(|_| true),
    });
    if taken.await? {
        anyhow::bail!("{name} already exists");
    }
    Ok(())
}

async fn remote_absent(id: String, dir: String, name: String) -> anyhow::Result<()> {
    if sftp_list(id, dir).await?.iter().any(|e| e.name == name) {
        anyhow::bail!("{name} already exists");
    }
    Ok(())
}

pub enum Progress {
    Bytes(u64, u64),
    File(usize, usize),
}

fn err_text(e: anyhow::Error) -> String {
    match e.downcast_ref::<PortixError>() {
        Some(PortixError::TransferCancelled) => "cancelled".into(),
        _ => format!("{e:#}"),
    }
}

fn base_name(p: &str) -> String {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string()
}

// ponytail: no server in tests; covered by the manual check
pub async fn run(job: JobSpec, mut progress: impl FnMut(Progress) + Send) -> Result<(), String> {
    match job.direction {
        Direction::Upload => upload(&job, &mut progress).await,
        Direction::Download => download(&job, &mut progress).await,
    }
    .map_err(err_text)
}

fn check(cancel: &AtomicBool) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) { Err(PortixError::TransferCancelled.into()) } else { Ok(()) }
}

async fn upload_file(job: &JobSpec, local: &Path, remote: String, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
    check(&job.cancel)?;
    sftp_upload(job.sftp_id.clone(), local.to_string_lossy().into_owned(), remote, |p| {
        progress(Progress::Bytes(p.done, p.total));
        !job.cancel.load(Ordering::Relaxed)
    })
    .await
}

async fn upload(job: &JobSpec, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
    let src = PathBuf::from(&job.source);
    let name = base_name(&job.source);
    let md = blocking({
        let src = src.clone();
        move || std::fs::symlink_metadata(src)
    })
    .await?;
    if md.is_symlink() {
        anyhow::bail!("{name} is a symlink");
    }
    if !job.replace {
        remote_absent(job.sftp_id.clone(), job.target_dir.clone(), name.clone()).await?;
    }
    let remote_root = join_remote(&job.target_dir, &name);
    if !md.is_dir() {
        return upload_file(job, &src, remote_root, progress).await;
    }
    let tree = blocking({
        let src = src.clone();
        move || local_tree(&src)
    })
    .await?;
    let total = tree.iter().filter(|(_, d)| !d).count();
    let mut done = 0;
    for dir in std::iter::once(None).chain(tree.iter().filter(|(_, d)| *d).map(|(p, _)| Some(p))) {
        check(&job.cancel)?;
        let remote = dir.map_or(remote_root.clone(), |p| join_remote(&remote_root, &p.to_string_lossy()));
        if let Err(e) = sftp_create_dir(job.sftp_id.clone(), remote.clone()).await {
            // The "already exists" text is server-specific: if the folder lists, it is there.
            if sftp_list(job.sftp_id.clone(), remote).await.is_err() {
                return Err(e);
            }
        }
    }
    progress(Progress::File(0, total));
    for (rel, _) in tree.iter().filter(|(_, d)| !d) {
        upload_file(job, &src.join(rel), join_remote(&remote_root, &rel.to_string_lossy()), progress).await?;
        done += 1;
        progress(Progress::File(done, total));
    }
    Ok(())
}

async fn download(job: &JobSpec, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
    let name = base_name(&job.source);
    if !job.replace {
        local_absent(job.target_dir.clone(), name.clone()).await?;
    }
    let local_root = PathBuf::from(&job.target_dir).join(name);
    let id = &job.sftp_id;
    // ponytail: a folder that cannot be listed (e.g. no permission) is treated as a file and fails on download.
    let Ok(top) = sftp_list(id.clone(), job.source.clone()).await else {
        let dir = job.target_dir.clone();
        blocking(move || std::fs::create_dir_all(dir)).await?;
        return download_file(job, job.source.clone(), local_root, progress).await;
    };
    // Walk the whole remote tree first so the file total is fixed before any transfer starts.
    let (mut seen, mut dirs, mut files) = (HashSet::new(), Vec::new(), Vec::new());
    let mut stack = vec![(job.source.clone(), local_root, Some(top))];
    while let Some((remote, local, listing)) = stack.pop() {
        check(&job.cancel)?;
        if !seen.insert(sftp_resolve(id.clone(), remote.clone()).await?) {
            continue;
        }
        let listing = match listing {
            Some(l) => l,
            None => sftp_list(id.clone(), remote).await?,
        };
        let mut ents: Vec<Entry> = listing.into_iter().map(Entry::from).filter(|e| e.name != "." && e.name != "..").collect();
        crate::files::sort_entries(&mut ents);
        // Reversed so the stack pops folders in name order.
        for e in ents.into_iter().rev() {
            if e.is_dir {
                stack.push((e.path.clone(), local.join(&e.name), None));
            } else {
                files.push((e.path, local.join(&e.name)));
            }
        }
        dirs.push(local);
    }
    blocking(move || dirs.iter().try_for_each(std::fs::create_dir_all)).await?;
    progress(Progress::File(0, files.len()));
    for (i, (r, l)) in files.iter().enumerate() {
        download_file(job, r.clone(), l.clone(), progress).await?;
        progress(Progress::File(i + 1, files.len()));
    }
    Ok(())
}

async fn download_file(job: &JobSpec, remote: String, local: PathBuf, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
    check(&job.cancel)?;
    sftp_download(job.sftp_id.clone(), remote, local.to_string_lossy().into_owned(), |p| {
        progress(Progress::Bytes(p.done, p.total));
        !job.cancel.load(Ordering::Relaxed)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn e(name: &str, dir: bool) -> crate::files::Entry {
        crate::files::Entry { name: name.into(), path: format!("/{name}"), is_dir: dir, size: 0, modified: 0, mode: None }
    }

    fn push(q: &mut Queue, tab: u64, sid: &str) -> u64 {
        q.push(tab, sid.into(), Direction::Upload, "/s".into(), "/t".into(), false)
    }

    fn state(q: &Queue, id: u64) -> JobState {
        q.jobs.iter().find(|j| j.id == id).unwrap().state.clone()
    }

    #[test]
    fn direction_labels() {
        assert_eq!(Direction::Upload.label(), "Local -> Remote");
        assert_eq!(Direction::Download.label(), "Remote -> Local");
    }

    #[test]
    fn queue_runs_in_order_and_clears_when_idle() {
        let mut q = Queue::default();
        let (a, b, c) = (push(&mut q, 1, "s"), push(&mut q, 1, "s"), push(&mut q, 1, "s"));
        assert_eq!(q.start_next().unwrap().id, a);
        assert!(q.start_next().is_none());
        q.cancel(b);
        assert_eq!(state(&q, b), JobState::Cancelled);
        let t = Instant::now();
        q.finish(a, Ok(()), t);
        assert_eq!(q.start_next().unwrap().id, c);
        assert!(!q.clear_if_idle(t + Duration::from_secs(100)));
        q.finish(c, Err("x".into()), t);
        assert_eq!(state(&q, c), JobState::Failed("x".into()));
        assert!(!q.clear_if_idle(t + Duration::from_secs(19)));
        assert!(q.clear_if_idle(t + Duration::from_secs(20)));
        assert!(q.jobs.is_empty());
    }

    #[test]
    fn cancel_running_sets_flag() {
        let mut q = Queue::default();
        let a = push(&mut q, 1, "s");
        q.start_next();
        q.cancel(a);
        assert!(q.jobs[0].cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(q.jobs[0].state, JobState::Running);
        q.finish(a, Err("cancelled".into()), Instant::now());
        assert_eq!(state(&q, a), JobState::Cancelled);
    }

    #[test]
    fn cancel_tab_and_fail_session() {
        let mut q = Queue::default();
        let (a, b, c) = (push(&mut q, 1, "s1"), push(&mut q, 2, "s2"), push(&mut q, 2, "s1"));
        q.cancel_tab(2);
        assert_eq!(state(&q, a), JobState::Queued);
        assert_eq!(state(&q, b), JobState::Cancelled);
        assert_eq!(state(&q, c), JobState::Cancelled);
        let d = push(&mut q, 3, "s1");
        let f = push(&mut q, 3, "s9");
        q.fail_session("s1", "gone");
        assert_eq!(state(&q, a), JobState::Failed("gone".into()));
        assert_eq!(state(&q, d), JobState::Failed("gone".into()));
        assert_eq!(state(&q, f), JobState::Queued);
        assert_eq!(state(&q, c), JobState::Cancelled);
    }

    #[test]
    fn conflicts_only_existing_names() {
        let existing = vec![e("..", true), e("a", false), e("b", true)];
        let names = vec!["a".to_string(), "c".into(), "b".into()];
        assert_eq!(conflicts(&names, &existing), ["a", "b"]);
        assert!(conflicts(&["..".to_string()], &existing).is_empty());
    }

    #[test]
    fn local_target_must_be_absent() {
        let r = std::env::temp_dir().join(format!("portix-transfers-absent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(&r).unwrap();
        std::fs::write(r.join("a.txt"), "x").unwrap();
        std::os::unix::fs::symlink(r.join("nowhere"), r.join("dangling")).unwrap();
        let dir = r.to_string_lossy().into_owned();
        let rt = crate::connect::runtime();
        let taken = rt.block_on(local_absent(dir.clone(), "a.txt".into()));
        let dangling = rt.block_on(local_absent(dir.clone(), "dangling".into()));
        let free = rt.block_on(local_absent(dir, "b.txt".into()));
        std::fs::remove_dir_all(&r).unwrap();
        assert_eq!(taken.unwrap_err().to_string(), "a.txt already exists");
        assert!(dangling.is_err());
        assert!(free.is_ok());
    }

    #[test]
    fn upload_refuses_top_level_symlink() {
        let r = std::env::temp_dir().join(format!("portix-transfers-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(r.join("d")).unwrap();
        std::os::unix::fs::symlink(r.join("d"), r.join("ln")).unwrap();
        let job = JobSpec {
            direction: Direction::Upload,
            sftp_id: "none".into(),
            source: r.join("ln").to_string_lossy().into_owned(),
            target_dir: "/r".into(),
            replace: true,
            cancel: Arc::default(),
        };
        let got = crate::connect::runtime().block_on(run(job, |_| {}));
        std::fs::remove_dir_all(&r).unwrap();
        assert_eq!(got, Err("ln is a symlink".into()));
    }

    #[test]
    fn local_tree_skips_symlinks() {
        let r = std::env::temp_dir().join(format!("portix-transfers-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(r.join("d")).unwrap();
        std::fs::write(r.join("x.txt"), "x").unwrap();
        std::fs::write(r.join("d/y.txt"), "y").unwrap();
        std::os::unix::fs::symlink("..", r.join("d/loop")).unwrap();
        let got = local_tree(&r).unwrap();
        std::fs::remove_dir_all(&r).unwrap();
        let want: Vec<_> = [("d", true), ("d/y.txt", false), ("x.txt", false)]
            .into_iter()
            .map(|(p, d)| (std::path::PathBuf::from(p), d))
            .collect();
        assert_eq!(got, want);
    }
}
