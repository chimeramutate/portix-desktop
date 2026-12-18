//! The gpui side of the SSH connect flow: Keychain read, connect, dialogs,
//! retry, and the terminal bridge. Pure decisions live in `connect`.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::infra::ssh::backend::{sftp, ssh};
use portix_ssh::application::session_manager::SessionIo;
use portix_ssh::domain::errors::PortixError;
use portix_ssh::domain::session::SessionInfo;
use portix_ssh::infrastructure::{host_keys, keyboard_interactive};
use portix_terminal::portix::session::{Session, StreamSink};
use portix_terminal::portix::view::TerminalView;
use portix_ui::gpui;
use gpui::{AppContext, Context, Focusable, Window};

use crate::domain::ssh::connect::{self, Outcome, Secrets};
use crate::infra::runtime::runtime;
use crate::ui::dialogs::{self, Dialog, DialogEvent};
use crate::domain::ssh::profiles::{AuthMethod, Profile};
use crate::ui::text_input::TextInput;
use crate::infra::ssh::keychain;
use crate::features::ssh::connecting::{Connecting, Place, Stage};
use crate::features::ssh::terminals::typing::{self, lock};
use crate::workspace::{TermSession, View, Workspace, font_size};

/// What a connect opens once it succeeds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ConnectKind {
    /// `replace` is the `TermSession.tab` an ended session Reconnect swaps.
    Terminal { replace: Option<u64> },
    /// `reconnect` is the `FilesTab.id` whose session this one replaces;
    /// `from` is a tab whose folders a duplicate opens at.
    Sftp { reconnect: Option<u64>, from: Option<u64> },
}

/// A Reconnect waiting its turn: the profile, its kind, every hop's host and port.
pub(crate) type Queued = (Profile, ConnectKind, Vec<(String, u16)>);

/// Where a connect of `kind`, started from `view`, shows its progress.
pub(crate) fn place_of(kind: ConnectKind, view: View) -> Place {
    match kind {
        ConnectKind::Terminal { replace: Some(tab) } => Place::Terminal(tab),
        ConnectKind::Sftp { reconnect: Some(tab), .. } => Place::Files(tab),
        _ => Place::View(view),
    }
}

/// A connect that failed: the profile to try again, and what went wrong.
pub struct ConnectFailed {
    pub profile_id: String,
    pub name: String,
    pub kind: ConnectKind,
    /// Where the connect was started: the card shows in that view only,
    /// not over the tabs of other servers.
    pub origin: View,
    /// The error as reported, with the profile's host left out.
    pub detail: String,
    /// Where to fix a Vault credential the server rejected.
    pub note: Option<String>,
}

/// A connected session, before it has a tab.
pub enum Opened {
    Terminal(SessionInfo, SessionIo),
    Sftp(String),
}

/// Keeps the engine's error variant so `connect::classify` still sees it.
pub fn sftp_error(e: anyhow::Error) -> PortixError {
    e.downcast::<PortixError>().unwrap_or_else(PortixError::Anyhow)
}

/// One connect, from Enter to an open tab or a give-up. No Debug: holds secrets.
pub struct Attempt {
    target: Profile,
    kind: ConnectKind,
    /// The view the connect was started from; a failure is shown there only.
    origin: View,
    all: Vec<Profile>,
    /// The `Attempts` keys: every hop's host and port, outermost first.
    keys: Vec<(String, u16)>,
    /// Every hop's profile id, in `keys` order.
    ids: Vec<String>,
    secrets: Secrets,
    /// What the user typed with "Save to Keychain" ticked, saved only once connected.
    pending: Secrets,
    /// Hops whose password in `secrets` came from Keychain this attempt.
    keychain_pw: HashSet<String>,
    /// Hops whose Keychain password the server rejected this attempt.
    rejected: HashSet<String>,
    /// (host, port, fingerprint) to trust before the next connect.
    trust: Option<(String, u16, String)>,
    /// Key hops whose Keychain passphrase slot was already read this attempt.
    tried_keychain: HashSet<String>,
    /// Hops signing in with a vault entry: profile id -> (entry name, entry
    /// id). What is typed for them is saved to the entry, never their own slot.
    vault: std::collections::HashMap<String, (String, String)>,
    /// Hops whose secret in `secrets` came from the vault.
    from_vault: HashSet<String>,
    /// Entry id -> typed secret with Save ticked, written once connected.
    to_vault: std::collections::HashMap<String, String>,
}

/// An open dialog and the attempt waiting on it.
pub struct Asking {
    pub(crate) dialog: Dialog,
    attempt: Attempt,
    /// The host the dialog is about: a jump host's, not always the target's.
    host: String,
    port: u16,
    /// The hop a Password or Passphrase dialog asks for.
    profile_id: String,
}

enum Cmd {
    Input(Vec<u8>),
    Resize(u16, u16),
}

type ConnectResult = Result<Result<Opened, PortixError>, tokio::task::JoinError>;

impl Workspace {
    pub(crate) fn connect_profile(&mut self, target: Profile, window: &mut Window, cx: &mut Context<Self>) {
        self.connect_profile_as(target, ConnectKind::Terminal { replace: None }, window, cx)
    }

    pub(crate) fn connect_profile_as(&mut self, target: Profile, kind: ConnectKind, window: &mut Window, cx: &mut Context<Self>) {
        self.open_error = None;
        self.connect_failed = None;
        cx.notify();
        // Vault-backed hops sign in with their entry from here on.
        let mut target = target;
        let mut all = self.profiles.clone();
        let mut vault_ids = std::collections::HashMap::new();
        if connect::chain(&target, &all).is_ok_and(|c| c.iter().any(|p| p.vault_id.as_deref().is_some_and(|v| !v.is_empty()))) {
            // ponytail: reads vault.json (a few KB) on the UI thread, only for vault-backed chains.
            let entries = crate::infra::vault::load(&crate::infra::ssh::backend::home().unwrap_or_default()).unwrap_or_else(|e| {
                // Said once, then the profiles' own settings and the usual prompts.
                self.open_error = Some(("Vault unavailable".into(), e));
                Vec::new()
            });
            let names = |id: &String| entries.iter().find(|e| &e.id == id).map_or_else(String::new, |e| e.name.clone());
            vault_ids = connect::resolve_vault(&mut all, &entries).into_iter().map(|(p, e)| (p, (names(&e), e))).collect();
            connect::resolve_vault(std::slice::from_mut(&mut target), &entries);
        }
        // Validates every hop before anything else, and gives every hop's (host, port).
        let (mut keys, mut hop_ids) = (Vec::new(), Vec::new());
        match connect::build(&target, &all, &Secrets::default()) {
            Ok(p) => {
                let mut hop = Some(&p);
                while let Some(h) = hop {
                    keys.push((h.host.clone(), h.port));
                    hop_ids.push(h.id.clone());
                    hop = h.jump_host.as_deref();
                }
            }
            Err(e) => return self.failed(&target, kind, self.view, e),
        }
        keys.reverse();
        hop_ids.reverse();
        // The engine keys pending host keys and prompts per hop, so a jump
        // host shared with a running attempt is refused too.
        if let Err(e) = self.attempts.begin(&keys) {
            // A Reconnect waits its turn behind the other connect to this server,
            // in its own tab, and starts when that one ends.
            if !matches!(place_of(kind, self.view), Place::View(_)) {
                self.queued_connects.retain(|(_, k, _)| *k != kind);
                self.queued_connects.push((target, kind, keys));
                self.tick_connects(window, cx);
                return;
            }
            return self.failed(&target, kind, self.view, e);
        }
        let via = target.jump_profile_id.as_ref().and_then(|j| self.profiles.iter().find(|x| &x.id == j)).map(|j| j.name.clone());
        let place = place_of(kind, self.view);
        self.connects.begin(Connecting {
            keys: keys.clone(),
            place,
            name: target.name.clone(),
            via: via.map(|v| format!("via {v}")),
            files: matches!(kind, ConnectKind::Sftp { .. }),
            password: target.auth_method == AuthMethod::Password,
            os_icon: target.os_icon_asset.clone(),
            color: target.color.clone(),
            stage: Stage::Credentials,
            started: Instant::now(),
            cancelled: false,
        });
        // The full screen takes Esc; a Reconnect inside its tab leaves focus where it is.
        if matches!(place, Place::View(_)) {
            window.focus(&self.connect_focus);
        }
        self.tick_connects(window, cx);
        // Vault hops read their entry's secret; other password hops (jump hosts
        // too) their Keychain slot. Key passphrases are read only after the key
        // turns out to be encrypted, so plain keys never touch Keychain.
        let ids: Vec<(String, bool, Option<String>)> = match connect::chain(&target, &all) {
            Ok(c) => c
                .into_iter()
                .map(|p| (p.id.clone(), p.auth_method == AuthMethod::Password, vault_ids.get(&p.id).map(|(_, e): &(String, String)| e.clone())))
                .filter(|(_, pw, v)| *pw || v.is_some())
                .collect(),
            Err(_) => Vec::new(),
        };
        let mut attempt = Attempt {
            origin: self.view,
            target,
            kind,
            all,
            keys,
            ids: hop_ids,
            secrets: Secrets::default(),
            pending: Secrets::default(),
            keychain_pw: HashSet::new(),
            rejected: HashSet::new(),
            trust: None,
            tried_keychain: HashSet::new(),
            vault: vault_ids,
            from_vault: HashSet::new(),
            to_vault: std::collections::HashMap::new(),
        };
        cx.spawn_in(window, async move |this, cx| {
            // (from the vault, secret, profile id). A failed vault read falls
            // back to the profile's own Keychain slot, then the dialog.
            let reads = runtime()
                .spawn_blocking(move || {
                    ids.into_iter()
                        .map(|(id, pw, entry)| {
                            if let Some(s) = entry.and_then(|e| connect::saved_secret(crate::infra::vault::secret(&e))) {
                                return (true, Some(s), id);
                            }
                            (false, if pw { connect::saved_secret(keychain::read_password(&id)) } else { None }, id)
                        })
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                cx.notify();
                for (from_vault, secret, id) in reads {
                    // Denied or missing reads are skipped: the dialog asks later.
                    let Some(secret) = secret else { continue };
                    if from_vault {
                        if let Some(p) = attempt.all.iter().chain([&attempt.target]).find(|p| p.id == id) {
                            connect::insert_vault_secret(p, secret, &mut attempt.secrets);
                        }
                        // The vault gave it: the profile's own slot is not read.
                        attempt.tried_keychain.insert(id.clone());
                        attempt.from_vault.insert(id);
                    } else {
                        attempt.keychain_pw.insert(id.clone());
                        attempt.secrets.passwords.insert(id, secret);
                    }
                }
                this.advance(attempt, window, cx);
            });
        })
        .detach();
    }

    /// Asks for the next missing hop password, or connects.
    fn advance(&mut self, mut attempt: Attempt, window: &mut Window, cx: &mut Context<Self>) {
        if self.connects.is_cancelled(&attempt.keys) {
            return self.give_up_quietly(attempt);
        }
        let missing = connect::chain(&attempt.target, &attempt.all).ok().and_then(|c| {
            c.into_iter()
                .find(|p| p.auth_method == AuthMethod::Password && !attempt.secrets.passwords.contains_key(&p.id))
                .map(|p| (p.id.clone(), p.name.clone()))
        });
        if let Some((profile_id, profile_name)) = missing {
            let input = cx.new(|cx| TextInput::new(true, cx));
            let vault = attempt.vault.get(&profile_id).map(|(name, _)| name.clone());
            let dialog = Dialog::Password { profile_name, input, save: true, vault };
            return self.ask(Asking { dialog, attempt, host: String::new(), port: 0, profile_id }, window, cx);
        }
        let profile = match connect::build(&attempt.target, &attempt.all, &attempt.secrets) {
            Ok(p) => p,
            Err(e) => return self.give_up(attempt, e),
        };
        self.connects.set_stage(&attempt.keys, Stage::Connecting);
        let trust = attempt.trust.take();
        let kind = attempt.kind;
        let [connect_timeout, auth_timeout, _] = crate::infra::settings::active_ssh_timeouts();
        let task = runtime().spawn(async move {
            tokio::time::timeout(Duration::from_secs(connect_timeout + auth_timeout), async {
                if let Some((host, port, fingerprint)) = trust {
                    ssh::trust_host_key(host, port, fingerprint)?;
                }
                match kind {
                    ConnectKind::Terminal { .. } => ssh::connect(profile, 80, 24).await.map(|(info, io)| Opened::Terminal(info, io)),
                    ConnectKind::Sftp { .. } => sftp::sftp_connect(profile).await.map(Opened::Sftp).map_err(sftp_error),
                }
            })
            .await
            .unwrap_or(Err(PortixError::ConnectionTimeout))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.connected(attempt, result, window, cx));
        })
        .detach();
    }

    fn connected(&mut self, mut attempt: Attempt, result: ConnectResult, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        if self.connects.is_cancelled(&attempt.keys) {
            if let Ok(Ok(opened)) = result {
                match opened {
                    Opened::Terminal(info, _) => drop(runtime().spawn(ssh::disconnect(info.id))),
                    Opened::Sftp(id) => drop(runtime().spawn(sftp::sftp_disconnect(id))),
                }
            }
            return self.give_up_quietly(attempt);
        }
        let err = match result {
            Ok(Ok(opened)) => {
                self.connects.end(&attempt.keys);
                if self.attempts.finish(&attempt.keys) {
                    match opened {
                        Opened::Terminal(info, _) => drop(runtime().spawn(ssh::disconnect(info.id))),
                        Opened::Sftp(id) => drop(runtime().spawn(sftp::sftp_disconnect(id))),
                    }
                    return;
                }
                // `pending` holds only secrets whose dialog had Save ticked.
                let save = connect::secrets_to_save(true, &attempt.pending, true);
                // Connected, so a rejected Keychain password that was not saved
                // again is stale: delete it, or the next connect fails on it once more.
                let stale = connect::stale_keychain_ids(&attempt.rejected, &attempt.pending);
                let to_vault: Vec<_> = std::mem::take(&mut attempt.to_vault).into_iter().collect();
                if !save.is_empty() || !stale.is_empty() || !to_vault.is_empty() {
                    let name = attempt.target.name.clone();
                    let task = runtime().spawn_blocking(move || {
                        // An entry deleted meanwhile gets no secret: nothing could show or remove it.
                        let live = crate::infra::vault::load(&crate::infra::ssh::backend::home().unwrap_or_default());
                        let vault_saved = match &live {
                            Ok(entries) => connect::try_every(&to_vault, |(entry, s)| {
                                !entries.iter().any(|e| &e.id == entry) || crate::infra::vault::set_secret(entry, s).is_ok()
                            }),
                            Err(_) => to_vault.is_empty(),
                        };
                        let saved = connect::try_every(&save, |(id, s)| keychain::save_password(id, s).is_ok()) & vault_saved;
                        (saved, connect::try_every(&stale, |id| keychain::delete_password(id).is_ok()))
                    });
                    cx.spawn_in(window, async move |this, cx| {
                        // The session is open; say so without blocking it. No secret here.
                        let msg = match task.await.unwrap_or((false, false)) {
                            (false, _) => ("Could not save the secret", format!("{name} is connected, but its secret was not saved.")),
                            (true, false) => ("Could not update Keychain", format!("{name} is connected, but an old saved password was not removed.")),
                            (true, true) => return,
                        };
                        let _ = this.update(cx, |this, cx| {
                            this.open_error = Some((msg.0.into(), msg.1));
                            cx.notify();
                        });
                    })
                    .detach();
                }
                return match opened {
                    Opened::Terminal(info, io) => self.open_terminal(&attempt.target, info, io, attempt.kind, window, cx),
                    Opened::Sftp(id) => self.open_files(&attempt.target, id, attempt.kind, window, cx),
                };
            }
            Ok(Err(e)) => e,
            Err(e) => return self.give_up(attempt, e.to_string()),
        };
        let home = crate::infra::ssh::backend::home().unwrap_or_default();
        let owner = connect::chain(&attempt.target, &attempt.all)
            .ok()
            .and_then(|c| connect::passphrase_owner(&err, &c, &home).map(str::to_owned))
            .unwrap_or_else(|| attempt.target.id.clone());
        let asking = |dialog, attempt, host, port| Asking { dialog, attempt, host, port, profile_id: String::new() };
        match connect::classify(&err, &owner) {
            Outcome::HostKey { host, port } => match ssh::pending_host_key(host.clone(), port) {
                Some(info) => {
                    let dialog = Dialog::HostKey { target: dialogs::target_label(&host, port), info };
                    self.ask(asking(dialog, attempt, host, port), window, cx)
                }
                None => self.give_up(attempt, err.to_string()),
            },
            Outcome::HostKeyChanged { host, port } => match ssh::pending_host_key(host.clone(), port) {
                Some(info) => {
                    let dialog = Dialog::HostKeyChanged { target: dialogs::target_label(&host, port), info };
                    self.ask(asking(dialog, attempt, host, port), window, cx)
                }
                None => self.give_up(attempt, err.to_string()),
            },
            Outcome::Prompts { host, port } => match keyboard_interactive::pending_prompts(&host, port) {
                Some(round) => {
                    let inputs = dialogs::prompt_masks(&round).into_iter().map(|m| cx.new(|cx| TextInput::new(m, cx))).collect();
                    let dialog = Dialog::Prompts { target: dialogs::target_label(&host, port), round, inputs };
                    self.ask(asking(dialog, attempt, host, port), window, cx)
                }
                None => self.give_up(attempt, err.to_string()),
            },
            Outcome::Passphrase { profile_id } => {
                // Key without passphrase first, then its Keychain slot once, then the dialog.
                if attempt.tried_keychain.insert(profile_id.clone()) {
                    return self.try_keychain_passphrase(attempt, profile_id, window, cx);
                }
                self.ask_passphrase(attempt, profile_id, window, cx)
            }
            Outcome::Failed(msg) => {
                // A wrong Keychain password: drop it and ask, so the user can
                // fix it instead of failing on the same entry every Enter.
                if let PortixError::AuthenticationFailed { host, port } = &err {
                    let hops: Vec<_> =
                        attempt.ids.iter().zip(&attempt.keys).map(|(id, (h, p))| (id.as_str(), h.as_str(), *p)).collect();
                    if let Some(id) = connect::reprompt_after_auth_failure(&attempt.keychain_pw, &hops, (host, *port), &attempt.target.id) {
                        attempt.keychain_pw.remove(&id);
                        attempt.rejected.insert(id.clone());
                        attempt.secrets.passwords.remove(&id);
                        return self.advance(attempt, window, cx);
                    }
                    // A rejected Vault credential is fixed in the Vault, not here.
                    let note = connect::reprompt_after_auth_failure(&attempt.from_vault, &hops, (host, *port), &attempt.target.id)
                        .and_then(|id| {
                            let (name, _) = attempt.vault.get(&id)?;
                            let password = attempt.all.iter().chain([&attempt.target]).find(|p| p.id == id)?.auth_method == AuthMethod::Password;
                            Some(connect::vault_note(name, password))
                        });
                    let target_id = attempt.target.id.clone();
                    self.give_up(attempt, msg);
                    if let Some(f) = self.connect_failed.as_mut().filter(|f| f.profile_id == target_id) {
                        f.note = note;
                    }
                    return;
                }
                self.give_up(attempt, msg)
            }
        }
    }

    /// Reads the key's Keychain slot once; retries with it, or asks.
    fn try_keychain_passphrase(&mut self, mut attempt: Attempt, id: String, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let read_id = id.clone();
            let read = runtime()
                .spawn_blocking(move || keychain::read_password(&read_id))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match connect::saved_secret(read) {
                Some(secret) => {
                    attempt.secrets.passphrases.insert(id, secret);
                    this.advance(attempt, window, cx);
                }
                None => this.ask_passphrase(attempt, id, window, cx),
            });
        })
        .detach();
    }

    fn ask_passphrase(&mut self, attempt: Attempt, profile_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let profile_name = attempt.all.iter().find(|p| p.id == profile_id).map_or_else(String::new, |p| p.name.clone());
        let input = cx.new(|cx| TextInput::new(true, cx));
        let vault = attempt.vault.get(&profile_id).map(|(name, _)| name.clone());
        let dialog = Dialog::Passphrase { profile_name, input, save: true, vault };
        self.ask(Asking { dialog, attempt, host: String::new(), port: 0, profile_id }, window, cx)
    }

    fn ask(&mut self, asking: Asking, window: &mut Window, cx: &mut Context<Self>) {
        self.connects.set_stage(&asking.attempt.keys, Stage::Waiting);
        // An earlier attempt is still waiting on its dialog.
        if self.asking.is_some() {
            return self.give_up(asking.attempt, "another connect is waiting for input".into());
        }
        match &asking.dialog {
            Dialog::Password { input, .. } | Dialog::Passphrase { input, .. } => window.focus(&input.focus_handle(cx)),
            Dialog::Prompts { inputs, .. } if !inputs.is_empty() => window.focus(&inputs[0].focus_handle(cx)),
            _ => window.focus(&self.dialog_focus),
        }
        self.asking = Some(asking);
        cx.notify();
    }

    pub(crate) fn on_dialog(&mut self, event: &DialogEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut asking) = self.asking.take() else { return };
        cx.notify();
        let label = match event {
            DialogEvent::ToggleSave => {
                if let Dialog::Password { save, .. } | Dialog::Passphrase { save, .. } = &mut asking.dialog {
                    *save = !*save;
                }
                self.asking = Some(asking);
                return;
            }
            DialogEvent::Action(label) => *label,
        };
        let cancel = matches!(label, "Cancel" | "Close");
        // An empty secret would only cost failed auth attempts.
        if let Dialog::Password { input, .. } | Dialog::Passphrase { input, .. } = &asking.dialog
            && !cancel
            && input.read(cx).is_empty()
        {
            self.asking = Some(asking);
            return;
        }
        // A file dialog that waited behind this one, else the current view.
        self.focus_file_dialog(window, cx);
        let Asking { dialog, mut attempt, host, port, profile_id } = asking;
        if cancel {
            clear_inputs(&dialog, cx);
            return self.give_up_quietly(attempt);
        }
        match dialog {
            Dialog::HostKey { info, .. } => attempt.trust = Some((host, port, info.fingerprint)),
            Dialog::HostKeyChanged { .. } => return self.give_up_quietly(attempt),
            Dialog::Prompts { inputs, .. } => {
                let answers = inputs.iter().map(|i| i.read(cx).text()).collect();
                ssh::answer_auth_prompts(host, port, answers);
                inputs.iter().for_each(|i| i.update(cx, |i, _| i.clear()));
            }
            Dialog::Password { input, save, .. } => take_secret(&mut attempt, false, &input, save, profile_id, cx),
            Dialog::Passphrase { input, save, .. } => take_secret(&mut attempt, true, &input, save, profile_id, cx),
        }
        self.advance(attempt, window, cx);
    }

    /// Ends `attempt` with a card saying what went wrong and how to go on.
    fn give_up(&mut self, attempt: Attempt, msg: String) {
        let (target, kind, origin) = (attempt.target.clone(), attempt.kind, attempt.origin);
        self.give_up_quietly(attempt);
        self.failed(&target, kind, origin, msg);
    }

    fn failed(&mut self, t: &Profile, kind: ConnectKind, origin: View, msg: String) {
        // Host names and addresses stay out of the UI.
        let detail = if t.host.is_empty() { msg } else { msg.replace(&t.host, "the server") };
        // A Reconnect from a tab already open says why inside that tab, not in a card over every view.
        match kind {
            ConnectKind::Terminal { replace: Some(tab) } => {
                if let Some(s) = self.sessions.iter_mut().find(|s| s.tab == tab) {
                    s.reconnect_error = Some(detail);
                    s.reconnecting = false;
                    return;
                }
            }
            ConnectKind::Sftp { reconnect: Some(tab), .. } => {
                if let Some(f) = self.files.iter_mut().find(|f| f.id == tab) {
                    f.reconnect_error = Some(detail);
                    f.reconnecting = false;
                    return;
                }
            }
            _ => {}
        }
        self.connect_failed = Some(ConnectFailed { profile_id: t.id.clone(), name: t.name.clone(), kind, origin, detail, note: None });
    }

    /// Ends `attempt`: frees its (host, port) and drops any pending host key
    /// or prompt answers for every hop, so nothing leaks into the next connect.
    fn give_up_quietly(&mut self, attempt: Attempt) {
        // Failed or cancelled: the tab it was for shows its Disconnected state again.
        match attempt.kind {
            ConnectKind::Terminal { replace: Some(tab) } => self.sessions.iter_mut().filter(|s| s.tab == tab).for_each(|s| s.reconnecting = false),
            ConnectKind::Sftp { reconnect: Some(tab), .. } => self.files.iter_mut().filter(|f| f.id == tab).for_each(|f| f.reconnecting = false),
            _ => {}
        }
        self.connects.end(&attempt.keys);
        self.attempts.finish(&attempt.keys);
        for (host, port) in &attempt.keys {
            host_keys::forget_pending_host_key(host, *port);
            keyboard_interactive::clear_pending(host, *port);
        }
    }

    fn open_terminal(&mut self, target: &Profile, info: SessionInfo, io: SessionIo, kind: ConnectKind, window: &mut Window, cx: &mut Context<Self>) {
        // tokio output -> bounded std mpsc, so a slow parser blocks this thread
        // and backpressure reaches the engine. Dropping `tx` when the remote
        // closes ends the parser thread, and the view shows "[process exited]".
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        let mut output = io.output;
        std::thread::spawn(move || {
            while let Some(chunk) = output.blocking_recv() {
                if tx.send(chunk).is_err() {
                    break;
                }
            }
        });
        // The sink must not block: an unbounded queue into one task keeps
        // keystrokes and resizes in order.
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let id = info.id.clone();
        runtime().spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                let _ = match cmd {
                    Cmd::Input(bytes) => ssh::send_terminal_input(id.clone(), bytes).await,
                    Cmd::Resize(cols, rows) => ssh::resize_terminal(id.clone(), cols.into(), rows.into()).await,
                };
            }
        });
        let resize_tx = cmd_tx.clone();
        // Keystrokes go through `typing`, which may send them to the whole workspace.
        lock(&self.typing).add(info.id.clone(), Box::new(move |bytes| drop(cmd_tx.send(Cmd::Input(bytes)))));
        let (typing, from) = (self.typing.clone(), info.id.clone());
        let sink = StreamSink {
            write: Box::new(move |bytes| typing::send(&typing, &from, bytes)),
            resize: Box::new(move |cols, rows| drop(resize_tx.send(Cmd::Resize(cols, rows)))),
        };
        let (session, events) = Session::stream(80, 24, rx, sink);
        let size = font_size(target.terminal_font_size);
        let (theme, opacity, meta, logs) = (self.theme, self.opacity, self.option_as_meta, self.log_colors);
        let view = cx.new(|cx| {
            let mut v = TerminalView::from_session(session, events, size, window, cx);
            v.set_theme(theme, cx);
            v.set_opacity(opacity, cx);
            v.set_option_as_meta(meta);
            v.set_log_colors(logs, cx);
            v
        });
        window.focus(&view.focus_handle(cx));
        // The view only says it ended by drawing; this turns that into a state the
        // workspace shows. Cheap: one flag read per redraw, a notify only on the change.
        let id = info.id.clone();
        let _watch = cx.observe(&view, move |this, view, cx| {
            if view.read(cx).exited()
                && let Some(s) = this.sessions.iter_mut().find(|s| s.ssh_id == id && !s.ended)
            {
                s.ended = true;
                cx.notify();
            }
        });
        let replace = match kind {
            ConnectKind::Terminal { replace: Some(tab) } => self.sessions.iter().position(|s| s.tab == tab),
            _ => None,
        };
        let tab = replace.map(|ix| self.sessions[ix].tab).unwrap_or_else(|| {
            self.next_term_id += 1;
            self.next_term_id
        });
        let new = TermSession { name: target.name.clone(), view, ssh_id: info.id, profile_font: size, find: None, profile_id: target.id.clone(), tab, ended: false, reconnect_error: None, reconnecting: false, _watch };
        match replace {
            // Reconnect: the new session takes the old one's place, in its split too.
            Some(ix) => {
                let old = std::mem::replace(&mut self.sessions[ix], new);
                self.groups.rename(&old.ssh_id, &self.sessions[ix].ssh_id);
                lock(&self.typing).remove(&old.ssh_id);
                self.sync_typing();
                disconnect(old.ssh_id);
                self.active_session = ix;
            }
            None => {
                self.sessions.push(new);
                self.active_session = self.sessions.len() - 1;
            }
        }
        self.view = View::Terminals;
        cx.notify();
    }

    /// Cmd-Q: later connects are dropped, open sessions get 2 s to disconnect.
    pub(crate) fn shutdown(&mut self) {
        self.attempts.shutdown();
        self.remove_all_copies();
        let ids: Vec<String> = self.sessions.drain(..).map(|s| s.ssh_id).collect();
        let sftp_ids: Vec<String> = self.files.drain(..).map(|t| {
            self.queue.cancel_tab(t.id);
            t.sftp_id
        }).collect();
        runtime().block_on(async {
            let tasks: Vec<_> = ids
                .into_iter()
                .map(|id| runtime().spawn(async move { drop(ssh::disconnect(id).await) }))
                .chain(sftp_ids.into_iter().map(|id| runtime().spawn(sftp::sftp_disconnect(id))))
                .collect();
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                for t in tasks {
                    let _ = t.await;
                }
            })
            .await;
        });
    }
}

/// Disconnects a closed tab. A remote close already removed the session, so
/// SessionNotFound is expected and ignored.
pub(crate) fn disconnect(ssh_id: String) {
    runtime().spawn(async move { drop(ssh::disconnect(ssh_id).await) });
}

/// Closes an SFTP session; unknown ids are a no-op.
pub(crate) fn disconnect_sftp(sftp_id: String) {
    runtime().spawn(sftp::sftp_disconnect(sftp_id));
}

/// Moves the typed secret into the attempt; into `pending` too when it may be saved.
fn take_secret(attempt: &mut Attempt, passphrase: bool, input: &gpui::Entity<TextInput>, save: bool, id: String, cx: &mut Context<Workspace>) {
    let secret = input.read(cx).text();
    input.update(cx, |i, _| i.clear());
    let (map, pending) = if passphrase {
        (&mut attempt.secrets.passphrases, &mut attempt.pending.passphrases)
    } else {
        (&mut attempt.secrets.passwords, &mut attempt.pending.passwords)
    };
    attempt.from_vault.remove(&id);
    if let Some((_, entry)) = attempt.vault.get(&id) {
        if save {
            attempt.to_vault.insert(entry.clone(), secret.clone());
        }
    } else if save {
        pending.insert(id.clone(), secret.clone());
    }
    map.insert(id, secret);
}

fn clear_inputs(dialog: &Dialog, cx: &mut Context<Workspace>) {
    match dialog {
        Dialog::Password { input, .. } | Dialog::Passphrase { input, .. } => input.update(cx, |i, _| i.clear()),
        Dialog::Prompts { inputs, .. } => inputs.iter().for_each(|i| i.update(cx, |i, _| i.clear())),
        _ => {}
    }
}

/// The dialog's (cancel, primary) labels, for Escape and Enter.
pub(crate) fn dialog_keys(asking: &Asking) -> (&'static str, &'static str) {
    (dialogs::actions(&asking.dialog)[0], dialogs::enter_label(&asking.dialog, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sftp_error_keeps_portix_error() {
        let e = PortixError::HostKeyUnknown { host: "h".into(), port: 22, fingerprint: "f".into() };
        assert!(matches!(sftp_error(anyhow::Error::from(e)), PortixError::HostKeyUnknown { .. }));
        assert!(matches!(sftp_error(anyhow::anyhow!("x")), PortixError::Anyhow(_)));
    }
}
