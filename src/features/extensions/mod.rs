//! The Extensions view, as in VS Code: the installed extensions with a switch
//! each, a page per extension, and Install from file. Installing first shows
//! what the extension asks to do; nothing is written until the user agrees.
//!
//! Extensions are separate from SSH: they never get profiles, terminals or
//! secrets. Running them comes with the WebAssembly runtime; this build
//! installs, lists, switches and removes them.

mod view;

use std::path::PathBuf;

use portix_ui::gpui;
use gpui::{Context, PathPromptOptions, Window};

use crate::domain::extensions::manifest::Manifest;
use crate::infra::extensions::{self, Broken, Installed};
use crate::infra::runtime::runtime;
use crate::infra::ssh::backend;
use crate::workspace::{View, Workspace};

/// A file the user picked, read and checked, waiting for Install or Cancel.
pub struct Pending {
    pub manifest: Manifest,
    bytes: Vec<u8>,
    /// The version it would replace.
    pub replaces: Option<String>,
}

#[derive(Default)]
pub struct Extensions {
    pub installed: Vec<Installed>,
    pub broken: Vec<Broken>,
    /// The extension whose page is open.
    pub selected: Option<String>,
    pub pending: Option<Pending>,
    /// Uninstall asked; waiting for a yes.
    pub confirm_remove: Option<String>,
    pub busy: bool,
}

fn root() -> PathBuf {
    extensions::root(&backend::home().unwrap_or_default())
}

impl Workspace {
    pub(crate) fn show_extensions(&mut self, cx: &mut Context<Self>) {
        self.view = View::Extensions;
        self.reload_extensions(cx);
    }

    /// Reads the folder again, off the UI thread.
    fn reload_extensions(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (installed, broken) = runtime().spawn_blocking(|| extensions::list(&root())).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                let e = &mut this.extensions;
                if e.selected.as_ref().is_none_or(|s| !installed.iter().any(|i| &i.manifest.id == s)) {
                    e.selected = installed.first().map(|i| i.manifest.id.clone());
                }
                (e.installed, e.broken) = (installed, broken);
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_extension_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.extensions.busy {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Install".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let read = runtime()
                .spawn_blocking(move || {
                    let (manifest, bytes) = extensions::read_candidate(&path)?;
                    let replaces = extensions::installed_version(&root(), &manifest.id);
                    Ok::<_, String>(Pending { manifest, bytes, replaces })
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| {
                match read {
                    Ok(p) => {
                        this.extensions.pending = Some(p);
                        window.focus(&this.dialog_focus);
                    }
                    Err(e) => this.open_error = Some(("Cannot install this file".into(), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm_install(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.extensions.pending.take() else { return };
        self.extensions.busy = true;
        cx.notify();
        let (id, name, version) = (p.manifest.id.clone(), p.manifest.name.clone(), p.manifest.version.clone());
        cx.spawn(async move |this, cx| {
            let result = runtime().spawn_blocking(move || extensions::install(&root(), &p.manifest, &p.bytes)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.extensions.busy = false;
                match result {
                    Ok(()) => {
                        this.extensions.selected = Some(id);
                        this.toast(format!("Installed {name}"), format!("Version {version}."), None, cx);
                    }
                    Err(e) => this.open_error = Some((format!("Could not install {name}"), e)),
                }
                this.reload_extensions(cx);
            });
        })
        .detach();
    }

    fn set_extension_enabled(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        if let Some(i) = self.extensions.installed.iter_mut().find(|i| i.manifest.id == id) {
            i.enabled = on;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime().spawn_blocking(move || extensions::set_enabled(&root(), &id, on)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.open_error = Some(("Could not save the switch".into(), e));
                    this.reload_extensions(cx);
                }
            });
        })
        .detach();
    }

    fn uninstall_extension(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.extensions.confirm_remove.take() else { return };
        let name = self.extensions.installed.iter().find(|i| i.manifest.id == id).map_or_else(|| id.clone(), |i| i.manifest.name.clone());
        self.extensions.busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime().spawn_blocking(move || extensions::uninstall(&root(), &id)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.extensions.busy = false;
                match result {
                    Ok(()) => this.toast(format!("Uninstalled {name}"), "Its files are gone from this computer.".into(), None, cx),
                    Err(e) => this.open_error = Some((format!("Could not uninstall {name}"), e)),
                }
                this.reload_extensions(cx);
            });
        })
        .detach();
    }
}
