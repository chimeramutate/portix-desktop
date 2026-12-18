//! `~/.portix/vault.json` holds the credentials' names and fields; every
//! secret lives only in the OS secret store, under the entry's id.

use std::path::{Path, PathBuf};

use crate::domain::vault::Entry;
use crate::infra::ssh::{keychain, store};

const SERVICE: &str = "Portix Vault";

fn path(home: &Path) -> PathBuf {
    home.join(".portix/vault.json")
}

/// A missing file is an empty vault; a broken one is an error, never an empty vault.
pub fn load(home: &Path) -> Result<Vec<Entry>, String> {
    match std::fs::read_to_string(path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| "vault.json is damaged and cannot be read.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read vault.json ({}).", e.kind())),
    }
}

pub fn save(home: &Path, entries: &[Entry]) -> Result<(), String> {
    let p = path(home);
    if let Some(dir) = p.parent() {
        crate::infra::extensions::ensure(dir)?;
    }
    store::write_atomic(&p, entries)
}

pub fn new_id() -> String {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    format!("vault-{micros}")
}

pub fn secret(id: &str) -> Result<Option<String>, String> {
    keychain::read(SERVICE, id)
}

pub fn set_secret(id: &str, secret: &str) -> Result<(), String> {
    keychain::save(SERVICE, id, secret)
}

/// A missing secret is fine: there is nothing left to remove.
pub fn forget(id: &str) -> Result<(), String> {
    keychain::delete(SERVICE, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::vault::Kind;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("portix-vault-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn missing_file_is_empty_and_save_round_trips() {
        let home = dir("rt");
        assert_eq!(load(&home), Ok(Vec::new()));
        let e = Entry { id: new_id(), name: "Prod".into(), kind: Kind::Password { username: "root".into() }, note: "n".into() };
        save(&home, &[e.clone()]).unwrap();
        assert_eq!(load(&home), Ok(vec![e]));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(path(&home)), 0o600);
            assert_eq!(mode(home.join(".portix")), 0o700);
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn broken_file_is_an_error() {
        let home = dir("bad");
        std::fs::create_dir_all(home.join(".portix")).unwrap();
        std::fs::write(path(&home), "{nope").unwrap();
        assert_eq!(load(&home), Err("vault.json is damaged and cannot be read.".into()));
        let _ = std::fs::remove_dir_all(&home);
    }
}
