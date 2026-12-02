//! Read-modify-write of `profiles.json` on raw JSON, so fields the desktop
//! app does not edit survive untouched.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde_json::Value;

use crate::domain::ssh::profiles::{Fields, Profile};


#[derive(Debug, PartialEq)]
pub enum Saved {
    Updated,
    Recreated,
}

const NO_ID: &str = "This profile has no unique id, so it cannot be edited here.";

pub fn read_raw(path: &Path) -> Result<Vec<Value>, String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(a)) => Ok(a),
        Ok(_) => Err("profiles.json is not a list".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Index of the one element whose "id" is `id`; None when absent.
fn find(list: &[Value], id: &str) -> Result<Option<usize>, String> {
    if id.is_empty() {
        return Err(NO_ID.into());
    }
    let mut hits = list.iter().enumerate().filter(|(_, v)| v.get("id").and_then(Value::as_str) == Some(id));
    let first = hits.next().map(|(i, _)| i);
    if hits.next().is_some() {
        return Err(NO_ID.into());
    }
    Ok(first)
}

/// A whole new object: Flutter's own load defaults fill what the caller left out.
fn fresh(id: &str, mut fields: Fields) -> Value {
    fields.insert("id".into(), id.into());
    fields.insert("status".into(), "offline".into());
    fields.insert("defaultPath".into(), "".into());
    fields.entry("lastUsedLabel").or_insert("recently".into());
    fields.entry("osIconAsset").or_insert("".into());
    Value::Object(fields)
}

/// Edits the object `id` with `changes`; when it is gone, recreates it from `full`.
pub fn upsert(list: &mut Vec<Value>, id: &str, changes: Fields, full: Fields) -> Result<Saved, String> {
    match find(list, id)? {
        Some(i) => {
            if let Some(obj) = list[i].as_object_mut() {
                obj.extend(changes);
                obj.insert("status".into(), "offline".into());
            }
            Ok(Saved::Updated)
        }
        None => {
            list.insert(0, fresh(id, full));
            Ok(Saved::Recreated)
        }
    }
}

pub fn insert_new(list: &mut Vec<Value>, changes: Fields, now_micros: u128) -> String {
    let id = format!("profile-{now_micros}");
    list.insert(0, fresh(&id, changes));
    id
}

pub fn remove(list: &mut Vec<Value>, id: &str) -> Result<(), String> {
    if let Some(i) = find(list, id)? {
        list.remove(i);
    }
    Ok(())
}

/// Sets one field of profile `id` in the file; a profile that is gone is left alone.
pub fn set_field(path: &Path, id: &str, key: &str, value: &str) -> Result<(), String> {
    let mut list = read_raw(path)?;
    let Some(i) = find(&list, id)? else { return Ok(()) };
    if let Some(obj) = list[i].as_object_mut() {
        obj.insert(key.into(), value.into());
    }
    write_atomic(path, &list)
}

pub fn write_atomic<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    // Hosts and user names are nobody else's business: this user only, from the first byte.
    let _ = fs::remove_file(&tmp);
    let done = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all()))
        .and_then(|_| fs::rename(&tmp, path));
    if let Err(e) = done {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Adds imported profiles after the ones here; the list as it now reads.
pub fn append(path: &Path, new: Vec<serde_json::Map<String, Value>>) -> Result<Vec<Profile>, String> {
    let mut list = read_raw(path)?;
    list.extend(new.into_iter().map(Value::Object));
    write_atomic(path, &list)?;
    load_profiles(path)
}

/// Now in UTC, `2026-12-02T10:04:05Z`, for an export's `exportedAt`.
pub fn utc_now() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as libc::time_t;
    // SAFETY: gmtime_r writes only into `tm`, which outlives the call.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::gmtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

/// A missing file means no profiles yet; any other failure is reported, not
/// swallowed, so a broken file never looks like an empty one.
pub fn load_profiles(path: &Path) -> Result<Vec<Profile>, String> {
    match fs::read_to_string(path) {
        Ok(json) => serde_json::from_str(&json).map_err(|e| e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("portix-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn fields(v: Value) -> Fields {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn read_raw_missing_is_empty_and_object_is_error() {
        let d = dir("read");
        let p = d.join("profiles.json");
        assert_eq!(read_raw(&p), Ok(vec![]));
        fs::write(&p, r#"{"a":1}"#).unwrap();
        assert_eq!(read_raw(&p), Err("profiles.json is not a list".into()));
    }

    #[test]
    fn edit_keeps_unknown_and_untouched_keys() {
        let mut list = vec![
            json!({"id":"a","name":"A","osIconAsset":"x","extra":{"k":[1]}}),
            json!({"id":"b","name":"B","weird":true}),
        ];
        let r = upsert(&mut list, "a", fields(json!({"name":"A2"})), Fields::new()).unwrap();
        assert_eq!(r, Saved::Updated);
        assert_eq!(list[0], json!({"id":"a","name":"A2","osIconAsset":"x","extra":{"k":[1]},"status":"offline"}));
        assert_eq!(list[1], json!({"id":"b","name":"B","weird":true}));
    }

    #[test]
    fn edit_applies_to_fresh_file_contents() {
        let d = dir("fresh");
        let p = d.join("profiles.json");
        write_atomic(&p, &[json!({"id":"a","name":"A"}), json!({"id":"b"})]).unwrap();
        write_atomic(&p, &[json!({"id":"a","name":"A"}), json!({"id":"b"}), json!({"id":"c"})]).unwrap();
        let mut list = read_raw(&p).unwrap();
        upsert(&mut list, "a", fields(json!({"name":"A2"})), Fields::new()).unwrap();
        write_atomic(&p, &list).unwrap();
        let back = read_raw(&p).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[2]["id"], "c");
        assert_eq!(back[0]["name"], "A2");
    }

    #[test]
    fn missing_id_is_recreated() {
        let mut list = vec![json!({"id":"a"})];
        let full = fields(json!({"name":"Z","host":"h","port":22}));
        let r = upsert(&mut list, "z", fields(json!({"name":"Z"})), full).unwrap();
        assert_eq!(r, Saved::Recreated);
        assert_eq!(list[0]["id"], "z");
        assert_eq!(list[0]["name"], "Z");
        assert_eq!(list[0]["status"], "offline");
        assert_eq!(list[0]["defaultPath"], "");
        assert_eq!(list[0]["host"], "h");
        assert_eq!(list[0]["lastUsedLabel"], "recently");
        assert_eq!(list[0]["osIconAsset"], "");
    }

    #[test]
    fn empty_or_duplicate_id_is_refused() {
        let msg = "This profile has no unique id, so it cannot be edited here.";
        let mut list = vec![json!({"id":""}), json!({"id":"d"}), json!({"id":"d"})];
        for id in ["", "d"] {
            assert_eq!(upsert(&mut list, id, Fields::new(), Fields::new()), Err(msg.into()));
            assert_eq!(remove(&mut list, id), Err(msg.into()));
        }
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn remove_missing_is_ok_and_present_is_removed() {
        let mut list = vec![json!({"id":"a"}), json!({"id":"b"})];
        remove(&mut list, "nope").unwrap();
        remove(&mut list, "a").unwrap();
        assert_eq!(list, vec![json!({"id":"b"})]);
    }

    #[test]
    fn insert_new_goes_first_with_flutter_id() {
        let mut list = vec![json!({"id":"a"})];
        let id = insert_new(&mut list, fields(json!({"name":"N"})), 1700);
        assert_eq!(id, "profile-1700");
        assert_eq!(list[0]["id"], "profile-1700");
        assert_eq!(list[0]["status"], "offline");
        assert_eq!(list[0]["defaultPath"], "");
        assert_eq!(list[0]["lastUsedLabel"], "recently");
        assert_eq!(list[0]["osIconAsset"], "");
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn set_field_changes_one_key_only() {
        let d = dir("set");
        let p = d.join("profiles.json");
        write_atomic(&p, &[json!({"id":"a","name":"A","extra":1}), json!({"id":"b"})]).unwrap();
        set_field(&p, "a", "osIconAsset", "x.svg").unwrap();
        set_field(&p, "gone", "osIconAsset", "y.svg").unwrap();
        let back = read_raw(&p).unwrap();
        assert_eq!(back[0], json!({"id":"a","name":"A","extra":1,"osIconAsset":"x.svg"}));
        assert_eq!(back[1], json!({"id":"b"}));
    }

    #[test]
    fn write_is_pretty_two_space() {
        let d = dir("pretty");
        let p = d.join("sub").join("profiles.json");
        write_atomic(&p, &[json!({"id":"a"})]).unwrap();
        assert!(fs::read_to_string(&p).unwrap().starts_with("[\n  {"));
        assert!(!d.join("sub").join("profiles.json.tmp").exists());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600, "this user only");
        assert!(utc_now().ends_with('Z') && utc_now().len() == 20);
    }

    #[test]
    fn failed_write_keeps_old_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("ro");
        let p = d.join("profiles.json");
        write_atomic(&p, &[json!({"id":"old"})]).unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o555)).unwrap();
        let r = write_atomic(&p, &[json!({"id":"new"})]);
        fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(r.is_err());
        assert_eq!(read_raw(&p).unwrap()[0]["id"], "old");
    }
    #[test]
    fn load_handles_missing_valid_and_broken_files() {
        let path = std::env::temp_dir().join(format!("portix-ui-{}.json", std::process::id()));

        let _ = fs::remove_file(&path);
        assert!(load_profiles(&path).unwrap().is_empty());

        fs::write(&path, r#"[{"id":"a","name":"Prod","host":"10.0.0.1","port":22}]"#).unwrap();
        let profiles = load_profiles(&path).unwrap();
        assert_eq!(profiles[0].name, "Prod");

        fs::write(&path, "{not json").unwrap();
        assert!(load_profiles(&path).is_err());

        fs::remove_file(&path).unwrap();
    }
    #[test]
    fn loads_real_shape() {
        let path = std::env::temp_dir().join(format!("portix-shape-{}.json", std::process::id()));
        fs::write(
            &path,
            r#"[{"id":"a","name":"N","group":"G","color":"blue","host":"10.0.0.1","port":22,
            "username":"ops","authMethod":"key","credentialLabel":"x","jumpProfileId":null,
            "forwardAgent":false,"terminalFontSize":13.5,"defaultPath":"/","startupCommand":"",
            "tags":["t"],"status":"ok"},
            {"id":"b","name":"M","jumpProfileId":"a"}]"#,
        )
        .unwrap();
        let p = load_profiles(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].port, Some(22));
        assert_eq!(p[0].key_path(), Some("x"));
        assert_eq!(p[0].terminal_font_size, Some(13.5));
        assert_eq!(p[1].jump_profile_id.as_deref(), Some("a"));
    }
}
