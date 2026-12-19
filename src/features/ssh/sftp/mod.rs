//! The Files view: a tab per SFTP session, each with a local and a remote pane.

mod complete;
mod dialog;
mod edit;
mod menu;
mod pane;
mod search;
mod transfer;

pub use edit::EditCopy;
pub use menu::FileMenu;
use pane::{actions_row, pane_view};

type Action = fn(&mut Workspace, u64, &mut Window, &mut Context<Workspace>);

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use crate::infra::ssh::backend::sftp;
use portix_ssh::domain::errors::PortixError;
use portix_ui::{self as ui, Palette, gpui};
use gpui::{
    ClickEvent, Context, Entity, EntityId, ExternalPaths, Focusable, FontWeight, MouseButton, MouseDownEvent, Window, div, prelude::*,
    px, relative, rgb,
};

use crate::infra::runtime::runtime;
use crate::domain::sftp::files::{self, Entry, base_name};
use crate::ui::form_widgets::{button, checkbox, field};
use crate::domain::ssh::profiles::Profile;
use crate::features::ssh::session::{ConnectKind, disconnect_sftp, sftp_error};
use crate::ui::text_input::TextInput;
use crate::domain::sftp::transfers::{self, Direction, JobState, Progress};
use crate::app::actions::{DialogCancel, DialogConfirm, PathGo};
use crate::ui::dialogs;
use crate::infra::sftp::local_fs;
use crate::workspace::{FilesTab, View, Workspace, profile_for};

pub struct Pane {
    pub dir: String,
    pub entries: Vec<Entry>,
    /// Paths of the selected rows.
    pub selected: Vec<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub path_input: Entity<TextInput>,
    /// Bumped per request; only the newest listing is kept.
    pub seq: u64,
    /// The find box: a live filter on local, a search on Enter on remote.
    pub find_input: Entity<TextInput>,
    pub find: Option<search::RemoteFind>,
    /// Bumped per remote search; only the newest result is kept.
    pub find_seq: u64,
    /// The column the rows are sorted by, and whether it runs high to low.
    pub sort: (files::SortBy, bool),
    /// Folders a Tab in the path box left to choose from.
    pub suggest: Option<complete::Suggest>,
    /// Bumped per Tab; only the newest listing completes.
    pub suggest_seq: u64,
    _find_typed: gpui::Subscription,
}

impl Pane {
    fn new(cx: &mut Context<Workspace>) -> Self {
        let path_input = cx.new(|cx| TextInput::new(false, cx));
        let find_input = cx.new(|cx| TextInput::new(false, cx));
        // The local filter follows every keystroke.
        let _find_typed = cx.observe(&find_input, |_, _, cx| cx.notify());
        Pane {
            dir: String::new(),
            entries: Vec::new(),
            selected: Vec::new(),
            loading: false,
            error: None,
            path_input,
            seq: 0,
            find_input,
            find: None,
            find_seq: 0,
            sort: (files::SortBy::Name, false),
            suggest: None,
            suggest_seq: 0,
            _find_typed,
        }
    }

    /// Every entry a selected path can name: the listing and the search results.
    pub fn known(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().chain(self.find.iter().flat_map(|f| f.rows.iter().flatten()))
    }
}

/// Rows being dragged to the other pane.
#[derive(Clone)]
pub struct DraggedEntries {
    pub tab: u64,
    pub remote: bool,
    pub paths: Vec<String>,
}

struct DragPreview(String);

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(window);
        div().px_2().py_1().rounded(px(6.)).bg(rgb(p.selected)).text_sm().text_color(rgb(p.text)).child(self.0.clone())
    }
}

/// Modal dialogs of the Files view.
pub enum FileDialog {
    /// Asks for a name in `dir`; `original` is the row for Rename and Duplicate.
    /// `busy` while its operation runs; confirm is ignored then (Name, Move, Permissions).
    Name { op: NameOp, remote: bool, tab: u64, dir: String, original: Option<Entry>, input: Entity<TextInput>, error: Option<String>, busy: bool },
    /// Asks for a folder in the same pane to move `sources` into; a relative path is taken from `dir`.
    Move { remote: bool, tab: u64, dir: String, sources: Vec<String>, input: Entity<TextInput>, error: Option<String>, busy: bool },
    /// Deletes `paths`, captured when the dialog opened, never the selection at confirm time.
    Delete { remote: bool, tab: u64, paths: Vec<String> },
    /// Remote only. `mode` is the last value the checkboxes set; the input wins when it parses.
    Permissions { tab: u64, path: String, mode: u32, input: Entity<TextInput>, error: Option<String>, busy: bool },
    /// Asks about `pending[0]`; the rest wait their turn. Never empty.
    Replace { tab: u64, direction: Direction, target_dir: String, pending: Vec<Entry> },
    /// Open With: one button per app.
    /// `icons` holds each editor's app icon, where the system gives one.
    OpenWith { tab: u64, remote: bool, file: Entry, editors: Vec<crate::domain::sftp::editors::Editor>, icons: Vec<Option<Arc<gpui::Image>>> },
    /// A remote file the default app might run as a program.
    Runnable { tab: u64, file: Entry, editor: crate::domain::sftp::editors::Editor },
    /// A watched copy was saved: write it over the remote file? `overwrite`
    /// once the server's file turned out changed since the copy was made.
    Upload { tab: u64, edit: u64, name: String, remote_path: String, diff: crate::domain::sftp::text_diff::TextDiff, error: Option<String>, busy: bool, overwrite: bool },
    /// Closing `tab`, or quitting when `quit`, with copies `names` saved but not uploaded.
    /// `overwrite`: the one copy the user agreed to write over a changed server file.
    Unsaved { tab: u64, quit: bool, names: Vec<String>, error: Option<String>, busy: bool, overwrite: Option<u64> },
}

impl FileDialog {
    fn tab(&self) -> u64 {
        match self {
            FileDialog::Name { tab, .. }
            | FileDialog::Move { tab, .. }
            | FileDialog::Delete { tab, .. }
            | FileDialog::Permissions { tab, .. }
            | FileDialog::Replace { tab, .. }
            | FileDialog::OpenWith { tab, .. }
            | FileDialog::Runnable { tab, .. }
            | FileDialog::Upload { tab, .. }
            | FileDialog::Unsaved { tab, .. } => *tab,
        }
    }

    fn input(&self) -> Option<&Entity<TextInput>> {
        match self {
            FileDialog::Name { input, .. } | FileDialog::Move { input, .. } | FileDialog::Permissions { input, .. } => Some(input),
            _ => None,
        }
    }

    /// The inline error and busy flag of dialogs that run an operation and stay open.
    fn state(&mut self) -> Option<(&mut Option<String>, &mut bool)> {
        match self {
            FileDialog::Name { error, busy, .. }
            | FileDialog::Move { error, busy, .. }
            | FileDialog::Permissions { error, busy, .. }
            | FileDialog::Upload { error, busy, .. }
            | FileDialog::Unsaved { error, busy, .. } => Some((error, busy)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum NameOp {
    Rename,
    Duplicate,
    NewFolder,
    NewFile,
}

/// Flips one permission bit. `who`: 0 owner, 1 group, 2 other; `bit`: 4 r, 2 w, 1 x.
pub fn toggle_bit(mode: u32, who: usize, bit: u32) -> u32 {
    mode ^ (bit << (3 * (2 - who)))
}


/// `Err((message, connection lost))`.
type OpResult = Result<(), (String, bool)>;

/// One SFTP call, given up after the SFTP command timeout. Wraps each call,
/// not a whole batch, so a long delete or move is not cut off half done.
async fn timed<T>(f: impl Future<Output = anyhow::Result<T>>) -> anyhow::Result<T> {
    let secs = crate::infra::settings::active_ssh_timeouts()[2];
    tokio::time::timeout(std::time::Duration::from_secs(secs), f)
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("SFTP command timed out after {secs} seconds")))
}

fn remote_op(id: String, f: impl Future<Output = anyhow::Result<()>> + Send + 'static) -> tokio::task::JoinHandle<OpResult> {
    runtime().spawn(async move {
        let Err(e) = f.await else { return Ok(()) };
        let e = sftp_error(e);
        let lost = matches!(e, PortixError::SessionNotFound(_)) || !sftp::sftp_is_alive(id).await;
        Err((e.to_string(), lost))
    })
}

fn local_op(f: impl FnOnce() -> std::io::Result<()> + Send + 'static) -> tokio::task::JoinHandle<OpResult> {
    runtime().spawn_blocking(move || f().map_err(|e| (e.to_string(), false)))
}

pub fn replace_title(remote_target: bool, folder: bool) -> &'static str {
    match (remote_target, folder) {
        (true, false) => "Replace remote file?",
        (true, true) => "Replace remote folder?",
        (false, false) => "Replace local file?",
        (false, true) => "Replace local folder?",
    }
}

/// Names that would overwrite something: already in the target folder, or
/// headed there by a queued or running job of the same tab and direction.
fn clashes(names: &[String], existing: &[Entry], jobs: &[transfers::Job], tab: u64, direction: Direction, target_dir: &str) -> Vec<String> {
    let on_disk = transfers::conflicts(names, existing);
    let queued = |n: &String| {
        jobs.iter().any(|j| {
            matches!(j.state, JobState::Queued | JobState::Running)
                && (j.tab, j.direction) == (tab, direction)
                && j.target_dir == target_dir
                && j.name == *n
        })
    };
    names.iter().filter(|n| on_disk.contains(n) || queued(n)).cloned().collect()
}

/// Bar fill and label: `file N of M` once a folder knows its total, the files
/// found while it is still listing, else the byte percent.
fn job_progress(bytes: (u64, u64), files: (usize, usize)) -> (f32, String) {
    if files.1 > 0 {
        return (files.0 as f32 / files.1 as f32, format!("file {} of {}", files.0, files.1));
    }
    if files.0 > 0 {
        return (0., format!("listing\u{2026} {} files", files.0));
    }
    let pct = if bytes.1 == 0 { 0 } else { (bytes.0.min(bytes.1) * 100 / bytes.1) as u32 };
    (pct as f32 / 100., format!("{pct}%"))
}

/// A plain click selects only `entry`; an additive (cmd) click toggles it. `..` is never selected.
pub fn select(selected: &mut Vec<String>, entry: &Entry, additive: bool) {
    if entry.name == ".." {
        return;
    }
    if !additive {
        selected.clear();
        selected.push(entry.path.clone());
    } else if let Some(i) = selected.iter().position(|p| *p == entry.path) {
        selected.remove(i);
    } else {
        selected.push(entry.path.clone());
    }
}

/// Keep a listing only if it answers the pane's newest request and, on
/// remote, came from the tab's current session.
fn accept(pane_seq: u64, seq: u64, remote: bool, tab_sftp: &str, req_sftp: &str) -> bool {
    pane_seq == seq && (!remote || tab_sftp == req_sftp)
}

/// A typed local path with a leading `~` expanded to `home`.
fn expand_home(typed: &str, home: &Path) -> std::path::PathBuf {
    match typed.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => typed.into(),
    }
}

/// A typed local Move target: `~` expanded, a relative path taken from the pane's folder.
fn local_target(typed: &str, pane_dir: &str, home: &Path) -> PathBuf {
    Path::new(pane_dir).join(expand_home(typed, home))
}

/// A typed remote Move target: a relative path is taken from the pane's folder; `~` is left to `sftp_resolve`.
fn remote_target(typed: &str, pane_dir: &str) -> String {
    if typed.starts_with(['/', '~']) { typed.into() } else { files::join_remote(pane_dir, typed) }
}

/// How often an open Files tab checks its session.
const WATCH_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// (absolute dir, entries) or (message, connection lost).
type Listing = Result<(String, Vec<Entry>), (String, bool)>;

impl Workspace {
    /// Adds a Files tab for a new SFTP session, or swaps the session of the tab being reconnected.
    /// An S3 or WebDAV connection: no SSH, so straight to its Files tab once
    /// it answers. Any kind but a Files one opens a new tab.
    pub(crate) fn open_storage(&mut self, target: Profile, kind: ConnectKind, window: &mut Window, cx: &mut Context<Self>) {
        let kind = match kind {
            ConnectKind::Sftp { .. } => kind,
            _ => ConnectKind::Sftp { reconnect: None, from: None },
        };
        let label = format!("Opening {}\u{2026}", target.name);
        let shows_bar = self.profile_busy.is_none() && !matches!(kind, ConnectKind::Sftp { reconnect: Some(_), .. });
        if shows_bar {
            self.open_error = None;
            self.profile_busy = Some(label.clone());
            cx.notify();
        }
        let id = target.id.clone();
        cx.spawn_in(window, async move |this, cx| {
            let home = crate::infra::ssh::backend::home().unwrap_or_default();
            let result = runtime().spawn_blocking(move || crate::infra::storage::open(&home, &id)).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| {
                if shows_bar && this.profile_busy.as_ref() == Some(&label) {
                    this.profile_busy = None;
                }
                match (result, kind) {
                    (Ok(sid), kind) => this.open_files(&target, sid, kind, window, cx),
                    (Err(e), ConnectKind::Sftp { reconnect: Some(tab), .. }) => {
                        for t in this.files.iter_mut().filter(|t| t.id == tab) {
                            t.reconnecting = false;
                            t.reconnect_error = Some(e.clone());
                        }
                    }
                    (Err(e), _) => this.open_error = Some((format!("Couldn't open {}", target.name), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_files(&mut self, target: &Profile, sftp_id: String, kind: ConnectKind, window: &mut Window, cx: &mut Context<Self>) {
        let start = if target.default_path.is_empty() { "~".to_string() } else { target.default_path.clone() };
        if let ConnectKind::Sftp { reconnect: Some(tab_id), .. } = kind {
            let Some(tab) = self.files.iter_mut().find(|t| t.id == tab_id) else { return disconnect_sftp(sftp_id) };
            let old = std::mem::replace(&mut tab.sftp_id, sftp_id);
            tab.lost = false;
            tab.reconnect_error = None;
            tab.reconnecting = false;
            let dir = if tab.remote.dir.is_empty() { start } else { tab.remote.dir.clone() };
            self.queue.fail_session(&old, "Connection lost");
            disconnect_sftp(old);
            self.pump_queue(window, cx);
            return self.load_pane(tab_id, true, dir, window, cx);
        }
        // A duplicate opens where its source tab is.
        let from = match kind {
            ConnectKind::Sftp { from: Some(f), .. } => self.files.iter().find(|t| t.id == f),
            _ => None,
        };
        let home = crate::infra::ssh::backend::home().unwrap_or_default().to_string_lossy().into_owned();
        let local_start = from.map(|t| t.local.dir.clone()).filter(|d| !d.is_empty()).unwrap_or(home);
        let start = from.map(|t| t.remote.dir.clone()).filter(|d| !d.is_empty()).unwrap_or(start);
        let id = self.next_files_id;
        self.next_files_id += 1;
        let (local, remote) = (Pane::new(cx), Pane::new(cx));
        self.files.push(FilesTab {
            id,
            name: target.name.clone(),
            profile_id: target.id.clone(),
            sftp_id,
            local,
            remote,
            focused_remote: false,
            lost: false,
            reconnect_error: None,
            reconnecting: false,
            notice: None,
        });
        self.active_files = self.files.len() - 1;
        self.view = View::Files;
        self.load_pane(id, false, local_start, window, cx);
        self.load_pane(id, true, start, window, cx);
        self.watch_files(id, window, cx);
    }

    /// Asks every few seconds whether the tab's session still lives, so a drop
    /// shows while the tab sits idle, not only when the next action fails.
    /// portix-ssh closes a session whose server stops answering keepalives
    /// (about 30 s on a dead network), and this sees it then.
    fn watch_files(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(WATCH_EVERY).await;
            // The tab closed: stop. Lost already: wait for Reconnect to swap the session.
            let Ok(Some((sftp_id, lost))) = this.update(cx, |this, _| this.files.iter().find(|t| t.id == tab).map(|t| (t.sftp_id.clone(), t.lost))) else {
                return;
            };
            if lost {
                continue;
            }
            if !runtime().spawn(sftp::sftp_is_alive(sftp_id.clone())).await.unwrap_or(true) {
                let _ = this.update_in(cx, |this, window, cx| this.files_lost(tab, &sftp_id, window, cx));
            }
        })
        .detach();
    }

    /// The tab's session `sftp_id` is gone: the remote pane offers Reconnect and
    /// queued transfers to or from it stop instead of waiting for nothing.
    pub(super) fn files_lost(&mut self, tab: u64, sftp_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab && t.sftp_id == sftp_id) else { return };
        if t.lost {
            return;
        }
        t.lost = true;
        self.queue.fail_session(sftp_id, "Connection lost");
        self.pump_queue(window, cx);
        cx.notify();
    }

    /// Lists `dir` off the gpui thread. Remote paths go through `sftp_resolve`, so `~` works.
    pub(crate) fn load_pane(&mut self, tab: u64, remote: bool, dir: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let sftp_id = t.sftp_id.clone();
        let pane = if remote { &mut t.remote } else { &mut t.local };
        // Results go stale on any reload; the typed text only when the folder changes.
        pane.find = None;
        if dir != pane.dir {
            pane.find_input.update(cx, |i, cx| {
                i.clear();
                cx.notify();
            });
        }
        pane.seq += 1;
        let seq = pane.seq;
        pane.loading = true;
        pane.error = None;
        cx.notify();
        let task = if remote {
            let id = sftp_id.clone();
            runtime().spawn(async move {
                let listed = async {
                    let path = sftp::sftp_resolve(id.clone(), dir).await?;
                    let list = sftp::sftp_list(id.clone(), path.clone()).await?;
                    anyhow::Ok((path, list.into_iter().map(Entry::from).collect()))
                }
                .await;
                match listed {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        let e = sftp_error(e);
                        let lost = matches!(e, PortixError::SessionNotFound(_)) || !sftp::sftp_is_alive(id).await;
                        Err((e.to_string(), lost))
                    }
                }
            })
        } else {
            runtime().spawn_blocking(move || {
                let home = crate::infra::ssh::backend::home().unwrap_or_default();
                std::fs::canonicalize(expand_home(&dir, &home))
                    .and_then(|path| Ok((path.to_string_lossy().into_owned(), local_fs::list_local(&path)?)))
                    .map_err(|e| (e.to_string(), false))
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err((e.to_string(), false)));
            let _ = this.update(cx, |this, cx| this.loaded(tab, remote, seq, &sftp_id, result, cx));
        })
        .detach();
    }

    fn loaded(&mut self, tab: u64, remote: bool, seq: u64, sftp_id: &str, result: Listing, cx: &mut Context<Self>) {
        // A closed tab, a superseded request, or the session a reconnect replaced.
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let pane_seq = if remote { t.remote.seq } else { t.local.seq };
        if !accept(pane_seq, seq, remote, &t.sftp_id, sftp_id) {
            return;
        }
        let pane = if remote { &mut t.remote } else { &mut t.local };
        pane.loading = false;
        let lost = match result {
            Ok((dir, mut list)) => {
                files::sort_entries(&mut list);
                pane.entries = files::with_parent(list, &dir, remote);
                pane.selected.clear();
                pane.path_input.update(cx, |i, cx| {
                    i.set_text(&dir);
                    cx.notify();
                });
                pane.dir = dir;
                false
            }
            Err((msg, lost)) => {
                pane.error = Some(msg);
                lost
            }
        };
        t.lost |= lost;
        cx.notify();
    }

    /// Closes the tab, unless it first asks about copies not uploaded.
    pub(crate) fn close_files_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A fast double click on × fires twice for one tab.
        let Some(tab) = self.files.get(ix).map(|t| t.id) else { return };
        if !self.ask_unsaved(tab, false, window, cx) {
            self.close_files_tab_now(ix, window, cx);
        }
    }

    /// Cancels the tab's transfers and disconnects its session.
    fn close_files_tab_now(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.files.len() {
            return;
        }
        let tab = self.files.remove(ix);
        self.drop_edits(tab.id, window, cx);
        self.queue.cancel_tab(tab.id);
        self.file_dialogs.retain(|d| d.tab() != tab.id);
        disconnect_sftp(tab.sftp_id);
        self.pump_queue(window, cx);
        if self.files.is_empty() {
            return self.show_profiles(window, cx);
        }
        if ix < self.active_files {
            self.active_files -= 1;
        }
        self.active_files = self.active_files.min(self.files.len() - 1);
        cx.notify();
    }

    /// A new session to the same profile, opened at the same folders.
    pub(super) fn duplicate_files_tab(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter().find(|t| t.id == tab) else { return };
        match profile_for(&t.profile_id, &self.profiles).cloned() {
            Some(profile) => self.connect_profile_as(profile, ConnectKind::Sftp { reconnect: None, from: Some(tab) }, window, cx),
            None => {
                self.open_error = Some(("Cannot duplicate".into(), "The profile no longer exists.".into()));
                cx.notify();
            }
        }
    }

    pub(super) fn close_files_tab_id(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.files.iter().position(|t| t.id == tab) {
            self.close_files_tab(ix, window, cx);
        }
    }

    fn reconnect_files(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        t.reconnect_error = None;
        t.reconnecting = true;
        let t = &*t;
        match profile_for(&t.profile_id, &self.profiles).cloned() {
            Some(profile) => self.connect_profile_as(profile, ConnectKind::Sftp { reconnect: Some(tab), from: None }, window, cx),
            None => {
                self.open_error = Some(("Cannot reconnect".into(), "The profile no longer exists.".into()));
                cx.notify();
            }
        }
    }


    /// A click on a column head: that column, or the other way round if it already is.
    fn sort_pane(&mut self, tab: u64, remote: bool, by: files::SortBy, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(tab, remote) {
            pane.sort = if pane.sort.0 == by { (by, !pane.sort.1) } else { (by, by.starts_descending()) };
            cx.notify();
        }
    }

    fn pane_mut(&mut self, tab: u64, remote: bool) -> Option<&mut Pane> {
        let t = self.files.iter_mut().find(|t| t.id == tab)?;
        Some(if remote { &mut t.remote } else { &mut t.local })
    }

    pub(crate) fn files_view(&self, tab: &FilesTab, p: &'static Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let id = tab.id;
        div()
            .key_context("FilesView")
            .track_focus(&self.files_focus)
            // Enter opens the selected row, as the menu's Open does.
            .on_action(cx.listener(move |this, _: &crate::app::actions::Open, window, cx| this.open_selected_row(id, window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(self.tab_strip(p, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(portix_tour::anchor("tour-files-local", pane_view(tab, false, None, p, now, cx)).flex_1().min_w_0().flex())
                    .child(div().w(px(1.)).bg(rgb(p.border)))
                    .child(portix_tour::anchor("tour-files-remote", pane_view(tab, true, self.reconnect_progress(crate::features::ssh::connecting::Place::Files(tab.id), p, cx), p, now, cx)).flex_1().min_w_0().flex()),
            )
            // The queue opens above the actions, so their buttons stay put when it comes and goes.
            .when(!self.queue.jobs.is_empty(), |d| d.child(self.queue_panel(p, cx)))
            .child(portix_tour::anchor("tour-files-actions", actions_row(tab, p, cx)))
            .children(self.file_menu_view(tab, p, cx))
            .into_any_element()
    }

    fn tab_strip(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_none().gap_1().px_2().pt_2().border_b_1().border_color(rgb(p.border)).children(
            self.files.iter().enumerate().map(|(ix, t)| {
                let active = ix == self.active_files;
                div()
                    .id(("files-tab", ix))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded_t(px(6.))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(if active { p.text } else { p.muted }))
                    .when(active, |d| d.bg(rgb(p.selected)))
                    .hover(|h| h.bg(rgb(p.selected_soft)))
                    .when(t.lost, |d| d.child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(p.danger))).tooltip(ui::tooltip("Connection lost".into())))
                    .child(t.name.clone())
                    .child(
                        div()
                            .id(("files-close", ix))
                            .tab_index(0)
                            .px_1()
                            .rounded(px(4.))
                            .hover(|h| h.bg(rgb(p.surface_dark)))
                            .child("\u{d7}")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_files_tab(ix, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if ix < this.files.len() {
                            this.active_files = ix;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if ix < this.files.len() {
                                this.active_files = ix;
                                let id = this.files[ix].id;
                                this.open_tab_menu(id, event.position, window, cx);
                            }
                        }),
                    )
            }),
        )
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str) -> Entry {
        Entry { name: name.into(), path: format!("/d/{name}"), is_dir: false, size: 0, modified: 0, mode: None, owner: None }
    }

    #[test]
    fn select_click_and_cmd_click() {
        let mut s = Vec::new();
        select(&mut s, &e("a"), false);
        assert_eq!(s, ["/d/a"]);
        select(&mut s, &e("b"), true);
        assert_eq!(s, ["/d/a", "/d/b"]);
        select(&mut s, &e("a"), true);
        assert_eq!(s, ["/d/b"]);
        select(&mut s, &e("c"), false);
        assert_eq!(s, ["/d/c"]);
    }

    #[test]
    fn accept_keeps_only_newest_current_session() {
        assert!(accept(3, 3, true, "s", "s"));
        assert!(!accept(3, 2, true, "s", "s"));
        assert!(!accept(3, 2, false, "s", "s"));
        assert!(!accept(3, 3, true, "new", "old"));
        assert!(accept(3, 3, false, "new", "old"));
    }

    #[test]
    fn expand_home_only_leading_tilde() {
        let h = Path::new("/home/u");
        assert_eq!(expand_home("~", h), Path::new("/home/u"));
        assert_eq!(expand_home("~/a/b", h), Path::new("/home/u/a/b"));
        assert_eq!(expand_home("~x", h), Path::new("~x"));
        assert_eq!(expand_home("/tmp/~", h), Path::new("/tmp/~"));
    }

    #[test]
    fn replace_titles() {
        assert_eq!(replace_title(true, false), "Replace remote file?");
        assert_eq!(replace_title(true, true), "Replace remote folder?");
        assert_eq!(replace_title(false, false), "Replace local file?");
        assert_eq!(replace_title(false, true), "Replace local folder?");
    }

    #[test]
    fn clashes_include_queued_and_running_jobs() {
        let mut q = transfers::Queue::default();
        q.push(1, "s".into(), Direction::Upload, "/l/queued".into(), "/r".into(), false);
        q.push(1, "s".into(), Direction::Upload, "/l/running".into(), "/r".into(), false);
        q.start_next();
        // Same name, but another tab, direction or folder: no clash.
        q.push(2, "s".into(), Direction::Upload, "/l/other".into(), "/r".into(), false);
        q.push(1, "s".into(), Direction::Download, "/r2/other".into(), "/r".into(), false);
        q.push(1, "s".into(), Direction::Upload, "/l/other".into(), "/elsewhere".into(), false);
        // Ended jobs no longer count.
        let done = q.push(1, "s".into(), Direction::Upload, "/l/done".into(), "/r".into(), false);
        q.cancel(done);
        let names: Vec<String> = ["queued", "running", "on-disk", "other", "done", "new"].map(String::from).into();
        let got = clashes(&names, &[e("on-disk")], &q.jobs, 1, Direction::Upload, "/r");
        assert_eq!(got, ["queued", "running", "on-disk"]);
    }

    #[test]
    fn job_progress_labels() {
        assert_eq!(job_progress((0, 0), (0, 0)), (0., "0%".into()));
        assert_eq!(job_progress((42, 100), (0, 0)), (0.42, "42%".into()));
        assert_eq!(job_progress((1, 3), (0, 0)).1, "33%");
        assert_eq!(job_progress((50, 100), (1, 4)), (0.25, "file 1 of 4".into()));
        assert_eq!(job_progress((0, 0), (120, 0)), (0., "listing\u{2026} 120 files".into()));
    }

    #[test]
    fn move_targets_resolve_in_pane_folder() {
        let h = Path::new("/home/u");
        assert_eq!(local_target("sub/x", "/pane", h), Path::new("/pane/sub/x"));
        assert_eq!(local_target("/abs", "/pane", h), Path::new("/abs"));
        assert_eq!(local_target("~/d", "/pane", h), Path::new("/home/u/d"));
        assert_eq!(remote_target("sub", "/srv"), "/srv/sub");
        assert_eq!(remote_target("sub", "/"), "/sub");
        assert_eq!(remote_target("/abs", "/srv"), "/abs");
        assert_eq!(remote_target("~/d", "/srv"), "~/d");
    }

    #[test]
    fn toggle_bits() {
        assert_eq!(toggle_bit(0o644, 0, 1), 0o744);
        assert_eq!(toggle_bit(0o744, 2, 4), 0o740);
    }

    #[test]
    fn select_ignores_parent_row() {
        let mut s = vec!["/d/a".to_string()];
        let up = Entry { name: "..".into(), path: "/".into(), is_dir: true, size: 0, modified: 0, mode: None, owner: None };
        select(&mut s, &up, false);
        select(&mut s, &up, true);
        assert_eq!(s, ["/d/a"]);
    }
}
