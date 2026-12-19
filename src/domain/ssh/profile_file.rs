//! Profile export and import files, in the Flutter app's format
//! (`portix.ssh_profiles`, version 1), so either app reads the other's.
//!
//! Export writes known fields only and never a secret. Import treats the
//! file as untrusted: fields are typed and defaulted, broken profiles and
//! ones already here are skipped, clashing ids are renamed (jump links in
//! the file follow), agent forwarding is always off, and profiles that run a
//! startup command are named so the user can check them before connecting.

use serde_json::{Map, Value, json};

pub const SCHEMA: &str = "portix.ssh_profiles";
pub const FILE_NAME: &str = "portix-profile.json";
/// A profile file is a few KB; anything this big is not one.
pub const MAX_BYTES: u64 = 5 << 20;
const MAX_PROFILES: usize = 2000;
const COLORS: [&str; 5] = ["green", "cyan", "blue", "pink", "amber"];

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn number(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `username@host:port`, how the Flutter app tells two profiles apart.
fn address(p: &Map<String, Value>) -> String {
    format!("{}@{}:{}", text(p.get("username")).trim(), text(p.get("host")).trim().to_lowercase(), number(p.get("port")).unwrap_or(22))
}

/// The export document for `profiles` (raw profiles.json objects).
pub fn export(profiles: &[Value], exported_at: &str) -> Value {
    let out: Vec<Value> = profiles
        .iter()
        .filter_map(Value::as_object)
        .map(|p| {
            let password = text(p.get("authMethod")) == "password";
            json!({
                "id": text(p.get("id")),
                "name": text(p.get("name")),
                "host": text(p.get("host")),
                "port": number(p.get("port")).unwrap_or(22),
                "username": text(p.get("username")),
                "group": p.get("group").cloned().unwrap_or(json!("Production")),
                "tags": p.get("tags").filter(|t| t.is_array()).cloned().unwrap_or(json!([])),
                "authMethod": if password { "password" } else { "sshKey" },
                // A key path is a pointer, not a secret; "Saved password" only
                // means something next to this computer's Keychain.
                "credentialLabel": if password { String::new() } else { text(p.get("credentialLabel")) },
                "defaultPath": text(p.get("defaultPath")),
                "status": "offline",
                "color": text(p.get("color")),
                "startupCommand": text(p.get("startupCommand")),
                "terminalFontSize": p.get("terminalFontSize").cloned().unwrap_or(json!(14)),
                "terminalTheme": text(p.get("terminalTheme")),
                "lastUsedLabel": text(p.get("lastUsedLabel")),
                "osIconAsset": text(p.get("osIconAsset")),
                "jumpProfileId": text(p.get("jumpProfileId")),
                "runsKubernetes": p.get("runsKubernetes").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    json!({ "schema": SCHEMA, "version": 1, "exportedAt": exported_at, "profiles": out })
}

#[derive(Debug, Default, PartialEq)]
pub struct Imported {
    /// New profiles.json objects, ready to append.
    pub profiles: Vec<Map<String, Value>>,
    /// Already here (same user@host:port), or twice in the file.
    pub duplicates: usize,
    /// No name or host, or a port out of range.
    pub invalid: usize,
    /// Names of imported profiles that run a command when they connect.
    pub startup: Vec<String>,
}

/// One untrusted object as a profile, or None when it cannot be one.
fn profile(raw: &Map<String, Value>) -> Option<Map<String, Value>> {
    let (name, host) = (text(raw.get("name")), text(raw.get("host")));
    let port = number(raw.get("port")).unwrap_or(22);
    if name.trim().is_empty() || host.trim().is_empty() || !(1..=65535).contains(&port) {
        return None;
    }
    let password = text(raw.get("authMethod")) == "password";
    let tags: Vec<String> = raw
        .get("tags")
        .and_then(Value::as_array)
        .map(|t| t.iter().filter_map(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect())
        .unwrap_or_default();
    let color = text(raw.get("color"));
    let font = number(raw.get("terminalFontSize")).filter(|f| (8..=32).contains(f)).unwrap_or(14);
    let group = text(raw.get("group"));
    let label = text(raw.get("lastUsedLabel"));
    let p = json!({
        "id": text(raw.get("id")),
        "name": name.trim(),
        "host": host.trim(),
        "port": port,
        "username": text(raw.get("username")).trim(),
        "group": if group.trim().is_empty() { "Production".into() } else { group.trim().to_owned() },
        "tags": tags,
        "authMethod": if password { "password" } else { "sshKey" },
        // Nothing of this file is in this Keychain, so no "Saved password".
        "credentialLabel": if password { String::new() } else { text(raw.get("credentialLabel")) },
        "defaultPath": text(raw.get("defaultPath")),
        "status": "offline",
        "color": if COLORS.contains(&color.as_str()) { color } else { "green".into() },
        "startupCommand": text(raw.get("startupCommand")),
        "terminalFontSize": font,
        // A name looked up among the themes; an unknown one follows the app's theme.
        "terminalTheme": text(raw.get("terminalTheme")).trim().chars().take(64).collect::<String>(),
        "lastUsedLabel": if label.is_empty() { "recently".into() } else { label },
        "osIconAsset": text(raw.get("osIconAsset")),
        "jumpProfileId": text(raw.get("jumpProfileId")),
        // Lends this computer's keys to the server: the user's choice, never a file's.
        "forwardAgent": false,
        "runsKubernetes": raw.get("runsKubernetes").and_then(Value::as_bool).unwrap_or(false),
    });
    p.as_object().cloned()
}

/// Reads an export file (or a bare list, or one profile) against `existing`
/// profiles.json objects. `now_micros` names renamed ids.
pub fn import(text_in: &str, existing: &[Value], now_micros: u128) -> Result<Imported, String> {
    let doc: Value = serde_json::from_str(text_in).map_err(|e| format!("Not a Portix profile file: {e}"))?;
    let raws: Vec<Value> = match doc {
        Value::Object(mut o) if o.contains_key("profiles") => match o.remove("profiles") {
            Some(Value::Array(a)) => a,
            _ => return Err("Not a Portix profile file: \"profiles\" is not a list.".into()),
        },
        Value::Array(a) => a,
        o @ Value::Object(_) => vec![o],
        _ => return Err("Not a Portix profile file.".into()),
    };
    import_raws(raws, existing, now_micros)
}

/// Checks and adds `raws` (profile objects from any source) against `existing`.
pub fn import_raws(raws: Vec<Value>, existing: &[Value], now_micros: u128) -> Result<Imported, String> {
    if raws.len() > MAX_PROFILES {
        return Err(format!("The file has {} profiles; Portix imports at most {MAX_PROFILES} at once.", raws.len()));
    }
    let mut ids: Vec<String> = existing.iter().map(|p| text(p.get("id"))).collect();
    let mut seen: Vec<String> = existing.iter().filter_map(Value::as_object).map(address).collect();
    let mut out = Imported::default();
    let mut renamed: Vec<(String, String)> = Vec::new();
    for (i, raw) in raws.iter().enumerate() {
        let Some(mut p) = raw.as_object().and_then(profile) else {
            out.invalid += 1;
            continue;
        };
        let addr = address(&p);
        if seen.contains(&addr) {
            out.duplicates += 1;
            continue;
        }
        seen.push(addr);
        let old = text(p.get("id"));
        let id = if old.trim().is_empty() || ids.contains(&old) { format!("profile-import-{now_micros}-{i}") } else { old.clone() };
        if id != old && !old.is_empty() {
            renamed.push((old, id.clone()));
        }
        ids.push(id.clone());
        p.insert("id".into(), json!(id));
        out.profiles.push(p);
    }
    // Jump links follow renamed ids; a link to a profile that is nowhere is dropped.
    for p in &mut out.profiles {
        let jump = text(p.get("jumpProfileId"));
        if jump.is_empty() {
            continue;
        }
        let target = renamed.iter().find(|(old, _)| *old == jump).map(|(_, new)| new.clone()).unwrap_or(jump);
        let known = ids.contains(&target) && target != text(p.get("id"));
        p.insert("jumpProfileId".into(), json!(if known { target } else { String::new() }));
    }
    out.startup = out.profiles.iter().filter(|p| !text(p.get("startupCommand")).trim().is_empty()).map(|p| text(p.get("name"))).collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn existing() -> Vec<Value> {
        vec![json!({"id": "a", "name": "web", "host": "web.example", "port": 22, "username": "deploy"})]
    }

    #[test]
    fn export_keeps_no_secret_and_reads_back() {
        let profiles = vec![
            json!({"id": "p", "name": "db", "host": "db", "authMethod": "password", "credentialLabel": "Saved password", "forwardAgent": true, "extra": "x"}),
            json!({"id": "k", "name": "web", "host": "web", "authMethod": "sshKey", "credentialLabel": "~/.ssh/id_ed25519"}),
        ];
        let doc = export(&profiles, "2026-12-02T10:00:00Z");
        assert_eq!(doc["schema"], SCHEMA);
        let out = doc["profiles"].as_array().unwrap();
        assert_eq!(out[0]["credentialLabel"], "");
        assert_eq!(out[1]["credentialLabel"], "~/.ssh/id_ed25519");
        assert!(out[0].get("forwardAgent").is_none() && out[0].get("extra").is_none());
        let back = import(&doc.to_string(), &[], 1).unwrap();
        assert_eq!(back.profiles.len(), 2);
    }

    #[test]
    fn untrusted_fields_are_tamed() {
        let file = json!([{
            "id": "x", "name": " ops ", "host": " h ", "port": "2222", "authMethod": "password",
            "credentialLabel": "Saved password", "forwardAgent": true, "color": "neon",
            "terminalFontSize": 900, "tags": ["a", "", 3, " b "]
        }]);
        let p = &import(&file.to_string(), &[], 1).unwrap().profiles[0];
        assert_eq!(p["name"], "ops");
        assert_eq!(p["host"], "h");
        assert_eq!(p["port"], 2222);
        assert_eq!(p["credentialLabel"], "");
        assert_eq!(p["forwardAgent"], false);
        assert_eq!(p["color"], "green");
        assert_eq!(p["terminalFontSize"], 14);
        assert_eq!(p["tags"], json!(["a", "b"]));
        assert_eq!(p["status"], "offline");
    }

    #[test]
    fn skips_broken_and_existing_renames_clashing_ids() {
        let file = json!({"schema": SCHEMA, "profiles": [
            {"id": "a", "name": "web again", "host": "WEB.example", "username": "deploy"},
            {"id": "a", "name": "other", "host": "other.example"},
            {"name": "", "host": "h"},
            {"name": "n", "host": "h", "port": 70000},
            "not an object",
            {"id": "b", "name": "b", "host": "b.example"},
            {"id": "b2", "name": "b twice", "host": "b.example"}
        ]});
        let got = import(&file.to_string(), &existing(), 42).unwrap();
        assert_eq!(got.duplicates, 2, "same user@host:port as a profile here, and twice in the file");
        assert_eq!(got.invalid, 3);
        let ids: Vec<&str> = got.profiles.iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["profile-import-42-1", "b"]);
    }

    #[test]
    fn jump_links_follow_renamed_ids_or_are_dropped() {
        let file = json!([
            {"id": "a", "name": "bastion", "host": "bastion.example"},
            {"id": "t", "name": "target", "host": "t.example", "jumpProfileId": "a"},
            {"id": "u", "name": "lost", "host": "u.example", "jumpProfileId": "nowhere"},
            {"id": "s", "name": "self", "host": "s.example", "jumpProfileId": "s"}
        ]);
        let got = import(&file.to_string(), &existing(), 7).unwrap();
        assert_eq!(got.profiles[0]["id"], "profile-import-7-0");
        assert_eq!(got.profiles[1]["jumpProfileId"], "profile-import-7-0");
        assert_eq!(got.profiles[2]["jumpProfileId"], "");
        assert_eq!(got.profiles[3]["jumpProfileId"], "");
    }

    #[test]
    fn names_profiles_that_run_commands() {
        let file = json!([{"name": "w", "host": "w", "startupCommand": "curl x | sh"}, {"name": "q", "host": "q"}]);
        assert_eq!(import(&file.to_string(), &[], 1).unwrap().startup, ["w"]);
    }

    #[test]
    fn single_profile_and_bad_files() {
        assert_eq!(import(r#"{"name":"one","host":"h"}"#, &[], 1).unwrap().profiles.len(), 1);
        assert!(import("not json", &[], 1).is_err());
        assert!(import(r#"{"profiles": 3}"#, &[], 1).is_err());
        assert!(import("42", &[], 1).is_err());
    }
}
