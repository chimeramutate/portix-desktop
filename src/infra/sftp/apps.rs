//! The apps on this computer that can open files, and launching them: by
//! name with `open` on macOS, the default app with `xdg-open` on Linux and
//! Explorer on Windows.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::domain::sftp::editors::{CODE_EDITORS, DEFAULT_APP, Editor};

/// The code editors installed in `apps` folders, then the default app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn installed_in(apps: &[PathBuf]) -> Vec<Editor> {
    let mut found: Vec<Editor> = CODE_EDITORS
        .into_iter()
        .filter(|e| e.app.is_some_and(|a| apps.iter().any(|dir| dir.join(format!("{a}.app")).exists())))
        .collect();
    found.push(DEFAULT_APP);
    found
}

/// Installed editors, looked up in /Applications and ~/Applications. Touches the disk.
#[cfg(target_os = "macos")]
pub fn installed() -> Vec<Editor> {
    let mut apps = vec![PathBuf::from("/Applications")];
    apps.extend(std::env::home_dir().map(|h| h.join("Applications")));
    installed_in(&apps)
}

/// Linux has no `.app` folders to look in: the desktop's default app opens files.
#[cfg(not(target_os = "macos"))]
pub fn installed() -> Vec<Editor> {
    vec![DEFAULT_APP]
}

/// Opens `path` with `open`, which returns once the app has it. The path is
/// one argument, never parsed by a shell. Blocks; run it off the UI thread.
#[cfg(target_os = "macos")]
pub fn open(editor: Editor, path: &Path) -> io::Result<()> {
    let mut cmd = Command::new("/usr/bin/open");
    if let Some(app) = editor.app {
        cmd.arg("-a").arg(app);
    }
    let status = cmd.arg(path).status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("{} could not open the file", editor.name))) }
}

/// Shows `path` selected in a Finder window. Blocks; run it off the UI thread.
#[cfg(target_os = "macos")]
pub fn reveal(path: &Path) -> io::Result<()> {
    Command::new("/usr/bin/open").arg("-R").arg(path).status().map(drop)
}

/// The default app for the file; the path is one argument, never a shell's.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn open(editor: Editor, path: &Path) -> io::Result<()> {
    let status = Command::new("xdg-open").arg(path).status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("{} could not open the file", editor.name))) }
}

/// The folder holding `path`, in the file manager.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn reveal(path: &Path) -> io::Result<()> {
    Command::new("xdg-open").arg(path.parent().unwrap_or(path)).status().map(drop)
}

/// Explorer opens the file with its default app. No `cmd /c start`: cmd
/// would read `&` and `^` in a file name as commands. Explorer's exit code
/// says nothing, so starting it is success.
#[cfg(windows)]
pub fn open(_: Editor, path: &Path) -> io::Result<()> {
    Command::new("explorer.exe").arg(path).spawn().map(drop)
}

/// An Explorer window with the file selected. Windows paths cannot hold `"`.
#[cfg(windows)]
pub fn reveal(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn().map(drop)
}

/// An https link in the default browser. The link is one argument, never a shell's.
pub fn open_url(url: &str) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let program = "/usr/bin/open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    #[cfg(windows)]
    let program = "explorer.exe";
    Command::new(program).arg(url).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_finds_app_bundles_and_always_offers_default() {
        let dir = std::env::temp_dir().join(format!("portix-editors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Zed.app")).unwrap();
        let got: Vec<&str> = installed_in(std::slice::from_ref(&dir)).iter().map(|e| e.name).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, ["Zed", DEFAULT_APP.name]);
    }
}
