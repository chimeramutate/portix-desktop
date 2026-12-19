//! Installed extensions on disk: `~/.portix/extensions/<id>/`, each a copy of
//! the folder the user installed (only the files its manifest names), and
//! `state.json` beside them saying which are switched on. The folder is this
//! user's only.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use portix_extension::manifest::{MANIFEST, Manifest, id_ok};
pub use portix_extension::package::{Package, read_folder};
use portix_extension::package::{MAX_THEME, read_file};
use portix_extension::theme::ThemeFile;

use crate::infra::ssh::store;

const STATE: &str = "state.json";

/// Why a picked folder cannot be installed, and the folders inside it that could.
pub struct FolderError {
    pub text: String,
    pub choices: Vec<PathBuf>,
}

/// Folders one level down that hold an extension.toml, by name.
fn child_extensions(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) && p.join(MANIFEST).is_file())
        .collect();
    found.sort();
    found
}

/// Reads the picked folder; with no extension.toml of its own, the one folder
/// inside that has one is read instead.
pub fn read_picked(dir: &Path) -> Result<Package, FolderError> {
    let plain = |text: String| FolderError { text, choices: Vec::new() };
    let failed = |at: &Path, e: String| plain(format!("Could not install {}: {e}", at.display()));
    if dir.join(MANIFEST).exists() || !dir.is_dir() {
        return read_folder(dir).map_err(|e| failed(dir, e));
    }
    let mut inside = child_extensions(dir);
    match inside.len() {
        0 => Err(plain(format!("{} has no {MANIFEST}, and none of its folders has one either.", dir.display()))),
        1 => {
            let one = inside.remove(0);
            read_folder(&one).map_err(|e| failed(&one, e))
        }
        _ => Err(FolderError { text: format!("{} has no {MANIFEST}, but these folders inside it do:", dir.display()), choices: inside }),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    pub enabled: bool,
    /// Bytes on disk.
    pub size: u64,
    /// Each view's icon file, by view id, when it has one.
    pub icons: BTreeMap<String, Vec<u8>>,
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

pub(crate) fn ensure(dir: &Path) -> Result<(), String> {
    let mut b = DirBuilder::new();
    b.recursive(true);
    // Windows: the profile folder is already this user's only.
    #[cfg(unix)]
    b.mode(0o700);
    b.create(dir).map_err(|e| e.to_string())
}

fn state(root: &Path) -> BTreeMap<String, bool> {
    fs::read(root.join(STATE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_state(root: &Path, s: &BTreeMap<String, bool>) -> Result<(), String> {
    ensure(root)?;
    store::write_atomic(&root.join(STATE), s)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut f = opts.open(path).map_err(|e| e.to_string())?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| e.to_string())
}

/// This Portix's version: an extension may need a newer one.
pub const PORTIX: &str = env!("CARGO_PKG_VERSION");

/// The installed version of `id`, if any.
pub fn installed_version(root: &Path, id: &str) -> Option<String> {
    let text = fs::read_to_string(root.join(id).join(MANIFEST)).ok()?;
    Manifest::parse(&text).ok().map(|m| m.version)
}

/// Writes the candidate as extension `id`, replacing an older version in one
/// step. A new one starts switched on: the user just accepted what it asks.
pub fn install(root: &Path, c: &Package) -> Result<(), String> {
    c.manifest.fits(PORTIX)?;
    ensure(root)?;
    let id = &c.manifest.id;
    let staging = root.join(format!(".{id}.new"));
    let _ = fs::remove_dir_all(&staging);
    ensure(&staging)?;
    for (rel, bytes) in c.files() {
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

/// Most bytes of settings one extension keeps.
pub const STORAGE_MAX: usize = 64 << 10;

/// An extension's own settings (the `storage` capability): beside the
/// extensions, not inside one, so an update keeps them.
pub fn data_file(root: &Path, id: &str) -> PathBuf {
    root.parent().unwrap_or(root).join("extension-data").join(format!("{id}.json"))
}

fn read_data(file: &Path) -> BTreeMap<String, String> {
    fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn storage_get(file: &Path, key: &str) -> Option<String> {
    read_data(file).remove(key)
}

/// Keeps `value` under `key`; an empty value removes it.
pub fn storage_set(file: &Path, key: &str, value: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 200 || key.chars().any(char::is_control) {
        return Err("A settings key is 1 to 200 characters, without control characters.".into());
    }
    let mut data = read_data(file);
    if value.is_empty() {
        data.remove(key);
    } else {
        data.insert(key.to_owned(), value.to_owned());
    }
    let size: usize = data.iter().map(|(k, v)| k.len() + v.len()).sum();
    if size > STORAGE_MAX {
        return Err(format!("Settings are limited to {} KB per extension.", STORAGE_MAX >> 10));
    }
    if let Some(dir) = file.parent() {
        ensure(dir)?;
    }
    store::write_atomic(file, &data)
}

/// The files the user chose for an extension with a `File` button, beside
/// its settings: the only ones `http::send-with` reads. Never the
/// extension's to write.
fn picked_file(data_file: &Path) -> PathBuf {
    data_file.with_extension("picked.json")
}

/// The most chosen files remembered; the oldest go first.
const PICKED_MAX: usize = 500;

/// Lets the extension whose settings are `data_file` send `path`.
pub fn pick_allow(data_file: &Path, path: &Path) -> Result<(), String> {
    let file = picked_file(data_file);
    let mut list: Vec<PathBuf> = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    list.retain(|p| p != path);
    list.push(path.to_owned());
    let over = list.len().saturating_sub(PICKED_MAX);
    list.drain(..over);
    if let Some(dir) = file.parent() {
        ensure(dir)?;
    }
    store::write_atomic(&file, &list)
}

/// Whether the user chose `path` for that extension.
pub fn picked(data_file: &Path, path: &Path) -> bool {
    fs::read(picked_file(data_file)).ok().and_then(|b| serde_json::from_slice::<Vec<PathBuf>>(&b).ok()).is_some_and(|l| l.iter().any(|p| p == path))
}

/// The keychain service an extension's secrets go under, each as `<id>/<key>`.
const SECRETS: &str = "Portix Extension Secret";

/// The keys an extension keeps secrets under, beside its settings, so
/// uninstalling can remove them: names only, never the secrets.
fn secret_keys_file(data_file: &Path) -> PathBuf {
    data_file.with_extension("secrets.json")
}

fn secret_account(data_file: &Path, key: &str) -> Result<String, String> {
    if key.is_empty() || key.chars().count() > 200 || key.chars().any(char::is_control) {
        return Err("A secret's key is 1 to 200 characters, with no control characters.".into());
    }
    let id = data_file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(format!("{id}/{key}"))
}

/// The system's keychain; a map in tests, which never touch it.
mod vault {
    #[cfg(not(test))]
    pub use crate::infra::ssh::keychain::{delete, read, save};

    #[cfg(test)]
    static KEPT: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

    #[cfg(test)]
    pub fn read(_: &str, id: &str) -> Result<Option<String>, String> {
        Ok(KEPT.lock().unwrap().iter().find(|(i, _)| i == id).map(|(_, s)| s.clone()))
    }

    #[cfg(test)]
    pub fn save(service: &str, id: &str, secret: &str) -> Result<(), String> {
        delete(service, id)?;
        KEPT.lock().unwrap().push((id.into(), secret.into()));
        Ok(())
    }

    #[cfg(test)]
    pub fn delete(_: &str, id: &str) -> Result<(), String> {
        KEPT.lock().unwrap().retain(|(i, _)| i != id);
        Ok(())
    }
}

pub fn secret_keys(data_file: &Path) -> Vec<String> {
    fs::read(secret_keys_file(data_file)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn write_secret_keys(data_file: &Path, keys: &[String]) -> Result<(), String> {
    let file = secret_keys_file(data_file);
    if let Some(dir) = file.parent() {
        ensure(dir)?;
    }
    store::write_atomic(&file, &keys)
}

pub fn secret_get(data_file: &Path, key: &str) -> Result<Option<String>, String> {
    vault::read(SECRETS, &secret_account(data_file, key)?)
}

pub fn secret_set(data_file: &Path, key: &str, value: &str) -> Result<(), String> {
    vault::save(SECRETS, &secret_account(data_file, key)?, value)?;
    let mut keys = secret_keys(data_file);
    if !keys.iter().any(|k| k == key) {
        keys.push(key.to_owned());
        write_secret_keys(data_file, &keys)?;
    }
    Ok(())
}

pub fn secret_remove(data_file: &Path, key: &str) -> Result<(), String> {
    vault::delete(SECRETS, &secret_account(data_file, key)?)?;
    let mut keys = secret_keys(data_file);
    let had = keys.len();
    keys.retain(|k| k != key);
    if keys.len() == had { Ok(()) } else { write_secret_keys(data_file, &keys) }
}

/// Most bytes in one private file.
pub const FILE_MAX: usize = 256 << 10;

/// An extension's private files: `extension-data/<id>/`, beside its settings.
pub fn files_dir(data_file: &Path) -> PathBuf {
    data_file.with_extension("")
}

fn file_name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 100 && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Writes `name` in `dir`, readable by this user only; its full path.
pub fn file_write(dir: &Path, name: &str, content: &str) -> Result<PathBuf, String> {
    if !file_name_ok(name) {
        return Err(format!("\"{name}\" is not a file name an extension may use."));
    }
    if content.len() > FILE_MAX {
        return Err(format!("A file is limited to {} KB.", FILE_MAX >> 10));
    }
    ensure(dir)?;
    let (path, tmp) = (dir.join(name), dir.join(format!(".{name}.tmp")));
    let _ = fs::remove_file(&tmp);
    write_new(&tmp, content.as_bytes())?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(path)
}

/// Removes `name` from `dir`; a missing file is fine.
/// What `name` in `dir` holds; none when it is missing.
pub fn file_read(dir: &Path, name: &str) -> Result<Option<String>, String> {
    if !file_name_ok(name) {
        return Err(format!("\"{name}\" is not a file name an extension may use."));
    }
    match fs::read_to_string(dir.join(name)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn file_remove(dir: &Path, name: &str) -> Result<(), String> {
    if !file_name_ok(name) {
        return Err(format!("\"{name}\" is not a file name an extension may use."));
    }
    match fs::remove_file(dir.join(name)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Most bytes in one file in a folder.
pub const FOLDER_FILE_MAX: usize = 8 << 20;

/// The folders the user chose for an extension with a folder button, beside
/// its settings: with its home, the only places `folders` reaches.
fn folders_file(data_file: &Path) -> PathBuf {
    data_file.with_extension("folders.json")
}

fn chosen_folders(data_file: &Path) -> Vec<PathBuf> {
    fs::read(folders_file(data_file)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Lets the extension whose settings are `data_file` work in `dir` and below.
pub fn folder_allow(data_file: &Path, dir: &Path) -> Result<(), String> {
    let dir = fs::canonicalize(dir).map_err(|e| e.to_string())?;
    let mut list = chosen_folders(data_file);
    if !list.contains(&dir) {
        list.push(dir);
        let over = list.len().saturating_sub(PICKED_MAX);
        list.drain(..over);
        if let Some(d) = data_file.parent() {
            ensure(d)?;
        }
        store::write_atomic(&folders_file(data_file), &list)?;
    }
    Ok(())
}

/// The extension's own folder for `folders`, made when missing; removed on uninstall.
pub fn folders_home(data_file: &Path) -> Result<PathBuf, String> {
    let home = files_dir(data_file).join("folders");
    ensure(&home)?;
    fs::canonicalize(&home).map_err(|e| e.to_string())
}

/// `path` when it is inside the extension's home or a folder the user chose,
/// with that folder; links that lead out are refused.
fn folder_path(data_file: &Path, path: &str) -> Result<(PathBuf, PathBuf), String> {
    let path = PathBuf::from(path);
    if !path.is_absolute() || path.components().any(|c| c == std::path::Component::ParentDir) {
        return Err("A folder path is absolute, without \"..\".".into());
    }
    let mut roots = chosen_folders(data_file);
    roots.push(folders_home(data_file)?);
    let root = roots.into_iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len()).ok_or("That folder was not chosen for this extension.")?;
    let mut real = path.as_path();
    while fs::symlink_metadata(real).is_err() {
        real = real.parent().ok_or("That folder is gone.")?;
    }
    if !fs::canonicalize(real).is_ok_and(|r| r.starts_with(&root)) {
        return Err("That path leads out of the chosen folder.".into());
    }
    Ok((path, root))
}

/// What is in folder `path`, by name; none when it is missing.
pub fn folder_list(data_file: &Path, path: &str) -> Result<Option<Vec<(String, bool)>>, String> {
    let (path, _) = folder_path(data_file, path)?;
    let entries = match fs::read_dir(&path) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut out: Vec<(String, bool)> = entries.flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.file_type().ok()?.is_dir()))).collect();
    out.sort();
    Ok(Some(out))
}

pub fn folder_read(data_file: &Path, path: &str) -> Result<Option<String>, String> {
    let (path, _) = folder_path(data_file, path)?;
    match fs::metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(m) if m.len() as usize > FOLDER_FILE_MAX => return Err(format!("A file is limited to {} MB.", FOLDER_FILE_MAX >> 20)),
        Ok(_) => {}
    }
    fs::read_to_string(&path).map(Some).map_err(|e| e.to_string())
}

/// Writes `path` whole, making the folders above it.
pub fn folder_write(data_file: &Path, path: &str, content: &str) -> Result<(), String> {
    if content.len() > FOLDER_FILE_MAX {
        return Err(format!("A file is limited to {} MB.", FOLDER_FILE_MAX >> 20));
    }
    let (path, root) = folder_path(data_file, path)?;
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return Err("That is not a file path.".into()) };
    if path == root {
        return Err("That is the chosen folder, not a file in it.".into());
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));
    fs::write(&tmp, content).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Removes a file, or a folder with all in it; never a chosen folder itself.
pub fn folder_remove(data_file: &Path, path: &str) -> Result<(), String> {
    let (path, root) = folder_path(data_file, path)?;
    if path == root {
        return Err("A chosen folder is never removed.".into());
    }
    let gone = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(m) if m.is_dir() => fs::remove_dir_all(&path),
        _ => fs::remove_file(&path),
    };
    gone.map_err(|e| e.to_string())
}

pub fn uninstall(root: &Path, id: &str) -> Result<(), String> {
    // A folder name is never trusted to stay inside the root.
    if !id_ok(id) {
        return Err(format!("\"{id}\" is not an extension id."));
    }
    let mut s = state(root);
    s.remove(id);
    save_state(root, &s)?;
    let _ = fs::remove_file(data_file(root, id));
    let _ = fs::remove_file(picked_file(&data_file(root, id)));
    for key in secret_keys(&data_file(root, id)) {
        let _ = secret_remove(&data_file(root, id), &key);
    }
    let _ = fs::remove_file(secret_keys_file(&data_file(root, id)));
    // The user's own folders stay; only the right to them goes.
    let _ = fs::remove_file(folders_file(&data_file(root, id)));
    let _ = fs::remove_dir_all(files_dir(&data_file(root, id)));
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
        // One that needs a newer Portix is listed as broken, with why, and never runs.
        match fs::read_to_string(e.path().join(MANIFEST)).map_err(|e| e.to_string()).and_then(|t| Manifest::parse(&t)).and_then(|m| m.fits(PORTIX).map(|_| m)) {
            Ok(m) if m.id != folder => broken.push(Broken { folder, error: format!("its manifest says it is \"{}\"", m.id) }),
            Ok(m) => {
                let icons = m
                    .views
                    .iter()
                    .filter_map(|v| Some((v.id.clone(), read_file(&e.path().join(v.icon.as_ref()?), portix_extension::package::MAX_ICON).ok()?)))
                    .collect();
                ok.push(Installed { enabled: s.get(&m.id).copied().unwrap_or(false), size: dir_size(&e.path()), manifest: m, icons })
            }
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

    #[test]
    fn secrets_are_kept_listed_by_key_and_gone_on_uninstall() {
        let root = dir("secrets").join("extensions");
        fs::create_dir_all(root.join("api")).unwrap();
        let data = data_file(&root, "api");
        assert_eq!(secret_get(&data, "token"), Ok(None));
        secret_set(&data, "token", "s3cret").unwrap();
        secret_set(&data, "token", "s3cret2").unwrap();
        secret_set(&data, "c/x", "y").unwrap();
        assert_eq!(secret_get(&data, "token"), Ok(Some("s3cret2".into())));
        assert_eq!(secret_keys(&data), ["token", "c/x"]);
        assert!(!fs::read_to_string(secret_keys_file(&data)).unwrap().contains("s3cret"), "the list holds names, never secrets");
        assert!(secret_set(&data, "", "v").is_err() && secret_set(&data, "a\nb", "v").is_err());
        secret_remove(&data, "c/x").unwrap();
        assert_eq!(secret_keys(&data), ["token"]);
        uninstall(&root, "api").unwrap();
        assert_eq!(secret_get(&data, "token"), Ok(None));
        assert!(!secret_keys_file(&data).exists());
    }

    #[cfg(unix)]
    #[test]
    fn folders_reach_only_home_and_chosen_folders_and_outlive_uninstall() {
        let base = dir("folders");
        let root = base.join("extensions");
        fs::create_dir_all(root.join("api")).unwrap();
        let data = data_file(&root, "api");
        let (mine, other) = (base.join("mine"), base.join("other"));
        fs::create_dir_all(&mine).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("x.json"), "no").unwrap();
        std::os::unix::fs::symlink(&other, mine.join("out")).unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();

        assert!(folder_read(&data, &s(&mine.join("a.json"))).is_err(), "not chosen yet");
        folder_allow(&data, &mine).unwrap();
        let mine = fs::canonicalize(&mine).unwrap();
        folder_write(&data, &s(&mine.join("Col/sub/a.json")), "{}").unwrap();
        assert_eq!(folder_read(&data, &s(&mine.join("Col/sub/a.json"))), Ok(Some("{}".into())));
        assert_eq!(folder_read(&data, &s(&mine.join("none.json"))), Ok(None));
        assert_eq!(folder_list(&data, &s(&mine)), Ok(Some(vec![("Col".into(), true), ("out".into(), false)])));
        assert!(folder_read(&data, &s(&mine.join("out/x.json"))).is_err(), "a link out is refused");
        assert!(folder_write(&data, &s(&mine.join("out/y.json")), "x").is_err());
        assert!(folder_read(&data, &format!("{}/../other/x.json", s(&mine))).is_err(), "no ..");
        assert!(folder_remove(&data, &s(&mine)).is_err(), "never the chosen folder");
        folder_remove(&data, &s(&mine.join("Col"))).unwrap();
        assert!(!mine.join("Col").exists());

        let home = folders_home(&data).unwrap();
        folder_write(&data, &s(&home.join("C/collection.json")), "{}").unwrap();
        uninstall(&root, "api").unwrap();
        assert!(mine.exists() && other.join("x.json").exists(), "the user's folders stay");
        assert!(!home.exists() && !folders_file(&data).exists());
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
    fn picked_folder_looks_one_level_down() {
        let d = dir("picked-one-level");
        let make = |p: &Path| {
            fs::create_dir_all(p).unwrap();
            fs::write(p.join(MANIFEST), "id = \"aa\"\nname = \"A\"\nversion = \"0.1.0\"\nschema_version = 1\n").unwrap();
        };
        let none = read_picked(&d).err().unwrap();
        assert!(none.text.contains("none of its folders has one") && none.choices.is_empty());
        make(&d.join("one"));
        assert_eq!(read_picked(&d).ok().unwrap().manifest.id, "aa");
        make(&d.join("two"));
        fs::create_dir_all(d.join("empty")).unwrap();
        assert_eq!(read_picked(&d).err().unwrap().choices, vec![d.join("one"), d.join("two")]);
        assert_eq!(read_picked(&d.join("one")).ok().unwrap().manifest.id, "aa");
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
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o777, 0o700);
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn broken_folders_are_reported() {
        let root = dir("broken");
        fs::create_dir_all(root.join("junk")).unwrap();
        fs::write(root.join("junk").join(MANIFEST), "not toml [").unwrap();
        fs::create_dir_all(root.join("liar")).unwrap();
        fs::write(root.join("liar").join(MANIFEST), "id = \"other\"\nname = \"o\"\nversion = \"1.0.0\"\nschema_version = 1\n").unwrap();
        fs::create_dir_all(root.join("later")).unwrap();
        fs::write(root.join("later").join(MANIFEST), "id = \"later\"\nname = \"Later\"\nversion = \"1.0.0\"\nschema_version = 1\nmin_portix = \"999.0.0\"\n").unwrap();
        let (ok, broken) = list(&root);
        assert!(ok.is_empty());
        assert_eq!(broken.len(), 3);
        assert!(broken.iter().any(|b| b.folder == "later" && b.error.contains("needs Portix 999.0.0 or later")), "too new for this Portix: listed, never run");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn settings_stay_until_uninstall_and_are_capped() {
        let d = std::env::temp_dir().join(format!("portix-ext-data-{}", std::process::id()));
        let root = d.join("extensions");
        let file = data_file(&root, "kubernetes");
        assert_eq!(file, d.join("extension-data/kubernetes.json"));
        assert_eq!(storage_get(&file, "files"), None);
        storage_set(&file, "files", "[\"a.yaml\"]").unwrap();
        assert_eq!(storage_get(&file, "files").as_deref(), Some("[\"a.yaml\"]"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "this user only");
        }
        assert!(storage_set(&file, "big", &"x".repeat(STORAGE_MAX)).is_err());
        assert!(storage_set(&file, "", "x").is_err());
        assert!(storage_set(&file, "a\nb", "x").is_err());
        storage_set(&file, "files", "").unwrap();
        assert_eq!(storage_get(&file, "files"), None, "an empty value removes the key");
        storage_set(&file, "files", "x").unwrap();
        let dir = files_dir(&file);
        assert_eq!(dir, d.join("extension-data/kubernetes"));
        let written = file_write(&dir, "rancher-c-m-1.yaml", "apiVersion: v1").unwrap();
        assert_eq!(fs::read_to_string(&written).unwrap(), "apiVersion: v1");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&written).unwrap().permissions().mode() & 0o777, 0o600);
        }
        file_write(&dir, "rancher-c-m-1.yaml", "apiVersion: v2").unwrap();
        assert_eq!(fs::read_to_string(&written).unwrap(), "apiVersion: v2", "writing again replaces it");
        for bad in ["../x", ".hidden", "a/b", "", "a b"] {
            assert!(file_write(&dir, bad, "x").is_err(), "{bad:?}");
        }
        assert!(file_write(&dir, "big", &"x".repeat(FILE_MAX + 1)).is_err());
        assert_eq!(file_read(&dir, "missing.yaml").unwrap(), None);
        assert!(file_read(&dir, "../x").is_err());
        file_remove(&dir, "missing.yaml").unwrap();
        uninstall(&root, "kubernetes").unwrap();
        assert!(!file.exists(), "uninstall removes the settings");
        assert!(!dir.exists(), "and the files");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_a_chosen_file_is_picked_and_uninstall_forgets_it() {
        let root = dir("picked").join("extensions");
        let data = data_file(&root, "api");
        let chosen = Path::new("/somewhere/a.bin");
        assert!(!picked(&data, chosen));
        pick_allow(&data, chosen).unwrap();
        pick_allow(&data, chosen).unwrap();
        assert!(picked(&data, chosen) && !picked(&data, Path::new("/somewhere/b.bin")));
        let _ = uninstall(&root, "api");
        assert!(!picked(&data, chosen));
    }
}
