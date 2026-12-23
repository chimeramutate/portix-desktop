//! Runs an extension's code, `extension.wasm`, a WebAssembly component of the
//! `portix:extension@0.1.0` world, on its own thread.
//!
//! The sandbox gives the code nothing it did not ask for: WASI has no files,
//! no environment, no arguments and no sockets; memory is capped; each call
//! has a fuel budget, so a loop that never ends is stopped. What it may
//! reach is the host interfaces below, each checked against the capabilities
//! the user accepted at install.

mod grpc_call;
mod http_next;
mod http_send;
mod process_run;
mod stream_run;
pub mod ssh_exec;

use std::path::PathBuf;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use portix_extension::manifest::{Capability, may_connect, may_run, may_run_ssh};

use crate::domain::ssh::connect::{self, Secrets};
use crate::domain::ssh::profiles::{AuthMethod, Profile};
use tokio::sync::oneshot;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({ path: "wit", world: "extension" });

use self::portix::extension::{files, folders, grpc, host, http, process, secrets, ssh, storage, streams};

/// Per call: plenty for building a view from a few thousand rows, and a hard
/// stop for a loop that never ends.
const FUEL: u64 = 4_000_000_000;
const MEMORY: usize = 256 << 20;
/// The most console lines kept per extension, and the most characters of each.
const LOG_LINES: usize = 200;
const LOG_CHARS: usize = 64 * 1024;

/// A line in an extension's console: what it logged, or how a call failed.
#[derive(Clone)]
pub struct ConsoleLine {
    /// Counts up, so a line opened stays open as older ones drop off.
    pub id: u64,
    pub at: chrono::DateTime<chrono::Local>,
    pub error: bool,
    pub text: String,
}

/// An extension's console, kept while Portix runs, shared by its thread and its page.
#[derive(Default)]
pub struct Console {
    pub lines: VecDeque<ConsoleLine>,
    next: u64,
}

impl Console {
    fn push(&mut self, error: bool, text: &str) {
        if self.lines.len() >= LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(ConsoleLine { id: self.next, at: chrono::Local::now(), error, text: text.chars().take(LOG_CHARS).collect() });
        self.next += 1;
    }
}

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut config = Config::new();
        config.consume_fuel(true);
        Engine::new(&config).expect("the WebAssembly engine starts")
    })
}

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
    capabilities: Vec<Capability>,
    log: Arc<Mutex<Console>>,
    /// The stop flag HTTP and gRPC calls check. Nothing sets it now: an
    /// extension cancels its own requests with `http::cancel`.
    stop: Arc<AtomicBool>,
    /// Where its `storage` settings live.
    data: PathBuf,
    /// Which SSH profiles it may use: those that allow this id.
    id: String,
    /// The user's SSH profiles, `~/.portix/profiles.json`.
    profiles: PathBuf,
    /// Passwords read from the keychain, by profile id: read once, so macOS
    /// asks once and not for every command. Kept only while the extension runs.
    passwords: std::collections::HashMap<String, String>,
    /// Its open WebSockets and event streams, by id.
    streams: std::collections::HashMap<u32, stream_run::Stream>,
    next_stream: u32,
    /// Requests `http::start` sent whose answers are not taken yet, by id.
    sending: std::collections::HashMap<u32, std::sync::mpsc::Receiver<Result<http_send::Timed, String>>>,
    next_sending: u32,
    /// How long the last answer given took, in nanoseconds, for `took-nanos`.
    took: u64,
    /// The version the last answer given came over, for `answer-version`.
    took_version: http::Version,
    /// The nanoseconds since opening of each message the last `take` gave.
    taken: Vec<u64>,
    /// How long the last gRPC call took, in nanoseconds.
    grpc_took: u64,
    /// `http::start` sends not finished yet, cancelled ones too.
    running: Arc<AtomicUsize>,
}

/// Most requests one extension has going at once with `http::start`.
const SENDING_MAX: usize = 8;

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl host::Host for State {
    fn log(&mut self, message: String) {
        self.log.lock().unwrap().push(false, &message);
    }

    fn error(&mut self, message: String) {
        self.log.lock().unwrap().push(true, &message);
    }
}

impl process::Host for State {
    fn run(&mut self, command: String, args: Vec<String>) -> Result<process::Output, String> {
        if !may_run(&self.capabilities, &command, &args) {
            return Err(format!("This extension may not run `{command} {}`.", args.join(" ")));
        }
        let out = process_run::run(&command, &args)?;
        Ok(process::Output { status: out.status, stdout: out.stdout, stderr: out.stderr })
    }

    fn run_all(&mut self, calls: Vec<process::Call>) -> Vec<Result<process::Output, String>> {
        let caps = &self.capabilities;
        at_once(calls, |c| {
            if !may_run(caps, &c.command, &c.args) {
                return Err(format!("This extension may not run `{} {}`.", c.command, c.args.join(" ")));
            }
            let out = process_run::run(&c.command, &c.args)?;
            Ok(process::Output { status: out.status, stdout: out.stdout, stderr: out.stderr })
        })
    }
}

/// Most calls of one `run-all` running together.
const AT_ONCE: usize = 8;

/// `run` on each item, up to [`AT_ONCE`] together, the answers in order.
fn at_once<T: Sync, R: Send>(items: Vec<T>, run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let mut out = Vec::with_capacity(items.len());
    for chunk in items.chunks(AT_ONCE) {
        std::thread::scope(|s| {
            let running: Vec<_> = chunk.iter().map(|item| { let run = &run; s.spawn(move || run(item)) }).collect();
            out.extend(running.into_iter().map(|h| h.join().expect("a run does not panic")));
        });
    }
    out
}

impl storage::Host for State {
    fn get(&mut self, key: String) -> Option<String> {
        self.capabilities.contains(&Capability::Storage).then(|| crate::infra::extensions::storage_get(&self.data, &key)).flatten()
    }

    fn set(&mut self, key: String, value: String) -> Result<(), String> {
        if !self.capabilities.contains(&Capability::Storage) {
            return Err("This extension may not keep settings: it did not ask for the storage capability.".into());
        }
        crate::infra::extensions::storage_set(&self.data, &key, &value)
    }
}

impl files::Host for State {
    fn write(&mut self, name: String, content: String) -> Result<String, String> {
        if !self.capabilities.contains(&Capability::Storage) {
            return Err("This extension may not keep files: it did not ask for the storage capability.".into());
        }
        let dir = crate::infra::extensions::files_dir(&self.data);
        crate::infra::extensions::file_write(&dir, &name, &content).map(|p| p.to_string_lossy().into_owned())
    }

    fn remove(&mut self, name: String) -> Result<(), String> {
        if !self.capabilities.contains(&Capability::Storage) {
            return Err("This extension may not keep files: it did not ask for the storage capability.".into());
        }
        crate::infra::extensions::file_remove(&crate::infra::extensions::files_dir(&self.data), &name)
    }

    fn read(&mut self, name: String) -> Result<Option<String>, String> {
        if !self.capabilities.contains(&Capability::Storage) {
            return Err("This extension may not keep files: it did not ask for the storage capability.".into());
        }
        crate::infra::extensions::file_read(&crate::infra::extensions::files_dir(&self.data), &name)
    }
}

impl secrets::Host for State {
    fn get(&mut self, key: String) -> Result<Option<String>, String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::secret_get(&self.data, &key)
    }

    fn set(&mut self, key: String, value: String) -> Result<(), String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::secret_set(&self.data, &key, &value)
    }

    fn remove(&mut self, key: String) -> Result<(), String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::secret_remove(&self.data, &key)
    }

    fn keys(&mut self) -> Vec<String> {
        if self.may_keep_secrets().is_err() {
            return Vec::new();
        }
        crate::infra::extensions::secret_keys(&self.data)
    }
}

impl folders::Host for State {
    fn home(&mut self) -> Result<String, String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::folders_home(&self.data).map(|p| p.to_string_lossy().into_owned())
    }

    fn entries(&mut self, path: String) -> Result<Option<Vec<folders::Entry>>, String> {
        self.may_keep_secrets()?;
        Ok(crate::infra::extensions::folder_list(&self.data, &path)?.map(|l| l.into_iter().map(|(name, dir)| folders::Entry { name, dir }).collect()))
    }

    fn read(&mut self, path: String) -> Result<Option<String>, String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::folder_read(&self.data, &path)
    }

    fn write(&mut self, path: String, content: String) -> Result<(), String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::folder_write(&self.data, &path, &content)
    }

    fn remove(&mut self, path: String) -> Result<(), String> {
        self.may_keep_secrets()?;
        crate::infra::extensions::folder_remove(&self.data, &path)
    }
}

impl State {
    /// Secrets and folders, like settings, need the storage capability.
    fn may_keep_secrets(&self) -> Result<(), String> {
        if self.capabilities.contains(&Capability::Storage) {
            Ok(())
        } else {
            Err("This extension may not keep secrets: it did not ask for the storage capability.".into())
        }
    }
}

impl http::Host for State {
    fn send(&mut self, request: http::Request) -> Result<http::Response, String> {
        if !portix_extension::manifest::may_connect(&self.capabilities, &request.url) {
            return Err(format!("This extension may not connect to {}.", request.url));
        }
        let capabilities = self.capabilities.clone();
        let sent = http_send::send(request, http_send::plain(), http::Version::Http1, None, |_| false, move |url| may_connect(&capabilities, url), &self.stop);
        self.timed(sent).map(http_send::text)
    }

    fn send_with(&mut self, request: http::Request, settings: http::Settings, payload: Option<http::Payload>) -> Result<http::Response, String> {
        self.send_bytes(request, settings, payload).map(http_send::text)
    }

    fn send_bytes(&mut self, request: http::Request, settings: http::Settings, payload: Option<http::Payload>) -> Result<http::ResponseBytes, String> {
        self.send_over(request, settings, payload, http::Version::Http1)
    }

    fn send_over(&mut self, request: http::Request, settings: http::Settings, payload: Option<http::Payload>, version: http::Version) -> Result<http::ResponseBytes, String> {
        self.may_send(&request, &settings)?;
        let data = self.data.clone();
        let capabilities = self.capabilities.clone();
        let sent = http_send::send(request, settings, version, payload, |p| crate::infra::extensions::picked(&data, p), move |url| may_connect(&capabilities, url), &self.stop);
        self.timed(sent)
    }

    fn start(&mut self, request: http::Request, settings: http::Settings, payload: Option<http::Payload>) -> Result<u32, String> {
        self.start_over(request, settings, payload, http::Version::Http1)
    }

    fn start_over(&mut self, request: http::Request, settings: http::Settings, payload: Option<http::Payload>, version: http::Version) -> Result<u32, String> {
        self.may_send(&request, &settings)?;
        // Cancelled sends still run, so cancel and send again cannot pile up threads.
        if self.sending.len().max(self.running.load(Ordering::SeqCst)) >= SENDING_MAX {
            return Err(format!("At most {SENDING_MAX} requests go at once: wait for one, or cancel it."));
        }
        let data = self.data.clone();
        let capabilities = self.capabilities.clone();
        let answer = http_send::start(request, settings, version, payload, |p| crate::infra::extensions::picked(&data, p), move |url| may_connect(&capabilities, url), &self.running)?;
        self.next_sending += 1;
        self.sending.insert(self.next_sending, answer);
        Ok(self.next_sending)
    }

    fn answer(&mut self, id: u32, wait_ms: u32) -> Option<Result<http::ResponseBytes, String>> {
        let Some(answer) = self.sending.get(&id) else { return Some(Err("That request is gone.".into())) };
        let got = match answer.recv_timeout(std::time::Duration::from_millis(wait_ms.min(1000).into())) {
            Ok(got) => got,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err("The request stopped.".into()),
        };
        self.sending.remove(&id);
        Some(self.timed(got))
    }

    fn cancel(&mut self, id: u32) {
        self.sending.remove(&id);
    }

    fn took_nanos(&mut self) -> u64 {
        self.took
    }

    fn answer_version(&mut self) -> http::Version {
        self.took_version
    }
}

impl State {
    /// The answer, its time kept for `took-nanos` and its version for `answer-version`.
    fn timed(&mut self, sent: Result<http_send::Timed, String>) -> Result<http::ResponseBytes, String> {
        sent.map(|(r, took, version)| {
            self.took = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
            self.took_version = version;
            r
        })
    }

    /// Whether it may send `request`, through the proxy its settings name.
    fn may_send(&self, request: &http::Request, settings: &http::Settings) -> Result<(), String> {
        let may = |url: &str| portix_extension::manifest::may_connect(&self.capabilities, url);
        if !may(&request.url) {
            return Err(format!("This extension may not connect to {}.", request.url));
        }
        let proxy = settings.proxy.trim();
        if !proxy.is_empty() && !may(proxy) {
            return Err(format!("This extension may not connect to the proxy {proxy}."));
        }
        Ok(())
    }
}

impl grpc::Host for State {
    fn call(&mut self, request: grpc::Request) -> Result<grpc::Answer, String> {
        if !portix_extension::manifest::may_connect(&self.capabilities, &request.url) {
            return Err(format!("This extension may not connect to {}.", request.url));
        }
        let started = std::time::Instant::now();
        let answer = grpc_call::call(request, &self.stop);
        self.grpc_took = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        answer
    }

    fn took_nanos(&mut self) -> u64 {
        self.grpc_took
    }
}

impl streams::Host for State {
    fn open(&mut self, url: String, headers: Vec<http::Header>) -> Result<u32, String> {
        if !portix_extension::manifest::may_connect(&self.capabilities, &url) {
            return Err(format!("This extension may not connect to {url}."));
        }
        if self.streams.len() >= stream_run::MAX {
            return Err(format!("At most {} connections are open at once: close one first.", stream_run::MAX));
        }
        self.next_stream += 1;
        self.streams.insert(self.next_stream, stream_run::Stream::open(&url, headers)?);
        Ok(self.next_stream)
    }

    fn send(&mut self, id: u32, text: String) -> Result<(), String> {
        self.streams.get(&id).ok_or("That connection is closed.")?.send(text)
    }

    fn take(&mut self, id: u32, wait_ms: u32) -> Vec<streams::Message> {
        let got = self.streams.get(&id).map_or_else(Vec::new, |s| s.take_timed(wait_ms));
        let (messages, nanos) = got.into_iter().unzip();
        self.taken = nanos;
        messages
    }

    fn take_nanos(&mut self) -> Vec<u64> {
        self.taken.clone()
    }

    fn close(&mut self, id: u32) {
        self.streams.remove(&id);
    }
}

/// Saved profile passwords: the keychain, or a map in tests, which never
/// touch the real keychain.
mod keychain {
    #[cfg(not(test))]
    pub use crate::infra::ssh::keychain::read_password as read;

    #[cfg(test)]
    pub static SAVED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

    #[cfg(test)]
    pub static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    #[cfg(test)]
    pub fn read(id: &str) -> Result<Option<String>, String> {
        READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(SAVED.lock().unwrap().iter().find(|(a, _)| a == id).map(|(_, v)| v.clone()))
    }
}

impl State {
    fn may_use_ssh(&self) -> bool {
        self.capabilities.iter().any(|c| matches!(c, Capability::SshExec { .. }))
    }

    /// The profiles the user allowed this extension to use.
    fn allowed(&self) -> Result<(Vec<Profile>, Vec<Profile>), String> {
        let all = crate::infra::ssh::store::load_profiles(&self.profiles)?;
        let mine = all.iter().filter(|p| p.allows_extension(&self.id)).cloned().collect();
        Ok((mine, all))
    }
}

impl ssh::Host for State {
    fn profiles(&mut self) -> Vec<ssh::Profile> {
        if !self.may_use_ssh() {
            return Vec::new();
        }
        let (mine, _) = self.allowed().unwrap_or_default();
        mine.into_iter().map(|p| ssh::Profile { id: p.id, name: p.name, group: p.group }).collect()
    }

    fn run(&mut self, profile_id: String, command: String, args: Vec<String>) -> Result<String, String> {
        self.run_all(profile_id, vec![ssh::Call { command, args }]).pop().unwrap_or_else(|| Err("Nothing ran.".into()))
    }

    fn run_all(&mut self, profile_id: String, calls: Vec<ssh::Call>) -> Vec<Result<String, String>> {
        if let Some(c) = calls.iter().find(|c| !may_run_ssh(&self.capabilities, &c.command, &c.args)) {
            let no = format!("This extension may not run `{} {}` on a server.", c.command, c.args.join(" "));
            return calls.iter().map(|_| Err(no.clone())).collect();
        }
        match self.server(&profile_id) {
            Ok((profile, chain)) => {
                let ran = at_once(calls, |c| ssh_exec::run(profile.clone(), &c.command, &c.args));
                // A refused password may have been changed in Profiles since: read it again next time.
                if ran.iter().any(|r| r.as_ref().is_err_and(|e| e.contains("ermission denied") || e.contains("uthentication"))) {
                    for hop in &chain {
                        self.passwords.remove(hop);
                    }
                }
                ran
            }
            Err(e) => calls.iter().map(|_| Err(e.clone())).collect(),
        }
    }
}

impl State {
    /// The server a profile reaches, ready to connect, and its hops' ids.
    fn server(&mut self, profile_id: &str) -> Result<(portix_ssh::domain::profile::SshProfile, Vec<String>), String> {
        let (mine, all) = self.allowed()?;
        let target = mine.iter().find(|p| p.id == profile_id).ok_or("This server is no longer allowed for this extension: tick it again in the profile's settings.")?;
        // Every hop's saved password, as connecting from Profiles reads them.
        let mut secrets = Secrets::default();
        let chain = connect::chain(target, &all)?;
        for hop in chain.iter().filter(|h| h.auth_method == AuthMethod::Password) {
            if !self.passwords.contains_key(&hop.id) {
                let read = keychain::read(&hop.id).map_err(|_| format!("Portix could not read the saved password of {} from the keychain. If macOS asked, choose Always Allow, then try again.", hop.name))?;
                let pw = connect::saved_secret(Ok(read)).ok_or_else(|| format!("The password of {} is not saved. Connect to it once from Profiles and save the password.", hop.name))?;
                self.passwords.insert(hop.id.clone(), pw);
            }
            secrets.passwords.insert(hop.id.clone(), self.passwords[&hop.id].clone());
        }
        Ok((connect::build(target, &all, &secrets)?, chain.iter().map(|h| h.id.clone()).collect()))
    }
}

struct Loaded {
    store: Store<State>,
    bindings: Extension,
}

fn load(id: &str, wasm: &PathBuf, capabilities: &[Capability], data: &std::path::Path, profiles: &std::path::Path, log: Arc<Mutex<Console>>, stop: Arc<AtomicBool>) -> Result<Loaded, String> {
    let bytes = std::fs::read(wasm).map_err(|e| format!("Could not read {}: {e}", wasm.display()))?;
    let component = Component::new(engine(), &bytes).map_err(|e| format!("extension.wasm is not a Portix extension component: {e}"))?;
    let mut linker = Linker::<State>::new(engine());
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| e.to_string())?;
    Extension::add_to_linker::<State, HasSelf<State>>(&mut linker, |s| s).map_err(|e| e.to_string())?;
    let state = State {
        // Nothing inherited: no files, environment, arguments or sockets.
        wasi: WasiCtx::builder().build(),
        table: ResourceTable::new(),
        limits: StoreLimitsBuilder::new().memory_size(MEMORY).instances(16).build(),
        capabilities: capabilities.to_vec(),
        log,
        stop,
        data: data.to_path_buf(),
        id: id.to_owned(),
        profiles: profiles.to_path_buf(),
        passwords: Default::default(),
        streams: Default::default(),
        next_stream: 0,
        sending: std::collections::HashMap::new(),
        next_sending: 0,
        took: 0,
        took_version: http::Version::Http1,
        taken: Vec::new(),
        grpc_took: 0,
        running: Arc::default(),
    };
    let mut store = Store::new(engine(), state);
    store.limiter(|s| &mut s.limits);
    store.set_fuel(FUEL).map_err(|e| e.to_string())?;
    let bindings = Extension::instantiate(&mut store, &component, &linker).map_err(|e| format!("The extension did not start: {e}"))?;
    Ok(Loaded { store, bindings })
}

/// What went wrong in a call, in words.
fn trap(e: wasmtime::Error) -> String {
    match e.downcast_ref::<wasmtime::Trap>() {
        Some(wasmtime::Trap::OutOfFuel) => "The extension took too long and was stopped.".into(),
        Some(t) => format!("The extension stopped: {t}."),
        None => format!("The extension failed: {e}"),
    }
}

enum Job {
    /// Compiles the code and makes the instance, running none of it, so the first view opens at once.
    Warm,
    Render(String, oneshot::Sender<Result<String, String>>),
    Event(String, String, String, oneshot::Sender<Result<(), String>>),
}

/// A running extension: calls go to its thread, answers come back.
pub struct Runner {
    jobs: mpsc::Sender<Job>,
    pub console: Arc<Mutex<Console>>,
}

impl Runner {
    /// Starts the thread; the code is compiled on the first call.
    /// `data` is the file its `storage` settings go in, used only if it has that capability;
    /// `profiles` is the user's SSH profiles file, used only with `ssh:exec`.
    pub fn start(id: &str, wasm: PathBuf, capabilities: Vec<Capability>, data: PathBuf, profiles: PathBuf) -> Runner {
        let (jobs, rx) = mpsc::channel::<Job>();
        let ext = id.to_owned();
        let console = Arc::new(Mutex::new(Console::default()));
        let log = console.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let _ = std::thread::Builder::new().name(format!("extension-{id}")).spawn(move || {
            let mut loaded: Option<Loaded> = None;
            for job in rx {
                if loaded.is_none() {
                    match load(&ext, &wasm, &capabilities, &data, &profiles, log.clone(), stop.clone()) {
                        Ok(l) => loaded = Some(l),
                        Err(e) => {
                            log.lock().unwrap().push(true, &e);
                            match job {
                                Job::Warm => {}
                                Job::Render(_, reply) => drop(reply.send(Err(e))),
                                Job::Event(_, _, _, reply) => drop(reply.send(Err(e))),
                            }
                            continue;
                        }
                    }
                }
                let Some(l) = loaded.as_mut() else { continue };
                let _ = l.store.set_fuel(FUEL);
                let failed = match job {
                    Job::Warm => None,
                    Job::Render(view, reply) => {
                        let r = l.bindings.call_render(&mut l.store, &view).map_err(trap);
                        let failed = r.as_ref().err().cloned();
                        let _ = reply.send(r);
                        failed
                    }
                    Job::Event(view, id, value, reply) => {
                        let r = l.bindings.call_event(&mut l.store, &view, &id, &value).map_err(trap);
                        let failed = r.as_ref().err().cloned();
                        let _ = reply.send(r);
                        failed
                    }
                };
                // A component that trapped cannot be entered again: start it afresh next time.
                if let Some(e) = failed {
                    log.lock().unwrap().push(true, &e);
                    loaded = None;
                }
            }
        });
        Runner { jobs, console }
    }

    pub fn warm(&self) {
        let _ = self.jobs.send(Job::Warm);
    }

    pub fn render(&self, view: &str) -> oneshot::Receiver<Result<String, String>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.jobs.send(Job::Render(view.to_owned(), tx));
        rx
    }

    pub fn event(&self, view: &str, id: &str, value: &str) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        let _ = self.jobs.send(Job::Event(view.to_owned(), id.to_owned(), value.to_owned(), tx));
        rx
    }
}

/// Portix's copy of the interface must be the one extensions build against.
#[cfg(test)]
mod tests {
    #[cfg_attr(windows, allow(unused_imports))]
    use super::*;

    #[test]
    fn run_all_keeps_the_order_and_runs_together() {
        let started = std::time::Instant::now();
        let got = at_once((0..20u64).collect(), |n| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            n * 2
        });
        assert_eq!(got, (0..20u64).map(|n| n * 2).collect::<Vec<_>>());
        // 20 of 100 ms, 8 at a time: 3 rounds, far from 2 s one after another.
        assert!(started.elapsed() < std::time::Duration::from_millis(900), "{:?}", started.elapsed());
    }

    /// Runs a real extension build with a fake kubectl that records each call:
    /// PORTIX_TEST_EXTENSION=path/to/extension-folder cargo test runs_a_real_extension -- --ignored
    /// (the folder holds extension.toml and the built extension.wasm).
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn runs_a_real_extension() {
        let Ok(folder) = std::env::var("PORTIX_TEST_EXTENSION") else { return };
        let folder = std::path::PathBuf::from(folder);
        let pkg = portix_extension::package::read_folder(&folder).unwrap();
        let bin = std::env::temp_dir().join(format!("portix-fake-kubectl-{}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        let calls = bin.join("calls.txt");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> {calls}\n[ -f {expired} ] && case \"$*\" in *c-m-abc12.yaml*version*|*c-m-abc12.yaml*get\\ pods*) echo 'error: You must be logged in to the server (Unauthorized)' >&2; exit 1 ;; esac\ncase \"$*\" in\n  *'rancher-login.yaml create --raw /v3-public/localProviders/local?action=login -f '*) grep -q '\"password\":\"s3cret pass\"' \"$7\" && echo '{{\"token\":\"token-abc12:SECRETsecret\"}}' || {{ echo 'Error from server (Unauthorized): the server has asked for the client to provide credentials' >&2; exit 1; }} ;;\n  *'create --raw /v3/tokens?action=logout -f '*) echo '{{}}' ;;\n  *'rancher-api.yaml get --raw /v3/clusters') echo '{{\"data\":[{{\"id\":\"c-m-abc12\",\"name\":\"prod\"}}]}}' ;;\n  *'c-m-abc12.yaml config current-context') echo prod ;;\n  *'c-m-abc12.yaml config get-contexts -o name') echo prod ;;\n  *'rancher.yaml config current-context') echo rancher-prod ;;\n  *'rancher.yaml config get-contexts -o name') echo rancher-prod ;;\n  *'broken.yaml config'*) echo 'error: invalid configuration' >&2; exit 1 ;;\n  'config current-context') echo prod ;;\n  'config get-contexts -o name') printf 'staging\\nprod\\n' ;;\n  'version --client -o json') echo '{{\"clientVersion\":{{\"gitVersion\":\"v1.31.2\"}}}}' ;;\n  *'version -o json --request-timeout=10s') echo '{{\"serverVersion\":{{\"gitVersion\":\"v1.30.4\"}}}}' ;;\n  *'get nodes -o json') echo '{{\"items\":[{{\"metadata\":{{\"name\":\"n1\"}},\"status\":{{\"conditions\":[{{\"type\":\"Ready\",\"status\":\"True\"}}]}}}}]}}' ;;\n  *'get events'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"e1\",\"namespace\":\"default\"}},\"type\":\"Warning\",\"reason\":\"BackOff\",\"message\":\"Back-off restarting\",\"involvedObject\":{{\"kind\":\"Pod\",\"name\":\"web-1\"}}}}]}}' ;;\n  *'get deployment shop -o json') echo '{{\"metadata\":{{\"name\":\"shop\",\"namespace\":\"default\",\"creationTimestamp\":\"2026-12-01T00:00:00Z\"}},\"spec\":{{\"replicas\":3,\"strategy\":{{\"type\":\"RollingUpdate\"}},\"selector\":{{\"matchLabels\":{{\"app\":\"shop\"}}}},\"template\":{{\"metadata\":{{\"labels\":{{\"app\":\"shop\"}}}},\"spec\":{{\"containers\":[{{\"name\":\"web\",\"image\":\"shop:1.2\",\"ports\":[{{\"containerPort\":8080}}]}}]}}}}}},\"status\":{{\"readyReplicas\":1,\"updatedReplicas\":3,\"availableReplicas\":1,\"conditions\":[{{\"type\":\"Available\",\"status\":\"False\",\"reason\":\"MinimumReplicasUnavailable\",\"message\":\"not enough\"}}]}}}}' ;;\n  *'get deployment shop -o yaml') printf 'kind: Deployment\\nmetadata:\\n  name: shop\\n' ;;\n  *'rollout restart deployment shop') echo 'deployment.apps/shop restarted' ;;\n  *'scale deployment shop --replicas 4') echo 'deployment.apps/shop scaled' ;;\n  *'get services'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"shop\"}},\"spec\":{{\"type\":\"ClusterIP\",\"clusterIP\":\"10.0.0.5\",\"selector\":{{\"app\":\"shop\"}},\"ports\":[{{\"port\":80,\"targetPort\":8080,\"protocol\":\"TCP\"}}]}}}}]}}' ;;\n  *'get statefulset db -o json') echo '{{\"kind\":\"StatefulSet\",\"metadata\":{{\"name\":\"db\",\"namespace\":\"default\",\"creationTimestamp\":\"2026-12-01T00:00:00Z\"}},\"spec\":{{\"replicas\":3,\"serviceName\":\"db\",\"podManagementPolicy\":\"OrderedReady\",\"updateStrategy\":{{\"type\":\"RollingUpdate\"}},\"selector\":{{\"matchLabels\":{{\"app\":\"db\"}}}},\"volumeClaimTemplates\":[{{\"metadata\":{{\"name\":\"data\"}},\"spec\":{{\"accessModes\":[\"ReadWriteOnce\"],\"resources\":{{\"requests\":{{\"storage\":\"10Gi\"}}}}}}}}],\"template\":{{\"metadata\":{{\"labels\":{{\"app\":\"db\"}}}},\"spec\":{{\"containers\":[{{\"name\":\"pg\",\"image\":\"postgres:16\"}}]}}}}}},\"status\":{{\"readyReplicas\":3,\"updatedReplicas\":3,\"availableReplicas\":3,\"updateRevision\":\"db-7b9c\"}}}}' ;;\n  *'scale statefulset db --replicas 2') echo 'statefulset.apps/db scaled' ;;\n  *'get statefulsets'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"db\",\"namespace\":\"default\"}},\"spec\":{{\"replicas\":3}},\"status\":{{\"readyReplicas\":3}}}}]}}' ;;\n  *'get deployments'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"shop\",\"namespace\":\"default\"}},\"spec\":{{\"replicas\":3}},\"status\":{{\"readyReplicas\":1}}}}]}}' ;;\n  *'get secrets'*'--no-headers') echo 'default db-pass Opaque 2026-12-01T00:00:00Z' ;;\n  *'get namespaces'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"default\"}}}}]}}' ;;\n  *'get pods'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"web-1\",\"namespace\":\"default\",\"labels\":{{\"app\":\"shop\"}},\"creationTimestamp\":\"2026-12-01T00:00:00Z\"}},\"spec\":{{\"nodeName\":\"n1\",\"containers\":[{{\"name\":\"web\"}}]}},\"status\":{{\"phase\":\"Running\",\"containerStatuses\":[{{\"ready\":false,\"restartCount\":4,\"state\":{{\"waiting\":{{\"reason\":\"CrashLoopBackOff\"}}}}}}]}}}}]}}' ;;\n  *' logs --selector portix-any!=x --all-containers --prefix --ignore-errors --timestamps '*) echo '[pod/web-1/web] 2026-12-04T10:00:01.000000001Z web says'; echo '[pod/api-1/api] 2026-12-04T10:00:00.000000001Z api says' ;;\n  *' logs web-1 --all-containers --prefix --timestamps '*) echo '[pod/web-1/web] 2026-12-04T10:00:01.000000001Z web says' ;;\n  *' logs web-1 '*'--since-time 2026-12-04T10:00:02.000000001Z'*) echo '2026-12-04T10:00:02.000000001Z line two'; echo '2026-12-04T10:00:03.000000001Z line three' ;;\n  *' logs web-1 '*) echo '2026-12-04T10:00:01.000000001Z line one'; echo '2026-12-04T10:00:02.000000001Z line two' ;;\n  *) echo \"unexpected: $*\" >&2; exit 1 ;;\nesac\n",
            calls = calls.display(),
            expired = bin.join("expired").display()
        );
        let kubectl = bin.join("kubectl");
        std::fs::write(&kubectl, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: this ignored test runs alone; nothing else reads PATH meanwhile.
        unsafe { std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default())) };

        let wasm = folder.join("extension.wasm");
        let data = bin.join("data.json");
        // The user's SSH profiles: edge allows Kubernetes as Flutter wrote it, gate by
        // the new list, db not at all.
        let profiles = bin.join("profiles.json");
        std::fs::write(
            &profiles,
            r#"[{"id":"p1","name":"edge","group":"Prod","host":"172.24.66.36","port":22,"username":"root","authMethod":"password","runsKubernetes":true},
                {"id":"p2","name":"db","host":"10.9.9.9","username":"admin","authMethod":"password"},
                {"id":"p3","name":"gate","host":"10.1.1.1","username":"ops","authMethod":"password","extensions":["kubernetes"]}]"#,
        )
        .unwrap();
        let start = |caps: Vec<Capability>, data: PathBuf| Runner::start("kubernetes", wasm.clone(), caps, data, profiles.clone());
        let r = start(pkg.manifest.capabilities.clone(), data.clone());
        let ev = |id: &str, v: &str| r.event("pods", id, v).blocking_recv().unwrap().unwrap();
        // Like the page: while steps name a next one, it runs.
        let settle = |r: &Runner| loop {
            let tree = r.render("pods").blocking_recv().unwrap().unwrap();
            match tree.split_once(r#""next":""#).and_then(|(_, rest)| rest.split_once('"')) {
                Some((next, _)) => r.event("pods", next, "").blocking_recv().unwrap().unwrap(),
                None => break tree,
            }
        };
        let view = || settle(&r);

        // The servers to pick from: this computer and the profiles that allow Kubernetes.
        let tree = view();
        portix_extension::ui::Node::parse(&tree).unwrap();
        assert!(tree.contains(r#""type":"cards""#) && tree.contains(r#""id":"local""#) && tree.contains(r#""id":"ssh:p1""#) && tree.contains(r#""id":"ssh:p3""#), "{tree}");
        assert!(!tree.contains("ssh:p2") && !tree.contains("172.24") && !tree.contains("root"), "only allowed profiles, and never their address or user: {tree}");

        // Connecting checks the server, kubectl and the cluster, then shows the overview.
        ev("servers", "local");
        let tree = view();
        assert!(tree.contains(r#""type":"nav""#) && tree.contains("Overview · all namespaces") && tree.contains("1 of 1 ready") && tree.contains("1 failing") && tree.contains("Back-off restarting") && tree.contains("← Servers"), "{tree}");
        // Each section lists its kind; secrets by name and type only.
        ev("nav", "deployments");
        assert!(view().contains(r#""cells":["shop","1/3","0","0","-","default"]"#), "{}", view());
        // A deployment's page: its pods first, the other parts in tabs.
        ev("resources", "default/shop");
        let tree = view();
        assert!(tree.contains(r#""id":"detail-tabs""#) && tree.contains(r#""selected":"pods""#) && tree.contains(r#""id":"default/web-1""#), "{tree}");
        assert!(!tree.contains("MinimumReplicasUnavailable"), "one tab at a time: {tree}");
        ev("detail-tabs", "containers");
        let tree = view();
        assert!(tree.contains(r#""cells":["web","shop:1.2","—","—","—"]"#) && tree.contains(r#""cells":["web","—","8080","TCP"]"#), "{tree}");
        ev("detail-tabs", "reached");
        let tree = view();
        assert!(tree.contains(r#""cells":["Service shop","ClusterIP","10.0.0.5:80","8080/TCP","—"]"#) && tree.contains(r#""copy":true"#), "where it is reached, to copy: {tree}");
        ev("detail-tabs", "conditions");
        let tree = view();
        assert!(tree.contains("MinimumReplicasUnavailable") && tree.contains("RollingUpdate"), "how it rolls out, and its conditions: {tree}");
        ev("detail-tabs", "yaml");
        assert!(view().contains("kind: Deployment"), "{}", view());
        ev("detail-tabs", "pods");
        // + and − scale at once by one pod; only 0 asks first.
        ev("scale-up", "");
        assert!(view().contains("Scaled shop to 4 pods."), "{}", view());
        ev("deployment-back", "");
        // Redeploying: tick them in the list, then confirm.
        ev("resources-check", "default/shop");
        assert!(view().contains(r#""checked":["default/shop"]"#) && view().contains("1 selected"), "{}", view());
        ev("redeploy-checked", "");
        assert!(view().contains("Redeploy shop?"), "{}", view());
        assert!(!std::fs::read_to_string(&calls).unwrap().contains("rollout"), "nothing is redeployed before it is confirmed");
        ev("redeploy-confirm", "yes");
        assert!(view().contains("Redeployed shop"), "{}", view());
        // A statefulset has the same page, with its storage.
        ev("nav", "statefulsets");
        ev("resources", "default/db");
        let tree = view();
        assert!(tree.contains("\u{2190} StatefulSets") && tree.contains(r#""id":"storage""#), "{tree}");
        ev("detail-tabs", "conditions");
        assert!(view().contains("OrderedReady") && view().contains("db-7b9c"), "{}", view());
        ev("detail-tabs", "storage");
        assert!(view().contains(r#""cells":["data","10Gi","—","ReadWriteOnce"]"#), "{}", view());
        ev("scale-down", "");
        assert!(view().contains("Scaled db to 2 pods."), "{}", view());
        ev("deployment-back", "");
        ev("nav", "secrets");
        assert!(view().contains(r#""cells":["db-pass","Opaque","#), "{}", view());
        ev("namespace", "default");
        ev("nav", "pods");
        let tree = view();
        assert!(tree.contains("web-1") && tree.contains("CrashLoopBackOff") && tree.contains(r#""search":"Search Pods""#), "{tree}");
        // The logs of a namespace: every pod, in time order, the time and pod in their own columns.
        ev("nav", "logs");
        let tree = view();
        assert!(tree.contains(r#""type":"tabs""#) && tree.contains("All pods · default") && !tree.contains("All pods in default"), "{tree}");
        assert!(tree.contains(r#"{"time":"2026-12-04T10:00:01.000000001Z","source":"web-1/web","text":"web says"}"#), "{tree}");
        // A pod in the table opens its own log tab.
        ev("nav", "pods");
        ev("resources", "default/web-1");
        let tree = view();
        assert!(tree.contains(r#""text":"line two""#) && tree.contains(r#""label":"web-1""#) && tree.contains(r#""selected":"2""#), "{tree}");
        ev("range", "Last 1 hour");
        ev("range", r#"{"from":"tomorrow; id","to":"2026-12-04T10:00:00Z"}"#);
        assert!(view().contains("Pick the start and end on the calendar."), "a bad time is refused");
        ev("live", "");
        assert!(view().contains(r#""follow":"tick""#), "a live log asks Portix for ticks");
        ev("tick", "");
        let tree = view();
        assert!(tree.contains("line three") && tree.matches("line two").count() == 1, "a tick adds new lines once: {tree}");
        // Tabs: a new one shows all pods again, the pod's keeps its log; closing goes back.
        ev("tabs-add", "");
        let tree = view();
        assert!(tree.contains(r#""label":"web-1""#) && tree.contains(r#""selected":"3""#) && tree.contains("web says"), "{tree}");
        ev("tabs", "2");
        assert!(view().contains("line three"), "the pod's tab kept its log");
        ev("pod", "All pods");
        assert!(view().contains("web says"), "the pod select goes back to every pod");
        ev("tabs-close", "2");
        let tree = view();
        assert!(!tree.contains(r#""label":"web-1""#) && tree.contains("web says"), "{tree}");
        ev("back", "");
        assert!(view().contains(r#""type":"cards""#), "back to the servers");

        // A kubeconfig file connection: kubectl reads it, Portix keeps its path, only its name shows.
        let kubeconfig = bin.join("rancher.yaml");
        std::fs::write(&kubeconfig, "apiVersion: v1\n").unwrap();
        ev("new", "");
        ev("pick-file", &kubeconfig.to_string_lossy());
        assert!(view().contains("rancher.yaml"), "the chosen file's name shows in the form");
        ev("new-file", r#"{"name":"staging-file"}"#);
        let tree = view();
        assert!(tree.contains("staging-file") && tree.contains("rancher-prod") && tree.contains("Remove connection"), "{tree}");
        assert!(!tree.contains(&bin.to_string_lossy().to_string()), "the view never shows the full path");
        assert!(std::fs::read_to_string(&data).unwrap().contains("rancher.yaml"), "the path is in the extension's settings");
        ev("back", "");
        ev("new", "");
        ev("new-file", r#"{"name":"STAGING-FILE"}"#);
        assert!(view().contains("already a connection"), "names are unique");
        ev("pick-file", &bin.join("broken.yaml").to_string_lossy());
        ev("new-file", r#"{"name":"broken"}"#);
        assert!(view().contains("kubectl could not read this file: error: invalid configuration"), "{}", view());
        ev("cancel", "");

        // A fresh start lists the saved connection.
        let again = start(pkg.manifest.capabilities.clone(), data.clone());
        assert!(again.render("pods").blocking_recv().unwrap().unwrap().contains(r#""id":"conn:staging-file""#));

        let ran = std::fs::read_to_string(&calls).unwrap();
        let changes = ["--context prod --namespace default rollout restart deployment shop", "--context prod --namespace default scale deployment shop --replicas 4", "--context prod --namespace default scale statefulset db --replicas 2"];
        assert!(ran.lines().filter(|l| *l == changes[0]).count() == 1 && ran.lines().filter(|l| *l == changes[1]).count() == 1 && ran.lines().filter(|l| *l == changes[2]).count() == 1, "each confirmed change ran, once per confirm:\n{ran}");
        assert!(ran.lines().filter(|l| !changes.contains(l)).all(|l| l.contains("config ") || l.contains(" get ") || l.contains(" logs ") || l.contains("version ")), "the rest only read:\n{ran}");
        assert!(ran.contains("--namespace default logs web-1 --all-containers --prefix --timestamps --since 15m --tail 2000"), "every pod's log on its own: {ran}");
        assert!(ran.contains("logs web-1 --container web --timestamps --since 1h --tail 2000") && ran.contains("--since-time 2026-12-04T10:00:02.000000001Z --tail 2000"), "{ran}");
        assert!(ran.contains("rancher.yaml --context rancher-prod get pods --all-namespaces -o json") && ran.contains("--context prod version -o json --request-timeout=10s"), "{ran}");

        // An SSH profile, over Portix's SSH (in tests, `sh` on this computer):
        // its saved password is read from the keychain; nothing of it shows.
        ev("servers", "ssh:p2");
        assert!(view().contains(r#""type":"cards""#), "a profile that does not allow Kubernetes does not open");
        ev("servers", "ssh:p1");
        let tree = view();
        assert!(tree.contains(r#""type":"steps""#) && tree.contains("The password of edge is not saved") && tree.contains("Try again"), "{tree}");
        keychain::SAVED.lock().unwrap().push(("p1".into(), "pw one".into()));
        keychain::READS.store(0, std::sync::atomic::Ordering::SeqCst);
        ev("retry", "");
        let tree = view();
        assert_eq!(keychain::READS.load(std::sync::atomic::Ordering::SeqCst), 1, "the keychain is asked once, not for every command");
        assert!(tree.contains("edge") && tree.contains(r#""selected":"prod""#) && tree.contains("Pod/web-1"), "{tree}");
        assert!(!tree.contains("172.24") && !tree.contains("pw one") && !tree.contains("root"), "neither the address, user nor password shows");
        assert!(!std::fs::read_to_string(&data).unwrap().contains("pw one"), "the password is not in the settings");
        ev("back", "");

        // Rancher: a username and password get a token, which lists clusters and
        // then sits in a private kubeconfig per cluster. The password is never kept.
        ev("new", "");
        ev("kind", "Rancher");
        let login = |name: &str, password: &str| format!(r#"{{"name":"{name}","url":"https://rancher.example.com/","user":"admin","password":"{password}"}}"#);
        ev("new-rancher", &login("ranch", "wrong"));
        assert!(view().contains("Rancher refused the username or password."));
        ev("new-rancher", &login("ranch", "s3cret pass"));
        let tree = view();
        assert!(tree.contains("ranch") && tree.contains(r#""selected":"prod""#), "{tree}");
        assert!(!tree.contains("SECRETsecret") && !tree.contains("admin"), "the token and user are never on screen");
        let files_dir = crate::infra::extensions::files_dir(&data);
        let cluster_file = files_dir.join("rancher-ranch-c-m-abc12.yaml");
        let kc = std::fs::read_to_string(&cluster_file).unwrap();
        assert!(kc.contains("https://rancher.example.com/k8s/clusters/c-m-abc12") && kc.contains("token-abc12:SECRETsecret"), "{kc}");
        assert_eq!(std::fs::metadata(&cluster_file).unwrap().permissions().mode() & 0o777, 0o600);
        for gone in ["rancher-api.yaml", "rancher-login.yaml", "rancher-login.json"] {
            assert!(!files_dir.join(gone).exists(), "{gone} is removed once used");
        }
        let ran = std::fs::read_to_string(&calls).unwrap();
        assert!(ran.contains("create --raw /v3-public/localProviders/local?action=login -f") && !ran.contains("s3cret"), "the password is never on a command line:\n{ran}");
        assert!(!std::fs::read_to_string(&data).unwrap().contains("s3cret"), "the password is never kept");

        // An expired token asks for the password again.
        std::fs::write(bin.join("expired"), "").unwrap();
        ev("refresh", "");
        assert!(view().contains("The Rancher login has expired"), "{}", view());
        std::fs::remove_file(bin.join("expired")).unwrap();
        ev("relogin", r#"{"password":"s3cret pass"}"#);
        let tree = view();
        assert!(tree.contains("Logged in again.") && tree.contains(r#""selected":"prod""#), "{tree}");

        ev("remove", "");
        assert!(!cluster_file.exists(), "removing the connection deletes the token");
        assert!(std::fs::read_to_string(&calls).unwrap().contains("create --raw /v3/tokens?action=logout"), "and logs it out of Rancher");
        let tree = view();
        assert!(tree.contains(r#""type":"cards""#) && !tree.contains("conn:ranch"), "{tree}");

        // Without the storage capability, nothing is kept.
        let caps: Vec<Capability> = pkg.manifest.capabilities.iter().filter(|c| **c != Capability::Storage).cloned().collect();
        let no_storage = start(caps, bin.join("other.json"));
        for (id, v) in [("new", String::new()), ("pick-file", kubeconfig.to_string_lossy().into_owned()), ("new-file", r#"{"name":"a"}"#.to_owned())] {
            no_storage.event("pods", id, &v).blocking_recv().unwrap().unwrap();
        }
        assert!(no_storage.render("pods").blocking_recv().unwrap().unwrap().contains("may not keep settings"));
        assert!(!bin.join("other.json").exists());

        // Without its capabilities, no kubectl call and no SSH profile gets through.
        let denied = start(vec![], data);
        let tree = denied.render("pods").blocking_recv().unwrap().unwrap();
        assert!(!tree.contains("ssh:p1"), "{tree}");
        denied.event("pods", "servers", "local").blocking_recv().unwrap().unwrap();
        assert!(settle(&denied).contains("may not run"), "{}", settle(&denied));
        std::fs::remove_dir_all(&bin).unwrap();
    }

    #[test]
    fn wit_matches_the_extension_crate() {
        assert_eq!(include_str!("../../../wit/portix.wit"), portix_extension::WIT);
    }
}
