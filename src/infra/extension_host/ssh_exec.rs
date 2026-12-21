//! An extension's command on a server, over Portix's own SSH: the password
//! comes from the keychain, every argument is quoted for the server's shell,
//! and a host key nobody trusted yet is handed to the UI to ask about.
//! The profiles themselves are only read.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
#[cfg(not(test))]
use std::time::Duration;

use portix_ssh::domain::errors::PortixError;
use portix_ssh::domain::profile::SshProfile;

#[cfg(not(test))]
const TIMEOUT: Duration = Duration::from_secs(60);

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

/// Why it failed, without any hop's user or host, which the extension would show.
fn said(e: &anyhow::Error, profile: &SshProfile) -> String {
    let text = match e.downcast_ref::<PortixError>() {
        Some(PortixError::HostKeyUnknown { host, port, fingerprint }) => {
            *PENDING.lock().unwrap() = Some(PendingKey { host: host.clone(), port: *port, fingerprint: fingerprint.clone() });
            return "Portix has not connected to this server before. Check its key in the bar at the top, trust it, then try again.".into();
        }
        Some(PortixError::HostKeyChanged { .. }) => return "This server's key is not the one Portix trusted before. Ask the server's admin before connecting.".into(),
        _ => format!("{e:#}"),
    };
    let mut text = text;
    let mut hop = Some(profile);
    while let Some(h) = hop {
        text = text.replace(&format!("{}@{}", h.username, h.host), "the server").replace(&h.host, "the server");
        if h.username.len() > 2 {
            text = text.replace(&h.username, "the user");
        }
        hop = h.jump_host.as_deref();
    }
    text
}

/// Runs `command args` on the server `profile` reaches, Portix's own way.
pub fn run(profile: SshProfile, command: &str, args: &[String]) -> Result<String, String> {
    if crate::infra::ssh::backend::on() {
        return Err(format!("Extensions do not connect to servers in demo mode, so {command} did not run."));
    }
    if !quoting_holds(&profile).map_err(|e| said(&e, &profile))? {
        return Err(format!("{command} did not run: this server's shell is not sh, bash, zsh or fish, so Portix cannot hand it an extension's arguments safely."));
    }
    exec(&profile, command_line(command, args)).map_err(|e| said(&e, &profile))
}

/// An argument cmd.exe or PowerShell would act on (`&`, `|`, `;`, `%y%`,
/// backticks) but a POSIX shell, quoted by `command_line`, echoes as is.
const PROBE: &str = "it's &|;$x%y%^\"z\"`w`";

/// Each server's verdict, asked once per profile.
// ponytail: kept until quit, so a server whose shell changes meanwhile is asked again only after a restart.
static POSIX: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Default::default);

/// Whether the server's shell takes `command_line`'s quoting as plain text:
/// it is asked to echo `PROBE`. Only an echo that comes back whole says yes;
/// a command that failed on the server says no, a connection that failed is the error.
fn quoting_holds(profile: &SshProfile) -> anyhow::Result<bool> {
    let key = format!("{profile:?}");
    if let Some(&ok) = POSIX.lock().unwrap().get(&key) {
        return Ok(ok);
    }
    let ok = match exec(profile, command_line("echo", &[PROBE.to_owned()])) {
        Ok(out) => echoed(&out),
        Err(e) if matches!(e.downcast_ref::<PortixError>(), Some(PortixError::InvalidRequest(m)) if m.starts_with("remote command exited")) => false,
        Err(e) => return Err(e),
    };
    POSIX.lock().unwrap().insert(key, ok);
    Ok(ok)
}

fn echoed(out: &str) -> bool {
    out.trim_end_matches(['\r', '\n']) == PROBE
}

#[cfg(not(test))]
fn exec(profile: &SshProfile, line: String) -> anyhow::Result<String> {
    let ran = crate::infra::runtime::runtime().block_on(async { tokio::time::timeout(TIMEOUT, portix_ssh::api::ssh::exec_on_profile(profile.clone(), line, None)).await });
    ran.unwrap_or_else(|_| Err(anyhow::anyhow!("The server did not answer within {} s.", TIMEOUT.as_secs())))
}

#[cfg(test)]
fn exec(_: &SshProfile, line: String) -> anyhow::Result<String> {
    test_server(&line).map_err(|e| PortixError::InvalidRequest(format!("remote command exited with 1: {e}")).into())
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
    fn only_a_posix_shell_gets_an_extension_s_arguments() {
        assert!(echoed(&test_server(&command_line("echo", &[PROBE.to_owned()])).unwrap()), "sh echoes the probe whole");
        // cmd.exe runs `echo 'it'\''s ` and then fails on `|`; PowerShell keeps the quotes.
        assert!(!echoed("'it'\\''s \r\n"));
        assert!(!echoed("it'\\''s &|;$x%y%^\"z\"`w`\r\n"));
        assert!(quoting_holds(&profile("h", "u")).unwrap());
    }

    fn profile(host: &str, user: &str) -> SshProfile {
        SshProfile { id: "p".into(), name: "n".into(), host: host.into(), port: 22, username: user.into(), password: None, private_key_path: None, key_passphrase: None, jump_host: None, forward_agent: false, command: None }
    }

    #[test]
    fn errors_never_name_the_user_or_host() {
        let mut t = profile("172.24.66.36", "root");
        t.jump_host = Some(Box::new(profile("10.9.9.9", "jumper")));
        let e = anyhow::anyhow!("root@172.24.66.36: Permission denied (publickey,password). via jumper@10.9.9.9");
        assert_eq!(said(&e, &t), "the server: Permission denied (publickey,password). via the server");
        let e = anyhow::Error::new(PortixError::HostKeyUnknown { host: "172.24.66.36".into(), port: 22, fingerprint: "SHA256:abc".into() });
        assert!(!said(&e, &t).contains("172.24"));
        assert_eq!(take_pending(), Some(PendingKey { host: "172.24.66.36".into(), port: 22, fingerprint: "SHA256:abc".into() }));
        assert_eq!(take_pending(), None, "asked once");
    }
}
