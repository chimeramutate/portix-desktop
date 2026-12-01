//! Opening files in local apps on macOS, with the Flutter app's rules for
//! which files are code and which the system might run.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Editor {
    pub name: &'static str,
    /// The app bundle name for `open -a`; None is the system's default app.
    app: Option<&'static str>,
}

impl Editor {
    /// The system default app, which may run a file instead of showing it.
    pub fn is_default(&self) -> bool {
        self.app.is_none()
    }
}

pub const DEFAULT_APP: Editor = Editor { name: "Default macOS app", app: None };

/// The Flutter app's macOS code editors, in its order.
const CODE_EDITORS: [Editor; 6] = [
    Editor { name: "Visual Studio Code", app: Some("Visual Studio Code") },
    Editor { name: "Cursor", app: Some("Cursor") },
    Editor { name: "Zed", app: Some("Zed") },
    Editor { name: "Sublime Text", app: Some("Sublime Text") },
    Editor { name: "IntelliJ IDEA", app: Some("IntelliJ IDEA") },
    Editor { name: "Xcode", app: Some("Xcode") },
];

const CODE_EXTENSIONS: [&str; 43] = [
    "astro", "bash", "bat", "c", "cc", "conf", "cpp", "cs", "css", "dart", "env", "go", "gradle", "h", "hpp", "html",
    "java", "js", "json", "jsx", "kt", "kts", "lua", "m", "md", "php", "plist", "py", "rb", "rs", "scss", "sh", "sql",
    "swift", "toml", "ts", "tsx", "txt", "vue", "xml", "yaml", "yml", "zsh",
];
const CODE_NAMES: [&str; 7] = ["dockerfile", "makefile", "gemfile", "rakefile", "procfile", "license", "readme"];

/// Extensions the OS would run rather than show: Flutter's list, plus the
/// scripts macOS hands to an interpreter when opened.
const RUNNABLE_EXTENSIONS: [&str; 46] = [
    "app", "appimage", "bat", "cmd", "com", "command", "cpl", "deb", "desktop", "dmg", "exe", "hta", "jar", "js", "jse",
    "lnk", "mpkg", "msc", "msi", "msp", "pif", "pkg", "ps1", "reg", "rpm", "run", "scpt", "scr", "sh", "terminal",
    "tool", "url", "vb", "vbe", "vbs", "workflow", "wsf", "wsh", "action", "applescript", "csh", "fish", "ksh", "py",
    "rb", "pl",
];

fn extension(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i + 1 < name.len() => name[i + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// A known code extension, a dotfile, or a name like `Dockerfile`.
pub fn is_code(name: &str) -> bool {
    // `.bashrc` is a dotfile, not a file with the extension "bashrc".
    if name.starts_with('.') && !name[1..].contains('.') {
        return true;
    }
    let ext = extension(name);
    if ext.is_empty() {
        return name.starts_with('.') || CODE_NAMES.contains(&name.to_lowercase().as_str());
    }
    CODE_EXTENSIONS.contains(&ext.as_str())
}

/// Whether the default app could run `name`. Trailing dots and spaces are
/// ignored, so `setup.sh.` still counts.
pub fn is_runnable(name: &str) -> bool {
    RUNNABLE_EXTENSIONS.contains(&extension(name.trim_end_matches(['.', ' '])).as_str())
}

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

/// Code opens in the first code editor; anything else in the default app.
pub fn preferred(name: &str, editors: &[Editor]) -> Editor {
    if is_code(name) {
        editors.iter().copied().find(|e| !e.is_default()).unwrap_or(DEFAULT_APP)
    } else {
        DEFAULT_APP
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_files() {
        for name in ["app.yml", "main.RS", ".bashrc", "Dockerfile", "notes.txt", "deploy.sh"] {
            assert!(is_code(name), "{name}");
        }
        for name in ["photo.jpg", "report.pdf", "archive.tar.gz", "binary"] {
            assert!(!is_code(name), "{name}");
        }
    }

    #[test]
    fn runnable_files() {
        for name in ["deploy.sh", "Setup.COMMAND", "tool.app", "x.sh. ", "run.pkg"] {
            assert!(is_runnable(name), "{name}");
        }
        for name in ["notes.txt", "app.yml", "index.html", "Makefile"] {
            assert!(!is_runnable(name), "{name}");
        }
    }

    #[test]
    fn installed_finds_app_bundles_and_always_offers_default() {
        let dir = std::env::temp_dir().join(format!("portix-editors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Zed.app")).unwrap();
        let got: Vec<&str> = installed_in(std::slice::from_ref(&dir)).iter().map(|e| e.name).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, ["Zed", "Default macOS app"]);
    }

    #[test]
    fn preferred_editor() {
        let zed = CODE_EDITORS[2];
        assert_eq!(preferred("app.yml", &[zed, DEFAULT_APP]), zed);
        assert_eq!(preferred("photo.jpg", &[zed, DEFAULT_APP]), DEFAULT_APP);
        assert_eq!(preferred("app.yml", &[DEFAULT_APP]), DEFAULT_APP);
    }
}
