//! An extension's manifest: what it is and what it may do. It travels inside
//! the extension's `.wasm` file, in a custom section named `portix:manifest`,
//! so an extension is one file to install.
//!
//! The file comes from anyone, so everything is checked here: the id that
//! names its folder, the version, and each permission. An unknown permission
//! fails the install instead of being ignored: a newer extension must not
//! get more than this Portix can show the user.

use serde::Deserialize;

pub const SECTION: &str = "portix:manifest";

/// What an extension may do beyond drawing its own view. Nothing reaches SSH
/// profiles, terminals or their secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Keep its own settings on this computer.
    Storage,
    /// HTTP requests to one origin, like `https://kibana.example.com`.
    Network(String),
}

impl Permission {
    /// How the install screen says it.
    pub fn describe(&self) -> String {
        match self {
            Permission::Storage => "Keep its own settings on this computer".into(),
            Permission::Network(origin) => format!("Connect to {origin}"),
        }
    }

    fn parse(s: &str) -> Result<Permission, String> {
        match s.split_once(':') {
            _ if s == "storage" => Ok(Permission::Storage),
            Some(("network", origin)) => origin_ok(origin).map(|o| Permission::Network(o.to_owned())),
            _ => Err(format!("Unknown permission \"{s}\"; this Portix cannot grant it.")),
        }
    }
}

/// `https://host[:port]`, or plain http for this computer only. No path, no
/// wildcard: a permission names exactly one place.
fn origin_ok(o: &str) -> Result<&str, String> {
    let bad = || Err(format!("\"{o}\" is not an origin like https://example.com"));
    let (scheme, rest) = match o.split_once("://") {
        Some(x) => x,
        None => return bad(),
    };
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

#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    /// Names its folder and keys its settings; never changes.
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub permissions: Vec<Permission>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    permissions: Vec<String>,
}

/// Lowercase letters, digits and dashes, 2 to 40 long, not starting or ending with a dash.
fn id_ok(id: &str) -> bool {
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

fn clean(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_owned()
}

impl Manifest {
    pub fn parse(json: &[u8]) -> Result<Manifest, String> {
        let raw: Raw = serde_json::from_slice(json).map_err(|e| format!("The extension's manifest is not valid: {e}"))?;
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
        let mut permissions = Vec::new();
        for p in &raw.permissions {
            let p = Permission::parse(p.trim())?;
            if !permissions.contains(&p) {
                permissions.push(p);
            }
        }
        Ok(Manifest {
            id: raw.id,
            name,
            version: raw.version,
            description: clean(&raw.description, 500),
            author: clean(&raw.author, 80),
            permissions,
        })
    }

    /// Reads the manifest out of a `.wasm` file's bytes.
    pub fn from_wasm(wasm: &[u8]) -> Result<Manifest, String> {
        Manifest::parse(custom_section(wasm, SECTION)?.ok_or("This file has no Portix manifest, so it is not a Portix extension.")?)
    }
}

/// Reads a LEB128 u32 at `*at`, moving past it.
fn leb(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut v: u64 = 0;
    for shift in (0..35).step_by(7) {
        let byte = *b.get(*at)?;
        *at += 1;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return usize::try_from(v).ok().filter(|v| *v <= u32::MAX as usize);
        }
    }
    None
}

/// The bytes of the first custom section called `name`, from a core module or
/// a component (both start with `\0asm`). Err when the file is not WASM or is cut short.
pub fn custom_section<'a>(b: &'a [u8], name: &str) -> Result<Option<&'a [u8]>, String> {
    if b.len() < 8 || &b[..4] != b"\0asm" {
        return Err("This file is not a WebAssembly file.".into());
    }
    let broken = || "The WebAssembly file is damaged.".to_string();
    let mut at = 8;
    while at < b.len() {
        let id = b[at];
        at += 1;
        let len = leb(b, &mut at).ok_or_else(broken)?;
        let end = at.checked_add(len).filter(|e| *e <= b.len()).ok_or_else(broken)?;
        if id == 0 {
            let mut p = at;
            let n = leb(b, &mut p).ok_or_else(broken)?;
            let name_end = p.checked_add(n).filter(|e| *e <= end).ok_or_else(broken)?;
            if &b[p..name_end] == name.as_bytes() {
                return Ok(Some(&b[name_end..end]));
            }
        }
        at = end;
    }
    Ok(None)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal module with one custom section, as a test extension file.
    pub(crate) fn wasm_with(name: &str, data: &[u8]) -> Vec<u8> {
        let mut section = vec![name.len() as u8];
        section.extend(name.as_bytes());
        section.extend(data);
        let mut b = b"\0asm\x01\0\0\0".to_vec();
        b.push(0);
        let mut len = section.len();
        loop {
            let byte = (len & 0x7f) as u8;
            len >>= 7;
            b.push(if len > 0 { byte | 0x80 } else { byte });
            if len == 0 {
                break;
            }
        }
        b.extend(section);
        b
    }

    const OK: &str = r#"{"id":"kibana-logs","name":"Kibana logs","version":"0.1.0","description":"Search logs.",
        "permissions":["storage","network:https://kibana.example.com","network:http://localhost:5601","storage"]}"#;

    #[test]
    fn reads_the_manifest_out_of_wasm() {
        let m = Manifest::from_wasm(&wasm_with(SECTION, OK.as_bytes())).unwrap();
        assert_eq!(m.id, "kibana-logs");
        assert_eq!(
            m.permissions,
            [Permission::Storage, Permission::Network("https://kibana.example.com".into()), Permission::Network("http://localhost:5601".into())]
        );
        assert_eq!(m.permissions[1].describe(), "Connect to https://kibana.example.com");
    }

    #[test]
    fn refuses_what_is_not_an_extension() {
        assert!(Manifest::from_wasm(b"not wasm at all").is_err());
        assert!(Manifest::from_wasm(&wasm_with("other", b"{}")).unwrap_err().contains("no Portix manifest"));
        let mut cut = wasm_with(SECTION, OK.as_bytes());
        cut.truncate(cut.len() - 5);
        assert!(Manifest::from_wasm(&cut).unwrap_err().contains("damaged"));
    }

    #[test]
    fn checks_id_version_and_permissions() {
        let m = |json: &str| Manifest::parse(json.as_bytes());
        assert!(m(r#"{"id":"../x","name":"n","version":"1.0.0"}"#).is_err(), "the id names a folder");
        assert!(m(r#"{"id":"Ab","name":"n","version":"1.0.0"}"#).is_err());
        assert!(m(r#"{"id":"ok","name":"n","version":"1.0"}"#).is_err());
        assert!(m(r#"{"id":"ok","name":"  ","version":"1.0.0"}"#).is_err());
        assert!(m(r#"{"id":"ok","name":"n","version":"1.0.0-beta.2"}"#).is_ok());
        assert!(m(r#"{"id":"ok","name":"n","version":"1.0.0","permissions":["ssh"]}"#).unwrap_err().contains("Unknown permission"));
        assert!(m(r#"{"id":"ok","name":"n","version":"1.0.0","sneaky":true}"#).is_err(), "unknown fields are refused");
        for bad in ["network:http://example.com", "network:https://example.com/path", "network:https://*.example.com", "network:https://user@example.com", "network:example.com", "network:https://"] {
            assert!(m(&format!(r#"{{"id":"ok","name":"n","version":"1.0.0","permissions":["{bad}"]}}"#)).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_is_trimmed_of_control_characters() {
        let x = Manifest::parse(br#"{"id":"ok","name":"Evil\u001b[31m name","version":"1.0.0"}"#).unwrap();
        assert_eq!(x.name, "Evil[31m name");
    }
}
