
use serde_json::{Value, json};

use crate::domain::ssh::connect;
use crate::domain::ssh::profiles::{AuthMethod, KUBERNETES, Profile, SAVED_PASSWORD};
use crate::domain::ssh::profiles::Fields;

/// Holds no secret: the password lives only in the TextInput.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Draft {
    pub name: String,
    pub group: String,
    pub tags: Vec<String>,
    pub color: String,
    pub host: String,
    pub port: String,
    pub username: String,
    pub auth: AuthMethod,
    pub key_path: String,
    /// "" = direct.
    pub jump_id: String,
    pub startup_command: String,
    pub font_size: String,
    pub forward_agent: bool,
    /// Extensions allowed to run their commands here, by id.
    pub extensions: Vec<String>,
    /// The Vault credential to sign in with; "" = the profile's own.
    pub vault_id: String,
}

fn num(n: f32) -> String {
    n.to_string() // 14.0 prints "14", 13.5 prints "13.5"
}

impl Draft {
    pub fn new_profile() -> Self {
        Self { color: "green".into(), port: "22".into(), font_size: "14".into(), ..Self::default() }
    }

    pub fn from_profile(p: &Profile) -> Self {
        Self {
            name: p.name.clone(),
            group: p.group.clone(),
            tags: p.tags.clone(),
            color: p.color.clone(),
            host: p.host.clone(),
            port: p.port.unwrap_or(22).to_string(),
            username: p.username.clone(),
            auth: p.auth_method,
            key_path: p.key_path().unwrap_or("").into(),
            jump_id: p.jump_profile_id.clone().unwrap_or_default(),
            startup_command: p.startup_command.clone(),
            font_size: num(p.terminal_font_size.unwrap_or(14.0)),
            forward_agent: p.forward_agent,
            extensions: p.extensions.iter().cloned().chain(p.allows_extension(KUBERNETES).then(|| KUBERNETES.to_owned())).fold(Vec::new(), |mut v, e| {
                if !v.contains(&e) {
                    v.push(e);
                }
                v
            }),
            vault_id: p.vault_id.clone().unwrap_or_default(),
        }
    }

    fn port_num(&self) -> Option<u16> {
        let t = self.port.trim();
        if t.is_empty() { Some(22) } else { t.parse().ok().filter(|p| *p != 0) }
    }

    fn font_num(&self) -> Option<f64> {
        let t = self.font_size.trim();
        if t.is_empty() { Some(14.0) } else { t.parse::<f64>().ok().filter(|f| (8.0..=32.0).contains(f)) }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.host.trim().is_empty() {
            return Err("Profile name and host are required.".into());
        }
        if !connect::valid_host(self.host.trim()) {
            return Err("Host must be a name or an IP address: letters, digits, dots, dashes, or an IPv6 address.".into());
        }
        if !self.username.trim().is_empty() && !connect::valid_user(self.username.trim()) {
            return Err("Username may use letters, digits, dots, dashes and underscores, up to 32.".into());
        }
        if self.port_num().is_none() {
            return Err("Port must be a number from 1 to 65535.".into());
        }
        if self.font_num().is_none() {
            return Err("Font size must be a number from 8 to 32.".into());
        }
        Ok(())
    }

    /// What the Host field lets in: a name, an IPv4 or an IPv6 address.
    pub fn host_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || ".-:".contains(c)
    }

    /// Every key but credentialLabel, as the Flutter app writes it.
    fn fields(&self) -> Vec<(&'static str, Value)> {
        let font = self.font_num().unwrap_or(14.0);
        let font = if font.fract() == 0.0 { json!(font as i64) } else { json!(font) };
        let group = if self.group.is_empty() { "Production" } else { &self.group };
        vec![
            ("name", json!(self.name)),
            ("group", json!(group)),
            ("tags", json!(self.tags)),
            ("color", json!(self.color)),
            ("host", json!(self.host.trim())),
            ("port", json!(self.port_num().unwrap_or(22))),
            ("username", json!(self.username)),
            ("authMethod", json!(if self.auth == AuthMethod::Password { "password" } else { "sshKey" })),
            ("jumpProfileId", json!(self.jump_id)),
            ("startupCommand", json!(self.startup_command)),
            ("terminalFontSize", font),
            ("forwardAgent", json!(self.forward_agent)),
        ]
    }

    fn label(&self, saved: bool) -> &str {
        match self.auth {
            AuthMethod::SshKey => &self.key_path,
            AuthMethod::Password if saved => SAVED_PASSWORD,
            AuthMethod::Password => "",
        }
    }

    /// Keys whose value differs from `original`; `None` (new profile) gives every key.
    pub fn changes(&self, original: Option<&Draft>, password_typed: bool, had_saved: bool) -> Fields {
        let before = original.map(Draft::fields);
        let mut out = Fields::new();
        for (i, (k, v)) in self.fields().into_iter().enumerate() {
            if before.as_ref().is_none_or(|b| b[i].1 != v) {
                out.insert(k.into(), v);
            }
        }
        // Written only when it changed, with the Flutter app's switch kept in step.
        if original.map_or(!self.extensions.is_empty(), |o| o.extensions != self.extensions) {
            out.insert("extensions".into(), json!(self.extensions));
            out.insert("runsKubernetes".into(), json!(self.extensions.iter().any(|e| e == KUBERNETES)));
        }
        // Not a key the Flutter app writes, so a profile without one stays without.
        if original.map_or(!self.vault_id.is_empty(), |o| o.vault_id != self.vault_id) {
            out.insert("vaultId".into(), json!(self.vault_id));
        }
        let label = self.label(password_typed || had_saved);
        if original.is_none_or(|o| o.auth != self.auth || o.label(had_saved) != label) {
            out.insert("credentialLabel".into(), json!(label));
        }
        out
    }
}

/// Comma-separated text to trimmed, non-empty, de-duplicated tags in first-seen order.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !out.iter().any(|o| o == t) {
            out.push(t.into());
        }
    }
    out
}

/// Every profile except `editing` and any whose jump chain contains it (or is broken).
pub fn jump_options<'a>(editing: Option<&str>, all: &'a [Profile]) -> Vec<&'a Profile> {
    all.iter()
        .filter(|p| match connect::chain(p, all) {
            Ok(c) => editing.is_none_or(|id| c.iter().all(|h| h.id != id)),
            Err(_) => false,
        })
        .collect()
}

/// Names of profiles whose jump_profile_id == id.
pub fn jump_dependents(id: &str, all: &[Profile]) -> Vec<String> {
    all.iter().filter(|p| p.jump_profile_id.as_deref() == Some(id)).map(|p| p.name.clone()).collect()
}

/// Whether switching away would lose work. `original` None = a new profile.
pub fn is_dirty(current: &Draft, original: Option<&Draft>, password_typed: bool) -> bool {
    password_typed || original.map_or(*current != Draft::new_profile(), |o| current != o)
}

/// Why Delete is refused, or None when nothing jumps through this profile.
pub fn dependents_notice(names: &[String]) -> Option<String> {
    (!names.is_empty()).then(|| format!("Used as jump host by: {}.", names.join(", ")))
}

/// A plain file name: not empty, no '/', not starting with '.'.
pub fn valid_key_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prof(json: &str) -> Profile {
        serde_json::from_str(json).unwrap()
    }

    fn named(name: &str, host: &str) -> Draft {
        Draft { name: name.into(), host: host.into(), ..Draft::new_profile() }
    }

    #[test]
    fn validate_rules() {
        let first = "Profile name and host are required.";
        assert_eq!(named("", "h").validate().unwrap_err(), first);
        assert_eq!(named("n", "  ").validate().unwrap_err(), first);
        let port = "Port must be a number from 1 to 65535.";
        for p in ["0", "70000", "x"] {
            assert_eq!(Draft { port: p.into(), ..named("n", "h") }.validate().unwrap_err(), port);
        }
        for p in ["", "2222"] {
            assert!(Draft { port: p.into(), ..named("n", "h") }.validate().is_ok());
        }
        let font = "Font size must be a number from 8 to 32.";
        for f in ["7", "33"] {
            assert_eq!(Draft { font_size: f.into(), ..named("n", "h") }.validate().unwrap_err(), font);
        }
        assert!(Draft { font_size: "13.5".into(), ..named("n", "h") }.validate().is_ok());
        let host = "Host must be a name or an IP address: letters, digits, dots, dashes, or an IPv6 address.";
        for h in ["a b", "-oProxyCommand=x", "h;rm", "h\tx", "ü.example"] {
            assert_eq!(named("n", h).validate().unwrap_err(), host, "{h:?}");
        }
        for h in ["db-1.example.com", "10.0.0.5", "fe80::1", " h.example "] {
            assert!(named("n", h).validate().is_ok(), "{h:?}");
        }
        let user = "Username may use letters, digits, dots, dashes and underscores, up to 32.";
        assert_eq!(Draft { username: "a b".into(), ..named("n", "h") }.validate().unwrap_err(), user);
        assert!(Draft { username: "deploy_1".into(), ..named("n", "h") }.validate().is_ok());
    }

    #[test]
    fn untouched_fields_produce_no_changes() {
        let p = prof(r#"{"id":"a","name":"n","host":"h","terminalFontSize":13.5,"authMethod":"password","credentialLabel":"Saved password"}"#);
        let d = Draft::from_profile(&p);
        assert_eq!(d.font_size, "13.5");
        assert!(d.changes(Some(&d.clone()), false, true).is_empty());
    }

    /// Profiles are SSH and SFTP only: other modules (Kubernetes, Kibana) keep
    /// their settings elsewhere, and a value the Flutter app wrote is left alone.
    #[test]
    fn profile_is_ssh_only() {
        let p = prof(r#"{"id":"a","name":"n","host":"h","runsKubernetes":true}"#);
        let d = Draft::from_profile(&p);
        let mut edited = d.clone();
        edited.name = "m".into();
        assert!(!edited.changes(Some(&d), false, false).contains_key("runsKubernetes"));
        assert!(!named("N", "h").changes(None, false, false).contains_key("runsKubernetes"));
        assert_eq!(d.extensions, ["kubernetes"], "the Flutter switch shows as the Kubernetes extension");
        let mut off = d.clone();
        off.extensions.clear();
        let c = off.changes(Some(&d), false, false);
        assert_eq!((c["extensions"].clone(), c["runsKubernetes"].clone()), (json!([]), json!(false)), "unticking turns the Flutter switch off too");
    }

    #[test]
    fn new_profile_emits_every_key() {
        let c = named("N", "h").changes(None, false, false);
        let mut keys: Vec<_> = c.keys().map(String::as_str).collect();
        keys.sort();
        let mut want = vec![
            "name", "group", "tags", "color", "host", "port", "username", "authMethod", "credentialLabel",
            "jumpProfileId", "startupCommand", "terminalFontSize", "forwardAgent",
        ];
        want.sort();
        assert_eq!(keys, want);
        assert_eq!(c["group"], "Production");
        assert_eq!(c["port"], 22);
        assert_eq!(c["authMethod"], "sshKey");
        assert_eq!(c["credentialLabel"], "");
        assert_eq!(c["jumpProfileId"], "");
        assert_eq!(c["terminalFontSize"], 14);
    }

    #[test]
    fn password_label_rules() {
        let d = Draft { auth: AuthMethod::Password, ..named("n", "h") };
        let label = |typed, had| d.changes(None, typed, had)["credentialLabel"].clone();
        assert_eq!(label(true, false), "Saved password");
        assert_eq!(label(false, true), "Saved password");
        assert_eq!(label(false, false), "");
        let k = Draft { key_path: "~/.ssh/k".into(), ..named("n", "h") };
        let c = k.changes(Some(&d), false, false);
        assert_eq!(c["credentialLabel"], "~/.ssh/k");
    }

    #[test]
    fn font_size_serializes_as_typed() {
        let font = |t: &str| {
            let c = Draft { font_size: t.into(), ..named("n", "h") }.changes(None, false, false);
            serde_json::to_string(&c["terminalFontSize"]).unwrap()
        };
        assert_eq!(font("13.1"), "13.1");
        assert_eq!(font("14"), "14");
        assert_eq!(font("13.5"), "13.5");
    }

    #[test]
    fn dirty_when_changed_or_password_typed() {
        let d = named("n", "h");
        assert!(!is_dirty(&d, Some(&d), false));
        assert!(is_dirty(&d, Some(&d), true));
        assert!(is_dirty(&named("m", "h"), Some(&d), false));
        assert!(!is_dirty(&Draft::new_profile(), None, false));
        assert!(is_dirty(&d, None, false));
    }

    #[test]
    fn dependents_notice_names_them() {
        assert_eq!(dependents_notice(&[]), None);
        assert_eq!(dependents_notice(&["A".into(), "B".into()]).unwrap(), "Used as jump host by: A, B.");
    }

    #[test]
    fn parse_tags_dedupes() {
        assert_eq!(parse_tags(" a, b ,a,, "), ["a", "b"]);
    }

    fn abc() -> Vec<Profile> {
        vec![
            prof(r#"{"id":"a","name":"A"}"#),
            prof(r#"{"id":"b","name":"B","jumpProfileId":"a"}"#),
            prof(r#"{"id":"c","name":"C"}"#),
        ]
    }

    #[test]
    fn jump_options_exclude_self_and_loops() {
        let all = abc();
        let ids = |e| jump_options(Some(e), &all).iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids("a"), ["c"]);
        assert_eq!(ids("c"), ["a", "b"]);
    }

    #[test]
    fn jump_dependents_lists_names() {
        assert_eq!(jump_dependents("a", &abc()), ["B"]);
    }

    #[test]
    fn vault_id_round_trips_and_empty_clears() {
        let p = prof(r#"{"id":"a","name":"n","host":"h","vaultId":"vault-1"}"#);
        let d = Draft::from_profile(&p);
        assert_eq!(d.vault_id, "vault-1");
        assert!(d.changes(Some(&d.clone()), false, false).is_empty());
        let cleared = Draft { vault_id: String::new(), ..d.clone() };
        assert_eq!(cleared.changes(Some(&d), false, false)["vaultId"], "");
        assert!(!named("n", "h").changes(None, false, false).contains_key("vaultId"));
        let picked = Draft { vault_id: "vault-2".into(), ..named("n", "h") };
        let c = picked.changes(None, false, false);
        assert_eq!(c["vaultId"], "vault-2");
        // Written as the store writes it, read back as a profile.
        let mut v = serde_json::Value::Object(c);
        v["id"] = json!("x");
        let back: Profile = serde_json::from_value(v).unwrap();
        assert_eq!(back.vault_id.as_deref(), Some("vault-2"));
    }

    #[test]
    fn valid_key_name_rules() {
        assert!(valid_key_name("id_x"));
        for n in ["", "a/b", ".hidden"] {
            assert!(!valid_key_name(n));
        }
    }

}
