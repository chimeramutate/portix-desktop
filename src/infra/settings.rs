//! `settings.json` beside `profiles.json`: app-wide choices, under the keys
//! the Flutter app uses. Keys this app does not know are kept as they are.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{Map, Value};

use crate::infra::ssh::store::write_atomic;

pub const TERMINAL_THEME: &str = "general.terminal_theme";
/// Desktop only: the terminal background's opacity, "0.3" to "1".
pub const TERMINAL_OPACITY: &str = "general.terminal_opacity";
/// Desktop only, macOS: Option+key sends Meta ("true", the default) or the
/// character Option composes ("false").
pub const OPTION_AS_META: &str = "general.option_as_meta";
/// Desktop only: color log levels (ERROR, WARN) in terminals, "true" (the
/// default) or "false".
pub const LOG_COLORS: &str = "general.log_colors";
/// Desktop only: profiles as "gallery" cards or a "list".
pub const PROFILE_VIEW: &str = "general.profile_view";
/// Desktop only: the whole window's zoom, "1" being as the system draws it.
pub const UI_ZOOM: &str = "general.ui_zoom";
/// Desktop only: "dark" (the default), "light" or "system".
pub const APPEARANCE: &str = "general.appearance";

/// Seconds, for every profile: reaching the server, signing in, one SFTP command.
pub const SSH_TIMEOUTS: [(&str, u64); 3] = [("ssh.connect_timeout", 15), ("ssh.auth_timeout", 15), ("sftp.command_timeout", 10)];
static ACTIVE_SSH_TIMEOUTS: Mutex<[u64; 3]> = Mutex::new([15, 15, 10]);

/// The saved timeouts, each its default when missing or not a whole number above 0.
pub fn ssh_timeouts(path: &Path) -> [u64; 3] {
    SSH_TIMEOUTS.map(|(key, default)| get(path, key).and_then(|v| v.parse().ok()).filter(|&v| v > 0).unwrap_or(default))
}

/// Applies the saved limits to new connections and SFTP commands.
pub fn apply_ssh_timeouts(timeouts: [u64; 3]) {
    let [connect, auth, sftp] = timeouts.map(|seconds| seconds.max(1));
    *ACTIVE_SSH_TIMEOUTS.lock().unwrap() = [connect, auth, sftp];
    // portix-ssh keeps its own limits for reaching the server and signing in;
    // without this they stayed at 15 s whatever was set here.
    crate::infra::ssh::backend::ssh::set_timeouts(connect, auth, sftp);
}

pub fn active_ssh_timeouts() -> [u64; 3] {
    *ACTIVE_SSH_TIMEOUTS.lock().unwrap()
}

/// The settings file for the profiles file at `store`.
pub fn path(store: &Path) -> PathBuf {
    store.with_file_name("settings.json")
}

fn read(path: &Path) -> Result<Map<String, Value>, String> {
    match fs::read_to_string(path) {
        Ok(t) if t.trim().is_empty() => Ok(Map::new()),
        Ok(t) => match serde_json::from_str(&t) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err("settings.json is not an object".into()),
            Err(e) => Err(e.to_string()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(e.to_string()),
    }
}

/// A missing or unreadable value is None; the caller uses its default.
pub fn get(path: &Path, key: &str) -> Option<String> {
    read(path).ok()?.get(key)?.as_str().map(String::from)
}

/// A broken file is reported, never overwritten.
pub fn set(path: &Path, key: &str, value: &str) -> Result<(), String> {
    let mut map = read(path)?;
    map.insert(key.into(), value.into());
    write_atomic(path, &map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("portix-settings-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.join("settings.json")
    }

    #[test]
    fn set_keeps_other_keys() {
        let p = tmp("keep");
        assert_eq!(get(&p, TERMINAL_THEME), None);
        fs::write(&p, r#"{"general.terminal_font": "Fira Code"}"#).unwrap();
        set(&p, TERMINAL_THEME, "Dracula").unwrap();
        assert_eq!(get(&p, TERMINAL_THEME).as_deref(), Some("Dracula"));
        assert_eq!(get(&p, "general.terminal_font").as_deref(), Some("Fira Code"));
    }

    #[test]
    fn timeouts_fall_back_to_defaults() {
        let p = tmp("timeouts");
        fs::write(&p, r#"{"ssh.connect_timeout": "30", "ssh.auth_timeout": "0"}"#).unwrap();
        assert_eq!(ssh_timeouts(&p), [30, 15, 10]);
    }

    #[test]
    fn broken_file_is_left_alone() {
        let p = tmp("broken");
        fs::write(&p, "[1,2]").unwrap();
        assert!(set(&p, TERMINAL_THEME, "Nord").is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "[1,2]");
        assert_eq!(get(&p, TERMINAL_THEME), None);
    }
}
