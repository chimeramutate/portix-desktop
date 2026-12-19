//! `~/.portix/tunnels.json`: the saved port forwards. No secrets: a tunnel
//! signs in the way its profile does.

use std::path::{Path, PathBuf};

use crate::domain::tunnels::Rule;
use crate::infra::ssh::store;

fn path(home: &Path) -> PathBuf {
    home.join(".portix/tunnels.json")
}

/// A missing file is no tunnels; a broken one is an error, never an empty list.
pub fn load(home: &Path) -> Result<Vec<Rule>, String> {
    match std::fs::read_to_string(path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| "tunnels.json is damaged and cannot be read.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read tunnels.json ({}).", e.kind())),
    }
}

pub fn save(home: &Path, rules: &[Rule]) -> Result<(), String> {
    let p = path(home);
    if let Some(dir) = p.parent() {
        crate::infra::extensions::ensure(dir)?;
    }
    store::write_atomic(&p, rules)
}

pub fn new_id() -> String {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    format!("tunnel-{micros}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_broken_file() {
        let home = std::env::temp_dir().join(format!("portix-tunnels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(load(&home), Ok(Vec::new()));
        let r = Rule { id: new_id(), name: "DB".into(), profile_id: "p".into(), kind: Default::default(), listen_port: 5432, host: "db".into(), service_port: 5432 };
        save(&home, &[r.clone()]).unwrap();
        assert_eq!(load(&home), Ok(vec![r]));
        std::fs::write(path(&home), "{nope").unwrap();
        assert_eq!(load(&home), Err("tunnels.json is damaged and cannot be read.".into()));
        let _ = std::fs::remove_dir_all(&home);
    }
}
