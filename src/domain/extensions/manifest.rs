//! An extension's manifest, `extension.toml`, in the style of Zed: who it is,
//! what it adds to Portix (its contributions) and what it may do (its
//! capabilities). Contributions that need no code, like terminal themes, are
//! files the manifest points at; anything that runs is `extension.wasm`.
//!
//! The folder comes from anyone, so everything is checked here. An unknown
//! key, contribution or capability fails the install instead of being
//! ignored: an extension written for a newer Portix must not get more than
//! this one can show the user.

use std::collections::BTreeMap;

use serde::Deserialize;

pub const MANIFEST: &str = "extension.toml";
pub const WASM: &str = "extension.wasm";
/// The manifest layout this Portix reads, like Zed's `schema_version`.
pub const SCHEMA_VERSION: u32 = 1;

/// What an extension may do beyond drawing its own view. Nothing reaches SSH
/// profiles, terminals or their secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capability {
    /// Keep its own settings on this computer.
    Storage,
    /// HTTP requests to one origin, like `https://kibana.example.com`.
    Network(String),
}

impl Capability {
    /// How the install screen says it.
    pub fn describe(&self) -> String {
        match self {
            Capability::Storage => "Keep its own settings on this computer".into(),
            Capability::Network(origin) => format!("Connect to {origin}"),
        }
    }
}

/// `https://host[:port]`, or plain http for this computer only. No path, no
/// wildcard: a capability names exactly one place.
fn origin_ok(o: &str) -> Result<&str, String> {
    let bad = || Err(format!("\"{o}\" is not an origin like https://example.com"));
    let Some((scheme, rest)) = o.split_once("://") else { return bad() };
    let host = rest.rsplit_once(':').map_or(rest, |(h, port)| if port.parse::<u16>().is_ok() { h } else { rest });
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    let host_ok = !host.is_empty()
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':'))
        && !host.starts_with(['.', '-']);
    if !host_ok || rest.contains(['/', '?', '#', '*', '@']) || !(scheme == "https" || (scheme == "http" && local)) {
        return bad();
    }
    Ok(o)
}

/// A screen of its own, with a rail entry. It runs `extension.wasm`.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// Names its folder and keys its settings; never changes.
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub repository: String,
    /// Paths inside the extension's folder, each a theme file.
    pub terminal_themes: Vec<String>,
    pub views: Vec<View>,
    pub capabilities: Vec<Capability>,
}

impl Manifest {
    /// Whether it has code to run, and so needs `extension.wasm`.
    pub fn has_code(&self) -> bool {
        !self.views.is_empty()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawView {
    label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCapability {
    kind: String,
    origin: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    id: String,
    name: String,
    version: String,
    schema_version: u32,
    #[serde(default)]
    description: String,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    repository: String,
    #[serde(default)]
    terminal_themes: Vec<String>,
    #[serde(default)]
    views: BTreeMap<String, RawView>,
    #[serde(default)]
    capabilities: Vec<RawCapability>,
}

/// Lowercase letters, digits and dashes, 2 to 40 long, not starting or ending with a dash.
pub fn id_ok(id: &str) -> bool {
    (2..=40).contains(&id.len())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

/// `1.2.3`, with an optional `-beta.1` style suffix.
fn version_ok(v: &str) -> bool {
    let core = v.split_once('-').map_or(v, |(c, _)| c);
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.len() <= 6 && p.chars().all(|c| c.is_ascii_digit())) && v.len() <= 40
}

/// A file path inside the extension's folder: relative, forward slashes, no
/// `..`, and only the folders and types Portix copies.
pub fn file_ok(path: &str, folder: &str, ext: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    parts.len() == 2
        && parts[0] == folder
        && parts[1].len() <= 80
        && parts[1].ends_with(ext)
        && parts[1].len() > ext.len()
        && parts[1].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !parts[1].starts_with('.')
}

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_owned()
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| {
            let msg = e.message().to_owned();
            if msg.contains("unknown field") {
                format!("{msg}. This extension needs a newer Portix.")
            } else {
                format!("extension.toml is not valid: {msg}")
            }
        })?;
        if raw.schema_version != SCHEMA_VERSION {
            return Err(format!("It is written for manifest version {}; this Portix reads version {SCHEMA_VERSION}.", raw.schema_version));
        }
        if !id_ok(&raw.id) {
            return Err(format!("\"{}\" is not a valid extension id (a-z, 0-9 and -, 2 to 40 long).", raw.id));
        }
        if !version_ok(&raw.version) {
            return Err(format!("\"{}\" is not a version like 1.2.3.", raw.version));
        }
        let name = clean(&raw.name, 60);
        if name.is_empty() {
            return Err("The extension has no name.".into());
        }
        for t in &raw.terminal_themes {
            if !file_ok(t, "themes", ".json") {
                return Err(format!("\"{t}\" is not a theme file like themes/name.json."));
            }
        }
        let mut views = Vec::new();
        for (id, v) in raw.views {
            if !id_ok(&id) {
                return Err(format!("\"{id}\" is not a valid view id."));
            }
            let label = clean(&v.label, 30);
            if label.is_empty() {
                return Err(format!("View \"{id}\" has no label."));
            }
            views.push(View { id, label });
        }
        let mut capabilities = Vec::new();
        for c in raw.capabilities {
            let cap = match (c.kind.as_str(), c.origin) {
                ("storage", None) => Capability::Storage,
                ("network", Some(o)) => Capability::Network(origin_ok(o.trim())?.to_owned()),
                ("network", None) => return Err("A network capability needs an origin.".into()),
                (kind, _) => return Err(format!("Unknown capability \"{kind}\"; this Portix cannot grant it.")),
            };
            if !capabilities.contains(&cap) {
                capabilities.push(cap);
            }
        }
        Ok(Manifest {
            id: raw.id,
            name,
            version: raw.version,
            description: clean(&raw.description, 500),
            authors: raw.authors.iter().map(|a| clean(a, 80)).filter(|a| !a.is_empty()).take(10).collect(),
            repository: clean(&raw.repository, 200),
            terminal_themes: raw.terminal_themes,
            views,
            capabilities,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
        id = "kibana-logs"
        name = "Kibana logs"
        version = "0.1.0"
        schema_version = 1
        authors = ["Jane <jane@example.com>"]
        description = "Search logs."
        terminal_themes = ["themes/osaka.json"]

        [views.logs]
        label = "Logs"

        [[capabilities]]
        kind = "storage"

        [[capabilities]]
        kind = "network"
        origin = "https://kibana.example.com"

        [[capabilities]]
        kind = "storage"
    "#;

    #[test]
    fn reads_a_zed_style_manifest() {
        let m = Manifest::parse(OK).unwrap();
        assert_eq!(m.id, "kibana-logs");
        assert_eq!(m.terminal_themes, ["themes/osaka.json"]);
        assert_eq!(m.views, [View { id: "logs".into(), label: "Logs".into() }]);
        assert_eq!(m.capabilities, [Capability::Storage, Capability::Network("https://kibana.example.com".into())]);
        assert!(m.has_code());
        assert_eq!(m.capabilities[1].describe(), "Connect to https://kibana.example.com");
    }

    #[test]
    fn refuses_what_this_portix_cannot_honour() {
        let base = "id = \"ok\"\nname = \"n\"\nversion = \"1.0.0\"\n";
        let m = |extra: &str| Manifest::parse(&format!("{base}{extra}"));
        assert!(m("").unwrap_err().contains("schema_version"), "schema_version is required");
        assert!(m("schema_version = 2").unwrap_err().contains("version 2"));
        assert!(m("schema_version = 1\nslash_commands = []").unwrap_err().contains("newer Portix"));
        assert!(m("schema_version = 1\n[[capabilities]]\nkind = \"process:exec\"").unwrap_err().contains("Unknown capability"));
        assert!(m("schema_version = 1\n[[capabilities]]\nkind = \"ssh\"").is_err(), "no SSH, ever");
        assert!(m("schema_version = 1").is_ok());
    }

    #[test]
    fn checks_id_version_paths_and_origins() {
        let m = |id: &str, version: &str, extra: &str| Manifest::parse(&format!("id = \"{id}\"\nname = \"n\"\nversion = \"{version}\"\nschema_version = 1\n{extra}"));
        assert!(m("../x", "1.0.0", "").is_err(), "the id names a folder");
        assert!(m("Ab", "1.0.0", "").is_err());
        assert!(m("ok", "1.0", "").is_err());
        assert!(m("ok", "1.0.0-beta.2", "").is_ok());
        for bad in ["../x.json", "/etc/x.json", "themes/../x.json", "themes/x.js", "themes/.json", "other/x.json", "themes/a/b.json"] {
            assert!(m("ok", "1.0.0", &format!("terminal_themes = [\"{bad}\"]")).is_err(), "{bad}");
        }
        for bad in ["http://example.com", "https://example.com/path", "https://*.example.com", "https://user@example.com", "example.com", "https://"] {
            assert!(m("ok", "1.0.0", &format!("[[capabilities]]\nkind = \"network\"\norigin = \"{bad}\"")).is_err(), "{bad}");
        }
        assert!(m("ok", "1.0.0", "[[capabilities]]\nkind = \"network\"\norigin = \"http://localhost:5601\"").is_ok());
    }

    #[test]
    fn text_is_trimmed_of_control_characters() {
        let x = Manifest::parse("id = \"ok\"\nname = \"Evil\\u001b[31m name\"\nversion = \"1.0.0\"\nschema_version = 1").unwrap();
        assert_eq!(x.name, "Evil[31m name");
    }
}
