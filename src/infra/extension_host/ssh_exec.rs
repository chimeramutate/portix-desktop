//! An extension's command on a server, over Portix's own SSH: the password
//! comes from the keychain, every argument is quoted for the server's shell,
//! and a host key nobody trusted yet is handed to the UI to ask about.
//! Nothing here touches the user's SSH profiles.

use std::sync::Mutex;
use std::time::Duration;

use portix_ssh::domain::errors::PortixError;
use portix_ssh::domain::profile::SshProfile;

const TIMEOUT: Duration = Duration::from_secs(60);

pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: Option<String>,
    pub key_file: Option<String>,
}

/// A host key the user has to confirm before an extension can connect.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingKey {
    pub host: String,
    pub port: u16,
    pub fingerprint: String,
}

static PENDING: Mutex<Option<PendingKey>> = Mutex::new(None);

/// The host key an extension's connection stopped at, once.
pub fn take_pending() -> Option<PendingKey> {
    PENDING.lock().unwrap().take()
}

/// `command 'a' 'it'\''s'`: each argument in single quotes, which a POSIX
/// shell takes as plain text, a quote inside closed and reopened.
pub fn command_line(command: &str, args: &[String]) -> String {
    std::iter::once(command.to_owned()).chain(args.iter().map(|a| format!("'{}'", a.replace('\'', r"'\''")))).collect::<Vec<_>>().join(" ")
}

/// A host name or address and a user, as plain text: no spaces or control characters.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 255 && !s.starts_with('-') && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Why it failed, without the user or host, which the extension would show.
fn said(e: &anyhow::Error, t: &Target) -> String {
    let text = match e.downcast_ref::<PortixError>() {
        Some(PortixError::HostKeyUnknown { host, port, fingerprint }) => {
            *PENDING.lock().unwrap() = Some(PendingKey { host: host.clone(), port: *port, fingerprint: fingerprint.clone() });
            return "Portix has not connected to this server before. Check its key in the bar at the top, trust it, then try again.".into();
        }
        Some(PortixError::HostKeyChanged { .. }) => return "This server's key is not the one Portix trusted before. Ask the server's admin before connecting.".into(),
        _ => format!("{e:#}"),
    };
    let mut text = text.replace(&format!("{}@{}", t.user, t.host), "the server").replace(&t.host, "the server");
    if t.user.len() > 2 {
        text = text.replace(&t.user, "the user");
    }
    text
}

pub fn run(t: Target, command: &str, args: &[String]) -> Result<String, String> {
    if crate::infra::ssh::backend::on() {
        return Err(format!("Extensions do not connect to servers in demo mode, so {command} did not run."));
    }
    if !plain(&t.host) || !plain(&t.user) || t.port == 0 {
        return Err("The server's address, port or user is not valid.".into());
    }
    let line = command_line(command, args);
    #[cfg(test)]
    return test_server(&line);
    #[cfg(not(test))]
    {
        // Portix keeps one connection per profile and reuses it; a password
        // typed again must not reuse a connection made with the old one.
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (&t.password, &t.key_file).hash(&mut h);
        let profile = SshProfile {
            id: format!("extension-{:x}", h.finish()),
            name: String::new(),
            host: t.host.clone(),
            port: t.port,
            username: t.user.clone(),
            password: t.password.clone(),
            private_key_path: t.key_file.clone(),
            key_passphrase: None,
            jump_host: None,
            forward_agent: false,
            command: None,
        };
        let ran = crate::infra::runtime::runtime().block_on(async { tokio::time::timeout(TIMEOUT, portix_ssh::api::ssh::exec_on_profile(profile, line, None)).await });
        match ran {
            Ok(r) => r.map_err(|e| said(&e, &t)),
            Err(_) => Err(format!("The server did not answer within {} s.", TIMEOUT.as_secs())),
        }
    }
}

/// Tests run the command line with this computer's `sh` in place of a
/// server's, so the quoting is what a real shell sees.
#[cfg(test)]
fn test_server(line: &str) -> Result<String, String> {
    let out = std::process::Command::new("sh").arg("-c").arg(line).output().map_err(|e| e.to_string())?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() { Ok(text) } else { Err(text.lines().last().unwrap_or("failed").to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_reach_the_server_as_plain_text() {
        let args: Vec<String> = ["a b", "it's", "$(id)", "`x`;rm -rf ~", "--context=prod"].iter().map(|s| s.to_string()).collect();
        assert_eq!(test_server(&command_line("printf '%s|'", &args)).unwrap(), "a b|it's|$(id)|`x`;rm -rf ~|--context=prod|");
    }

    #[test]
    fn errors_never_name_the_user_or_host() {
        let t = Target { host: "172.24.66.36".into(), port: 22, user: "root".into(), password: None, key_file: None };
        let e = anyhow::anyhow!("root@172.24.66.36: Permission denied (publickey,password).");
        assert_eq!(said(&e, &t), "the server: Permission denied (publickey,password).");
        let e = anyhow::Error::new(PortixError::HostKeyUnknown { host: "172.24.66.36".into(), port: 22, fingerprint: "SHA256:abc".into() });
        assert!(!said(&e, &t).contains("172.24"));
        assert_eq!(take_pending(), Some(PendingKey { host: "172.24.66.36".into(), port: 22, fingerprint: "SHA256:abc".into() }));
        assert_eq!(take_pending(), None, "asked once");
    }

    #[test]
    fn odd_targets_are_refused() {
        for (host, user) in [("", "root"), ("-oProxyCommand=x", "root"), ("a b", "root"), ("h", "")] {
            let t = Target { host: host.into(), port: 22, user: user.into(), password: None, key_file: None };
            assert!(run(t, "true", &[]).is_err(), "{host:?} {user:?}");
        }
    }
}
