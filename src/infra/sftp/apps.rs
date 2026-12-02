//! The macOS apps on this computer that can open files, and launching them.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::domain::sftp::editors::{CODE_EDITORS, DEFAULT_APP, Editor};

/// The code editors installed in `apps` folders, then the default app.
pub fn installed_in(apps: &[PathBuf]) -> Vec<Editor> {
    let mut found: Vec<Editor> = CODE_EDITORS
        .into_iter()
        .filter(|e| e.app.is_some_and(|a| apps.iter().any(|dir| dir.join(format!("{a}.app")).exists())))
        .collect();
    found.push(DEFAULT_APP);
    found
}

/// Installed editors, looked up in /Applications and ~/Applications. Touches the disk.
pub fn installed() -> Vec<Editor> {
    let mut apps = vec![PathBuf::from("/Applications")];
    apps.extend(std::env::home_dir().map(|h| h.join("Applications")));
    installed_in(&apps)
}

/// Opens `path` with `open`, which returns once the app has it. The path is
/// one argument, never parsed by a shell. Blocks; run it off the UI thread.
pub fn open(editor: Editor, path: &Path) -> io::Result<()> {
    let mut cmd = Command::new("/usr/bin/open");
    if let Some(app) = editor.app {
        cmd.arg("-a").arg(app);
    }
    let status = cmd.arg(path).status()?;
    if status.success() { Ok(()) } else { Err(io::Error::other(format!("{} could not open the file", editor.name))) }
}

/// Shows `path` selected in a Finder window. Blocks; run it off the UI thread.
pub fn reveal(path: &Path) -> io::Result<()> {
    Command::new("/usr/bin/open").arg("-R").arg(path).status().map(drop)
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
        assert_eq!(got, ["Zed", "Default macOS app"]);
    }
}
