//! Runs an extension's code, `extension.wasm`, a WebAssembly component of the
//! `portix:extension@0.1.0` world, on its own thread.
//!
//! The sandbox gives the code nothing it did not ask for: WASI has no files,
//! no environment, no arguments and no sockets; memory is capped; each call
//! has a fuel budget, so a loop that never ends is stopped. What it may
//! reach is the host interfaces below, each checked against the capabilities
//! the user accepted at install.

mod process_run;
pub mod ssh_exec;

use std::path::PathBuf;
use std::sync::{OnceLock, mpsc};

use portix_extension::manifest::{Capability, may_run, may_run_ssh};
use tokio::sync::oneshot;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({ path: "wit", world: "extension" });

use self::portix::extension::{files, host, process, secrets, ssh, storage};

/// Per call: plenty for building a view from a few thousand rows, and a hard
/// stop for a loop that never ends.
const FUEL: u64 = 4_000_000_000;
const MEMORY: usize = 256 << 20;
/// The most log lines kept per extension.
const LOG_LINES: usize = 200;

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
    log: Vec<String>,
    /// Where its `storage` settings live.
    data: PathBuf,
    /// Names its secrets in the keychain.
    id: String,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

impl host::Host for State {
    fn log(&mut self, message: String) {
        if self.log.len() >= LOG_LINES {
            self.log.remove(0);
        }
        self.log.push(message.chars().take(500).collect());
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
}

/// A secret's keychain account: the extension's own, so one extension never
/// reaches another's, nor a profile's (those are named by a UUID).
fn secret_account(id: &str, name: &str) -> Result<String, String> {
    let ok = !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if ok { Ok(format!("extension:{id}:{name}")) } else { Err(format!("\"{name}\" is not a secret name: letters, digits, . - and _.")) }
}

/// The keychain, or a map in tests, which never touch the real keychain.
mod keychain {
    #[cfg(not(test))]
    pub use crate::infra::ssh::keychain::{delete_password as delete, read_password as read, save_password as save};

    #[cfg(test)]
    static SECRETS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

    #[cfg(test)]
    pub fn read(account: &str) -> Result<Option<String>, String> {
        Ok(SECRETS.lock().unwrap().iter().find(|(a, _)| a == account).map(|(_, v)| v.clone()))
    }

    #[cfg(test)]
    pub fn save(account: &str, value: &str) -> Result<(), String> {
        delete(account)?;
        SECRETS.lock().unwrap().push((account.to_owned(), value.to_owned()));
        Ok(())
    }

    #[cfg(test)]
    pub fn delete(account: &str) -> Result<(), String> {
        SECRETS.lock().unwrap().retain(|(a, _)| a != account);
        Ok(())
    }
}

impl secrets::Host for State {
    fn set(&mut self, name: String, value: String) -> Result<(), String> {
        if !self.capabilities.contains(&Capability::Storage) {
            return Err("This extension may not keep passwords: it did not ask for the storage capability.".into());
        }
        keychain::save(&secret_account(&self.id, &name)?, &value)
    }

    fn remove(&mut self, name: String) -> Result<(), String> {
        if !self.capabilities.contains(&Capability::Storage) {
            return Err("This extension may not keep passwords: it did not ask for the storage capability.".into());
        }
        keychain::delete(&secret_account(&self.id, &name)?)
    }
}

impl ssh::Host for State {
    fn run(&mut self, server: ssh::Server, command: String, args: Vec<String>) -> Result<String, String> {
        if !may_run_ssh(&self.capabilities, &command, &args) {
            return Err(format!("This extension may not run `{command} {}` on a server.", args.join(" ")));
        }
        let password = match &server.password_secret {
            Some(name) => Some(keychain::read(&secret_account(&self.id, name)?)?.ok_or("The saved password is gone from the keychain; save the connection again.")?),
            None => None,
        };
        let target = ssh_exec::Target { host: server.host, port: server.port, user: server.user, password, key_file: server.key_file };
        ssh_exec::run(target, &command, &args)
    }
}

struct Loaded {
    store: Store<State>,
    bindings: Extension,
}

fn load(id: &str, wasm: &PathBuf, capabilities: &[Capability], data: &std::path::Path) -> Result<Loaded, String> {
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
        log: Vec::new(),
        data: data.to_path_buf(),
        id: id.to_owned(),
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
    Render(String, oneshot::Sender<Result<String, String>>),
    Event(String, String, String, oneshot::Sender<Result<(), String>>),
}

/// A running extension: calls go to its thread, answers come back.
pub struct Runner {
    jobs: mpsc::Sender<Job>,
}

impl Runner {
    /// Starts the thread; the code is compiled on the first call.
    /// `data` is the file its `storage` settings go in, used only if it has that capability.
    pub fn start(id: &str, wasm: PathBuf, capabilities: Vec<Capability>, data: PathBuf) -> Runner {
        let (jobs, rx) = mpsc::channel::<Job>();
        let ext = id.to_owned();
        let _ = std::thread::Builder::new().name(format!("extension-{id}")).spawn(move || {
            let mut loaded: Option<Loaded> = None;
            for job in rx {
                if loaded.is_none() {
                    match load(&ext, &wasm, &capabilities, &data) {
                        Ok(l) => loaded = Some(l),
                        Err(e) => {
                            match job {
                                Job::Render(_, reply) => drop(reply.send(Err(e))),
                                Job::Event(.., reply) => drop(reply.send(Err(e))),
                            }
                            continue;
                        }
                    }
                }
                let Some(l) = loaded.as_mut() else { continue };
                let _ = l.store.set_fuel(FUEL);
                let failed = match job {
                    Job::Render(view, reply) => {
                        let r = l.bindings.call_render(&mut l.store, &view).map_err(trap);
                        let failed = r.is_err();
                        let _ = reply.send(r);
                        failed
                    }
                    Job::Event(view, id, value, reply) => {
                        let r = l.bindings.call_event(&mut l.store, &view, &id, &value).map_err(trap);
                        let failed = r.is_err();
                        let _ = reply.send(r);
                        failed
                    }
                };
                // A component that trapped cannot be entered again: start it afresh next time.
                if failed {
                    loaded = None;
                }
            }
        });
        Runner { jobs }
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
            "#!/bin/sh\necho \"$*\" >> {calls}\n[ -f {expired} ] && case \"$*\" in *c-m-abc12.yaml*get\\ pods*) echo 'error: You must be logged in to the server (Unauthorized)' >&2; exit 1 ;; esac\ncase \"$*\" in\n  *'rancher-login.yaml create --raw /v3-public/localProviders/local?action=login -f '*) grep -q '\"password\":\"s3cret pass\"' \"$7\" && echo '{{\"token\":\"token-abc12:SECRETsecret\"}}' || {{ echo 'Error from server (Unauthorized): the server has asked for the client to provide credentials' >&2; exit 1; }} ;;\n  *'create --raw /v3/tokens?action=logout -f '*) echo '{{}}' ;;\n  *'rancher-api.yaml get --raw /v3/clusters') echo '{{\"data\":[{{\"id\":\"c-m-abc12\",\"name\":\"prod\"}}]}}' ;;\n  *'c-m-abc12.yaml config current-context') echo prod ;;\n  *'c-m-abc12.yaml config get-contexts -o name') echo prod ;;\n  *'rancher.yaml config current-context') echo rancher-prod ;;\n  *'rancher.yaml config get-contexts -o name') echo rancher-prod ;;\n  *'broken.yaml config'*) echo 'error: invalid configuration' >&2; exit 1 ;;\n  'config current-context') echo prod ;;\n  'config get-contexts -o name') printf 'staging\\nprod\\n' ;;\n  *'get namespaces'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"default\"}}}}]}}' ;;\n  *'get pods'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"web-1\",\"creationTimestamp\":\"2026-12-01T00:00:00Z\"}},\"spec\":{{\"nodeName\":\"n1\",\"containers\":[{{\"name\":\"web\"}}]}},\"status\":{{\"phase\":\"Running\",\"containerStatuses\":[{{\"ready\":false,\"restartCount\":4,\"state\":{{\"waiting\":{{\"reason\":\"CrashLoopBackOff\"}}}}}}]}}}}]}}' ;;\n  *' logs web-1 '*'--since-time 2026-12-04T10:00:02.000000001Z'*) echo '2026-12-04T10:00:02.000000001Z line two'; echo '2026-12-04T10:00:03.000000001Z line three' ;;\n  *' logs web-1 '*) echo '2026-12-04T10:00:01.000000001Z line one'; echo '2026-12-04T10:00:02.000000001Z line two' ;;\n  *) echo \"unexpected: $*\" >&2; exit 1 ;;\nesac\n",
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
        let r = Runner::start("kubernetes", wasm.clone(), pkg.manifest.capabilities.clone(), data.clone());
        let tree = r.render("pods").blocking_recv().unwrap().unwrap();
        portix_extension::ui::Node::parse(&tree).unwrap();
        assert!(tree.contains("web-1") && tree.contains("CrashLoopBackOff") && tree.contains("prod"), "{tree}");
        r.event("pods", "pods", "web-1").blocking_recv().unwrap().unwrap();
        let tree = r.render("pods").blocking_recv().unwrap().unwrap();
        assert!(tree.contains("12-04 10:00:02 line two") && tree.contains(r#""search":"Search pods""#) && tree.contains(r#""type":"split""#), "logs open after picking a pod: {tree}");
        r.event("pods", "window", "Last hour").blocking_recv().unwrap().unwrap();
        r.event("pods", "from", r#"{"time":"tomorrow; id"}"#).blocking_recv().unwrap().unwrap();
        assert!(r.render("pods").blocking_recv().unwrap().unwrap().contains("Type the time as"), "a bad time is refused");
        r.event("pods", "live", "").blocking_recv().unwrap().unwrap();
        assert!(r.render("pods").blocking_recv().unwrap().unwrap().contains(r#""follow":"tick""#), "a live log asks Portix for ticks");
        r.event("pods", "tick", "").blocking_recv().unwrap().unwrap();
        let tree = r.render("pods").blocking_recv().unwrap().unwrap();
        assert!(tree.contains("line three") && tree.matches("line two").count() == 1, "a tick adds new lines once: {tree}");
        // A kubeconfig file connection: kubectl reads it, Portix keeps its path, only its name shows.
        let ev = |id: &str, v: &str| r.event("pods", id, v).blocking_recv().unwrap().unwrap();
        let view = || r.render("pods").blocking_recv().unwrap().unwrap();
        let kubeconfig = bin.join("rancher.yaml");
        std::fs::write(&kubeconfig, "apiVersion: v1\n").unwrap();
        ev("new", "");
        ev("pick-file", &kubeconfig.to_string_lossy());
        assert!(view().contains("rancher.yaml"), "the chosen file's name shows in the form");
        ev("new-file", r#"{"name":"staging-file"}"#);
        let tree = view();
        assert!(tree.contains(r#""id":"staging-file""#) && tree.contains("rancher-prod") && tree.contains("Remove connection"), "{tree}");
        assert!(!tree.contains(&bin.to_string_lossy().to_string()), "the view never shows the full path");
        assert!(std::fs::read_to_string(&data).unwrap().contains("rancher.yaml"), "the path is in the extension's settings");
        ev("new", "");
        ev("new-file", r#"{"name":"STAGING-FILE"}"#);
        assert!(view().contains("already a connection"), "names are unique");
        ev("pick-file", &bin.join("broken.yaml").to_string_lossy());
        ev("new-file", r#"{"name":"broken"}"#);
        assert!(view().contains("Could not connect: error: invalid configuration"));
        ev("cancel", "");

        // A fresh start lists the saved connection.
        let again = Runner::start("kubernetes", wasm.clone(), pkg.manifest.capabilities.clone(), data.clone());
        assert!(again.render("pods").blocking_recv().unwrap().unwrap().contains(r#""id":"staging-file""#));

        let ran = std::fs::read_to_string(&calls).unwrap();
        assert!(ran.lines().all(|l| l.contains("config ") || l.contains(" get ") || l.contains(" logs ")), "only reading commands ran:\n{ran}");
        assert!(ran.contains("logs web-1 --container web --timestamps --since 1h --tail 2000") && ran.contains("--since-time 2026-12-04T10:00:02.000000001Z --tail 2000"), "{ran}");
        assert!(ran.contains("rancher.yaml --context rancher-prod --namespace default get pods"), "{ran}");

        // An SSH server over Portix's SSH (in tests, `sh` on this computer):
        // the password goes in the keychain, never in settings or on screen.
        ev("new", "");
        ev("kind", "SSH server");
        ev("new-ssh", r#"{"name":"x","host":"-oProxyCommand=sh","user":"root","password":"pw"}"#);
        assert!(view().contains("Neither can start with -"));
        ev("new-ssh", r#"{"name":"y","host":"10.0.0.9","user":"root","password":""}"#);
        assert!(view().contains("Type the password, or choose a key file."));
        ev("new-ssh", r#"{"name":"edge","host":"172.24.66.36","port":"2222","user":"root","password":"pw one"}"#);
        let tree = view();
        assert!(tree.contains(r#""id":"edge""#) && tree.contains("SSH server") && tree.contains(r#""selected":"prod""#), "{tree}");
        assert!(!tree.contains("172.24") && !tree.contains("pw one"), "neither the address nor the password shows");
        let saved = std::fs::read_to_string(&data).unwrap();
        assert!(!saved.contains("pw one"), "the password is not in the settings");
        let outer: serde_json::Value = serde_json::from_str(&saved).unwrap();
        let conns: serde_json::Value = serde_json::from_str(outer["connections"].as_str().unwrap()).unwrap();
        let edge = conns.as_array().unwrap().iter().find(|c| c["name"] == "edge").unwrap().clone();
        assert_eq!(edge["port"], 2222);
        let account = format!("extension:kubernetes:{}", edge["secret"].as_str().unwrap());
        assert_eq!(keychain::read(&account).unwrap().as_deref(), Some("pw one"), "the password is in the keychain");
        assert!(std::fs::read_to_string(&calls).unwrap().contains("--context prod --namespace default get pods -o json"));
        ev("remove", "");
        assert!(!view().contains(r#""id":"edge""#));
        assert_eq!(keychain::read(&account).unwrap(), None, "removing the connection removes its password");

        // Rancher: a username and password get a token, which lists clusters and
        // then sits in a private kubeconfig per cluster. The password is never kept.
        ev("new", "");
        ev("kind", "Rancher");
        let login = |name: &str, password: &str| format!(r#"{{"name":"{name}","url":"https://rancher.example.com/","user":"admin","password":"{password}"}}"#);
        ev("new-rancher", &login("ranch", "wrong"));
        assert!(view().contains("Rancher refused the username or password."));
        ev("new-rancher", &login("ranch", "s3cret pass"));
        let tree = view();
        assert!(tree.contains(r#""id":"ranch""#) && tree.contains(r#""selected":"prod""#), "{tree}");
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
        assert!(!view().contains(r#""id":"ranch""#));

        // Without the storage capability, nothing is kept.
        let caps: Vec<Capability> = pkg.manifest.capabilities.iter().filter(|c| **c != Capability::Storage).cloned().collect();
        let no_storage = Runner::start("kubernetes", wasm.clone(), caps, bin.join("other.json"));
        for (id, v) in [("new", String::new()), ("pick-file", kubeconfig.to_string_lossy().into_owned()), ("new-file", r#"{"name":"a"}"#.to_owned())] {
            no_storage.event("pods", id, &v).blocking_recv().unwrap().unwrap();
        }
        assert!(no_storage.render("pods").blocking_recv().unwrap().unwrap().contains("may not keep settings"));
        assert!(!bin.join("other.json").exists());

        // Without its capabilities, no kubectl call gets through.
        let denied = Runner::start("kubernetes", wasm, vec![], data);
        assert!(denied.render("pods").blocking_recv().unwrap().unwrap().contains("may not run"));
        std::fs::remove_dir_all(&bin).unwrap();
    }

    #[test]
    fn wit_matches_the_extension_crate() {
        assert_eq!(include_str!("../../../wit/portix.wit"), portix_extension::WIT);
    }
}
