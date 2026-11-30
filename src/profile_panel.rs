//! The profile side panel in the Profiles view: new, edit, delete and keys.
//! Pure rules live in `profile_form`; file and Keychain work runs on the runtime.

use std::path::{Path, PathBuf};

use portix_ssh::api::ssh;
use portix_ui::{Palette, gpui};
use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, Focusable, FontWeight, PathPromptOptions, Subscription, Window,
    div, prelude::*, px, rgb,
};

use crate::connect::runtime;
use crate::form_widgets::{button, checkbox, chip, dropdown, field, section, segmented, swatches};
use crate::profile_form::{
    Draft, dependents_notice, is_dirty, jump_dependents, jump_options, list_keypairs, parse_tags, valid_key_name,
};
use crate::profiles::{self, AuthMethod, Profile};
use crate::store::{self, Fields, Saved};
use crate::text_input::TextInput;
use crate::{PanelCancel, Workspace, keychain};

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
}

impl PanelInputs {
    fn all(&self) -> [&Entity<TextInput>; 9] {
        [
            &self.name, &self.group, &self.tags, &self.host, &self.port, &self.username, &self.password,
            &self.startup_command, &self.font_size,
        ]
    }
}

pub enum Confirm {
    /// `then`: the profile to open after Discard; None = a new profile.
    Discard { then: Option<String> },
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
    /// `list_keypairs(~/.ssh)`, filled off-thread after opening.
    pub keypairs: Vec<String>,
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

    fn dirty(&self, cx: &App) -> bool {
        is_dirty(&self.current(cx), self.original.as_ref(), !self.inputs.password.read(cx).is_empty())
    }

    fn wipe(&self, cx: &mut App) {
        let gen_inputs = self.generate.iter().flat_map(|g| [&g.name, &g.comment, &g.passphrase]);
        for input in self.inputs.all().into_iter().chain(gen_inputs) {
            input.update(cx, |i, _| i.clear());
        }
    }
}

fn ssh_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_default().join(".ssh")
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
    Ok((saved, profiles::load(&job.store)?))
}

fn delete(store: &Path, id: &str) -> Result<Vec<Profile>, String> {
    let mut list = store::read_raw(store)?;
    store::remove(&mut list, id)?;
    store::write_atomic(store, &list)?;
    // The profile is already gone; a stale Keychain entry is harmless.
    let _ = keychain::delete_password(id);
    profiles::load(store)
}

/// Adapts a Workspace listener to the `form_widgets` callbacks.
fn on(
    cx: &mut Context<Workspace>,
    f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl Fn(&mut Window, &mut App) + 'static {
    let l = cx.listener(move |this, _: &(), w, cx| f(this, w, cx));
    move |w, cx| l(&(), w, cx)
}

fn on_ix(
    cx: &mut Context<Workspace>,
    f: impl Fn(&mut Workspace, usize, &mut Window, &mut Context<Workspace>) + 'static,
) -> impl Fn(usize, &mut Window, &mut App) + 'static {
    let l = cx.listener(move |this, ix: &usize, w, cx| f(this, *ix, w, cx));
    move |ix, w, cx| l(&ix, w, cx)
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

    /// Opens the panel on `id`, or on a new profile when None, dropping any draft.
    fn open_panel(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let profile = id.as_ref().and_then(|id| self.profiles.iter().find(|p| &p.id == id)).cloned();
        if id.is_some() && profile.is_none() {
            return;
        }
        if let Some(old) = self.panel.take() {
            old.wipe(cx);
        }
        let (draft, had_saved) = match &profile {
            Some(p) => {
                let mut d = Draft::from_profile(p);
                // As the tags input will give them back, so untouched tags are no change.
                d.tags = parse_tags(&d.tags.join(","));
                (d, p.has_saved_password())
            }
            None => (Draft::new_profile(), false),
        };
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
            username: text(&draft.username, false),
            password: text("", true),
            startup_command: text(&draft.startup_command, false),
            font_size: text(&draft.font_size, false),
        };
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
            notice: None,
            busy: false,
            advanced: false,
            keypairs: Vec::new(),
            _observe: observe,
        });
        cx.spawn(async move |this, cx| {
            let keys = runtime().spawn_blocking(|| list_keypairs(&ssh_dir())).await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| this.edit_panel(cx, |p| p.keypairs = keys));
        })
        .detach();
        cx.notify();
    }

    /// Card click, New profile, cmd-n, cmd-e: asks first when the draft has changes.
    pub(crate) fn request_panel(&mut self, then: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.panel {
            if panel.busy || (then.is_some() && panel.editing == then) {
                return;
            }
            if panel.dirty(cx) {
                panel.confirm = Some(Confirm::Discard { then });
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
        if panel.open_dropdown.take().is_some() || panel.confirm.take().is_some() {
            return cx.notify();
        }
        if !panel.busy {
            self.close_panel(window, cx);
        }
    }

    fn panel_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        if panel.busy {
            return;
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
                    this.profiles = list;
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
        cx.spawn_in(window, async move |this, cx| {
            let result = runtime().spawn_blocking(move || delete(&store, &id)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(list) => {
                    this.profiles = list;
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

    pub(crate) fn render_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let panel = self.panel.as_ref()?;
        let draft = panel.current(cx);
        let editing = panel.editing.clone();
        let muted = |s: String| div().text_xs().text_color(rgb(p.muted)).child(s);
        let row = || div().flex().flex_wrap().gap_1();

        // Identity
        let group_chips = row().children(self.groups().into_iter().enumerate().map(|(ix, (g, _))| {
            let input = panel.inputs.group.clone();
            chip(p, ("group-suggest", ix), &g, None).tab_index(0).cursor_pointer().on_click(cx.listener(
                move |_, _: &ClickEvent, _, cx| {
                    input.update(cx, |i, cx| {
                        i.set_text(&g);
                        cx.notify();
                    })
                },
            ))
        }));
        let set_tags = |tags: Vec<String>, input: &Entity<TextInput>, cx: &mut App| {
            input.update(cx, |i, cx| {
                i.set_text(&tags.join(", "));
                cx.notify();
            })
        };
        let tag_chips = row().children(draft.tags.iter().enumerate().map(|(ix, t)| {
            let (input, tags, t) = (panel.inputs.tags.clone(), draft.tags.clone(), t.clone());
            let remove = on(cx, move |_, _, cx| set_tags(tags.iter().filter(|x| **x != t).cloned().collect(), &input, cx));
            chip(p, ("tag", ix), &draft.tags[ix], Some(Box::new(remove)))
        }));
        let mut others: Vec<String> = Vec::new();
        for t in self.profiles.iter().filter(|x| Some(&x.id) != editing.as_ref()).flat_map(|x| &x.tags) {
            if !draft.tags.contains(t) && !others.contains(t) {
                others.push(t.clone());
            }
        }
        let tag_suggest = row().children(others.into_iter().enumerate().map(|(ix, t)| {
            let input = panel.inputs.tags.clone();
            chip(p, ("tag-suggest", ix), &t, None).tab_index(0).cursor_pointer().on_click(cx.listener(
                move |_, _: &ClickEvent, _, cx| {
                    input.update(cx, |i, cx| {
                        let text = i.text();
                        i.set_text(&if text.trim().is_empty() { t.clone() } else { format!("{text}, {t}") });
                        cx.notify();
                    })
                },
            ))
        }));
        let identity = section(p, "Identity", "How the profile shows in the list.")
            .gap_3()
            .child(field(p, "Name", panel.inputs.name.clone().into_any_element()))
            .child(field(p, "Group", panel.inputs.group.clone().into_any_element()))
            .child(group_chips)
            .child(field(p, "Tags", panel.inputs.tags.clone().into_any_element()))
            .child(muted("Separate tags with commas.".into()))
            .child(tag_chips)
            .child(tag_suggest)
            .child(field(
                p,
                "Color",
                swatches(p, &draft.color, on_name(cx)).into_any_element(),
            ));

        let endpoint = section(p, "Endpoint", "Where to connect.")
            .gap_3()
            .child(field(p, "Host", panel.inputs.host.clone().into_any_element()))
            .child(field(p, "Port", panel.inputs.port.clone().into_any_element()))
            .child(field(p, "Username", panel.inputs.username.clone().into_any_element()));

        // Authentication
        let is_pw = draft.auth == AuthMethod::Password;
        let auth_toggle = segmented(
            p,
            "auth",
            &["SSH Key", "Password"],
            is_pw as usize,
            on_ix(cx, |this, ix, _, cx| {
                this.edit_panel(cx, |p| {
                    p.draft.auth = if ix == 1 { AuthMethod::Password } else { AuthMethod::SshKey };
                    p.open_dropdown = None;
                })
            }),
        );
        let mut auth = section(p, "Authentication", "How Portix signs in.").gap_3().child(auth_toggle);
        if is_pw {
            let show_hint = panel.had_saved && panel.inputs.password.read(cx).is_empty();
            let input = div().relative().child(panel.inputs.password.clone()).when(show_hint, |d| {
                // Drawn over the empty input; it has no hitbox, so clicks reach the input.
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .px_2()
                        .py(px(7.))
                        .text_sm()
                        .text_color(rgb(p.muted))
                        .child("Saved. Leave empty to keep it."),
                )
            });
            auth = auth.child(field(p, "Password", input.into_any_element()));
        } else {
            let mut keys = vec![String::new()];
            keys.extend(panel.keypairs.iter().cloned());
            if !keys.contains(&draft.key_path) {
                keys.push(draft.key_path.clone());
            }
            let label = |k: &str| if k.is_empty() { "ssh-agent (no key file)".to_owned() } else { k.to_owned() };
            let key_dropdown = dropdown(
                p,
                "key",
                &label(&draft.key_path),
                panel.open_dropdown == Some("key"),
                keys.iter().map(|k| label(k)).collect(),
                on(cx, |this, _, cx| this.toggle_dropdown("key", cx)),
                on_ix(cx, move |this, ix, _, cx| {
                    let k = keys[ix].clone();
                    this.edit_panel(cx, |p| {
                        p.draft.key_path = k;
                        p.open_dropdown = None;
                    })
                }),
            );
            let key_buttons = div()
                .flex()
                .gap_2()
                .child(button(p, "browse", "Browse\u{2026}", false).on_click(cx.listener(|this, _, w, cx| this.panel_browse(w, cx))))
                .child(
                    button(p, "generate", "Generate ed25519", false)
                        .on_click(cx.listener(|this, _, _, cx| this.panel_open_generate(cx))),
                );
            auth = auth.child(field(p, "Key", key_dropdown.into_any_element())).child(key_buttons);
            if let Some(form) = &panel.generate {
                auth = auth.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .child(field(p, "File name in ~/.ssh", form.name.clone().into_any_element()))
                        .child(field(p, "Comment", form.comment.clone().into_any_element()))
                        .child(field(p, "Passphrase (optional)", form.passphrase.clone().into_any_element()))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button(p, "generate-cancel", "Cancel", false)
                                        .on_click(cx.listener(|this, _, _, cx| this.panel_close_generate(cx))),
                                )
                                .child(
                                    button(p, "generate-run", "Create key", true)
                                        .on_click(cx.listener(|this, _, w, cx| this.panel_generate(w, cx))),
                                ),
                        ),
                );
            }
        }
        let jumps: Vec<(String, String)> = jump_options(editing.as_deref(), &self.profiles)
            .into_iter()
            .map(|x| (x.id.clone(), x.name.clone()))
            .collect();
        let jump_label = jumps
            .iter()
            .find(|(id, _)| *id == draft.jump_id)
            .map_or_else(|| if draft.jump_id.is_empty() { "None (direct)".into() } else { draft.jump_id.clone() }, |(_, n)| n.clone());
        let mut jump_names = vec!["None (direct)".to_owned()];
        jump_names.extend(jumps.iter().map(|(_, n)| n.clone()));
        auth = auth.child(field(
            p,
            "Jump host",
            dropdown(
                p,
                "jump",
                &jump_label,
                panel.open_dropdown == Some("jump"),
                jump_names,
                on(cx, |this, _, cx| this.toggle_dropdown("jump", cx)),
                on_ix(cx, move |this, ix, _, cx| {
                    let id = if ix == 0 { String::new() } else { jumps[ix - 1].0.clone() };
                    this.edit_panel(cx, |p| {
                        p.draft.jump_id = id;
                        p.open_dropdown = None;
                    })
                }),
            )
            .into_any_element(),
        ));

        let advanced = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("advanced")
                    .tab_index(0)
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .rounded(px(6.))
                    .focus(|f| f.bg(rgb(p.surface_dark)))
                    .child(if panel.advanced { "\u{25BE} Advanced" } else { "\u{25B8} Advanced" })
                    .on_click(cx.listener(|this, _, _, cx| this.edit_panel(cx, |p| p.advanced = !p.advanced))),
            )
            .when(panel.advanced, |d| {
                d.child(field(p, "Startup command", panel.inputs.startup_command.clone().into_any_element()))
                    .child(field(p, "Font size", panel.inputs.font_size.clone().into_any_element()))
                    .child(checkbox(
                        p,
                        "forward-agent",
                        "Forward SSH agent",
                        draft.forward_agent,
                        on(cx, |this, _, cx| this.edit_panel(cx, |p| p.draft.forward_agent ^= true)),
                    ))
                    .child(checkbox(
                        p,
                        "runs-kubernetes",
                        "Runs Kubernetes",
                        draft.runs_kubernetes,
                        on(cx, |this, _, cx| this.edit_panel(cx, |p| p.draft.runs_kubernetes ^= true)),
                    ))
            });

        let bar = panel.confirm.as_ref().map(|c| {
            let (text, yes, no) = match c {
                Confirm::Discard { .. } => ("Unsaved changes.".to_owned(), "Discard", "Keep editing"),
                Confirm::Delete => {
                    let name = self.profiles.iter().find(|x| Some(&x.id) == editing.as_ref()).map_or("", |x| &x.name);
                    (format!("Delete {name}?"), "Delete", "Cancel")
                }
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .p_3()
                .border_b_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface_dark))
                .child(div().flex_1().text_sm().child(text))
                .child(button(p, "confirm-yes", yes, true).on_click(cx.listener(|this, _, w, cx| {
                    let Some(panel) = this.panel.as_mut().filter(|p| !p.busy) else { return };
                    match panel.confirm.take() {
                        Some(Confirm::Discard { then }) => this.open_panel(then, w, cx),
                        Some(Confirm::Delete) => this.panel_delete_confirmed(w, cx),
                        None => {}
                    }
                })))
                .child(
                    button(p, "confirm-no", no, false)
                        .on_click(cx.listener(|this, _, _, cx| this.edit_panel(cx, |p| p.confirm = None))),
                )
        });

        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(rgb(p.border))
            .when(editing.is_some(), |d| {
                d.child(
                    button(p, "panel-delete", "Delete", false)
                        .text_color(rgb(p.danger))
                        .on_click(cx.listener(|this, _, _, cx| this.panel_delete(cx))),
                )
            })
            .child(div().flex_1())
            .child(button(p, "panel-cancel", "Cancel", false).on_click(cx.listener(|this, _, w, cx| {
                if !this.panel.as_ref().is_some_and(|p| p.busy) {
                    this.close_panel(w, cx)
                }
            })))
            .child(
                button(p, "panel-save", if panel.busy { "Saving\u{2026}" } else { "Save" }, true)
                    .on_click(cx.listener(|this, _, w, cx| this.panel_save(w, cx))),
            );

        Some(
            div()
                .key_context("ProfilePanel")
                .on_action(cx.listener(|this, _: &PanelCancel, w, cx| this.panel_cancel(w, cx)))
                .w(px(PANEL_WIDTH))
                .flex_none()
                .flex()
                .flex_col()
                .bg(rgb(p.surface))
                .border_l_1()
                .border_color(rgb(p.border))
                .child(
                    div()
                        .h(px(36.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .px_4()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.muted))
                        .child(if editing.is_some() { "EDIT PROFILE" } else { "NEW PROFILE" }),
                )
                .children(bar)
                .child(
                    div()
                        .id("profile-panel-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_5()
                        .child(identity)
                        .child(endpoint)
                        .child(auth)
                        .child(advanced),
                )
                .children(panel.notice.clone().map(|n| div().px_4().py_2().text_sm().text_color(rgb(p.text)).child(n)))
                .child(footer),
        )
    }
}

fn on_name(cx: &mut Context<Workspace>) -> impl Fn(&'static str, &mut Window, &mut App) + 'static {
    let l = cx.listener(|this, name: &&'static str, _, cx| {
        let name = *name;
        this.edit_panel(cx, |p| p.draft.color = name.into())
    });
    move |name, w, cx| l(&name, w, cx)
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
        for k in ["id", "name", "host", "port", "username", "group", "tags", "authMethod", "credentialLabel", "defaultPath", "status", "color", "startupCommand", "terminalFontSize", "lastUsedLabel", "osIconAsset", "jumpProfileId", "forwardAgent", "runsKubernetes"] {
            assert!(raw[0].get(k).is_some(), "missing {k}");
        }
        assert_eq!(raw[0].as_object().unwrap().len(), 19);
    }

    #[test]
    fn no_secret_logging() {
        let src = include_str!("profile_panel.rs");
        for needle in [concat!("print", "ln!"), concat!("eprint", "ln!"), concat!("db", "g!"), concat!("lo", "g::")] {
            assert!(!src.contains(needle), "{needle}");
        }
    }
}
