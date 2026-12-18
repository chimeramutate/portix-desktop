//! Saved credentials: what an entry holds besides its secret, and the rules
//! for a valid one. The secret itself never lives here.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Kind {
    Password { #[serde(default)] username: String },
    #[serde(rename_all = "camelCase")]
    SshKey { key_path: String },
    #[serde(rename_all = "camelCase")]
    AccessKey { key_id: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(default)]
    pub note: String,
}

pub const MAX_NAME: usize = 60;

/// A user-facing message for the first problem with `entry`; `others` are the
/// other saved entries (the one being edited left out).
pub fn validate(entry: &Entry, others: &[Entry]) -> Result<(), String> {
    let name = entry.name.trim();
    if name.is_empty() {
        return Err("Name is required.".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("Name must be {MAX_NAME} characters or fewer."));
    }
    if others.iter().any(|o| o.id != entry.id && o.name.trim().to_lowercase() == name.to_lowercase()) {
        return Err("Another credential already has this name.".into());
    }
    match &entry.kind {
        Kind::Password { .. } => {}
        Kind::SshKey { key_path } if key_path.trim().is_empty() => return Err("Key file is required.".into()),
        Kind::AccessKey { key_id } if key_id.trim().is_empty() => return Err("Access key ID is required.".into()),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, kind: Kind) -> Entry {
        Entry { id: id.into(), name: name.into(), kind, note: String::new() }
    }

    fn pw(id: &str, name: &str) -> Entry {
        entry(id, name, Kind::Password { username: String::new() })
    }

    #[test]
    fn json_round_trip_uses_camel_case_tags() {
        let e = entry("a", "Prod", Kind::SshKey { key_path: "~/.ssh/id".into() });
        let text = serde_json::to_string(&e).unwrap();
        assert!(text.contains(r#""kind":"sshKey""#) && text.contains(r#""keyPath""#), "{text}");
        assert_eq!(serde_json::from_str::<Entry>(&text).unwrap(), e);
        let k = entry("b", "S3", Kind::AccessKey { key_id: "AK".into() });
        assert_eq!(serde_json::from_str::<Entry>(&serde_json::to_string(&k).unwrap()).unwrap(), k);
    }

    #[test]
    fn unknown_kind_is_rejected() {
        assert!(serde_json::from_str::<Entry>(r#"{"id":"a","name":"n","kind":"token","note":""}"#).is_err());
    }

    #[test]
    fn validation_messages() {
        assert_eq!(validate(&pw("a", " "), &[]), Err("Name is required.".into()));
        assert!(validate(&pw("a", &"x".repeat(61)), &[]).unwrap_err().contains("60"));
        assert_eq!(validate(&pw("b", "PROD"), &[pw("a", "prod")]), Err("Another credential already has this name.".into()));
        assert!(validate(&pw("a", "prod"), &[pw("a", "prod")]).is_ok());
        assert!(validate(&pw("a", "ok"), &[]).is_ok());
        assert_eq!(validate(&entry("a", "k", Kind::SshKey { key_path: " ".into() }), &[]), Err("Key file is required.".into()));
        assert_eq!(validate(&entry("a", "k", Kind::AccessKey { key_id: "".into() }), &[]), Err("Access key ID is required.".into()));
    }
}
