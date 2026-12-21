//! Cloud storage connections: `~/.portix/storage.json` (no secrets), their
//! secrets in the Keychain, and the open S3 and WebDAV stores the Files window
//! reaches through `backend::sftp` by an id starting with `store-`.

mod s3;
mod webdav;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use portix_ssh::domain::sftp::{RemoteFileEntry, TransferProgress};

use crate::domain::storage::{Conn, Kind};
use crate::infra::ssh::{keychain, store};

pub const SERVICE: &str = "Portix Storage";
const PREFIX: &str = "store-";

fn path(home: &Path) -> PathBuf {
    home.join(".portix/storage.json")
}

/// A missing file is no connections; a broken one is an error, never an empty list.
pub fn load(home: &Path) -> Result<Vec<Conn>, String> {
    match std::fs::read_to_string(path(home)) {
        Ok(text) => serde_json::from_str(&text).map_err(|_| "storage.json is damaged and cannot be read.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Could not read storage.json ({}).", e.kind())),
    }
}

fn save_all(home: &Path, conns: &[Conn]) -> Result<(), String> {
    let p = path(home);
    if let Some(dir) = p.parent() {
        crate::infra::extensions::ensure(dir)?;
    }
    store::write_atomic(&p, conns)
}

pub fn new_id() -> String {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    format!("storage-{micros}")
}

/// Blocking. Adds or replaces `conn`; `secret` (when given) goes to the
/// Keychain first, so a Keychain error leaves the file as it was.
pub fn save(home: &Path, conn: Conn, secret: Option<&str>) -> Result<(), String> {
    let mut all = load(home)?;
    if let Some(s) = secret {
        keychain::save(SERVICE, &conn.id, s)?;
    }
    match all.iter_mut().find(|c| c.id == conn.id) {
        Some(c) => *c = conn,
        None => all.push(conn),
    }
    save_all(home, &all)
}

/// Blocking. The entry goes first; a stale Keychain secret is harmless.
pub fn delete(home: &Path, id: &str) -> Result<(), String> {
    let mut all = load(home)?;
    all.retain(|c| c.id != id);
    save_all(home, &all)?;
    let _ = keychain::delete(SERVICE, id);
    Ok(())
}

pub fn has_secret(id: &str) -> bool {
    keychain::read(SERVICE, id).ok().flatten().is_some()
}

pub enum Store {
    S3(s3::S3),
    Dav(webdav::Dav),
}

static OPEN: LazyLock<Mutex<HashMap<String, Arc<Store>>>> = LazyLock::new(Default::default);
static NEXT: AtomicU64 = AtomicU64::new(1);

pub fn is_store(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// Blocking. Opens the saved connection `id` and checks it answers by listing
/// its top folder; gives the id the Files window uses.
pub fn open(home: &Path, id: &str) -> Result<String, String> {
    let conn = load(home)?.into_iter().find(|c| c.id == id).ok_or("This connection was deleted.")?;
    let secret = keychain::read(SERVICE, id)?.ok_or("No secret is saved for this connection. Edit it and enter one.")?;
    let store = match conn.kind {
        Kind::S3 { endpoint, region, bucket, access_key_id, path_style } => {
            Store::S3(s3::S3::new(&endpoint, &region, &bucket, &access_key_id, &secret, path_style)?)
        }
        Kind::WebDav { url, username } => Store::Dav(webdav::Dav::new(&url, &username, &secret)?),
    };
    store.list("/")?;
    let id = format!("{PREFIX}{}", NEXT.fetch_add(1, Ordering::Relaxed));
    OPEN.lock().unwrap().insert(id.clone(), Arc::new(store));
    Ok(id)
}

pub fn close(id: &str) {
    OPEN.lock().unwrap().remove(id);
}

pub fn is_open(id: &str) -> bool {
    OPEN.lock().unwrap().contains_key(id)
}

/// Runs blocking store work from the async Files calls; the progress
/// callbacks they pass are neither `Send` nor `'static`, so no `spawn_blocking`.
pub fn run<T>(id: &str, f: impl FnOnce(&Store) -> Result<T, String>) -> anyhow::Result<T> {
    let store = OPEN.lock().unwrap().get(id).cloned().ok_or_else(|| anyhow::anyhow!("This storage connection was closed."))?;
    // A cancelled upload comes back wrapped in the HTTP error, so by its text.
    let go = || {
        f(&store).map_err(|e| match e.contains(CANCELLED) {
            true => portix_ssh::domain::errors::PortixError::TransferCancelled.into(),
            false => anyhow::anyhow!(e),
        })
    };
    match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::block_in_place(go),
        Err(_) => go(),
    }
}

impl Store {
    pub fn list(&self, path: &str) -> Result<Vec<RemoteFileEntry>, String> {
        let mut entries = match self {
            Store::S3(s) => s.list(path),
            Store::Dav(d) => d.list(path),
        }?;
        entries.retain(|entry| crate::domain::storage::safe_entry_name(&entry.name));
        Ok(entries)
    }

    pub fn stat(&self, path: &str) -> Result<RemoteFileEntry, String> {
        match self {
            Store::S3(s) => s.stat(path),
            Store::Dav(d) => d.stat(path),
        }
    }

    pub fn mkdir(&self, path: &str) -> Result<(), String> {
        match self {
            Store::S3(s) => s.mkdir(path),
            Store::Dav(d) => d.mkdir(path),
        }
    }

    pub fn put(&self, path: &str, data: Vec<u8>) -> Result<(), String> {
        match self {
            Store::S3(s) => s.put(path, data),
            Store::Dav(d) => d.put(path, data),
        }
    }

    pub fn remove(&self, path: &str) -> Result<(), String> {
        if crate::domain::storage::norm(path) == "/" {
            return Err("Refusing to remove the top folder.".into());
        }
        match self {
            Store::S3(s) => s.remove(path),
            Store::Dav(d) => d.remove(path),
        }
    }

    pub fn copy(&self, from: &str, to: &str) -> Result<(), String> {
        match self {
            Store::S3(s) => s.copy(from, to),
            Store::Dav(d) => d.copy(from, to),
        }
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<(), String> {
        match self {
            Store::S3(s) => s.copy(from, to).and_then(|()| s.remove(from)),
            Store::Dav(d) => d.rename(from, to),
        }
    }

    /// Through a `.portix-part` file, renamed once complete, like an SFTP download.
    pub fn download(&self, remote: &str, local: &str, progress: impl FnMut(TransferProgress) -> bool) -> Result<(), String> {
        let (total, mut body) = match self {
            Store::S3(s) => s.get(remote)?,
            Store::Dav(d) => d.get(remote)?,
        };
        let part = format!("{local}.portix-part");
        let result = File::create(&part).map_err(io_err).and_then(|mut f| pump(&mut body, &mut f, total, progress));
        match result {
            Ok(()) => std::fs::rename(&part, local).map_err(io_err),
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                Err(e)
            }
        }
    }

    pub fn upload(&self, local: &str, remote: &str, progress: impl FnMut(TransferProgress) -> bool) -> Result<(), String> {
        let file = File::open(local).map_err(io_err)?;
        let total = file.metadata().map_err(io_err)?.len();
        let mut reader = Counted { inner: file, done: 0, total, progress };
        match self {
            Store::S3(s) => s.put_stream(remote, &mut reader, total),
            Store::Dav(d) => d.put_stream(remote, &mut reader, total),
        }
    }
}

use std::fs::File;

fn io_err(e: std::io::Error) -> String {
    e.to_string()
}

const CANCELLED: &str = "Transfer cancelled";
const NOT_A_FOLDER: &str = "This is a file, not a folder.";

fn pump(from: &mut dyn Read, to: &mut dyn Write, total: u64, mut progress: impl FnMut(TransferProgress) -> bool) -> Result<(), String> {
    let mut buf = vec![0; 256 << 10];
    let mut done = 0;
    loop {
        if !progress(TransferProgress { done, total }) {
            return Err(CANCELLED.into());
        }
        let n = from.read(&mut buf).map_err(io_err)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n]).map_err(io_err)?;
        done += n as u64;
    }
}

/// A file being uploaded, reporting progress as it is read; a `false` from
/// the callback stops the request.
pub struct Counted<R, F> {
    inner: R,
    done: u64,
    total: u64,
    progress: F,
}

impl<R: Read, F: FnMut(TransferProgress) -> bool> Read for Counted<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !(self.progress)(TransferProgress { done: self.done, total: self.total }) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, CANCELLED));
        }
        let n = self.inner.read(buf)?;
        self.done += n as u64;
        Ok(n)
    }
}

/// The HTTP client both stores use. No redirects: one would carry the
/// signature or password to wherever it points.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .build()
        .into()
}

/// RFC 3986 unreserved characters stay; `/` too when `keep_slash`.
fn enc(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A request that got no answer, in words; the library's text only when it is something else.
fn net_error(e: ureq::Error) -> String {
    let io = match &e {
        ureq::Error::Io(io) => Some((io.kind(), io.to_string())),
        _ => None,
    };
    let what = match (&e, io) {
        (ureq::Error::HostNotFound, _) => "The server's name could not be found. Check the address.",
        (_, Some((_, text))) if text.contains("lookup address") => "The server's name could not be found. Check the address.",
        (ureq::Error::Timeout(_), _) => "The server did not answer in time.",
        (ureq::Error::ConnectionFailed, _) | (_, Some((std::io::ErrorKind::ConnectionRefused, _))) => "Nothing answered at that address. Check the address and port.",
        (ureq::Error::Tls(_) | ureq::Error::Rustls(_), _) => "The server's certificate could not be verified, so Portix did not connect.",
        _ => return format!("Could not reach the server ({e})."),
    };
    what.into()
}

/// What a failed request tells the user; `detail` is the server's own message, if any.
fn status_error(code: u16, detail: &str) -> String {
    let what = match code {
        401 | 403 => "Access denied. Check the key or password, and that it may use this bucket or folder.",
        404 => "Not found.",
        301 | 307 | 308 => "The server sent Portix elsewhere. Check the region and endpoint.",
        405 => "The server does not allow this here.",
        409 | 412 => "Something is already there, or the parent folder is missing.",
        507 => "The server is out of space.",
        _ => "",
    };
    match (what, detail.trim()) {
        ("", "") => format!("The server answered {code}."),
        ("", d) => format!("The server answered {code}: {d}"),
        (w, "") => w.to_owned(),
        (w, d) => format!("{w} ({d})"),
    }
}

fn file_entry(path: &str, is_directory: bool, size_bytes: u64, modified_unix_seconds: i64) -> RemoteFileEntry {
    use crate::domain::sftp::files::base_name;
    RemoteFileEntry { name: base_name(path), path: path.to_owned(), is_directory, size_bytes, modified_unix_seconds, mode: 0, owner: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding() {
        assert_eq!(enc("a b/ü~", true), "a%20b/%C3%BC~");
        assert_eq!(enc("a/b", false), "a%2Fb");
        assert_eq!(dec("a%20b/%C3%BC%2"), "a b/ü%2");
    }

    #[test]
    fn round_trip_and_broken_file() {
        let home = std::env::temp_dir().join(format!("portix-storage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(load(&home), Ok(Vec::new()));
        let c = Conn { id: new_id(), name: "Nas".into(), group: "Cloud".into(), color: String::new(), tags: Vec::new(), kind: Kind::WebDav { url: "http://nas.local/dav".into(), username: "me".into() } };
        save(&home, c.clone(), None).unwrap();
        assert_eq!(load(&home), Ok(vec![c.clone()]));
        delete(&home, &c.id).unwrap();
        assert_eq!(load(&home), Ok(Vec::new()));
        std::fs::write(path(&home), "{nope").unwrap();
        assert!(load(&home).is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn transfer_stops_when_told() {
        let mut out = Vec::new();
        let mut calls = 0;
        let r = pump(&mut &b"abc"[..], &mut out, 3, |_| {
            calls += 1;
            calls < 2
        });
        assert_eq!(r, Err(CANCELLED.into()));
        assert_eq!(out, b"abc");
    }
}
