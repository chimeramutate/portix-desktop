//! `--demo`: the whole app on sample data, with no network, Keychain or real
//! home folder. The home folder, `~/.portix` and `~/.ssh` move into a fresh
//! temp folder, and a second folder in it plays the server for SSH and SFTP.
//!
//! `ssh` and `sftp` below have the portix-ssh signatures, so call sites only
//! change their import; outside demo mode each call goes to portix-ssh.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use portix_ssh::domain::errors::PortixError;
use portix_ssh::domain::profile::SshProfile;
use tokio::sync::{mpsc, oneshot};

/// Remote listings as the panes show them.
impl From<portix_ssh::domain::sftp::RemoteFileEntry> for crate::domain::sftp::files::Entry {
    fn from(e: portix_ssh::domain::sftp::RemoteFileEntry) -> Self {
        crate::domain::sftp::files::Entry {
            name: e.name,
            path: e.path,
            is_dir: e.is_directory,
            size: e.size_bytes,
            modified: e.modified_unix_seconds,
            // 0: the server did not report permissions (S3 and WebDAV never do).
            mode: (e.mode != 0).then_some(e.mode),
            owner: e.owner,
        }
    }
}

static ROOT: OnceLock<PathBuf> = OnceLock::new();
/// Keychain stand-in: (profile id, secret), in memory only.
static SECRETS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static TRUSTED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Open terminal sessions, where their keystrokes go, and the OS they report.
static SHELLS: Mutex<Vec<(String, mpsc::UnboundedSender<Vec<u8>>, &'static str)>> = Mutex::new(Vec::new());
static SFTP: Mutex<Vec<String>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Asks for the host key on first connect.
const NEW_HOST: &str = "staging-1.demo.internal";
/// Never answers.
const DOWN_HOST: &str = "legacy.demo.internal";
const REMOTE_HOME: &str = "/home/demo";

/// The OS each sample server reports, so connecting keeps its logo.
fn os_of(profile_id: &str) -> &'static str {
    match profile_id {
        "demo-db" => "Debian GNU/Linux 12",
        "demo-bastion" => "Alpine Linux 3.20",
        "demo-api" => "Red Hat Enterprise Linux 9.4",
        _ => "Ubuntu 24.04 LTS",
    }
}

pub fn on() -> bool {
    ROOT.get().is_some()
}

/// Seeds a fresh sample folder and switches the app to it.
pub fn enable() -> io::Result<()> {
    let root = std::env::temp_dir().join(format!("portix-demo-{}", std::process::id()));
    seed(&root)?;
    // Canonical, so it compares equal to the canonical paths the Files view lists.
    let _ = ROOT.set(fs::canonicalize(root)?);
    Ok(())
}

/// The user's home folder; the sample one in demo mode.
pub fn home() -> Option<PathBuf> {
    match ROOT.get() {
        Some(root) => Some(root.join("home")),
        None => std::env::home_dir(),
    }
}

pub fn secret(id: &str) -> Option<String> {
    SECRETS.lock().unwrap().iter().find(|(i, _)| i == id).map(|(_, s)| s.clone())
}

pub fn save_secret(id: &str, secret: &str) {
    forget_secret(id);
    SECRETS.lock().unwrap().push((id.into(), secret.into()));
}

pub fn forget_secret(id: &str) {
    SECRETS.lock().unwrap().retain(|(i, _)| i != id);
}

fn root() -> &'static Path {
    ROOT.get().expect("demo mode is off")
}

fn next_id(kind: &str) -> String {
    format!("demo-{kind}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

const PROFILES: &str = r#"[
  {"id":"demo-web","osIconAsset":"assets/icons/os/ubuntu-linux.svg","name":"web-1","group":"Production","color":"green","host":"web-1.demo.internal","port":22,
   "username":"deploy","authMethod":"sshKey","credentialLabel":"","tags":["nginx","frontend"],"defaultPath":"/var/www"},
  {"id":"demo-db","osIconAsset":"assets/icons/os/debian-linux.svg","name":"db-primary","group":"Production","color":"blue","host":"db-1.demo.internal","port":22,
   "username":"postgres","authMethod":"password","credentialLabel":"","tags":["postgres"],"defaultPath":""},
  {"id":"demo-bastion","osIconAsset":"assets/icons/os/linux.svg","name":"bastion","group":"Production","color":"amber","host":"bastion.demo.internal","port":2222,
   "username":"ops","authMethod":"sshKey","credentialLabel":"","tags":[],"defaultPath":""},
  {"id":"demo-api","osIconAsset":"assets/icons/os/redhat-linux.svg","name":"api-internal","group":"Production","color":"cyan","host":"api.demo.internal","port":22,
   "username":"deploy","authMethod":"sshKey","credentialLabel":"","tags":["via bastion"],"jumpProfileId":"demo-bastion","defaultPath":""},
  {"id":"demo-staging","osIconAsset":"","name":"staging-1","group":"Staging","color":"green","host":"staging-1.demo.internal","port":22,
   "username":"deploy","authMethod":"sshKey","credentialLabel":"","tags":["new host key"],"defaultPath":""},
  {"id":"demo-legacy","name":"legacy-box","group":"Staging","color":"pink","host":"legacy.demo.internal","port":22,
   "username":"admin","authMethod":"password","credentialLabel":"","tags":["offline"],"defaultPath":""}
]"#;

fn seed(root: &Path) -> io::Result<()> {
    let _ = fs::remove_dir_all(root);
    let home = root.join("home");
    for dir in [".portix", ".ssh", "Documents/reports", "Downloads"] {
        fs::create_dir_all(home.join(dir))?;
    }
    fs::write(home.join(".portix/profiles.json"), PROFILES)?;
    fs::write(home.join("Documents/notes.txt"), "Sample file for the Portix demo.\n")?;
    fs::write(home.join("Documents/reports/q3.csv"), "month,requests\njul,120\naug,135\nsep,128\n")?;
    sized(&home.join("Downloads/release-1.4.2.tar.gz"), 6 << 20)?;

    let remote = root.join("remote");
    for dir in ["home/demo/app/config", "home/demo/logs", "home/demo/backups", "var/www/html/assets", "etc"] {
        fs::create_dir_all(remote.join(dir))?;
    }
    fs::write(remote.join("home/demo/.bashrc"), "export EDITOR=vim\n")?;
    fs::write(remote.join("home/demo/app/config/app.yml"), "port: 8080\nlog_level: info\n")?;
    fs::write(remote.join("home/demo/logs/app.log"), "INFO started on :8080\nWARN slow query (812 ms)\n")?;
    sized(&remote.join("home/demo/backups/db-2026-11-30.sql.gz"), 12 << 20)?;
    fs::write(remote.join("var/www/html/index.html"), "<h1>It works</h1>\n")?;
    fs::write(remote.join("etc/hostname"), "web-1\n")?;
    Ok(())
}

/// A file of `len` zero bytes, without writing them.
fn sized(path: &Path, len: u64) -> io::Result<()> {
    fs::File::create(path)?.set_len(len)
}

/// `path` as an absolute remote path: `~` is the remote home, and `..` never
/// climbs above `/`, so nothing outside the sample server is reachable.
fn clean(path: &str) -> String {
    let full = match path.strip_prefix('~') {
        Some(rest) => format!("{REMOTE_HOME}{rest}"),
        None if path.starts_with('/') => path.to_owned(),
        None => format!("{REMOTE_HOME}/{path}"),
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in Path::new(&full).components() {
        match c {
            Component::Normal(s) => parts.push(s.to_str().unwrap_or_default()),
            Component::ParentDir => drop(parts.pop()),
            _ => {}
        }
    }
    format!("/{}", parts.join("/"))
}

fn server_path(path: &str) -> PathBuf {
    root().join("remote").join(clean(path).trim_start_matches('/'))
}

/// What a server would say to a connect, hop by hop.
fn reach(profile: &SshProfile) -> Result<(), PortixError> {
    let mut hop = Some(profile);
    while let Some(h) = hop {
        if h.host == DOWN_HOST {
            return Err(PortixError::ConnectionTimeout);
        }
        if h.host == NEW_HOST && !TRUSTED.lock().unwrap().contains(&h.host) {
            return Err(PortixError::HostKeyUnknown { host: h.host.clone(), port: h.port, fingerprint: fingerprint() });
        }
        hop = h.jump_host.as_deref();
    }
    Ok(())
}

fn fingerprint() -> String {
    "SHA256:dEm0kEyN0tReAl+4f2c9a7b1e6d3f8a0c5b2e9d7f1a4c6b8e0d".into()
}

/// The pause a real handshake takes, so the "connecting" state is visible.
/// A host that never answers takes as long as a real timeout starts to feel,
/// so the loading screen's slow state can be seen.
async fn handshake(profile: &SshProfile) {
    let mut hop = Some(profile);
    let mut down = false;
    while let Some(h) = hop {
        down |= h.host == DOWN_HOST;
        hop = h.jump_host.as_deref();
    }
    tokio::time::sleep(if down { Duration::from_secs(12) } else { Duration::from_millis(500) }).await;
}

/// One shell command; None ends the session.
fn run(cmd: &str, user: &str, host: &str, ls: impl Fn(bool) -> Vec<String>) -> Option<String> {
    let (name, args) = cmd.split_once(' ').unwrap_or((cmd, ""));
    let out = match name {
        "" => String::new(),
        "exit" | "logout" => return None,
        "help" => "Commands: ls [-a], pwd, whoami, hostname, uname [-a], uptime, echo, clear, exit\r\n\
                   drop-files ends this server's Files sessions, to try Reconnect.\r\n"
            .into(),
        "ls" => {
            let names = ls(args.contains('a'));
            if names.is_empty() { String::new() } else { format!("{}\r\n", names.join("  ")) }
        }
        "pwd" => format!("{REMOTE_HOME}\r\n"),
        "whoami" => format!("{user}\r\n"),
        "hostname" => format!("{host}\r\n"),
        "uname" if args.is_empty() => "Linux\r\n".into(),
        "uname" => format!("Linux {host} 6.8.0-demo x86_64 GNU/Linux\r\n"),
        "uptime" => " 10:00:00 up 12 days,  3:04,  1 user,  load average: 0.12, 0.08, 0.05\r\n".into(),
        "echo" => format!("{args}\r\n"),
        "clear" => "\x1b[2J\x1b[H".into(),
        "drop-files" => {
            SFTP.lock().unwrap().clear();
            "Files sessions dropped.\r\n".into()
        }
        _ => format!("{name}: command not found\r\n"),
    };
    Some(out)
}

fn list_home(all: bool) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(server_path(REMOTE_HOME))
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.retain(|n| all || !n.starts_with('.'));
    names.sort();
    names
}

/// A line-editing shell over the terminal byte stream.
async fn shell(
    user: String,
    host: String,
    mut input: mpsc::UnboundedReceiver<Vec<u8>>,
    out: mpsc::Sender<Vec<u8>>,
    closed: oneshot::Sender<Option<String>>,
) {
    let prompt = format!("\x1b[32m{user}@{host}\x1b[0m:\x1b[34m~\x1b[0m$ ");
    let hello = format!("Portix demo session: this is not a real server.\r\nType help to see what it understands.\r\n\r\n{prompt}");
    if out.send(hello.into_bytes()).await.is_err() {
        return;
    }
    let (mut line, mut escape) = (String::new(), false);
    while let Some(bytes) = input.recv().await {
        let mut echo = String::new();
        for c in String::from_utf8_lossy(&bytes).chars() {
            if escape {
                // Arrow keys and the like: `ESC [ ... letter`, not part of the line.
                escape = !(c.is_ascii_alphabetic() || c == '~');
                continue;
            }
            match c {
                '\x1b' => escape = true,
                '\r' | '\n' => {
                    echo.push_str("\r\n");
                    match run(std::mem::take(&mut line).trim(), &user, &host, list_home) {
                        Some(text) => echo.push_str(&text),
                        None => {
                            let _ = out.send(echo.into_bytes()).await;
                            let _ = closed.send(None);
                            return;
                        }
                    }
                    echo.push_str(&prompt);
                }
                '\x7f' | '\x08' if line.pop().is_some() => echo.push_str("\x08 \x08"),
                '\x03' => {
                    line.clear();
                    echo.push_str("^C\r\n");
                    echo.push_str(&prompt);
                }
                c if !c.is_control() => {
                    line.push(c);
                    echo.push(c);
                }
                _ => {}
            }
        }
        if out.send(echo.into_bytes()).await.is_err() {
            return;
        }
    }
}

/// A demo file's permission bits; Windows has only read-only or not.
fn mode_of(md: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&md.permissions()) & 0o7777;
    #[cfg(not(unix))]
    match (md.is_dir(), md.permissions().readonly()) {
        (true, _) => 0o755,
        (false, true) => 0o444,
        (false, false) => 0o644,
    }
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    return fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode));
    #[cfg(not(unix))]
    {
        let mut p = fs::metadata(path)?.permissions();
        p.set_readonly(mode & 0o200 == 0);
        fs::set_permissions(path, p)
    }
}

pub mod ssh {
    use super::*;
    use portix_ssh::api::ssh as real;
    use portix_ssh::application::session_manager::SessionIo;
    use portix_ssh::domain::session::{ConnectionStatus, RemoteSystemSnapshot, SessionInfo};

    pub use real::{ForwardInfo, HostKeyInfo, answer_auth_prompts};

    pub async fn connect(profile: SshProfile, cols: u32, rows: u32) -> Result<(SessionInfo, SessionIo), PortixError> {
        if !on() {
            return real::connect(profile, cols, rows).await;
        }
        handshake(&profile).await;
        reach(&profile)?;
        let id = next_id("ssh");
        let (out_tx, output) = mpsc::channel(64);
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let (closed_tx, closed) = oneshot::channel();
        SHELLS.lock().unwrap().push((id.clone(), in_tx, os_of(&profile.id)));
        let host = profile.host.split('.').next().unwrap_or_default().to_owned();
        tokio::spawn(shell(profile.username.clone(), host, in_rx, out_tx, closed_tx));
        let info = SessionInfo { id, profile_id: profile.id.clone(), status: ConnectionStatus::Connected };
        Ok((info, SessionIo { output, closed }))
    }

    /// Dropping the shell's input ends it, and the view shows "[process exited]".
    pub async fn disconnect(id: String) -> anyhow::Result<()> {
        if !on() {
            return real::disconnect(id).await;
        }
        SHELLS.lock().unwrap().retain(|(i, ..)| *i != id);
        Ok(())
    }

    pub async fn send_terminal_input(id: String, data: Vec<u8>) -> anyhow::Result<()> {
        if !on() {
            return real::send_terminal_input(id, data).await;
        }
        let shells = SHELLS.lock().unwrap();
        let (_, tx, _) = shells.iter().find(|(i, ..)| *i == id).ok_or(PortixError::SessionNotFound(id.clone()))?;
        Ok(tx.send(data)?)
    }

    pub async fn resize_terminal(id: String, cols: u32, rows: u32) -> anyhow::Result<()> {
        if on() { Ok(()) } else { real::resize_terminal(id, cols, rows).await }
    }

    pub async fn remote_system_snapshot(id: String) -> anyhow::Result<RemoteSystemSnapshot> {
        if !on() {
            return real::remote_system_snapshot(id).await;
        }
        let os = SHELLS.lock().unwrap().iter().find(|(i, ..)| *i == id).map(|(.., os)| *os);
        let os = os.ok_or(PortixError::SessionNotFound(id))?;
        let gb = 1u64 << 30;
        Ok(RemoteSystemSnapshot {
            os: os.into(),
            hostname: "demo".into(),
            uptime: " 10:00:00 up 12 days,  3:04,  1 user,  load average: 0.12".into(),
            memory: String::new(),
            disk: String::new(),
            memory_used_bytes: 11 * gb,
            memory_free_bytes: 5 * gb,
            memory_total_bytes: 16 * gb,
            disk_used_bytes: 41 * gb,
            disk_free_bytes: 59 * gb,
            disk_total_bytes: 100 * gb,
        })
    }

    pub fn pending_host_key(host: String, port: u16) -> Option<HostKeyInfo> {
        if !on() {
            return real::pending_host_key(host, port);
        }
        (host == NEW_HOST).then(|| HostKeyInfo { algorithm: "ssh-ed25519".into(), fingerprint: fingerprint(), changed_line: None })
    }

    /// Demo tunnels: (forward, listener task). The listener is real, so a
    /// busy port fails as it would; connections are accepted and closed.
    static FORWARDS: Mutex<Vec<(ForwardInfo, tokio::task::AbortHandle)>> = Mutex::new(Vec::new());

    pub async fn start_local_forward(profile: SshProfile, local_port: u16, remote_host: String, remote_port: u16) -> anyhow::Result<ForwardInfo> {
        if !on() {
            return real::start_local_forward(profile, local_port, remote_host, remote_port).await;
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", local_port))
            .await
            .map_err(|e| PortixError::InvalidRequest(format!("cannot listen on port {local_port}: {e}")))?;
        handshake(&profile).await;
        reach(&profile)?;
        let info = ForwardInfo { id: next_id("tunnel"), profile_id: profile.id.clone(), local_port: listener.local_addr()?.port(), remote_host, remote_port, socks: false, reverse: false };
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });
        FORWARDS.lock().unwrap().push((copy(&info), task.abort_handle()));
        Ok(info)
    }

    /// Demo: the server side is imaginary, so this only signs in and reports the port.
    pub async fn start_remote_forward(profile: SshProfile, remote_port: u16, local_host: String, local_port: u16) -> anyhow::Result<ForwardInfo> {
        if !on() {
            return real::start_remote_forward(profile, remote_port, local_host, local_port).await;
        }
        handshake(&profile).await;
        reach(&profile)?;
        let info = ForwardInfo { id: next_id("tunnel"), profile_id: profile.id.clone(), local_port, remote_host: local_host, remote_port, socks: false, reverse: true };
        let task = tokio::spawn(std::future::pending::<()>());
        FORWARDS.lock().unwrap().push((copy(&info), task.abort_handle()));
        Ok(info)
    }

    pub async fn start_socks_proxy(profile: SshProfile, local_port: u16) -> anyhow::Result<ForwardInfo> {
        if !on() {
            return real::start_socks_proxy(profile, local_port).await;
        }
        let mut info = start_local_forward(profile, local_port, String::new(), 0).await?;
        info.socks = true;
        if let Some((f, _)) = FORWARDS.lock().unwrap().iter_mut().find(|(f, _)| f.id == info.id) {
            f.socks = true;
        }
        Ok(info)
    }

    pub fn stop_local_forward(id: String) {
        if !on() {
            return real::stop_local_forward(id);
        }
        FORWARDS.lock().unwrap().retain(|(f, task)| f.id != id || {
            task.abort();
            false
        });
    }

    /// Tunnels still running; a real one ends on its own when its connection drops.
    pub fn list_local_forwards() -> Vec<ForwardInfo> {
        if !on() {
            return real::list_local_forwards();
        }
        FORWARDS.lock().unwrap().iter().map(|(f, _)| copy(f)).collect()
    }

    fn copy(f: &ForwardInfo) -> ForwardInfo {
        ForwardInfo { id: f.id.clone(), profile_id: f.profile_id.clone(), local_port: f.local_port, remote_host: f.remote_host.clone(), remote_port: f.remote_port, socks: f.socks, reverse: f.reverse }
    }

    /// The limits, in seconds, for connections opened from now on: reaching
    /// the server, signing in and one SFTP command.
    pub fn set_timeouts(connect: u64, auth: u64, sftp: u64) {
        real::set_timeouts(connect, auth, sftp);
    }

    /// Trusted for this run only; known_hosts is never written.
    pub fn trust_host_key(host: String, port: u16, fingerprint: String) -> anyhow::Result<()> {
        if !on() {
            return real::trust_host_key(host, port, fingerprint);
        }
        TRUSTED.lock().unwrap().push(host);
        Ok(())
    }
}

pub mod sftp {
    use super::*;
    use crate::domain::sftp::files;
    use crate::infra::sftp::local_fs;
    use crate::infra::storage as store;
    use portix_ssh::api::sftp as real;
    use portix_ssh::domain::sftp::{RemoteFileEntry, TransferProgress};

    fn live(id: &str) -> anyhow::Result<()> {
        if SFTP.lock().unwrap().iter().any(|i| i == id) {
            Ok(())
        } else {
            Err(PortixError::SessionNotFound(id.into()).into())
        }
    }

    pub async fn sftp_connect(profile: SshProfile) -> anyhow::Result<String> {
        if !on() {
            return real::sftp_connect(profile).await;
        }
        handshake(&profile).await;
        reach(&profile)?;
        let id = next_id("sftp");
        SFTP.lock().unwrap().push(id.clone());
        Ok(id)
    }

    pub async fn sftp_disconnect(id: String) {
        if store::is_store(&id) {
            return store::close(&id);
        }
        if !on() {
            return real::sftp_disconnect(id).await;
        }
        SFTP.lock().unwrap().retain(|i| *i != id);
    }

    pub async fn sftp_is_alive(id: String) -> bool {
        if store::is_store(&id) {
            return store::is_open(&id);
        }
        if on() { live(&id).is_ok() } else { real::sftp_is_alive(id).await }
    }

    pub async fn sftp_resolve(id: String, path: String) -> anyhow::Result<String> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.stat(&path).map(|e| e.path));
        }
        if !on() {
            return real::sftp_resolve(id, path).await;
        }
        live(&id)?;
        let path = clean(&path);
        fs::symlink_metadata(server_path(&path))?;
        Ok(path)
    }

    pub async fn sftp_list(id: String, path: String) -> anyhow::Result<Vec<RemoteFileEntry>> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.list(&path));
        }
        if !on() {
            return real::sftp_list(id, path).await;
        }
        live(&id)?;
        let dir = clean(&path);
        let mut out = Vec::new();
        for ent in fs::read_dir(server_path(&dir))? {
            let ent = ent?;
            let md = ent.metadata()?;
            let name = ent.file_name().to_string_lossy().into_owned();
            out.push(RemoteFileEntry {
                path: files::join_remote(&dir, &name),
                name,
                is_directory: md.is_dir(),
                size_bytes: md.len(),
                modified_unix_seconds: md.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64,
                mode: super::mode_of(&md),
                owner: Some("portix".into()),
            });
        }
        Ok(out)
    }

    pub async fn sftp_create_dir(id: String, path: String) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.mkdir(&path));
        }
        if !on() {
            return real::sftp_create_dir(id, path).await;
        }
        live(&id)?;
        Ok(fs::create_dir(server_path(&path))?)
    }

    pub async fn sftp_create_file(id: String, path: String) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.put(&path, Vec::new()));
        }
        if !on() {
            return real::sftp_create_file(id, path).await;
        }
        live(&id)?;
        fs::OpenOptions::new().write(true).create_new(true).open(server_path(&path))?;
        Ok(())
    }

    /// The file at `path` now: compared with what an open copy started from.
    pub async fn sftp_stat(id: String, path: String) -> anyhow::Result<RemoteFileEntry> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.stat(&path));
        }
        if !on() {
            return real::sftp_stat(id, path).await;
        }
        live(&id)?;
        let path = clean(&path);
        let md = fs::metadata(server_path(&path))?;
        Ok(RemoteFileEntry {
            name: files::base_name(&path),
            path,
            is_directory: md.is_dir(),
            size_bytes: md.len(),
            modified_unix_seconds: md.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64,
            mode: super::mode_of(&md),
            owner: Some("portix".into()),
        })
    }

    pub async fn sftp_write(id: String, path: String, data: Vec<u8>) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.put(&path, data));
        }
        if !on() {
            return real::sftp_write(id, path, data).await;
        }
        live(&id)?;
        Ok(fs::write(server_path(&path), data)?)
    }

    pub async fn sftp_chmod(id: String, path: String, mode: u32) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return Err(anyhow::anyhow!("Permissions are not used on this storage."));
        }
        if !on() {
            return real::sftp_chmod(id, path, mode).await;
        }
        live(&id)?;
        Ok(super::set_mode(&server_path(&path), mode)?)
    }

    pub async fn sftp_rename(id: String, from: String, to: String) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.rename(&from, &to));
        }
        if !on() {
            return real::sftp_rename(id, from, to).await;
        }
        live(&id)?;
        Ok(local_fs::rename_local(&server_path(&from), &server_path(&to))?)
    }

    pub async fn sftp_remove(id: String, path: String) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.remove(&path));
        }
        if !on() {
            return real::sftp_remove(id, path).await;
        }
        live(&id)?;
        if clean(&path) == "/" {
            return Err(PortixError::InvalidRequest("refusing to remove /".into()).into());
        }
        Ok(local_fs::remove_local(&server_path(&path))?)
    }

    pub async fn sftp_copy(id: String, from: String, to: String) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.copy(&from, &to));
        }
        if !on() {
            return real::sftp_copy(id, from, to).await;
        }
        live(&id)?;
        Ok(local_fs::copy_local(&server_path(&from), &server_path(&to))?)
    }

    pub async fn sftp_download(
        id: String,
        remote: String,
        local: String,
        progress: impl FnMut(TransferProgress) -> bool,
    ) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.download(&remote, &local, progress));
        }
        if !on() {
            return real::sftp_download(id, remote, local, progress).await;
        }
        live(&id)?;
        slow_copy(&server_path(&remote), Path::new(&local), progress).await
    }

    pub async fn sftp_upload(
        id: String,
        local: String,
        remote: String,
        progress: impl FnMut(TransferProgress) -> bool,
    ) -> anyhow::Result<()> {
        if store::is_store(&id) {
            return store::run(&id, |s| s.upload(&local, &remote, progress));
        }
        if !on() {
            return real::sftp_upload(id, local, remote, progress).await;
        }
        live(&id)?;
        slow_copy(Path::new(&local), &server_path(&remote), progress).await
    }

    /// Copies in about 40 steps so progress and Cancel can be seen, through a
    /// `.portix-part` file like the real transfer.
    // ponytail: blocking file I/O on the runtime; fine for sample files, spawn_blocking if demo files grow.
    async fn slow_copy(from: &Path, to: &Path, mut progress: impl FnMut(TransferProgress) -> bool) -> anyhow::Result<()> {
        let total = fs::metadata(from)?.len();
        let mut part = to.as_os_str().to_owned();
        part.push(".portix-part");
        let part = PathBuf::from(part);
        let (mut src, mut dst) = (fs::File::open(from)?, fs::File::create(&part)?);
        let mut buf = vec![0; (total / 40).max(64 << 10) as usize];
        let mut done = 0;
        loop {
            if !progress(TransferProgress { done, total }) {
                return Err(PortixError::TransferCancelled.into());
            }
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            dst.write_all(&buf[..n])?;
            done += n as u64;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        Ok(fs::rename(part, to)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_stays_inside_the_sample_server() {
        assert_eq!(clean("~"), "/home/demo");
        assert_eq!(clean("~/logs"), "/home/demo/logs");
        assert_eq!(clean("logs/../app"), "/home/demo/app");
        assert_eq!(clean("/../../etc/passwd"), "/etc/passwd");
        assert_eq!(clean("/"), "/");
    }

    #[test]
    fn shell_commands() {
        let ls = |all: bool| if all { vec![".bashrc".into(), "app".into()] } else { vec!["app".into()] };
        assert_eq!(run("pwd", "u", "h", ls).as_deref(), Some("/home/demo\r\n"));
        assert_eq!(run("whoami", "u", "h", ls).as_deref(), Some("u\r\n"));
        assert_eq!(run("ls", "u", "h", ls).as_deref(), Some("app\r\n"));
        assert_eq!(run("ls -a", "u", "h", ls).as_deref(), Some(".bashrc  app\r\n"));
        assert_eq!(run("echo hi there", "u", "h", ls).as_deref(), Some("hi there\r\n"));
        assert_eq!(run("rm -rf /", "u", "h", ls).as_deref(), Some("rm: command not found\r\n"));
        assert_eq!(run("exit", "u", "h", ls), None);
    }

    /// Every sample profile loads and passes the connect checks.
    #[test]
    fn sample_profiles_are_valid() {
        let dir = std::env::temp_dir().join(format!("portix-demo-test-{}", std::process::id()));
        seed(&dir).unwrap();
        let all = crate::infra::ssh::store::load_profiles(&dir.join("home/.portix/profiles.json")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(all.len(), 6);
        for p in &all {
            crate::domain::ssh::connect::build(p, &all, &Default::default()).unwrap_or_else(|e| panic!("{}: {e}", p.name));
        }
    }
}
