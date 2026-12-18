//! The Vault page: saved credentials (passwords, SSH keys, access keys). Names
//! and fields live in vault.json; every secret stays in the OS secret store and
//! is read only when copied.

mod view;

use std::path::PathBuf;

use portix_ui::gpui;
use gpui::{AppContext, ClipboardItem, Context, Entity, Focusable, PathPromptOptions, Window};

use crate::domain::vault::{Entry, Kind, validate};
use crate::infra::runtime::runtime;
use crate::infra::ssh::backend;
use crate::infra::vault;
use crate::ui::text_input::TextInput;
use crate::workspace::{View, Workspace};

#[cfg(target_os = "macos")]
const STORE: &str = "Keychain";
#[cfg(all(unix, not(target_os = "macos")))]
const STORE: &str = "Secret Service";
#[cfg(windows)]
const STORE: &str = "Credential Manager";

const KINDS: [&str; 3] = ["Password", "SSH key", "Access key"];
const FIELDS: [&str; 3] = ["Username", "Key file", "Access key ID"];
const SECRETS: [&str; 3] = ["Password", "Passphrase (optional)", "Secret key"];

/// "Password", "SSH key" or "Access key".
pub(crate) fn kind_name(k: &Kind) -> &'static str {
    KINDS[kind_ix(k)]
}

fn kind_ix(k: &Kind) -> usize {
    match k {
        Kind::Password { .. } => 0,
        Kind::SshKey { .. } => 1,
        Kind::AccessKey { .. } => 2,
    }
}

/// The non-secret field of an entry, as the list shows it.
fn field_of(k: &Kind) -> &str {
    match k {
        Kind::Password { username } => username,
        Kind::SshKey { key_path } => key_path,
        Kind::AccessKey { key_id } => key_id,
    }
}

/// The Add or Edit dialog. No Debug: `secret` holds what the user typed.
pub struct Form {
    /// The entry being edited; None when adding.
    editing: Option<Entry>,
    kind: usize,
    name: Entity<TextInput>,
    field: Entity<TextInput>,
    secret: Entity<TextInput>,
    note: Entity<TextInput>,
    error: Option<String>,
    busy: bool,
}

#[derive(Default)]
pub struct Vault {
    pub(crate) entries: Vec<Entry>,
    /// Why vault.json could not be read.
    pub(crate) error: Option<String>,
    search: Option<Entity<TextInput>>,
    form: Option<Form>,
    /// Delete asked; waiting for a yes.
    confirm_delete: Option<String>,
}

fn home() -> PathBuf {
    backend::home().unwrap_or_default()
}

impl Workspace {
    pub(crate) fn show_vault(&mut self, cx: &mut Context<Self>) {
        self.view = View::Vault;
        if self.vault.search.is_none() {
            let input = cx.new(|cx| TextInput::new(false, cx));
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            self.vault.search = Some(input);
        }
        cx.notify();
        self.load_vault(cx);
    }

    /// Reads vault.json off the UI thread into `self.vault.entries`.
    pub(crate) fn load_vault(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let read = runtime().spawn_blocking(|| vault::load(&home())).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok(list) => (this.vault.entries, this.vault.error) = (list, None),
                    Err(e) => this.vault.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// How many profiles sign in with this entry.
    fn vault_uses(&self, id: &str) -> usize {
        self.profiles.iter().filter(|p| p.vault_id.as_deref() == Some(id)).count()
    }

    pub(crate) fn open_vault_form(&mut self, editing: Option<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let text = |s: &str, masked: bool, cx: &mut Context<Self>| {
            let s = s.to_owned();
            cx.new(|cx| {
                let mut i = TextInput::new(masked, cx);
                i.set_text(&s);
                i
            })
        };
        let (name, note, kind) = editing.as_ref().map_or(("", "", 0), |e| (&e.name, &e.note, kind_ix(&e.kind)));
        let field = editing.as_ref().map_or("", |e| field_of(&e.kind));
        let form = Form {
            kind,
            name: text(name, false, cx),
            field: text(field, false, cx),
            secret: text("", true, cx),
            note: text(note, false, cx),
            editing,
            error: None,
            busy: false,
        };
        for i in [&form.name, &form.field, &form.secret, &form.note] {
            cx.observe(i, |_, _, cx| cx.notify()).detach();
        }
        window.focus(&form.name.focus_handle(cx));
        self.vault.form = Some(form);
        cx.notify();
    }

    fn set_vault_kind(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(f) = self.vault.form.as_mut().filter(|f| f.editing.is_none() && f.kind != ix) else { return };
        f.kind = ix;
        f.field.update(cx, |i, _| i.set_text(""));
        cx.notify();
    }

    fn browse_vault_key(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                if let Some(f) = &this.vault.form {
                    f.field.update(cx, |i, _| i.set_text(&path.to_string_lossy()));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn save_vault_form(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.vault.form.as_mut().filter(|f| !f.busy) else { return };
        // A damaged vault.json is never written over.
        if let Some(e) = &self.vault.error {
            f.error = Some(e.clone());
            cx.notify();
            return;
        }
        let id = f.editing.as_ref().map_or_else(vault::new_id, |e| e.id.clone());
        let (name, field, note) = (f.name.read(cx).text().trim().to_owned(), f.field.read(cx).text().trim().to_owned(), f.note.read(cx).text().trim().to_owned());
        let kind = match f.kind {
            0 => Kind::Password { username: field },
            1 => Kind::SshKey { key_path: field },
            _ => Kind::AccessKey { key_id: field },
        };
        let entry = Entry { id, name, kind, note };
        if let Err(e) = validate(&entry, &self.vault.entries) {
            f.error = Some(e);
            cx.notify();
            return;
        }
        let secret = f.secret.read(cx).text();
        let is_new = f.editing.is_none();
        (f.busy, f.error) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime()
                .spawn_blocking(move || {
                    // Changed on top of the file as it is now, so another window's
                    // entries survive and a damaged file is never overwritten.
                    let mut list = vault::load(&home())?;
                    match list.iter_mut().find(|e| e.id == entry.id) {
                        Some(slot) => *slot = entry.clone(),
                        None => list.push(entry.clone()),
                    }
                    // New: secret first, dropped if the json fails. Edit: json first, so a failure leaves the old secret.
                    if is_new {
                        if !secret.is_empty() {
                            vault::set_secret(&entry.id, &secret)?;
                        }
                        vault::save(&home(), &list).inspect_err(|_| {
                            let _ = vault::forget(&entry.id);
                        })?;
                    } else {
                        vault::save(&home(), &list)?;
                        if !secret.is_empty() {
                            vault::set_secret(&entry.id, &secret)?;
                        }
                    }
                    Ok::<_, String>(list)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(list) => (this.vault.entries, this.vault.form) = (list, None),
                    Err(e) => {
                        if let Some(f) = this.vault.form.as_mut() {
                            (f.busy, f.error) = (false, Some(e));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn delete_vault_entry(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.vault.confirm_delete.take() else { return };
        if self.vault.error.is_some() {
            cx.notify();
            return;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime()
                .spawn_blocking(move || {
                    let mut list = vault::load(&home())?;
                    list.retain(|e| e.id != id);
                    vault::forget(&id)?;
                    vault::save(&home(), &list)?;
                    Ok::<_, String>(list)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(list) => this.vault.entries = list,
                    Err(e) => this.open_error = Some(("Could not delete the credential".into(), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_vault_secret(&mut self, id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let read = runtime().spawn_blocking(move || vault::secret(&id)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok(Some(s)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(s));
                        this.toast("Copied".into(), "The secret is on the clipboard.".into(), None, cx);
                    }
                    Ok(None) => this.toast("Nothing to copy".into(), "This credential has no saved secret.".into(), None, cx),
                    Err(e) => this.open_error = Some(("Could not read the secret".into(), e)),
                }
            });
        })
        .detach();
    }

    pub(crate) fn close_vault_dialog(&mut self, cx: &mut Context<Self>) {
        if self.vault.form.as_ref().is_some_and(|f| f.busy) {
            return;
        }
        self.vault.form = None;
        self.vault.confirm_delete = None;
        cx.notify();
    }
}
