//! Runs an extension's code, `extension.wasm`, a WebAssembly component of the
//! `portix:extension@0.1.0` world, on its own thread.
//!
//! The sandbox gives the code nothing it did not ask for: WASI has no files,
//! no environment, no arguments and no sockets; memory is capped; each call
//! has a fuel budget, so a loop that never ends is stopped. What it may
//! reach is the host interfaces below, each checked against the capabilities
//! the user accepted at install.

mod process_run;

use std::path::PathBuf;
use std::sync::{OnceLock, mpsc};

use portix_extension::manifest::{Capability, may_run};
use tokio::sync::oneshot;
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({ path: "wit", world: "extension" });

use self::portix::extension::{host, process, storage};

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

struct Loaded {
    store: Store<State>,
    bindings: Extension,
}

fn load(wasm: &PathBuf, capabilities: &[Capability], data: &std::path::Path) -> Result<Loaded, String> {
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
        let _ = std::thread::Builder::new().name(format!("extension-{id}")).spawn(move || {
            let mut loaded: Option<Loaded> = None;
            for job in rx {
                if loaded.is_none() {
                    match load(&wasm, &capabilities, &data) {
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
            "#!/bin/sh\necho \"$*\" >> {calls}\ncase \"$*\" in\n  *'rancher.yaml config current-context') echo rancher-prod ;;\n  *'rancher.yaml config get-contexts -o name') echo rancher-prod ;;\n  *'broken.yaml config'*) echo 'error: invalid configuration' >&2; exit 1 ;;\n  'config current-context') echo prod ;;\n  'config get-contexts -o name') printf 'staging\\nprod\\n' ;;\n  *'get namespaces'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"default\"}}}}]}}' ;;\n  *'get pods'*) echo '{{\"items\":[{{\"metadata\":{{\"name\":\"web-1\",\"creationTimestamp\":\"2026-12-01T00:00:00Z\"}},\"spec\":{{\"nodeName\":\"n1\",\"containers\":[{{\"name\":\"web\"}}]}},\"status\":{{\"phase\":\"Running\",\"containerStatuses\":[{{\"ready\":false,\"restartCount\":4,\"state\":{{\"waiting\":{{\"reason\":\"CrashLoopBackOff\"}}}}}}]}}}}]}}' ;;\n  *' logs web-1 '*) echo 'line one'; echo 'line two' ;;\n  *) echo \"unexpected: $*\" >&2; exit 1 ;;\nesac\n",
            calls = calls.display()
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
        assert!(r.render("pods").blocking_recv().unwrap().unwrap().contains("line two"), "logs open after picking a pod");
        // A kubeconfig file: kubectl reads it, Portix keeps its path, its context joins the list.
        let rancher = bin.join("rancher.yaml");
        std::fs::write(&rancher, "apiVersion: v1\n").unwrap();
        r.event("pods", "add-kubeconfig", &rancher.to_string_lossy()).blocking_recv().unwrap().unwrap();
        let tree = r.render("pods").blocking_recv().unwrap().unwrap();
        assert!(tree.contains("rancher-prod (rancher.yaml)") && tree.contains("Remove rancher.yaml"), "{tree}");
        assert!(!tree.contains(&bin.to_string_lossy().to_string()), "the view shows the file name, never its full path");
        assert!(std::fs::read_to_string(&data).unwrap().contains("rancher.yaml"), "the path is in the extension's settings");
        r.event("pods", "add-kubeconfig", &bin.join("broken.yaml").to_string_lossy()).blocking_recv().unwrap().unwrap();
        assert!(r.render("pods").blocking_recv().unwrap().unwrap().contains("is not a kubeconfig kubectl can read"));

        // A fresh start remembers the file.
        let again = Runner::start("kubernetes", wasm.clone(), pkg.manifest.capabilities.clone(), data.clone());
        assert!(again.render("pods").blocking_recv().unwrap().unwrap().contains("rancher-prod (rancher.yaml)"));

        let ran = std::fs::read_to_string(&calls).unwrap();
        assert!(ran.lines().all(|l| l.contains("config ") || l.contains(" get ") || l.contains(" logs ")), "only reading commands ran:\n{ran}");
        assert!(ran.contains("--kubeconfig") && ran.contains("rancher.yaml --context rancher-prod --namespace default get pods"), "{ran}");

        // Without the storage capability, nothing is kept.
        let caps: Vec<Capability> = pkg.manifest.capabilities.iter().filter(|c| **c != Capability::Storage).cloned().collect();
        let no_storage = Runner::start("kubernetes", wasm.clone(), caps, bin.join("other.json"));
        no_storage.event("pods", "add-kubeconfig", &rancher.to_string_lossy()).blocking_recv().unwrap().unwrap();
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
