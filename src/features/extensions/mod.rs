//! The Extensions view, in the style of Zed: the installed extensions with a
//! switch each, a page per extension, and Install dev extension, which takes
//! an extension's folder. Installing first shows what it adds and what it
//! asks to do; nothing is written until the user agrees.
//!
//! What needs no code works now: terminal themes join the theme picker.
//! Views run `extension.wasm`, which comes with the WebAssembly runtime.
//! Extensions are separate from SSH: they never get profiles, terminals or
//! secrets.

mod find;
pub mod page;
mod view;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use portix_terminal::portix::theme::{PRESETS, Theme};
use portix_ui::gpui;
use gpui::{AppContext, Context, PathPromptOptions, Window};

use portix_extension::manifest::Manifest;
use portix_extension::theme::ThemeFile;
use crate::infra::extensions::{self, Broken, Installed, Package};
use crate::infra::extension_store;
use portix_extension::registry::Entry;
use crate::infra::runtime::runtime;
use crate::infra::ssh::backend;
use crate::workspace::{View, Workspace};

/// A folder the user picked, read and checked, waiting for Install or Cancel.
pub struct Pending {
    candidate: Package,
    /// The version it would replace.
    pub replaces: Option<String>,
}

impl Pending {
    pub fn manifest(&self) -> &Manifest {
        &self.candidate.manifest
    }
}

/// A theme name for the terminal's `Theme`, which keeps `&'static str` names.
/// ponytail: each distinct name is leaked once and reused; fine for a few
/// dozen themes, switch `Theme::name` to an owned string if that grows.
fn intern(name: String) -> &'static str {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = names.get(name.as_str()) {
        return n;
    }
    let n: &'static str = Box::leak(name.into_boxed_str());
    names.insert(n);
    n
}

/// Extension themes as terminal themes. A name a built-in theme or another
/// extension already uses gets the extension's name, so a choice is never ambiguous.
pub fn terminal_themes(found: Vec<(String, ThemeFile)>) -> Vec<Theme> {
    let mut taken: Vec<String> = PRESETS.iter().map(|t| t.name.to_owned()).collect();
    found
        .into_iter()
        .map(|(ext, t)| {
            let name = if taken.contains(&t.name) { format!("{} ({ext})", t.name) } else { t.name.clone() };
            taken.push(name.clone());
            Theme { name: intern(name), foreground: t.foreground, background: t.background, ansi: t.ansi }
        })
        .collect()
}

/// All, Installed or Not Installed, as in Zed.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Filter {
    #[default]
    All,
    Installed,
    NotInstalled,
}

/// The kind of extension the page shows.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Category {
    #[default]
    All,
    Themes,
    Views,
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
    /// Why the last picked folder cannot be installed; shown on this page only.
    pub folder_error: Option<extensions::FolderError>,
    /// The Store extension being downloaded; only its card says so.
    pub downloading: Option<String>,
    /// Terminal themes the switched-on extensions add.
    pub themes: Vec<Theme>,
    /// Running extensions and their views.
    pub pages: page::Pages,
    /// The page's search box, made when the page first opens.
    pub search: Option<gpui::Entity<crate::ui::text_input::TextInput>>,
    pub filter: Filter,
    pub category: Category,
    /// The card showing its details.
    pub expanded: Option<String>,
    /// The Store's list, or why there is none; None until first asked.
    pub store: Option<Result<Vec<Entry>, String>>,
    pub store_loading: bool,
}

impl Extensions {
    /// Installed extensions with a newer version in the Store that this Portix can run.
    pub fn updates(&self) -> usize {
        self.installed
            .iter()
            .filter(|i| self.store_entry(&i.manifest.id).is_some_and(|s| view::newer(&s.version, &i.manifest.version) && s.fits(extensions::PORTIX)))
            .count()
    }

    /// The Store's entry for `id`, if the Store has it.
    pub fn store_entry(&self, id: &str) -> Option<&Entry> {
        self.store.as_ref()?.as_ref().ok()?.iter().find(|e| e.id == id)
    }
}

fn root() -> PathBuf {
    extensions::root(&backend::home().unwrap_or_default())
}

impl Workspace {
    pub(crate) fn show_extensions(&mut self, cx: &mut Context<Self>) {
        self.view = View::Extensions;
        self.extensions.folder_error = None;
        if self.extensions.search.is_none() {
            let input = cx.new(|cx| crate::ui::text_input::TextInput::new(false, cx));
            // Typing filters the cards at once.
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            self.extensions.search = Some(input);
        }
        self.reload_extensions(cx);
        if self.extensions.store.is_none() {
            self.load_store(cx);
        }
    }

    /// Reads the Store's list again, off the UI thread.
    pub(crate) fn load_store(&mut self, cx: &mut Context<Self>) {
        if self.extensions.store_loading {
            return;
        }
        self.extensions.store_loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let list = runtime().spawn_blocking(extension_store::fetch_index).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.extensions.store_loading = false;
                this.extensions.store = Some(list);
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads a Store package; it is checked, then the install question shows.
    pub(crate) fn install_from_store(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.extensions.store_entry(&id).cloned() else { return };
        if self.extensions.busy {
            return;
        }
        self.extensions.busy = true;
        self.extensions.downloading = Some(id);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let read = runtime()
                .spawn_blocking(move || {
                    let candidate = extension_store::download(&entry)?;
                    let replaces = extensions::installed_version(&root(), &candidate.manifest.id);
                    Ok::<_, String>(Pending { candidate, replaces })
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.extensions.busy = false;
                this.extensions.downloading = None;
                match read {
                    Ok(p) => {
                        this.extensions.pending = Some(p);
                        window.focus(&this.dialog_focus);
                    }
                    Err(e) => this.open_error = Some(("Could not get the extension".into(), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads the folder again, off the UI thread, with the themes of the
    /// switched-on extensions; the saved theme comes back if one of them has it.
    pub(crate) fn reload_extensions(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let read = runtime()
                .spawn_blocking(|| {
                    let root = root();
                    let (installed, broken) = extensions::list(&root);
                    let themes = extensions::themes(&root, &installed);
                    (installed, broken, themes)
                })
                .await;
            let Ok((installed, broken, found)) = read else { return };
            let _ = this.update(cx, |this, cx| {
                let e = &mut this.extensions;
                if e.selected.as_ref().is_none_or(|s| !installed.iter().any(|i| &i.manifest.id == s)) {
                    e.selected = installed.first().map(|i| i.manifest.id.clone());
                }
                (e.installed, e.broken) = (installed, broken);
                e.themes = terminal_themes(found);
                this.warm_extensions();
                let wanted = this.wanted_theme.clone();
                if let Some(t) = this.extensions.themes.iter().find(|t| t.name == wanted).copied() {
                    if this.theme.name != t.name {
                        this.apply_terminal_theme(t, cx);
                    }
                }
                // A profile may name a theme from an extension that just loaded or went away.
                this.restyle_terminals(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_extension_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.extensions.busy {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Install".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update_in(cx, |this, window, cx| this.open_extension_folder(path, window, cx));
        })
        .detach();
    }

    /// Reads a folder and asks to install it; a wrong folder is explained on the page.
    fn open_extension_folder(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // The old message goes as soon as another folder is picked.
        self.extensions.folder_error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let read = runtime()
                .spawn_blocking(move || {
                    let candidate = extensions::read_picked(&path)?;
                    let replaces = extensions::installed_version(&root(), &candidate.manifest.id);
                    Ok::<_, extensions::FolderError>(Pending { candidate, replaces })
                })
                .await
                .unwrap_or_else(|e| Err(extensions::FolderError { text: e.to_string(), choices: Vec::new() }));
            let _ = this.update_in(cx, |this, window, cx| {
                match read {
                    Ok(p) => {
                        this.extensions.folder_error = None;
                        this.extensions.pending = Some(p);
                        window.focus(&this.dialog_focus);
                    }
                    Err(e) => this.extensions.folder_error = Some(e),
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
        let m = p.manifest();
        let (id, name, version) = (m.id.clone(), m.name.clone(), m.version.clone());
        // An update replaces the code: the old one stops first.
        self.extensions.pages.stop(&id);
        cx.spawn(async move |this, cx| {
            let result = runtime().spawn_blocking(move || extensions::install(&root(), &p.candidate)).await.unwrap_or_else(|e| Err(e.to_string()));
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
        // Switched off: its code stops now; switched on: it starts when a view opens.
        self.extensions.pages.stop(&id);
        if !on && self.view == View::ExtensionView && self.extensions.pages.current.is_none() {
            self.view = View::Extensions;
        }
        if let Some(i) = self.extensions.installed.iter_mut().find(|i| i.manifest.id == id) {
            i.enabled = on;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime().spawn_blocking(move || extensions::set_enabled(&root(), &id, on)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.open_error = Some(("Could not save the switch".into(), e));
                }
                // Its themes come or go with the switch.
                this.reload_extensions(cx);
            });
        })
        .detach();
    }

    fn uninstall_extension(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.extensions.confirm_remove.take() else { return };
        let name = self.extensions.installed.iter().find(|i| i.manifest.id == id).map_or_else(|| id.clone(), |i| i.manifest.name.clone());
        self.extensions.pages.stop(&id);
        if self.view == View::ExtensionView {
            self.view = View::Extensions;
        }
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
