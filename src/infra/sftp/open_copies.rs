//! Where remote files opened in a local app live: one private folder per
//! user, a folder per copy. When its Files tab closes a copy is locked: the
//! file is deleted and its folder made read-only, so the app that had it can
//! neither reopen it nor save it back. A lost connection keeps it, so saves
//! made meanwhile can be uploaded after Reconnect. Folders are removed on quit, and
//! leftovers of a crashed Portix at the next start.
//!
//! On Windows the temp folder is already this user's alone, and a locked
//! copy's folder is removed outright: a read-only folder there still takes
//! new files.

use std::fs::{self, DirBuilder};
use std::io;
#[cfg(unix)]
use std::fs::Permissions;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// This user's copies folder, inside the per-user temp folder.
pub fn root() -> PathBuf {
    #[cfg(unix)]
    return std::env::temp_dir().join(format!("portix-open-{}", uid()));
    #[cfg(windows)]
    return std::env::temp_dir().join("portix-open");
}

/// `name` in the temp folder, made this user's alone: `name-<uid>` on a
/// shared /tmp, refused if someone else made it first.
pub fn private_dir(name: &str) -> io::Result<PathBuf> {
    #[cfg(unix)]
    let dir = std::env::temp_dir().join(format!("{name}-{}", uid()));
    #[cfg(windows)]
    let dir = std::env::temp_dir().join(name);
    private(&dir)?;
    Ok(dir)
}

fn mkdir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return DirBuilder::new().mode(0o700).create(path);
    #[cfg(windows)]
    return DirBuilder::new().create(path);
}

/// Creates `base` if missing, then insists it is a real folder (not a link)
/// that this user owns and nobody else can enter. On a shared /tmp another
/// user could have made it first; then nothing is written there.
fn private(base: &Path) -> io::Result<()> {
    match mkdir(base) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let m = fs::symlink_metadata(base)?;
    #[cfg(unix)]
    let shared = m.uid() != uid() || m.mode() & 0o077 != 0;
    #[cfg(windows)]
    let shared = false;
    if !m.is_dir() || shared {
        return Err(io::Error::other(format!("{} is not a private folder", base.display())));
    }
    Ok(())
}

/// A new folder for one copy, `<pid>-<n>`, mode 0700. Never an existing one.
pub fn new_dir(base: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    private(base)?;
    let dir = base.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    mkdir(&dir)?;
    Ok(dir)
}

/// Only this user may read or write the copy.
pub fn seal(file: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(file, Permissions::from_mode(0o600));
    #[cfg(windows)]
    return file.metadata().map(drop);
}

/// Deletes everything in `dir` and makes it read-only, so a save from the app
/// that had the copy fails instead of writing a new one.
#[cfg(windows)]
pub fn lock(dir: &Path) -> io::Result<()> {
    remove(dir)
}

#[cfg(unix)]
pub fn lock(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        // file_type does not follow links: a link is removed, not what it points at.
        if entry.file_type()?.is_dir() { fs::remove_dir_all(entry.path())? } else { fs::remove_file(entry.path())? }
    }
    fs::set_permissions(dir, Permissions::from_mode(0o500))
}

/// Removes a copy's folder, locked or not.
pub fn remove(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let _ = fs::set_permissions(dir, Permissions::from_mode(0o700));
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

#[cfg(windows)]
fn alive(pid: i32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid as u32 == std::process::id() {
        return true;
    }
    // SAFETY: the handle is checked, read once and closed.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
        if h.is_null() {
            // Access denied means it runs, as another user.
            return io::Error::last_os_error().raw_os_error() == Some(5);
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        CloseHandle(h);
        ok
    }
}

#[cfg(unix)]
fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    pid as u32 == std::process::id() || unsafe { libc::kill(pid, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Removes folders whose Portix process is gone (a crash, a forced quit).
/// Folders of this and other running Portix processes stay.
pub fn sweep(base: &Path) {
    if private(base).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(base) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name.to_str().and_then(|n| n.split_once('-')).and_then(|(pid, _)| pid.parse::<i32>().ok());
        if pid.is_some_and(|pid| !alive(pid)) {
            let _ = remove(&entry.path());
        }
    }
}

/// Removes this process's copy folders: on any quit, whether or not the
/// window is still there to say which copies it had.
pub fn remove_own(base: &Path) {
    let prefix = format!("{}-", std::process::id());
    let Ok(entries) = fs::read_dir(base) else { return };
    for entry in entries.flatten() {
        if entry.file_name().to_str().is_some_and(|n| n.starts_with(&prefix)) {
            let _ = remove(&entry.path());
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn base(name: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("portix-open-test-{}-{name}", std::process::id()));
        let _ = remove(&b);
        let _ = fs::remove_dir_all(&b);
        b
    }

    #[test]
    fn copies_are_private() {
        let b = base("private");
        let dir = new_dir(&b).unwrap();
        let file = dir.join("app.yml");
        fs::write(&file, "x").unwrap();
        seal(&file).unwrap();
        assert_eq!(fs::metadata(&b).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn a_shared_or_linked_base_is_refused() {
        let b = base("open");
        fs::create_dir_all(&b).unwrap();
        fs::set_permissions(&b, Permissions::from_mode(0o755)).unwrap();
        assert!(new_dir(&b).is_err(), "others can enter it");
        fs::remove_dir_all(&b).unwrap();

        let target = base("target");
        fs::create_dir_all(&target).unwrap();
        fs::set_permissions(&target, Permissions::from_mode(0o700)).unwrap();
        let link = base("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(new_dir(&link).is_err(), "a link could point anywhere");
        fs::remove_file(&link).unwrap();
        fs::remove_dir_all(&target).unwrap();
    }

    #[test]
    fn locked_copy_is_gone_and_cannot_be_saved_again() {
        let b = base("lock");
        let dir = new_dir(&b).unwrap();
        fs::write(dir.join("app.yml"), "secret").unwrap();
        fs::write(dir.join(".app.yml.swp"), "editor temp").unwrap();
        lock(&dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert!(fs::write(dir.join("app.yml"), "saved again").is_err(), "the folder takes no new file");
        remove(&dir).unwrap();
        assert!(!dir.exists());
        fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn sweep_keeps_live_processes() {
        let b = base("sweep");
        let mine = new_dir(&b).unwrap();
        // No process has this pid: the kernel caps pids far below it.
        let dead = b.join("99999999-1");
        DirBuilder::new().mode(0o700).create(&dead).unwrap();
        fs::write(dead.join("left.txt"), "x").unwrap();
        lock(&dead).unwrap();
        sweep(&b);
        assert!(mine.exists());
        assert!(!dead.exists());
        lock(&mine).unwrap();
        remove_own(&b);
        assert!(!mine.exists(), "quit removes this process's copies, locked ones too");
        fs::remove_dir_all(&b).unwrap();
    }
}
