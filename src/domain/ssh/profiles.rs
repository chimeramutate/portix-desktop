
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
#[derive(Debug, Deserialize, Clone, Default)]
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
    pub jump_profile_id: Option<String>,
    #[serde(default)]
    pub forward_agent: bool,
    #[serde(default)]
    pub terminal_font_size: Option<f32>,
    /// Terminal color scheme by name; empty follows the app's theme.
    #[serde(default)]
    pub terminal_theme: String,
    /// Where the remote Files pane starts; empty means the login folder.
    #[serde(default, rename = "defaultPath")]
    pub default_path: String,
    /// The OS logo the Flutter app picked after connecting, e.g.
    /// `assets/icons/os/ubuntu-linux.svg`; empty until then.
    #[serde(default)]
    pub os_icon_asset: String,
    /// Extensions the user allowed to run their commands on this server.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub extensions: Vec<String>,
    /// The Flutter app's switch for its Kubernetes page.
    #[serde(default)]
    pub runs_kubernetes: bool,
    /// Set for an S3 or WebDAV connection from storage.json shown in the
    /// list; never read from or written to profiles.json.
    #[serde(skip)]
    pub storage: Option<crate::domain::storage::Kind>,
}

/// Raw profile fields, as written to profiles.json.
pub type Fields = serde_json::Map<String, serde_json::Value>;

pub const SAVED_PASSWORD: &str = "Saved password";

/// The id of the extension the Flutter app's `runsKubernetes` switch stands for.
pub const KUBERNETES: &str = "kubernetes";

impl Profile {
    /// The key path for SshKey (empty credentialLabel = agent); None for Password.
    pub fn key_path(&self) -> Option<&str> {
        (self.auth_method == AuthMethod::SshKey && !self.credential_label.is_empty())
            .then_some(self.credential_label.as_str())
    }

    /// Whether the user allowed extension `id` to use this server; the
    /// Flutter app's Kubernetes switch counts for the Kubernetes extension.
    pub fn allows_extension(&self, id: &str) -> bool {
        self.extensions.iter().any(|e| e == id) || (self.runs_kubernetes && id == KUBERNETES)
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

#[cfg(test)]
mod tests {
    use super::*;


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

}
