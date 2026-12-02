//! Installed extensions on disk: `~/.portix/extensions/<id>/extension.wasm`,
//! and `state.json` beside them saying which are switched on. The folder is
//! this user's only.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use crate::domain::extensions::manifest::Manifest;
use crate::infra::ssh::store;

/// An extension is a small program; anything bigger is not one.
pub const MAX_BYTES: u64 = 50 << 20;
const FILE: &str = "extension.wasm";
const STATE: &str = "state.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    pub enabled: bool,
    pub size: u64,
}

/// A folder that is not a working extension, and why: shown, not hidden.
#[derive(Clone, Debug, PartialEq)]
pub struct Broken {
    pub folder: String,
    pub error: String,
}

pub fn root(home: &Path) -> PathBuf {
    home.join(".portix/extensions")
}

fn ensure(root: &Path) -> Result<(), String> {
    DirBuilder::new().recursive(true).mode(0o700).create(root).map_err(|e| e.to_string())
}

fn state(root: &Path) -> BTreeMap<String, bool> {
    fs::read(root.join(STATE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_state(root: &Path, s: &BTreeMap<String, bool>) -> Result<(), String> {
    ensure(root)?;
    store::write_atomic(&root.join(STATE), s)
}

/// Reads a file the user picked and its manifest; nothing is installed yet.
pub fn read_candidate(path: &Path) -> Result<(Manifest, Vec<u8>), String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!("{} is {} MB; an extension is at most {} MB.", path.display(), size >> 20, MAX_BYTES >> 20));
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    Ok((Manifest::from_wasm(&bytes)?, bytes))
}

/// The installed version of `id`, if any.
pub fn installed_version(root: &Path, id: &str) -> Option<String> {
    let bytes = fs::read(root.join(id).join(FILE)).ok()?;
    Manifest::from_wasm(&bytes).ok().map(|m| m.version)
}

/// Writes `bytes` as extension `m.id`, replacing an older version in one step.
/// A new one starts switched on: the user just accepted its permissions.
pub fn install(root: &Path, m: &Manifest, bytes: &[u8]) -> Result<(), String> {
    ensure(root)?;
    let staging = root.join(format!(".{}.new", m.id));
    let _ = fs::remove_dir_all(&staging);
    DirBuilder::new().mode(0o700).create(&staging).map_err(|e| e.to_string())?;
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(staging.join(FILE)).map_err(|e| e.to_string())?;
        f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| e.to_string())?;
    }
    let target = root.join(&m.id);
    let old = root.join(format!(".{}.old", m.id));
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
    s.entry(m.id.clone()).or_insert(true);
    save_state(root, &s)
}

pub fn set_enabled(root: &Path, id: &str, on: bool) -> Result<(), String> {
    let mut s = state(root);
    s.insert(id.to_owned(), on);
    save_state(root, &s)
}

pub fn uninstall(root: &Path, id: &str) -> Result<(), String> {
    // The id came from a manifest that was checked, but a folder name is
    // never trusted to stay inside the root.
    if id.is_empty() || id.contains(['/', '.']) {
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
        let file = e.path().join(FILE);
        let read = fs::read(&file).map_err(|e| e.to_string()).and_then(|b| Manifest::from_wasm(&b).map(|m| (m, b.len() as u64)));
        match read {
            Ok((m, _)) if m.id != folder => broken.push(Broken { folder, error: format!("its manifest says it is \"{}\"", m.id) }),
            Ok((m, size)) => ok.push(Installed { enabled: s.get(&m.id).copied().unwrap_or(false), manifest: m, size }),
            Err(error) => broken.push(Broken { folder, error }),
        }
    }
    ok.sort_by_key(|i| i.manifest.name.to_lowercase());
    (ok, broken)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::extensions::manifest::{SECTION, tests::wasm_with};

    fn wasm(id: &str, version: &str) -> Vec<u8> {
        wasm_with(SECTION, format!(r#"{{"id":"{id}","name":"{id}","version":"{version}","permissions":["storage"]}}"#).as_bytes())
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("portix-ext-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn install_update_switch_and_remove() {
        let root = dir("cycle");
        let v1 = wasm("hello", "0.1.0");
        install(&root, &Manifest::from_wasm(&v1).unwrap(), &v1).unwrap();
        let (list1, _) = list(&root);
        assert_eq!((list1.len(), list1[0].enabled), (1, true));
        set_enabled(&root, "hello", false).unwrap();
        let v2 = wasm("hello", "0.2.0");
        install(&root, &Manifest::from_wasm(&v2).unwrap(), &v2).unwrap();
        assert_eq!(installed_version(&root, "hello").as_deref(), Some("0.2.0"));
        assert!(!list(&root).0[0].enabled, "an update keeps the switch");
        uninstall(&root, "hello").unwrap();
        assert!(list(&root).0.is_empty());
        assert!(uninstall(&root, "../etc").is_err());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn broken_folders_are_reported() {
        let root = dir("broken");
        fs::create_dir_all(root.join("junk")).unwrap();
        fs::write(root.join("junk").join(FILE), b"nope").unwrap();
        fs::create_dir_all(root.join("liar")).unwrap();
        fs::write(root.join("liar").join(FILE), wasm("other", "1.0.0")).unwrap();
        let (ok, broken) = list(&root);
        assert!(ok.is_empty());
        assert_eq!(broken.len(), 2);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn too_big_or_not_an_extension_is_refused() {
        let root = dir("pick");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("x.wasm"), b"\0asm\x01\0\0\0").unwrap();
        assert!(read_candidate(&root.join("x.wasm")).unwrap_err().contains("no Portix manifest"));
        fs::remove_dir_all(&root).unwrap();
    }
}
