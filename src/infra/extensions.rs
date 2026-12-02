//! Installed extensions on disk: `~/.portix/extensions/<id>/`, each a copy of
//! the folder the user installed (only the files its manifest names), and
//! `state.json` beside them saying which are switched on. The folder is this
//! user's only.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::domain::extensions::manifest::{MANIFEST, Manifest, WASM};
use crate::domain::extensions::theme::ThemeFile;
use crate::infra::ssh::store;

/// An extension's code is a small program; anything bigger is not one.
pub const MAX_WASM: u64 = 50 << 20;
const MAX_MANIFEST: u64 = 64 << 10;
const MAX_THEME: u64 = 256 << 10;
const STATE: &str = "state.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    pub enabled: bool,
    /// Bytes on disk.
    pub size: u64,
}

/// A folder that is not a working extension, and why: shown, not hidden.
#[derive(Clone, Debug, PartialEq)]
pub struct Broken {
    pub folder: String,
    pub error: String,
}

/// A folder the user picked, read and checked in memory; nothing written yet.
pub struct Candidate {
    pub manifest: Manifest,
    /// (path inside the extension, bytes): exactly what install writes.
    files: Vec<(String, Vec<u8>)>,
}

/// Names the files, never their bytes.
impl std::fmt::Debug for Candidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Candidate").field("id", &self.manifest.id).field("files", &self.files.iter().map(|(p, _)| p).collect::<Vec<_>>()).finish()
    }
}

pub fn root(home: &Path) -> PathBuf {
    home.join(".portix/extensions")
}

fn ensure(dir: &Path) -> Result<(), String> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| e.to_string())
}

/// A regular file no bigger than `max`; a link is refused, since it could point anywhere.
fn read_file(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a plain file.", path.display()));
    }
    if meta.len() > max {
        return Err(format!("{} is larger than {} KB.", path.display(), max >> 10));
    }
    fs::read(path).map_err(|e| e.to_string())
}

/// Reads and checks an extension folder: its manifest, each theme it names,
/// and its code when it has some.
pub fn read_folder(dir: &Path) -> Result<Candidate, String> {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{} is not a folder.", dir.display()));
    }
    let toml = read_file(&dir.join(MANIFEST), MAX_MANIFEST).map_err(|_| format!("{} has no {MANIFEST}, so it is not a Portix extension.", dir.display()))?;
    let manifest = Manifest::parse(&String::from_utf8(toml.clone()).map_err(|_| format!("{MANIFEST} is not UTF-8 text."))?)?;
    let mut files = vec![(MANIFEST.to_owned(), toml)];
    for t in &manifest.terminal_themes {
        let bytes = read_file(&dir.join(t), MAX_THEME)?;
        ThemeFile::parse(&bytes).map_err(|e| format!("{t}: {e}"))?;
        files.push((t.clone(), bytes));
    }
    let wasm_path = dir.join(WASM);
    if fs::symlink_metadata(&wasm_path).is_ok() {
        let bytes = read_file(&wasm_path, MAX_WASM)?;
        if !bytes.starts_with(b"\0asm") {
            return Err(format!("{WASM} is not a WebAssembly file."));
        }
        files.push((WASM.to_owned(), bytes));
    } else if manifest.has_code() {
        return Err(format!("It declares a view but has no {WASM}; build the extension first."));
    }
    Ok(Candidate { manifest, files })
}

fn state(root: &Path) -> BTreeMap<String, bool> {
    fs::read(root.join(STATE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_state(root: &Path, s: &BTreeMap<String, bool>) -> Result<(), String> {
    ensure(root)?;
    store::write_atomic(&root.join(STATE), s)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).map_err(|e| e.to_string())?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| e.to_string())
}

/// The installed version of `id`, if any.
pub fn installed_version(root: &Path, id: &str) -> Option<String> {
    let text = fs::read_to_string(root.join(id).join(MANIFEST)).ok()?;
    Manifest::parse(&text).ok().map(|m| m.version)
}

/// Writes the candidate as extension `id`, replacing an older version in one
/// step. A new one starts switched on: the user just accepted what it asks.
pub fn install(root: &Path, c: &Candidate) -> Result<(), String> {
    ensure(root)?;
    let id = &c.manifest.id;
    let staging = root.join(format!(".{id}.new"));
    let _ = fs::remove_dir_all(&staging);
    ensure(&staging)?;
    for (rel, bytes) in &c.files {
        let path = staging.join(rel);
        if let Some(parent) = path.parent() {
            ensure(parent)?;
        }
        write_new(&path, bytes)?;
    }
    let (target, old) = (root.join(id), root.join(format!(".{id}.old")));
    let _ = fs::remove_dir_all(&old);
    if target.exists() {
        fs::rename(&target, &old).map_err(|e| e.to_string())?;
    }
    if let Err(e) = fs::rename(&staging, &target) {
        // Put the old version back rather than leave none.
        let _ = fs::rename(&old, &target);
        return Err(e.to_string());
    }
    let _ = fs::remove_dir_all(&old);
    let mut s = state(root);
    s.entry(id.clone()).or_insert(true);
    save_state(root, &s)
}

pub fn set_enabled(root: &Path, id: &str, on: bool) -> Result<(), String> {
    let mut s = state(root);
    s.insert(id.to_owned(), on);
    save_state(root, &s)
}

pub fn uninstall(root: &Path, id: &str) -> Result<(), String> {
    // A folder name is never trusted to stay inside the root.
    if !crate::domain::extensions::manifest::id_ok(id) {
        return Err(format!("\"{id}\" is not an extension id."));
    }
    let mut s = state(root);
    s.remove(id);
    save_state(root, &s)?;
    match fs::remove_dir_all(root.join(id)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir).map_or(0, |es| {
        es.flatten().map(|e| e.metadata().map_or(0, |m| if m.is_dir() { dir_size(&e.path()) } else { m.len() })).sum()
    })
}

/// Every installed extension by name, and the folders that are not one.
pub fn list(root: &Path) -> (Vec<Installed>, Vec<Broken>) {
    let s = state(root);
    let (mut ok, mut broken) = (Vec::new(), Vec::new());
    let Ok(entries) = fs::read_dir(root) else { return (ok, broken) };
    for e in entries.flatten() {
        let folder = e.file_name().to_string_lossy().into_owned();
        if folder.starts_with('.') || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        match fs::read_to_string(e.path().join(MANIFEST)).map_err(|e| e.to_string()).and_then(|t| Manifest::parse(&t)) {
            Ok(m) if m.id != folder => broken.push(Broken { folder, error: format!("its manifest says it is \"{}\"", m.id) }),
            Ok(m) => ok.push(Installed { enabled: s.get(&m.id).copied().unwrap_or(false), size: dir_size(&e.path()), manifest: m }),
            Err(error) => broken.push(Broken { folder, error }),
        }
    }
    ok.sort_by_key(|i| i.manifest.name.to_lowercase());
    (ok, broken)
}

/// The terminal themes of the switched-on extensions, as (extension name,
/// theme). A theme file that no longer reads is left out.
pub fn themes(root: &Path, installed: &[Installed]) -> Vec<(String, ThemeFile)> {
    installed
        .iter()
        .filter(|i| i.enabled)
        .flat_map(|i| {
            i.manifest.terminal_themes.iter().filter_map(move |t| {
                let bytes = read_file(&root.join(&i.manifest.id).join(t), MAX_THEME).ok()?;
                ThemeFile::parse(&bytes).ok().map(|th| (i.manifest.name.clone(), th))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("portix-ext-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn theme_json(name: &str) -> String {
        let ansi: Vec<String> = (0..16).map(|_| "\"#112233\"".to_owned()).collect();
        format!(r##"{{"name":"{name}","foreground":"#c0caf5","background":"#1a1b26","ansi":[{}]}}"##, ansi.join(","))
    }

    /// An extension folder with one theme, as a user would make it.
    fn source(at: &Path, version: &str) -> PathBuf {
        let src = at.join("src");
        fs::create_dir_all(src.join("themes")).unwrap();
        fs::write(src.join(MANIFEST), format!("id = \"osaka\"\nname = \"Osaka\"\nversion = \"{version}\"\nschema_version = 1\nterminal_themes = [\"themes/osaka.json\"]\n")).unwrap();
        fs::write(src.join("themes/osaka.json"), theme_json("Osaka")).unwrap();
        fs::write(src.join("notes.txt"), "not named by the manifest").unwrap();
        src
    }

    #[test]
    fn install_update_switch_themes_and_remove() {
        let d = dir("cycle");
        let root = d.join("extensions");
        install(&root, &read_folder(&source(&d, "0.1.0")).unwrap()).unwrap();
        assert!(!root.join("osaka/notes.txt").exists(), "only files the manifest names are copied");
        let (list1, _) = list(&root);
        assert_eq!((list1.len(), list1[0].enabled), (1, true));
        assert_eq!(themes(&root, &list1)[0].1.name, "Osaka");
        set_enabled(&root, "osaka", false).unwrap();
        assert!(themes(&root, &list(&root).0).is_empty(), "a switched-off extension adds nothing");
        fs::remove_dir_all(d.join("src")).unwrap();
        install(&root, &read_folder(&source(&d, "0.2.0")).unwrap()).unwrap();
        assert_eq!(installed_version(&root, "osaka").as_deref(), Some("0.2.0"));
        assert!(!list(&root).0[0].enabled, "an update keeps the switch");
        uninstall(&root, "osaka").unwrap();
        assert!(list(&root).0.is_empty());
        assert!(uninstall(&root, "../etc").is_err());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn refuses_links_missing_code_and_bad_themes() {
        let d = dir("refuse");
        let src = source(&d, "0.1.0");
        fs::remove_file(src.join("themes/osaka.json")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", src.join("themes/osaka.json")).unwrap();
        assert!(read_folder(&src).unwrap_err().contains("not a plain file"), "a link could point anywhere");
        fs::remove_file(src.join("themes/osaka.json")).unwrap();
        fs::write(src.join("themes/osaka.json"), "{}").unwrap();
        assert!(read_folder(&src).is_err());
        fs::write(src.join("themes/osaka.json"), theme_json("Osaka")).unwrap();
        fs::write(src.join(MANIFEST), "id = \"osaka\"\nname = \"Osaka\"\nversion = \"0.1.0\"\nschema_version = 1\n[views.main]\nlabel = \"Main\"\n").unwrap();
        assert!(read_folder(&src).unwrap_err().contains("no extension.wasm"));
        fs::write(src.join(WASM), b"MZ not wasm").unwrap();
        assert!(read_folder(&src).unwrap_err().contains("not a WebAssembly"));
        assert!(read_folder(&d.join("nowhere")).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn broken_folders_are_reported() {
        let root = dir("broken");
        fs::create_dir_all(root.join("junk")).unwrap();
        fs::write(root.join("junk").join(MANIFEST), "not toml [").unwrap();
        fs::create_dir_all(root.join("liar")).unwrap();
        fs::write(root.join("liar").join(MANIFEST), "id = \"other\"\nname = \"o\"\nversion = \"1.0.0\"\nschema_version = 1\n").unwrap();
        let (ok, broken) = list(&root);
        assert!(ok.is_empty());
        assert_eq!(broken.len(), 2);
        fs::remove_dir_all(&root).unwrap();
    }
}
