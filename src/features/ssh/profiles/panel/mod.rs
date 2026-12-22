//! The profile side panel in the Profiles view: new, edit, delete and keys.
//! Pure rules live in `profile_form`; file and Keychain work runs on the runtime.

mod view;

use std::path::{Path, PathBuf};

use portix_ssh::api::ssh;
use portix_ui::{Palette, gpui};
use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, Focusable, FontWeight, PathPromptOptions, Subscription, Window,
    div, prelude::*, px, rgb,
};

use crate::infra::runtime::runtime;
use crate::ui::form_widgets::{button, checkbox, chip, danger_button, dropdown, field, section, segmented, suggestion, swatches};
use crate::domain::ssh::profile_form::{
    Draft, dependents_notice, is_dirty, jump_dependents, jump_options, parse_tags, valid_key_name,
};
use crate::domain::ssh::profiles::{AuthMethod, Fields, Profile};
use crate::domain::storage::{self as storage_rules, Conn, Kind};
use crate::infra::storage;
use crate::infra::ssh::store::{self, Saved};
use crate::ui::text_input::TextInput;
use crate::app::actions::PanelCancel;
use crate::infra::ssh::keychain;
use crate::infra::sftp::local_fs::list_keypairs;
use crate::workspace::Workspace;

pub const PANEL_WIDTH: f32 = 380.;
const KEY_COPIED: &str = "Public key copied. Add it to ~/.ssh/authorized_keys on the server.";

pub struct PanelInputs {
    pub name: Entity<TextInput>,
    pub group: Entity<TextInput>,
    pub tags: Entity<TextInput>,
    pub host: Entity<TextInput>,
    pub port: Entity<TextInput>,
    pub username: Entity<TextInput>,
    /// Masked. Read only on Save, wiped on close.
    pub password: Entity<TextInput>,
    pub startup_command: Entity<TextInput>,
    pub font_size: Entity<TextInput>,
    /// S3 only. `username` holds the access key ID there, `password` the secret key.
    pub endpoint: Entity<TextInput>,
    pub region: Entity<TextInput>,
    pub bucket: Entity<TextInput>,
    /// WebDAV only.
    pub url: Entity<TextInput>,
}

impl PanelInputs {
    fn all(&self) -> [&Entity<TextInput>; 13] {
        [
            &self.name, &self.group, &self.tags, &self.host, &self.port, &self.username, &self.password,
            &self.startup_command, &self.font_size, &self.endpoint, &self.region, &self.bucket, &self.url,
        ]
    }
}

/// What a profile connects to; picked in the form only while it is new.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Type {
    Ssh,
    S3,
    WebDav,
}

impl Type {
    pub fn label(self) -> &'static str {
        match self {
            Type::Ssh => "SSH server",
            Type::S3 => "S3 storage",
            Type::WebDav => "WebDAV",
        }
    }

    pub fn glyph(self) -> crate::ui::icons::Glyph {
        use crate::ui::icons::Glyph;
        match self {
            Type::Ssh => Glyph::Dns,
            Type::S3 => Glyph::S3,
            Type::WebDav => Glyph::WebDav,
        }
    }

    fn of(kind: Option<&Kind>) -> Type {
        match kind {
            None => Type::Ssh,
            Some(Kind::S3 { .. }) => Type::S3,
            Some(Kind::WebDav { .. }) => Type::WebDav,
        }
    }
}

/// What the panel opens on.
#[derive(Clone, PartialEq)]
pub enum Target {
    New(Type),
    Edit(String),
    /// A new profile filled in from this one.
    Copy(String),
}

pub enum Confirm {
    /// `then`: what to open after Discard; None closes the panel.
    Discard { then: Option<Target> },
    Delete,
}

pub struct GenerateForm {
    pub name: Entity<TextInput>,
    pub comment: Entity<TextInput>,
    /// Masked; wiped as soon as it is read.
    pub passphrase: Entity<TextInput>,
}

/// No Debug: the inputs hold the password.
pub struct ProfilePanel {
    /// Profile id; None = new.
    pub editing: Option<String>,
    pub original: Option<Draft>,
    pub had_saved: bool,
    /// Non-text fields; text fields are read from the inputs.
    pub draft: Draft,
    pub inputs: PanelInputs,
    pub open_dropdown: Option<&'static str>,
    pub confirm: Option<Confirm>,
    pub generate: Option<GenerateForm>,
    /// Errors and the "Public key copied" message.
    pub notice: Option<String>,
    pub busy: bool,
    pub advanced: bool,
    /// The terminal theme list is showing in place of the form.
    pub theme_list: bool,
    /// `list_keypairs(~/.ssh)`, filled off-thread after opening.
    pub keypairs: Vec<String>,
    pub kind: Type,
    /// S3: path-style addressing.
    pub path_style: bool,
    /// The saved storage connection being edited.
    pub storage_original: Option<Conn>,
    _observe: Vec<Subscription>,
}

impl ProfilePanel {
    /// The draft with its text fields read from the inputs.
    pub fn current(&self, cx: &App) -> Draft {
        let t = |e: &Entity<TextInput>| e.read(cx).text();
        let i = &self.inputs;
        Draft {
            name: t(&i.name),
            group: t(&i.group),
            tags: parse_tags(&t(&i.tags)),
            host: t(&i.host),
            port: t(&i.port),
            username: t(&i.username),
            startup_command: t(&i.startup_command),
            font_size: t(&i.font_size),
            ..self.draft.clone()
        }
    }

    /// The storage connection the form describes; None for an SSH profile.
    pub fn storage_conn(&self, id: &str, cx: &App) -> Option<Conn> {
        let t = |e: &Entity<TextInput>| e.read(cx).text().trim().to_owned();
        let i = &self.inputs;
        let kind = match self.kind {
            Type::Ssh => return None,
            Type::S3 => Kind::S3 {
                endpoint: t(&i.endpoint),
                region: t(&i.region),
                bucket: t(&i.bucket),
                access_key_id: t(&i.username),
                path_style: self.path_style,
            },
            Type::WebDav => Kind::WebDav { url: t(&i.url), username: t(&i.username) },
        };
        let d = self.current(cx);
        Some(Conn { id: id.to_owned(), name: d.name.trim().to_owned(), group: d.group.trim().to_owned(), color: d.color, tags: d.tags, kind })
    }

    fn dirty(&self, cx: &App) -> bool {
        let typed_secret = !self.inputs.password.read(cx).is_empty();
        if self.kind == Type::Ssh {
            return is_dirty(&self.current(cx), self.original.as_ref(), typed_secret);
        }
        let i = &self.inputs;
        match &self.storage_original {
            Some(o) => typed_secret || self.storage_conn(&o.id, cx).as_ref() != Some(o),
            None => typed_secret || [&i.name, &i.endpoint, &i.bucket, &i.url, &i.username].iter().any(|e| !e.read(cx).text().trim().is_empty()),
        }
    }

    fn wipe(&self, cx: &mut App) {
        let gen_inputs = self.generate.iter().flat_map(|g| [&g.name, &g.comment, &g.passphrase]);
        for input in self.inputs.all().into_iter().chain(gen_inputs) {
            input.update(cx, |i, _| i.clear());
        }
    }
}

fn ssh_dir() -> PathBuf {
    crate::infra::ssh::backend::home().unwrap_or_default().join(".ssh")
}

fn now_micros() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros())
}

/// Everything Save needs off the UI thread, except the password.
struct SaveJob {
    store: PathBuf,
    id: String,
    is_new: bool,
    auth: AuthMethod,
    changes: Fields,
    /// Every field, for recreating a profile deleted elsewhere.
    full: Fields,
    now_micros: u128,
}

/// Blocking: read, change the one object, Keychain, write, reload. The file is
/// checked before Keychain is touched, and a Keychain save error stops the write.
fn save(job: SaveJob, password: Option<String>) -> Result<(Saved, Vec<Profile>), String> {
    let mut list = store::read_raw(&job.store)?;
    let saved = if job.is_new {
        if store::insert_new(&mut list, job.changes, job.now_micros) != job.id {
            return Err("The new profile id did not match.".into());
        }
        Saved::Updated
    } else {
        store::upsert(&mut list, &job.id, job.changes, job.full)?
    };
    match (job.auth, password) {
        (AuthMethod::Password, Some(pw)) => keychain::save_password(&job.id, &pw)?,
        _ => {}
    }
    store::write_atomic(&job.store, &list)?;
    // Only once the file says SshKey; a failed delete leaves a harmless stale entry.
    // A new id can have no Keychain entry.
    if job.auth == AuthMethod::SshKey && !job.is_new {
        let _ = keychain::delete_password(&job.id);
    }
    Ok((saved, store::load_profiles(&job.store)?))
}

/// Blocking: checks the connection against the saved ones and saves it, with
/// its secret when one was typed. A new connection needs one.
fn save_storage(home: &Path, conn: Conn, secret: Option<String>) -> Result<(), String> {
    storage_rules::validate(&conn, &storage::load(home)?)?;
    if secret.is_none() && !storage::has_secret(&conn.id) {
        return Err(match conn.kind {
            Kind::S3 { .. } => "Enter the secret access key.".into(),
            Kind::WebDav { .. } => "Enter the password.".into(),
        });
    }
    storage::save(home, conn, secret.as_deref())
}

fn home() -> PathBuf {
    crate::infra::ssh::backend::home().unwrap_or_default()
}

fn delete(store: &Path, id: &str) -> Result<Vec<Profile>, String> {
    let mut list = store::read_raw(store)?;
    store::remove(&mut list, id)?;
    store::write_atomic(store, &list)?;
    // The profile is already gone; a stale Keychain entry is harmless.
    let _ = keychain::delete_password(id);
    store::load_profiles(store)
}

/// A profile the card menu's Delete asks about, in a dialog over the window.
pub(crate) struct DeletingProfile {
    pub id: String,
    pub busy: bool,
    pub error: Option<String>,
}

/// Adapts a Workspace listener to the `form_widgets` callbacks.
fn on(
    cx: &mut Context<Workspace>,
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let l = cx.listener(move |this, _: &(), w, cx| f(this, w, cx));
    move |w, cx| l(&(), w, cx)
}

/// The same for callbacks that pass a value (an index, a color name).
fn on_arg<A: Copy + 'static>(
    cx: &mut Context<Workspace>,
    f: impl Fn(&mut Workspace, A, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl Fn(A, &mut Window, &mut App) + 'static {
    let l = cx.listener(move |this, a: &A, w, cx| f(this, *a, w, cx));
    move |a, w, cx| l(&a, w, cx)
}

impl Workspace {
    fn edit_panel(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut ProfilePanel)) {
        if let Some(panel) = &mut self.panel {
            f(panel);
            cx.notify();
        }
    }

    fn select_id(&mut self, id: &str) {
        let visible = self.visible();
        let n = visible.len();
        match visible.iter().position(|p| p.id == id) {
            Some(ix) => {
                self.selected = ix;
                self.scroll.scroll_to_item(ix);
            }
            None => self.selected = self.selected.min(n.saturating_sub(1)),
        }
    }

    /// Opens the panel on `target`, dropping any draft.
    fn open_panel(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let find = |id: &String| self.profiles.iter().find(|p| &p.id == id).cloned();
        let (profile, source) = match &target {
            Target::New(_) => (None, None),
            Target::Edit(id) => (Some(find(id)), None),
            Target::Copy(id) => (None, Some(find(id))),
        };
        // Gone since the click.
        if matches!(profile, Some(None)) || matches!(source, Some(None)) {
            return;
        }
        let (profile, source) = (profile.flatten(), source.flatten());
        if let Some(old) = self.panel.take() {
            old.wipe(cx);
        }
        let (draft, had_saved) = match (&profile, &source) {
            (Some(p), _) => {
                let mut d = Draft::from_profile(p);
                // As the tags input will give them back, so untouched tags are no change.
                d.tags = parse_tags(&d.tags.join(","));
                (d, p.has_saved_password())
            }
            (None, Some(src)) => {
                let mut d = Draft::from_profile(src);
                d.tags = parse_tags(&d.tags.join(","));
                d.name = format!("{} copy", src.name);
                (d, false)
            }
            (None, None) => (Draft::new_profile(), false),
        };
        let stored = profile.as_ref().or(source.as_ref()).and_then(|p| p.storage.clone());
        let kind = match &target {
            Target::New(kind) => *kind,
            _ => Type::of(stored.as_ref()),
        };
        // Keychain entries belong to one profile id, so a copy starts without one.
        let notice = match (&source, &stored) {
            (Some(_), Some(Kind::S3 { .. })) => Some("The secret access key is not copied. Enter it before saving.".to_owned()),
            (Some(_), Some(Kind::WebDav { .. })) => Some("The password is not copied. Enter it before saving.".to_owned()),
            (Some(_), None) if draft.auth == AuthMethod::Password => Some("Saved passwords are not copied. Enter it before saving.".to_owned()),
            _ => None,
        };
        let (endpoint, region, bucket, url, user, path_style) = match &stored {
            Some(Kind::S3 { endpoint, region, bucket, access_key_id, path_style }) => {
                (endpoint.clone(), region.clone(), bucket.clone(), String::new(), access_key_id.clone(), *path_style)
            }
            Some(Kind::WebDav { url, username }) => (String::new(), "us-east-1".into(), String::new(), url.clone(), username.clone(), false),
            None => (String::new(), "us-east-1".into(), String::new(), String::new(), draft.username.clone(), false),
        };
        let id = profile.as_ref().map(|p| p.id.clone());
        let mut text = |s: &str, masked: bool| {
            let s = s.to_owned();
            cx.new(|cx| {
                let mut i = TextInput::new(masked, cx);
                i.set_text(&s);
                i
            })
        };
        let inputs = PanelInputs {
            name: text(&draft.name, false),
            group: text(&draft.group, false),
            tags: text(&draft.tags.join(", "), false),
            host: text(&draft.host, false),
            port: text(&draft.port, false),
            username: text(&user, false),
            password: text("", true),
            startup_command: text(&draft.startup_command, false),
            font_size: text(&draft.font_size, false),
            endpoint: text(&endpoint, false),
            region: text(&region, false),
            bucket: text(&bucket, false),
            url: text(&url, false),
        };
        inputs.host.update(cx, |i, _| i.allow_only(Draft::host_char));
        // Typing re-renders the live card, the chips and the placeholder.
        let observe = inputs.all().map(|i| cx.observe(i, |_, _, cx| cx.notify())).into();
        window.focus(&inputs.name.focus_handle(cx));
        if let Some(id) = &id {
            self.select_id(id);
        }
        self.panel = Some(ProfilePanel {
            editing: profile.as_ref().map(|p| p.id.clone()),
            original: profile.is_some().then(|| draft.clone()),
            had_saved,
            draft,
            inputs,
            open_dropdown: None,
            confirm: None,
            generate: None,
            notice,
            busy: false,
            advanced: false,
            theme_list: false,
            keypairs: Vec::new(),
            kind,
            path_style,
            storage_original: None,
            _observe: observe,
        });
        if let (Some(p), Some(id)) = (&mut self.panel, &id)
            && kind != Type::Ssh
        {
            p.storage_original = p.storage_conn(id, cx);
        }
        let edited = id.clone().filter(|_| kind != Type::Ssh);
        cx.spawn(async move |this, cx| {
            let keys = runtime().spawn_blocking(|| list_keypairs(&ssh_dir())).await.unwrap_or_default();
            let saved = match edited {
                Some(id) => runtime().spawn_blocking(move || storage::has_secret(&id)).await.unwrap_or(false),
                None => false,
            };
            let _ = this.update(cx, |this, cx| {
                this.edit_panel(cx, |p| {
                    p.keypairs = keys;
                    if p.kind != Type::Ssh {
                        p.had_saved = saved;
                    }
                })
            });
        })
        .detach();
        cx.notify();
    }

    /// Card click, New profile, cmd-n, cmd-e: asks first when the draft has changes.
    pub(crate) fn request_panel(&mut self, then: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.request_target(then.map_or(Target::New(Type::Ssh), Target::Edit), window, cx)
    }

    pub(crate) fn request_target(&mut self, then: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.panel {
            let same = matches!(&then, Target::Edit(id) if panel.editing.as_ref() == Some(id));
            if panel.busy || same {
                return;
            }
            if panel.dirty(cx) {
                panel.confirm = Some(Confirm::Discard { then: Some(then) });
                cx.notify();
                return;
            }
        }
        self.open_panel(then, window, cx);
    }

    fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.panel.take() {
            panel.wipe(cx);
        }
        window.focus(&self.grid_focus);
        cx.notify();
    }

    /// Escape: closes an open dropdown or bar first, then the panel.
    fn panel_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        if panel.open_dropdown.take().is_some() || panel.confirm.take().is_some() || std::mem::take(&mut panel.theme_list) {
            return cx.notify();
        }
        self.request_close_panel(window, cx);
    }

    /// ×, Escape, or a click outside the panel: closes it, but asks first
    /// when the draft has changes, so a stray click loses nothing. Cancel
    /// closes without asking; it says what it does.
    pub(crate) fn request_close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        if panel.busy {
            return;
        }
        if panel.dirty(cx) {
            // An open Delete question gives way: the changes are what is at stake now.
            panel.open_dropdown = None;
            panel.confirm = Some(Confirm::Discard { then: None });
            return cx.notify();
        }
        self.close_panel(window, cx);
    }

    fn panel_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        if panel.busy {
            return;
        }
        if panel.kind != Type::Ssh {
            return self.panel_save_storage(window, cx);
        }
        let draft = panel.current(cx);
        if let Err(e) = draft.validate() {
            panel.notice = Some(e);
            return cx.notify();
        }
        // Taken only now and moved into the worker; never kept in the panel.
        let password = (draft.auth == AuthMethod::Password)
            .then(|| panel.inputs.password.read(cx).text())
            .filter(|p| !p.is_empty());
        let now_micros = now_micros();
        let job = SaveJob {
            store: self.store.clone(),
            id: panel.editing.clone().unwrap_or_else(|| format!("profile-{now_micros}")),
            is_new: panel.editing.is_none(),
            auth: draft.auth,
            changes: draft.changes(panel.original.as_ref(), password.is_some(), panel.had_saved),
            full: draft.changes(None, password.is_some(), panel.had_saved),
            now_micros,
        };
        let id = job.id.clone();
        panel.busy = true;
        panel.notice = None;
        // A Discard or Delete bar must not run against a save in flight.
        panel.confirm = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = runtime().spawn_blocking(move || save(job, password)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((saved, list)) => {
                    this.set_profiles(list);
                    this.restyle_terminals(cx);
                    this.close_panel(window, cx);
                    this.select_id(&id);
                    if saved == Saved::Recreated {
                        this.open_error =
                            Some(("Profile saved again".into(), "It had been deleted in another window.".into()));
                    }
                }
                Err(e) => this.edit_panel(cx, |p| {
                    p.busy = false;
                    p.notice = Some(e);
                }),
            });
        })
        .detach();
    }

    fn panel_save_storage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        let id = panel.editing.clone().unwrap_or_else(storage::new_id);
        let Some(conn) = panel.storage_conn(&id, cx) else { return };
        // Taken only now and moved into the worker; never kept in the panel.
        let secret = Some(panel.inputs.password.read(cx).text()).filter(|s| !s.is_empty());
        panel.busy = true;
        panel.notice = None;
        panel.confirm = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = runtime().spawn_blocking(move || save_storage(&home(), conn, secret)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    this.set_profiles(this.profiles.clone());
                    this.close_panel(window, cx);
                    this.select_id(&id);
                }
                Err(e) => this.edit_panel(cx, |p| {
                    p.busy = false;
                    p.notice = Some(e);
                }),
            });
        })
        .detach();
    }

    /// The card menu's Delete: a dialog over the window asks, as a tunnel's
    /// Delete does; the form stays as it was.
    pub(crate) fn request_delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting_profile = Some(DeletingProfile { id, busy: false, error: None });
        window.focus(&self.dialog_focus);
        cx.notify();
    }

    pub(crate) fn close_delete_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting_profile.as_ref().is_some_and(|d| !d.busy) {
            self.deleting_profile = None;
            window.focus(&self.grid_focus);
            cx.notify();
        }
    }

    fn delete_dialog_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.deleting_profile else { return };
        if d.busy || !jump_dependents(&d.id, &self.profiles).is_empty() {
            return;
        }
        let id = d.id.clone();
        d.busy = true;
        d.error = None;
        cx.notify();
        let store = self.store.clone();
        let is_storage = self.profiles.iter().any(|p| p.id == id && p.storage.is_some());
        let keep = self.profiles.clone();
        cx.spawn_in(window, async move |this, cx| {
            let gone = id.clone();
            let result = runtime()
                .spawn_blocking(move || if is_storage { storage::delete(&home(), &id).map(|()| keep) } else { delete(&store, &id) })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(list) => {
                    this.set_profiles(list);
                    this.deleting_profile = None;
                    // A form open on the profile goes with it.
                    if this.panel.as_ref().is_some_and(|p| p.editing.as_deref() == Some(gone.as_str())) {
                        this.close_panel(window, cx);
                    }
                    this.select_id("");
                    window.focus(&this.grid_focus);
                    cx.notify();
                }
                Err(e) => {
                    if let Some(d) = &mut this.deleting_profile {
                        d.busy = false;
                        d.error = Some(e);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The Delete question over the window; refused, with why, while another profile jumps through it.
    pub(crate) fn profile_delete_dialog(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let d = self.deleting_profile.as_ref()?;
        let name = self.profiles.iter().find(|x| x.id == d.id).map_or("this profile", |x| x.name.as_str());
        let muted = |t: String| div().text_sm().text_color(rgb(p.muted)).child(t).into_any_element();
        let blocked = dependents_notice(&jump_dependents(&d.id, &self.profiles));
        let cancel = button(p, "profile-delete-no", if blocked.is_some() { "Close" } else { "Cancel" }, false)
            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.close_delete_dialog(w, cx)));
        let (title, mut body, buttons) = match blocked {
            Some(why) => (format!("{name} can't be deleted"), vec![muted(format!("{why} Change their jump host first."))], vec![cancel.into_any_element()]),
            None => {
                let yes = danger_button(p, "profile-delete-yes", if d.busy { "Deleting\u{2026}" } else { "Delete" })
                    .on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.delete_dialog_confirmed(w, cx)));
                (format!("Delete {name}?"), vec![muted("The profile and its saved password are removed from this computer.".into())], vec![cancel.into_any_element(), yes.into_any_element()])
            }
        };
        body.extend(d.error.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e).into_any_element()));
        Some(
            div()
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &crate::app::actions::DialogCancel, w, cx| this.close_delete_dialog(w, cx)))
                .on_action(cx.listener(|this, _: &crate::app::actions::DialogConfirm, w, cx| this.delete_dialog_confirmed(w, cx)))
                .absolute()
                .inset_0()
                .child(crate::ui::dialogs::overlay(p, title, body, buttons))
                .into_any_element(),
        )
    }

    fn panel_delete(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        let Some(id) = panel.editing.as_deref() else { return };
        if panel.busy {
            return;
        }
        match dependents_notice(&jump_dependents(id, &self.profiles)) {
            Some(msg) => panel.notice = Some(msg),
            None => panel.confirm = Some(Confirm::Delete),
        }
        cx.notify();
    }

    fn panel_delete_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        let Some(id) = panel.editing.clone() else { return };
        if panel.busy {
            return;
        }
        panel.confirm = None;
        panel.busy = true;
        cx.notify();
        let store = self.store.clone();
        let is_storage = panel.kind != Type::Ssh;
        let keep = self.profiles.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = runtime()
                .spawn_blocking(move || if is_storage { storage::delete(&home(), &id).map(|()| keep) } else { delete(&store, &id) })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(list) => {
                    this.set_profiles(list);
                    this.close_panel(window, cx);
                    this.select_id("");
                }
                Err(e) => this.edit_panel(cx, |p| {
                    p.busy = false;
                    p.notice = Some(e);
                }),
            });
        })
        .detach();
    }

    fn panel_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.edit_panel(cx, |p| p.draft.key_path = path.to_string_lossy().into_owned())
                });
            }
        })
        .detach();
    }

    fn panel_open_generate(&mut self, cx: &mut Context<Self>) {
        let input = |masked, cx: &mut Context<Self>| cx.new(|cx| TextInput::new(masked, cx));
        let form = GenerateForm { name: input(false, cx), comment: input(false, cx), passphrase: input(true, cx) };
        form.name.update(cx, |i, _| i.set_text("id_ed25519_portix"));
        self.edit_panel(cx, |p| p.generate = Some(form));
    }

    fn panel_close_generate(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.panel.as_mut().and_then(|p| p.generate.take()) else { return };
        form.passphrase.update(cx, |i, _| i.clear());
        cx.notify();
    }

    fn panel_generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        let Some(form) = &panel.generate else { return };
        if panel.busy {
            return;
        }
        let name = form.name.read(cx).text();
        let comment = form.comment.read(cx).text();
        let passphrase = form.passphrase.read(cx).text();
        form.passphrase.update(cx, |i, _| i.clear());
        cx.notify();
        if !valid_key_name(&name) {
            panel.notice = Some("The key file name must not contain / or start with a dot.".into());
            return;
        }
        let path = ssh_dir().join(&name).to_string_lossy().into_owned();
        panel.busy = true;
        panel.notice = None;
        cx.spawn_in(window, async move |this, cx| {
            let key = path.clone();
            let result = runtime()
                .spawn_blocking(move || {
                    let passphrase = (!passphrase.is_empty()).then_some(passphrase);
                    ssh::generate_ed25519_key(key, comment, passphrase).map_err(|e| e.to_string())
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                if let Ok(pubkey) = &result {
                    cx.write_to_clipboard(ClipboardItem::new_string(pubkey.clone()));
                }
                this.edit_panel(cx, |p| {
                    p.busy = false;
                    match result {
                        Ok(_) => {
                            if !p.keypairs.contains(&path) {
                                p.keypairs.push(path.clone());
                            }
                            p.draft.key_path = path;
                            p.generate = None;
                            p.notice = Some(KEY_COPIED.into());
                        }
                        Err(e) => p.notice = Some(e),
                    }
                });
            });
        })
        .detach();
    }

    fn toggle_dropdown(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.edit_panel(cx, |p| p.open_dropdown = if p.open_dropdown == Some(id) { None } else { Some(id) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_ssh_key_profile_is_saved_first_without_keychain() {
        let dir = std::env::temp_dir().join(format!("portix-panel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("profiles.json");
        std::fs::write(&store, r#"[{"id":"a","name":"A","extra":1}]"#).unwrap();
        let draft = Draft { name: "N".into(), host: "h".into(), ..Draft::new_profile() };
        let job = SaveJob {
            store: store.clone(),
            id: "profile-42".into(),
            is_new: true,
            auth: AuthMethod::SshKey,
            changes: draft.changes(None, false, false),
            full: Fields::new(),
            now_micros: 42,
        };
        let (saved, list) = save(job, None).unwrap();
        let raw = store::read_raw(&store).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(saved, Saved::Updated);
        assert_eq!((list[0].id.as_str(), list[0].name.as_str(), list[1].id.as_str()), ("profile-42", "N", "a"));
        assert_eq!(raw[1], serde_json::json!({"id":"a","name":"A","extra":1}));
    }

    #[test]
    fn recreate_writes_every_key_and_id_mismatch_is_refused() {
        let dir = std::env::temp_dir().join(format!("portix-panel-re-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("profiles.json");
        std::fs::write(&store, r#"[{"id":"a","name":"A"}]"#).unwrap();
        let draft = Draft { name: "R".into(), host: "h.example".into(), ..Draft::new_profile() };
        let job = |id: &str, is_new| SaveJob {
            store: store.clone(),
            id: id.into(),
            is_new,
            // Password with no typed password never reaches the Keychain.
            auth: AuthMethod::Password,
            changes: draft.changes(None, false, false),
            full: draft.changes(None, false, false),
            now_micros: 42,
        };
        assert!(save(job("x", true), None).is_err());
        let (saved, _) = save(job("gone", false), None).unwrap();
        let raw = store::read_raw(&store).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(saved, Saved::Recreated);
        assert_eq!(raw[0]["host"], "h.example");
        assert_eq!(raw[0]["name"], "R");
        for k in ["id", "name", "host", "port", "username", "group", "tags", "authMethod", "credentialLabel", "defaultPath", "status", "color", "startupCommand", "terminalFontSize", "lastUsedLabel", "osIconAsset", "jumpProfileId", "forwardAgent"] {
            assert!(raw[0].get(k).is_some(), "missing {k}");
        }
        assert_eq!(raw[0].as_object().unwrap().len(), 18);
    }

    #[test]
    fn no_secret_logging() {
        for src in [include_str!("mod.rs"), include_str!("view.rs")] {
            for needle in [concat!("print", "ln!"), concat!("eprint", "ln!"), concat!("db", "g!"), concat!("lo", "g::")] {
                assert!(!src.contains(needle), "{needle}");
            }
        }
    }
}
