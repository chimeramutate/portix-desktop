use std::{fs, io, path::Path};

use serde::Deserialize;

#[derive(Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub enum AuthMethod {
    Password,
    /// The Flutter app writes `"key"`.
    #[serde(alias = "key")]
    #[default]
    SshKey,
}

/// The slice of a saved SSH profile the UI shows. The file is shared with the
/// Flutter app (`~/.portix/profiles.json`), so unknown fields are ignored.
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "default_group")]
    pub group: String,
    /// Profile color name (`green`, `cyan`, `blue`, `pink`, `amber`).
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub host: String,
    /// `u32` so one out-of-range port fails only that profile in `ssh.rs`,
    /// not the load of the whole file.
    #[serde(default)]
    pub port: Option<u32>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub auth_method: AuthMethod,
    /// SshKey: the key path (empty = ssh-agent). Password: `SAVED_PASSWORD` or empty.
    #[serde(default)]
    pub credential_label: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub startup_command: String,
    #[serde(default)]
    pub runs_kubernetes: bool,
    #[serde(default)]
    pub jump_profile_id: Option<String>,
    #[serde(default)]
    pub forward_agent: bool,
    #[serde(default)]
    pub terminal_font_size: Option<f32>,
    /// Where the remote Files pane starts; empty means the login folder.
    #[serde(default, rename = "defaultPath")]
    pub default_path: String,
    /// The OS logo the Flutter app picked after connecting, e.g.
    /// `assets/icons/os/ubuntu-linux.svg`; empty until then.
    #[serde(default)]
    pub os_icon_asset: String,
}

pub const SAVED_PASSWORD: &str = "Saved password";

impl Profile {
    /// The key path for SshKey (empty credentialLabel = agent); None for Password.
    pub fn key_path(&self) -> Option<&str> {
        (self.auth_method == AuthMethod::SshKey && !self.credential_label.is_empty())
            .then_some(self.credential_label.as_str())
    }

    pub fn has_saved_password(&self) -> bool {
        self.credential_label == SAVED_PASSWORD
    }
}

/// Flutter writes `"tags": null` for some profiles.
fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

/// The Flutter app's default group.
fn default_group() -> String {
    "Production".into()
}

/// A missing file means no profiles yet; any other failure is reported, not
/// swallowed, so a broken file never looks like an empty one.
pub fn load(path: &Path) -> Result<Vec<Profile>, String> {
    match fs::read_to_string(path) {
        Ok(json) => serde_json::from_str(&json).map_err(|e| e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_handles_missing_valid_and_broken_files() {
        let path = std::env::temp_dir().join(format!("portix-ui-{}.json", std::process::id()));

        let _ = fs::remove_file(&path);
        assert!(load(&path).unwrap().is_empty());

        fs::write(&path, r#"[{"id":"a","name":"Prod","host":"10.0.0.1","port":22}]"#).unwrap();
        let profiles = load(&path).unwrap();
        assert_eq!(profiles[0].name, "Prod");

        fs::write(&path, "{not json").unwrap();
        assert!(load(&path).is_err());

        fs::remove_file(&path).unwrap();
    }

    fn parse(json: &str) -> Profile {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn auth_method_defaults_to_ssh_key() {
        let p = parse(r#"{"name":"n"}"#);
        assert_eq!(p.auth_method, AuthMethod::SshKey);
        assert_eq!(p.key_path(), None);
    }

    #[test]
    fn key_path_comes_from_credential_label() {
        let p = parse(r#"{"name":"n","authMethod":"sshKey","credentialLabel":"~/.ssh/id_ed25519"}"#);
        assert_eq!(p.key_path(), Some("~/.ssh/id_ed25519"));
        let p = parse(r#"{"name":"n","authMethod":"sshKey","credentialLabel":""}"#);
        assert_eq!(p.key_path(), None);
        let p = parse(r#"{"name":"n","authMethod":"password","credentialLabel":"Saved password"}"#);
        assert_eq!(p.key_path(), None);
        assert!(p.has_saved_password());
    }

    #[test]
    fn tags_null_or_missing_is_empty() {
        assert_eq!(parse(r#"{"name":"n","tags":null}"#).tags, Vec::<String>::new());
        assert_eq!(parse(r#"{"name":"n"}"#).tags, Vec::<String>::new());
        assert_eq!(parse(r#"{"name":"n","tags":["a"]}"#).tags, vec!["a"]);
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
        let p = load(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].port, Some(22));
        assert_eq!(p[0].key_path(), Some("x"));
        assert_eq!(p[0].terminal_font_size, Some(13.5));
        assert_eq!(p[1].jump_profile_id.as_deref(), Some("a"));
    }
}
