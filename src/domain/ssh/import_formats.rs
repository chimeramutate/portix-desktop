//! Profiles from other apps' files: an OpenSSH config, a CSV sheet, a PuTTY
//! registry export, MobaXterm sessions and a SecureCRT settings export.
//!
//! Each reader turns its format into profile objects in the shape of
//! profiles.json, then `profile_file::import_raws` checks them like any
//! import: typed fields, duplicates skipped, agent forwarding off. No reader
//! carries a password; other apps' key files (PuTTY's .ppk) are left out and
//! the profile signs in with the ssh-agent until a key is picked in Edit.

use serde_json::{Value, json};

/// Where a set of profiles comes from, for the Import dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Portix,
    SshConfig,
    Csv,
    Putty,
    MobaXterm,
    SecureCrt,
}

impl Source {
    pub const ALL: [Source; 6] = [Source::Portix, Source::SshConfig, Source::Csv, Source::Putty, Source::MobaXterm, Source::SecureCrt];

    pub fn label(self) -> &'static str {
        match self {
            Source::Portix => "Portix",
            Source::SshConfig => "~/.ssh",
            Source::Csv => "CSV",
            Source::Putty => "PuTTY",
            Source::MobaXterm => "MobaXterm",
            Source::SecureCrt => "SecureCRT",
        }
    }

    /// The file it reads, shown under the tile: the file dialog cannot filter by type.
    pub fn file(self) -> &'static str {
        match self {
            Source::Portix => ".json",
            Source::SshConfig => "config",
            Source::Csv => ".csv",
            Source::Putty => ".reg",
            Source::MobaXterm => ".mxtsessions",
            Source::SecureCrt => ".xml",
        }
    }

    /// Where that file comes from, for the tile's tooltip and the error when a file has no sessions.
    pub fn hint(self) -> &'static str {
        match self {
            Source::Portix => "A file from Export in Portix, on this computer or another (.json).",
            Source::SshConfig => "Reads ~/.ssh/config directly; without one, pick an OpenSSH config file.",
            Source::Csv => "A sheet whose first row names the columns: name, host, port, username, group, tags.",
            Source::Putty => "On Windows, run regedit and export HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions (.reg).",
            Source::MobaXterm => "In MobaXterm, right-click User sessions and choose Export all sessions (.mxtsessions).",
            Source::SecureCrt => "In SecureCRT, choose Tools, Export Settings, and save as XML (.xml).",
        }
    }

    /// The group profiles land in when the file names none.
    fn group(self) -> &'static str {
        match self {
            Source::Portix | Source::Csv => "Production",
            Source::SshConfig => "SSH config",
            Source::Putty => "PuTTY",
            Source::MobaXterm => "MobaXterm",
            Source::SecureCrt => "SecureCRT",
        }
    }
}

/// Profile objects read from a file, and what the user should know about them.
#[derive(Debug, Default, PartialEq)]
pub struct Parsed {
    pub raws: Vec<Value>,
    pub note: Option<&'static str>,
}

fn raw(name: &str, host: &str, port: u32, user: &str, group: &str) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    m.insert("name".into(), json!(name.trim()));
    m.insert("host".into(), json!(host.trim()));
    m.insert("port".into(), json!(port));
    m.insert("username".into(), json!(user.trim()));
    m.insert("group".into(), json!(group.trim()));
    m.insert("authMethod".into(), json!("sshKey"));
    m.insert("credentialLabel".into(), json!(""));
    m
}

/// "user@host" in a host field, as PuTTY and MobaXterm allow.
fn split_user<'a>(host: &'a str, user: &'a str) -> (&'a str, &'a str) {
    match host.rsplit_once('@') {
        Some((u, h)) if user.is_empty() => (h, u),
        Some((_, h)) => (h, user),
        None => (host, user),
    }
}

/// Text from bytes as Windows tools write it: UTF-16 with a byte order mark
/// (regedit), or UTF-8 with or without one.
pub fn decode(bytes: &[u8]) -> String {
    let utf16 = |le: bool| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => utf16(true),
        [0xFE, 0xFF, ..] => utf16(false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// `Host` blocks with a name (patterns like `*` are defaults, not servers).
/// `~` in IdentityFile becomes `home`; ProxyJump to another imported host
/// becomes its jump host.
pub fn ssh_config(text: &str, home: &str) -> Parsed {
    struct Block {
        aliases: Vec<String>,
        host: String,
        user: String,
        port: u32,
        key: String,
        jump: String,
    }
    let mut blocks: Vec<Block> = Vec::new();
    // Inside a Match block, or a Host block of patterns only: lines apply to no server here.
    let mut current: Option<usize> = None;
    let mut includes = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.find(|c: char| c.is_whitespace() || c == '=') {
            Some(i) => (&line[..i], line[i..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim()),
            None => (line, ""),
        };
        let value = value.trim_matches('"');
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                let aliases: Vec<String> = value.split_whitespace().filter(|a| !a.contains(['*', '?', '!'])).map(String::from).collect();
                current = (!aliases.is_empty()).then(|| {
                    blocks.push(Block { aliases, host: String::new(), user: String::new(), port: 22, key: String::new(), jump: String::new() });
                    blocks.len() - 1
                });
            }
            "match" => current = None,
            "include" => includes = true,
            k => {
                let Some(b) = current.map(|i| &mut blocks[i]) else { continue };
                // The first value wins, as in ssh itself.
                match k {
                    "hostname" if b.host.is_empty() => b.host = value.into(),
                    "user" if b.user.is_empty() => b.user = value.into(),
                    "port" if b.port == 22 => b.port = value.parse().unwrap_or(22),
                    "identityfile" if b.key.is_empty() => b.key = value.strip_prefix("~/").map_or_else(|| value.to_owned(), |rest| format!("{home}/{rest}")),
                    "proxyjump" if b.jump.is_empty() => b.jump = value.split(',').next().unwrap_or("").trim().into(),
                    _ => {}
                }
            }
        }
    }
    let id = |alias: &str| format!("ssh-config-{alias}");
    let known: Vec<&str> = blocks.iter().flat_map(|b| b.aliases.iter().map(String::as_str)).collect();
    let raws = blocks
        .iter()
        .flat_map(|b| b.aliases.iter().map(move |a| (a, b)))
        .map(|(alias, b)| {
            let host = if b.host.is_empty() { alias.as_str() } else { b.host.as_str() };
            let mut m = raw(alias, host, b.port, &b.user, Source::SshConfig.group());
            m.insert("id".into(), json!(id(alias)));
            m.insert("credentialLabel".into(), json!(b.key));
            if known.contains(&b.jump.as_str()) && b.jump != *alias {
                m.insert("jumpProfileId".into(), json!(id(&b.jump)));
            }
            Value::Object(m)
        })
        .collect();
    Parsed { raws, note: includes.then_some("Hosts in files named by Include are not read; import those files' hosts by adding them to ~/.ssh/config.") }
}

/// RFC 4180 rows: commas, quoted fields with "" for a quote, CRLF or LF.
fn csv_rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            ('"', true) => quoted = false,
            ('"', false) if field.is_empty() => quoted = true,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\r', false) => {}
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (c, _) => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r| r.iter().any(|f| !f.trim().is_empty()));
    rows
}

/// A sheet whose first row names its columns; common names from other apps
/// are understood (Hostname, Address, Label, Folder, User). A password column
/// is never read.
pub fn csv(text: &str) -> Result<Parsed, String> {
    let rows = csv_rows(text);
    let Some((head, body)) = rows.split_first() else { return Err("The CSV file is empty.".into()) };
    let col = |names: &[&str]| head.iter().position(|h| names.contains(&h.trim().to_ascii_lowercase().as_str()));
    let Some(host) = col(&["host", "hostname", "address", "ip", "server"]) else {
        return Err("The CSV file has no host column. Name the first row's columns, for example: name,host,port,username,group,tags.".into());
    };
    let (name, port, user, group, tags, key) = (
        col(&["name", "label", "title", "alias"]),
        col(&["port"]),
        col(&["username", "user", "login"]),
        col(&["group", "folder"]),
        col(&["tags", "tag"]),
        col(&["key", "keyfile", "identityfile", "identity", "key path"]),
    );
    // `'=x` is how the export shows a field a spreadsheet would run: back to `=x`.
    let get = |r: &Vec<String>, i: Option<usize>| {
        let s = i.and_then(|i| r.get(i)).map_or("", |s| s.trim());
        s.strip_prefix('\'').filter(|t| t.starts_with(['=', '+', '-', '@'])).unwrap_or(s).to_owned()
    };
    let raws = body
        .iter()
        .map(|r| {
            let h = get(r, Some(host));
            let n = get(r, name);
            let mut m = raw(if n.is_empty() { &h } else { &n }, &h, get(r, port).parse().unwrap_or(22), &get(r, user), &get(r, group));
            let t: Vec<String> = get(r, tags).split([';', ',', '|']).map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect();
            m.insert("tags".into(), json!(t));
            m.insert("credentialLabel".into(), json!(get(r, key)));
            Value::Object(m)
        })
        .collect();
    Ok(Parsed { raws, note: None })
}

/// One field for the CSV export: quoted when it holds a comma, quote or line
/// break, and a leading `=`, `+`, `-`, `@`, tab or CR put behind a `'` so a
/// spreadsheet shows it instead of running it as a formula.
fn cell(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_owned() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

/// The sheet `csv` reads back; key paths are pointers, not secrets, and no password is in it.
pub fn to_csv(profiles: &[Value]) -> String {
    let text = |p: &Value, k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let mut out = String::from("name,host,port,username,group,tags,key\r\n");
    for p in profiles {
        let tags: Vec<&str> = p.get("tags").and_then(Value::as_array).map(|t| t.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let key = if text(p, "authMethod") == "password" { String::new() } else { text(p, "credentialLabel") };
        let port = p.get("port").and_then(Value::as_u64).unwrap_or(22).to_string();
        let fields = [text(p, "name"), text(p, "host"), port, text(p, "username"), text(p, "group"), tags.join(";"), key];
        out.push_str(&fields.iter().map(|f| cell(f)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out
}

/// `%20` and the like in a PuTTY session name.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A `regedit` export of `HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions`.
/// SSH sessions only; Default Settings is skipped.
pub fn putty_reg(text: &str) -> Parsed {
    const KEY: &str = "\\software\\simontatham\\putty\\sessions\\";
    struct S {
        name: String,
        host: String,
        port: u32,
        user: String,
        ssh: bool,
        key: bool,
    }
    let mut sessions: Vec<S> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let lower = section.to_ascii_lowercase();
            if let Some(at) = lower.find(KEY) {
                let name = unescape(&section[at + KEY.len()..]);
                sessions.push(S { name, host: String::new(), port: 22, user: String::new(), ssh: true, key: false });
            }
            continue;
        }
        let (Some(s), Some((k, v))) = (sessions.last_mut(), line.split_once('=')) else { continue };
        let k = k.trim_matches('"');
        let string = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).map(|v| v.replace("\\\\", "\\"));
        let dword = v.strip_prefix("dword:").and_then(|h| u32::from_str_radix(h, 16).ok());
        match (k, string, dword) {
            ("HostName", Some(h), _) => s.host = h,
            ("UserName", Some(u), _) => s.user = u,
            ("PortNumber", _, Some(p)) => s.port = p,
            ("Protocol", Some(p), _) => s.ssh = p.eq_ignore_ascii_case("ssh"),
            ("PublicKeyFile", Some(f), _) => s.key = !f.is_empty(),
            _ => {}
        }
    }
    let keys = sessions.iter().any(|s| s.ssh && s.key);
    let raws = sessions
        .iter()
        .filter(|s| s.ssh && !s.host.is_empty() && s.name != "Default Settings")
        .map(|s| {
            let (host, user) = split_user(&s.host, &s.user);
            Value::Object(raw(&s.name, host, s.port, user, Source::Putty.group()))
        })
        .collect();
    Parsed { raws, note: keys.then_some("PuTTY .ppk keys are not carried over: convert them with puttygen and pick the key in Edit.") }
}

/// A MobaXterm sessions export: `[Bookmarks…]` sections, `SubRep` the
/// folder, each session `Name=#icon#type%host%port%user%…`; type 0 is SSH.
pub fn mobaxterm(text: &str) -> Parsed {
    let mut raws = Vec::new();
    let mut folder = String::new();
    let mut in_bookmarks = false;
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_bookmarks = section.to_ascii_lowercase().starts_with("bookmarks");
            folder.clear();
            continue;
        }
        let Some((name, spec)) = line.split_once('=').filter(|_| in_bookmarks) else { continue };
        match name.trim() {
            "SubRep" => folder = spec.trim().replace('\\', " / "),
            "ImgNum" => {}
            name => {
                let parts: Vec<&str> = spec.trim().split('%').collect();
                let kind = parts.first().and_then(|p| p.split('#').nth(2)).unwrap_or("");
                let (Some(host), true) = (parts.get(1), kind == "0") else { continue };
                let port = parts.get(2).and_then(|p| p.trim().parse().ok()).unwrap_or(22);
                let (host, user) = split_user(host.trim(), parts.get(3).map_or("", |u| u.trim()));
                let group = if folder.is_empty() { Source::MobaXterm.group() } else { folder.as_str() };
                raws.push(Value::Object(raw(name, host, port, user, group)));
            }
        }
    }
    Parsed { raws, note: None }
}

/// A SecureCRT settings export (Tools → Export Settings): the sessions under
/// `<key name="Sessions">`, folders as groups. SSH sessions only.
pub fn securecrt(text: &str) -> Result<Parsed, String> {
    let doc = roxmltree::Document::parse(text).map_err(|e| format!("Not a SecureCRT export: {e}"))?;
    let Some(sessions) = doc.descendants().find(|n| n.has_tag_name("key") && n.attribute("name") == Some("Sessions")) else {
        return Err("Not a SecureCRT export: it has no Sessions.".into());
    };
    fn value<'a>(key: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
        key.children().find(|c| c.is_element() && c.attribute("name") == Some(name)).and_then(|c| c.text()).map(str::trim)
    }
    fn walk(key: roxmltree::Node<'_, '_>, path: &mut Vec<String>, raws: &mut Vec<Value>) {
        for child in key.children().filter(|c| c.has_tag_name("key")) {
            let name = child.attribute("name").unwrap_or("").to_owned();
            match value(child, "Hostname") {
                Some(host) => {
                    let protocol = value(child, "Protocol Name").unwrap_or("SSH2");
                    if host.is_empty() || name == "Default" || !protocol.to_ascii_uppercase().starts_with("SSH") {
                        continue;
                    }
                    let port = value(child, "[SSH2] Port").and_then(|p| p.parse().ok()).unwrap_or(22);
                    let group = if path.is_empty() { Source::SecureCrt.group().to_owned() } else { path.join(" / ") };
                    raws.push(Value::Object(raw(&name, host, port, value(child, "Username").unwrap_or(""), &group)));
                }
                None => {
                    path.push(name);
                    walk(child, path, raws);
                    path.pop();
                }
            }
        }
    }
    let mut raws = Vec::new();
    walk(sessions, &mut Vec::new(), &mut raws);
    Ok(Parsed { raws, note: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(p: &Value) -> (String, String, u64, String, String) {
        let t = |k: &str| p[k].as_str().unwrap_or("").to_owned();
        (t("name"), t("host"), p["port"].as_u64().unwrap(), t("username"), t("group"))
    }

    #[test]
    fn ssh_config_hosts_jumps_and_keys() {
        let text = "Host *\n  User nobody\n\nHost web web-alias\n  HostName web.example\n  User deploy\n  Port 2200\n  IdentityFile ~/.ssh/id_web\n\
                    Host db\n  HostName=10.0.0.5\n  ProxyJump bastion\nHost bastion\n  HostName bastion.example\nMatch host x\n  User ignored\nInclude conf.d/*\n";
        let got = ssh_config(text, "/home/me");
        assert_eq!(got.raws.len(), 4);
        assert_eq!(fields(&got.raws[0]), ("web".into(), "web.example".into(), 2200, "deploy".into(), "SSH config".into()));
        assert_eq!(got.raws[0]["credentialLabel"], "/home/me/.ssh/id_web");
        assert_eq!(got.raws[1]["name"], "web-alias");
        assert_eq!(got.raws[2]["jumpProfileId"], "ssh-config-bastion");
        assert_eq!(got.raws[2]["username"], "");
        assert!(got.note.is_some());
    }

    #[test]
    fn csv_reads_quoted_fields_and_named_columns() {
        let text = "Label,Hostname,Port,User,Folder,Tags,Password\r\n\"db, primary\",db.example,2222,root,Prod,\"a;b\",secret\r\n,10.0.0.9,,,,,\n";
        let got = csv(text).unwrap();
        assert_eq!(fields(&got.raws[0]), ("db, primary".into(), "db.example".into(), 2222, "root".into(), "Prod".into()));
        assert_eq!(got.raws[0]["tags"], json!(["a", "b"]));
        assert!(!got.raws[0].to_string().contains("secret"));
        assert_eq!(fields(&got.raws[1]).0, "10.0.0.9");
        assert!(csv("name,port\nx,22\n").is_err());
    }

    #[test]
    fn csv_export_reads_back() {
        let profiles = vec![
            json!({"name": "a,\"b\"", "host": "h", "port": 22, "username": "u", "group": "G", "tags": ["x", "y"], "authMethod": "sshKey", "credentialLabel": "~/.ssh/k"}),
            json!({"name": "p", "host": "q", "port": 2022, "authMethod": "password", "credentialLabel": "Saved password"}),
        ];
        let back = csv(&to_csv(&profiles)).unwrap().raws;
        assert_eq!(fields(&back[0]), ("a,\"b\"".into(), "h".into(), 22, "u".into(), "G".into()));
        assert_eq!(back[0]["tags"], json!(["x", "y"]));
        assert_eq!(back[0]["credentialLabel"], "~/.ssh/k");
        assert_eq!(back[1]["credentialLabel"], "");
    }

    #[test]
    fn csv_export_never_holds_a_formula() {
        let profiles = vec![json!({"name": "=HYPERLINK(\"http://x\",\"y\")", "host": "h", "group": "@SUM(1)", "username": "-u", "authMethod": "password"})];
        let text = to_csv(&profiles);
        let row = text.lines().nth(1).unwrap();
        assert!(row.starts_with("\"'=HYPERLINK(") && row.contains(",'-u,'@SUM(1),"), "{row}");
        assert_eq!(fields(&csv(&text).unwrap().raws[0]).0, "=HYPERLINK(\"http://x\",\"y\")");
        assert_eq!(fields(&csv(&text).unwrap().raws[0]).4, "@SUM(1)");
    }

    #[test]
    fn putty_registry_export() {
        let text = "Windows Registry Editor Version 5.00\r\n\r\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\Default%20Settings]\r\n\"HostName\"=\"\"\r\n\r\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\My%20Server]\r\n\"HostName\"=\"admin@srv.example\"\r\n\"PortNumber\"=dword:00000016\r\n\"Protocol\"=\"ssh\"\r\n\"PublicKeyFile\"=\"C:\\\\keys\\\\a.ppk\"\r\n\r\n\
            [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\Sessions\\serial]\r\n\"HostName\"=\"COM1\"\r\n\"Protocol\"=\"serial\"\r\n";
        let got = putty_reg(text);
        assert_eq!(got.raws.len(), 1);
        assert_eq!(fields(&got.raws[0]), ("My Server".into(), "srv.example".into(), 22, "admin".into(), "PuTTY".into()));
        assert!(got.note.is_some());
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("Hi é".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode(&utf16), "Hi é");
    }

    #[test]
    fn mobaxterm_sessions() {
        let text = "[Bookmarks]\nSubRep=\nImgNum=42\nweb (deploy)= #109#0%web.example%2222%deploy%%-1%-1%%%%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#MobaFont%10#0# #-1\n\
                    rdp= #91#4%win.example%3389%admin%0%-1\n\n[Bookmarks_1]\nSubRep=Clients\\Acme\nImgNum=41\ndb= #109#0%10.1.1.1%22%%%-1\n";
        let got = mobaxterm(text);
        assert_eq!(got.raws.len(), 2);
        assert_eq!(fields(&got.raws[0]), ("web (deploy)".into(), "web.example".into(), 2222, "deploy".into(), "MobaXterm".into()));
        assert_eq!(fields(&got.raws[1]), ("db".into(), "10.1.1.1".into(), 22, "".into(), "Clients / Acme".into()));
    }

    #[test]
    fn securecrt_export() {
        let text = r#"<?xml version="1.0" encoding="UTF-8"?>
<VanDyke version="3.0"><key name="Sessions">
  <key name="Default"><string name="Hostname">x</string></key>
  <key name="Prod"><key name="api"><string name="Hostname">api.example</string><dword name="[SSH2] Port">2201</dword>
    <string name="Protocol Name">SSH2</string><string name="Username">ops</string></key></key>
  <key name="router"><string name="Hostname">10.0.0.1</string><string name="Protocol Name">Telnet</string></key>
</key></VanDyke>"#;
        let got = securecrt(text).unwrap();
        assert_eq!(got.raws.len(), 1);
        assert_eq!(fields(&got.raws[0]), ("api".into(), "api.example".into(), 2201, "ops".into(), "Prod".into()));
        assert!(securecrt("<a/>").is_err());
    }
}
