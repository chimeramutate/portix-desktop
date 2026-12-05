//! Running one transfer job over SFTP: files and whole folders, with progress,
//! cancel, and a fresh check that the target is free unless Replace was chosen.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use portix_ssh::domain::errors::PortixError;

use crate::infra::ssh::backend::sftp::{sftp_create_dir, sftp_download, sftp_list, sftp_resolve, sftp_upload};
use crate::domain::sftp::files::{Entry, base_name, join_remote};
use crate::domain::sftp::transfers::{Direction, Job, Progress};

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

/// Remote folders listed at once while a download walks its tree.
const WALKERS: usize = 8;

/// Files of one folder job copied at once: one at a time, every small file
/// waits out a full round trip to the server.
const FILES_AT_ONCE: usize = 4;

/// Runs `copy` over (from, to) `pairs`, `FILES_AT_ONCE` at a time, reporting
/// files done. The first failure or a Cancel stops the rest.
async fn copy_all<Fut>(
    job: &Job,
    pairs: Vec<(String, String)>,
    copy: impl Fn(String, String, Arc<AtomicBool>) -> Fut,
    progress: &mut (impl FnMut(Progress) + Send),
) -> anyhow::Result<()>
where
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let total = pairs.len();
    progress(Progress::File(0, total));
    let mut pairs = pairs.into_iter();
    let mut running = tokio::task::JoinSet::new();
    let mut done = 0;
    loop {
        while running.len() < FILES_AT_ONCE
            && let Some((from, to)) = pairs.next()
        {
            check(&job.cancel)?;
            running.spawn(copy(from, to, job.cancel.clone()));
        }
        // Returning drops the set, which stops the copies still running.
        let Some(copied) = running.join_next().await else { break };
        copied??;
        done += 1;
        progress(Progress::File(done, total));
    }
    Ok(())
}

fn err_text(e: anyhow::Error) -> String {
    match e.downcast_ref::<PortixError>() {
        Some(PortixError::TransferCancelled) => "cancelled".into(),
        _ => format!("{e:#}"),
    }
}

// ponytail: no server in tests; covered by the manual check
pub async fn run(job: Job, mut progress: impl FnMut(Progress) + Send) -> Result<(), String> {
    match job.direction {
        Direction::Upload => upload(&job, &mut progress).await,
        Direction::Download => download(&job, &mut progress).await,
    }
    .map_err(err_text)
}

fn check(cancel: &AtomicBool) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) { Err(PortixError::TransferCancelled.into()) } else { Ok(()) }
}

async fn upload_file(job: &Job, local: &Path, remote: String, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
    check(&job.cancel)?;
    sftp_upload(job.sftp_id.clone(), local.to_string_lossy().into_owned(), remote, |p| {
        progress(Progress::Bytes(p.done, p.total));
        !job.cancel.load(Ordering::Relaxed)
    })
    .await
}

async fn upload(job: &Job, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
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
    let pairs = tree
        .iter()
        .filter(|(_, d)| !d)
        .map(|(rel, _)| (src.join(rel).to_string_lossy().into_owned(), join_remote(&remote_root, &rel.to_string_lossy())))
        .collect();
    let id = job.sftp_id.clone();
    copy_all(job, pairs, |from, to, cancel| sftp_upload(id.clone(), from, to, move |_| !cancel.load(Ordering::Relaxed)), progress).await
}

async fn download(job: &Job, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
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
    // Walk the whole remote tree first so the file total is fixed before any
    // transfer starts. Several folders are listed at once: one at a time, a
    // project with thousands of folders took minutes with nothing to show.
    let (mut seen, mut dirs, mut files) = (HashSet::new(), Vec::new(), Vec::new());
    let mut queue = VecDeque::from([(job.source.clone(), local_root)]);
    let mut first = Some(top);
    let mut walkers = tokio::task::JoinSet::new();
    loop {
        while walkers.len() < WALKERS
            && let Some((remote, local)) = queue.pop_front()
        {
            let (id, listing) = (id.clone(), first.take());
            walkers.spawn(async move {
                let real = sftp_resolve(id.clone(), remote.clone()).await?;
                let listing = match listing {
                    Some(l) => l,
                    None => sftp_list(id, remote).await?,
                };
                anyhow::Ok((real, local, listing))
            });
        }
        let Some(listed) = walkers.join_next().await else { break };
        check(&job.cancel)?;
        let (real, local, listing) = listed??;
        // A symlink back up the tree is listed once.
        if !seen.insert(real) {
            continue;
        }
        for e in listing.into_iter().map(Entry::from).filter(|e| e.name != "." && e.name != "..") {
            if e.is_dir {
                queue.push_back((e.path.clone(), local.join(&e.name)));
            } else {
                files.push((e.path, local.join(&e.name)));
            }
        }
        dirs.push(local);
        progress(Progress::Scan(files.len()));
    }
    // Listings finish in any order; files still go in path order.
    files.sort();
    blocking(move || dirs.iter().try_for_each(std::fs::create_dir_all)).await?;
    let pairs = files.into_iter().map(|(r, l)| (r, l.to_string_lossy().into_owned())).collect();
    copy_all(job, pairs, |from, to, cancel| sftp_download(id.clone(), from, to, move |_| !cancel.load(Ordering::Relaxed)), progress).await
}

async fn download_file(job: &Job, remote: String, local: PathBuf, progress: &mut (impl FnMut(Progress) + Send)) -> anyhow::Result<()> {
    check(&job.cancel)?;
    sftp_download(job.sftp_id.clone(), remote, local.to_string_lossy().into_owned(), |p| {
        progress(Progress::Bytes(p.done, p.total));
        !job.cancel.load(Ordering::Relaxed)
    })
    .await
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::domain::sftp::transfers::Queue;
    #[test]
    fn local_target_must_be_absent() {
        let r = std::env::temp_dir().join(format!("portix-transfers-absent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(&r).unwrap();
        std::fs::write(r.join("a.txt"), "x").unwrap();
        std::os::unix::fs::symlink(r.join("nowhere"), r.join("dangling")).unwrap();
        let dir = r.to_string_lossy().into_owned();
        let rt = crate::infra::runtime::runtime();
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
        let mut q = Queue::default();
        q.push(0, "none".into(), Direction::Upload, r.join("ln").to_string_lossy().into_owned(), "/r".into(), true);
        let job = q.jobs[0].clone();
        let got = crate::infra::runtime::runtime().block_on(run(job, |_| {}));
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
