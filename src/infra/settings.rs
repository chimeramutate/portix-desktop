//! `settings.json` beside `profiles.json`: app-wide choices, under the keys
//! the Flutter app uses. Keys this app does not know are kept as they are.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::infra::ssh::store::write_atomic;

pub const TERMINAL_THEME: &str = "general.terminal_theme";
/// Desktop only: the terminal background's opacity, "0.3" to "1".
pub const TERMINAL_OPACITY: &str = "general.terminal_opacity";
/// Desktop only, macOS: Option+key sends Meta ("true", the default) or the
/// character Option composes ("false").
pub const OPTION_AS_META: &str = "general.option_as_meta";
/// Desktop only: profiles as "gallery" cards or a "list".
pub const PROFILE_VIEW: &str = "general.profile_view";
/// Desktop only: the whole window's zoom, "1" being as the system draws it.
pub const UI_ZOOM: &str = "general.ui_zoom";
/// Desktop only: "dark" (the default), "light" or "system".
pub const APPEARANCE: &str = "general.appearance";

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
    fn broken_file_is_left_alone() {
        let p = tmp("broken");
        fs::write(&p, "[1,2]").unwrap();
        assert!(set(&p, TERMINAL_THEME, "Nord").is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "[1,2]");
        assert_eq!(get(&p, TERMINAL_THEME), None);
    }
}
