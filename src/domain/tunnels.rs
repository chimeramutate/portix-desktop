//! Saved port forwards and the rules for a valid one. Three kinds, as in
//! OpenSSH: Local (`-L`), Remote (`-R`) and Dynamic (`-D`, a SOCKS proxy).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// A service on the server's side, opened on this computer's 127.0.0.1.
    #[default]
    Local,
    /// A service on this computer, opened on the server's localhost.
    Remote,
    /// A SOCKS proxy on this computer's 127.0.0.1 that connects from the server.
    Dynamic,
}

pub const KINDS: [Kind; 3] = [Kind::Local, Kind::Remote, Kind::Dynamic];

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Local => "Local",
            Kind::Remote => "Remote",
            Kind::Dynamic => "Dynamic",
        }
    }

    /// What the kind does, in a sentence.
    pub fn explain(self) -> &'static str {
        match self {
            Kind::Local => "Open a service on the server, such as its database, as if it ran on this computer.",
            Kind::Remote => "Open a service on this computer, such as a dev web server, on the server. Only the server itself can reach it.",
            Kind::Dynamic => "A SOCKS proxy on this computer: apps set to use it connect from the server, to anything the server can reach.",
        }
    }

    /// Whether the port opens on this computer (else on the server).
    pub fn listens_here(self) -> bool {
        self != Kind::Remote
    }
}

/// `host:service_port` is the service; `listen_port` is where it opens:
/// on this computer's 127.0.0.1 (Local, Dynamic) or the server's localhost (Remote).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub profile_id: String,
    #[serde(default)]
    pub kind: Kind,
    /// 0: automatic, see [`preferred_listen`].
    #[serde(default)]
    pub listen_port: u16,
    /// Local: as the server resolves it. Remote: as this computer does. Unused for Dynamic.
    #[serde(default = "localhost")]
    pub host: String,
    /// Unused for Dynamic.
    #[serde(default)]
    pub service_port: u16,
}

fn localhost() -> String {
    "localhost".into()
}

pub const MAX_NAME: usize = 60;
/// The usual SOCKS port.
const SOCKS: u16 = 1080;

/// What a tunnel usually opens, by name and port. "Other port" is the form's last choice.
pub const SERVICES: [(&str, u16); 7] = [
    ("PostgreSQL", 5432),
    ("MySQL / MariaDB", 3306),
    ("Redis", 6379),
    ("MongoDB", 27017),
    ("Elasticsearch", 9200),
    ("HTTP", 80),
    ("HTTPS", 443),
];

/// The service on `port`, as an index into [`SERVICES`].
pub fn service_of(port: u16) -> Option<usize> {
    SERVICES.iter().position(|(_, p)| *p == port)
}

/// "db-1 · PostgreSQL", "db-1 · port 8081", "db-1 · share port 3000", "db-1 · SOCKS proxy".
pub fn default_name(server: &str, kind: Kind, port: u16) -> String {
    let what = match (kind, service_of(port)) {
        (Kind::Dynamic, _) => "SOCKS proxy".to_owned(),
        (Kind::Remote, _) => format!("share port {port}"),
        (Kind::Local, Some(i)) => SERVICES[i].0.to_owned(),
        (Kind::Local, None) => format!("port {port}"),
    };
    format!("{server} \u{b7} {what}")
}

/// The port to open first: the one set, else 1080 for a proxy, else the
/// service's own port, moved above 1024 when it is a system port so no admin
/// rights are needed.
pub fn preferred_listen(rule: &Rule) -> u16 {
    match (rule.listen_port, rule.kind) {
        (0, Kind::Dynamic) => SOCKS,
        (0, _) if rule.service_port < 1024 => rule.service_port + 8000,
        (0, _) => rule.service_port,
        (p, _) => p,
    }
}

/// A port typed in a form: 1-65535, nothing else.
pub fn parse_port(text: &str, what: &str) -> Result<u16, String> {
    match text.trim().parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(format!("{what} must be a number from 1 to 65535.")),
    }
}

/// The local port could not be opened: said on the tunnel's row, since the
/// server is not at fault. None for any other error.
pub fn bind_error(msg: &str) -> Option<String> {
    let rest = msg.split("cannot listen on port ").nth(1)?;
    let port = rest.split(':').next()?;
    Some(if rest.contains("in use") {
        format!("Port {port} on this computer is already in use. Stop what uses it, or edit the tunnel and leave Local port empty to pick a free one.")
    } else {
        format!("Port {port} on this computer cannot be opened.")
    })
}

/// A user-facing message for the first problem with `rule`; `others` are the
/// saved rules (the one being edited is skipped by id).
pub fn validate(rule: &Rule, others: &[Rule]) -> Result<(), String> {
    let name = rule.name.trim();
    if name.is_empty() {
        return Err("Name is required.".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("Name must be {MAX_NAME} characters or fewer."));
    }
    if rule.profile_id.is_empty() {
        return Err("Choose the server to forward through.".into());
    }
    if rule.kind != Kind::Dynamic {
        let host = rule.host.trim();
        if host.is_empty() {
            return Err("Destination host is required.".into());
        }
        if host.chars().any(char::is_whitespace) {
            return Err("Destination host cannot contain spaces.".into());
        }
        if rule.service_port == 0 {
            return Err("Choose the service, or type its port.".into());
        }
    }
    let others = others.iter().filter(|o| o.id != rule.id);
    if others.clone().any(|o| o.name.trim().to_lowercase() == name.to_lowercase()) {
        return Err("Another tunnel already has this name.".into());
    }
    // Two set ports clash where they open: this computer, or the same server.
    // Automatic ones never do: a busy one is swapped for a free one at start.
    let same_place = |o: &Rule| match (rule.kind.listens_here(), o.kind.listens_here()) {
        (true, true) => true,
        (false, false) => o.profile_id == rule.profile_id,
        _ => false,
    };
    if let Some(o) = others.clone().find(|o| rule.listen_port != 0 && o.listen_port == rule.listen_port && same_place(o)) {
        return Err(format!("Port {} is already used by \u{201c}{}\u{201d}.", rule.listen_port, o.name));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: &str, name: &str, port: u16) -> Rule {
        Rule { id: id.into(), name: name.into(), profile_id: "p".into(), kind: Kind::Local, listen_port: port, host: "db.internal".into(), service_port: 5432 }
    }

    #[test]
    fn ports() {
        assert_eq!(parse_port(" 5432 ", "Local port"), Ok(5432));
        for bad in ["", "0", "65536", "-1", "80a"] {
            assert_eq!(parse_port(bad, "Local port"), Err("Local port must be a number from 1 to 65535.".into()));
        }
    }

    #[test]
    fn bind_errors() {
        let busy = "invalid request: cannot listen on port 15432: Address already in use (os error 48)";
        assert_eq!(bind_error(busy).unwrap(), "Port 15432 on this computer is already in use. Stop what uses it, or edit the tunnel and leave Local port empty to pick a free one.");
        assert_eq!(bind_error("cannot listen on port 80: Permission denied").unwrap(), "Port 80 on this computer cannot be opened.");
        assert_eq!(bind_error("authentication failed"), None);
    }

    #[test]
    fn rules() {
        let saved = [rule("a", "DB", 5432)];
        assert_eq!(validate(&rule("b", "Web", 8080), &saved), Ok(()));
        assert_eq!(validate(&rule("a", "DB", 5432), &saved), Ok(()), "editing itself");
        assert_eq!(validate(&rule("b", " db ", 8080), &saved), Err("Another tunnel already has this name.".into()));
        assert_eq!(validate(&rule("b", "Web", 5432), &saved), Err("Port 5432 is already used by \u{201c}DB\u{201d}.".into()));
        assert_eq!(validate(&rule("b", "", 1), &[]), Err("Name is required.".into()));
        let mut r = rule("b", "Web", 1);
        r.profile_id.clear();
        assert_eq!(validate(&r, &[]), Err("Choose the server to forward through.".into()));
        r = rule("b", "Web", 1);
        r.host = "a b".into();
        assert_eq!(validate(&r, &[]), Err("Destination host cannot contain spaces.".into()));
        r.host = " ".into();
        assert_eq!(validate(&r, &[]), Err("Destination host is required.".into()));
    }

    #[test]
    fn kinds() {
        // A proxy needs no destination.
        let mut socks = rule("s", "Proxy", 0);
        (socks.kind, socks.host, socks.service_port) = (Kind::Dynamic, String::new(), 0);
        assert_eq!(validate(&socks, &[]), Ok(()));
        assert_eq!(preferred_listen(&socks), 1080);
        // The same port on the server and on this computer does not clash.
        let mut share = rule("r", "Share", 5432);
        share.kind = Kind::Remote;
        assert_eq!(validate(&share, &[rule("a", "DB", 5432)]), Ok(()));
        // On the same server it does; on another server it does not.
        let mut other = share.clone();
        (other.id, other.name) = ("r2".into(), "Share 2".into());
        assert!(validate(&other, &[share.clone()]).is_err());
        other.profile_id = "q".into();
        assert_eq!(validate(&other, &[share]), Ok(()));
        assert_eq!(default_name("db-1", Kind::Remote, 3000), "db-1 \u{b7} share port 3000");
        assert_eq!(default_name("db-1", Kind::Dynamic, 0), "db-1 \u{b7} SOCKS proxy");
    }

    #[test]
    fn automatic_port() {
        let mut r = rule("a", "DB", 0);
        assert_eq!(preferred_listen(&r), 5432);
        r.service_port = 443;
        assert_eq!(preferred_listen(&r), 8443);
        r.listen_port = 6000;
        assert_eq!(preferred_listen(&r), 6000);
        assert_eq!(validate(&rule("b", "Web", 0), &[rule("a", "DB", 0)]), Ok(()), "two automatic ports");
        assert_eq!(default_name("db-1", Kind::Local, 5432), "db-1 \u{b7} PostgreSQL");
        assert_eq!(default_name("db-1", Kind::Local, 8081), "db-1 \u{b7} port 8081");
    }

    #[test]
    fn missing_fields_have_defaults() {
        let r: Rule = serde_json::from_str(r#"{"id":"a","name":"n","profileId":"p","servicePort":5432}"#).unwrap();
        assert_eq!((r.kind, r.listen_port, r.host.as_str()), (Kind::Local, 0, "localhost"));
        let j = serde_json::to_value(&r).unwrap();
        assert_eq!(j["kind"], "local");
        assert!(j.get("listenPort").is_some() && j.get("servicePort").is_some() && j.get("profileId").is_some());
    }
}
