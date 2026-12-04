//! Which app opens a file, by the Flutter app's rules: which files are code,
//! which the system might run, and which editor is preferred. No disk here.


#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Editor {
    pub name: &'static str,
    /// The app bundle name for `open -a`; None is the system's default app.
    pub app: Option<&'static str>,
}

impl Editor {
    /// The system default app, which may run a file instead of showing it.
    pub fn is_default(&self) -> bool {
        self.app.is_none()
    }
}

#[cfg(target_os = "macos")]
pub const DEFAULT_APP: Editor = Editor { name: "Default macOS app", app: None };
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_APP: Editor = Editor { name: "Default app", app: None };

/// Code editors, then text editors, on Linux, each with the commands it
/// installs as: a package's, then Flatpak's (in `exports/bin`). The first
/// found is the one used; `app` holds that command.
pub const LINUX_EDITORS: [(&str, &[&str]); 12] = [
    ("Visual Studio Code", &["code", "com.visualstudio.code", "code-oss"]),
    ("VSCodium", &["codium", "com.vscodium.codium"]),
    ("Cursor", &["cursor"]),
    ("Zed", &["zed", "zeditor", "dev.zed.Zed"]),
    ("Sublime Text", &["subl", "com.sublimetext.three"]),
    ("IntelliJ IDEA", &["idea", "intellij-idea-ultimate", "intellij-idea-community", "idea-community"]),
    ("Kate", &["kate", "org.kde.kate"]),
    ("GNOME Text Editor", &["gnome-text-editor", "org.gnome.TextEditor"]),
    ("gedit", &["gedit", "org.gnome.gedit"]),
    ("Mousepad", &["mousepad", "org.xfce.mousepad"]),
    ("Xed", &["xed"]),
    ("Pluma", &["pluma"]),
];

/// The Flutter app's macOS code editors, in its order.
pub const CODE_EDITORS: [Editor; 6] = [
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

/// Code opens in the first code editor; anything else in the default app.
pub fn preferred(name: &str, editors: &[Editor]) -> Editor {
    if is_code(name) {
        editors.iter().copied().find(|e| !e.is_default()).unwrap_or(DEFAULT_APP)
    } else {
        DEFAULT_APP
    }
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
    fn preferred_editor() {
        let zed = CODE_EDITORS[2];
        assert_eq!(preferred("app.yml", &[zed, DEFAULT_APP]), zed);
        assert_eq!(preferred("photo.jpg", &[zed, DEFAULT_APP]), DEFAULT_APP);
        assert_eq!(preferred("app.yml", &[DEFAULT_APP]), DEFAULT_APP);
    }
}
