//! The Files view: a tab per SFTP session, each with a local and a remote pane.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use portix_ssh::api::sftp;
use portix_ssh::domain::errors::PortixError;
use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{
    ClickEvent, Context, Entity, EntityId, ExternalPaths, Focusable, FontWeight, MouseButton, MouseDownEvent, Window, div, prelude::*,
    px, relative, rgb,
};

use crate::connect::runtime;
use crate::files::{self, Entry};
use crate::form_widgets::{button, checkbox, field};
use crate::profiles::Profile;
use crate::ssh_flow::{ConnectKind, disconnect_sftp, sftp_error};
use crate::text_input::TextInput;
use crate::transfers::{self, Direction, JobSpec, JobState, Progress};
use crate::{DialogCancel, DialogConfirm, FilesTab, PathGo, View, Workspace, dialogs, profile_for};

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
}

impl Pane {
    fn new(cx: &mut Context<Workspace>) -> Self {
        let path_input = cx.new(|cx| TextInput::new(false, cx));
        Pane { dir: String::new(), entries: Vec::new(), selected: Vec::new(), loading: false, error: None, path_input, seq: 0 }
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
}

impl FileDialog {
    fn tab(&self) -> u64 {
        match self {
            FileDialog::Name { tab, .. }
            | FileDialog::Move { tab, .. }
            | FileDialog::Delete { tab, .. }
            | FileDialog::Permissions { tab, .. }
            | FileDialog::Replace { tab, .. } => *tab,
        }
    }

    fn input(&self) -> Option<&Entity<TextInput>> {
        match self {
            FileDialog::Name { input, .. } | FileDialog::Move { input, .. } | FileDialog::Permissions { input, .. } => Some(input),
            FileDialog::Delete { .. } | FileDialog::Replace { .. } => None,
        }
    }

    /// The inline error and busy flag of dialogs that run an operation and stay open.
    fn state(&mut self) -> Option<(&mut Option<String>, &mut bool)> {
        match self {
            FileDialog::Name { error, busy, .. } | FileDialog::Move { error, busy, .. } | FileDialog::Permissions { error, busy, .. } => {
                Some((error, busy))
            }
            FileDialog::Delete { .. } | FileDialog::Replace { .. } => None,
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

/// Last path component, for local and remote paths alike.
fn base_name(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path).to_string()
}

/// `Err((message, connection lost))`.
type OpResult = Result<(), (String, bool)>;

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

/// Bar fill and label: `file N of M` once a folder knows its total, else the byte percent.
fn job_progress(bytes: (u64, u64), files: (usize, usize)) -> (f32, String) {
    if files.1 > 0 {
        return (files.0 as f32 / files.1 as f32, format!("file {} of {}", files.0, files.1));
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

/// (absolute dir, entries) or (message, connection lost).
type Listing = Result<(String, Vec<Entry>), (String, bool)>;

impl Workspace {
    /// Adds a Files tab for a new SFTP session, or swaps the session of the tab being reconnected.
    pub(crate) fn open_files(&mut self, target: &Profile, sftp_id: String, kind: ConnectKind, window: &mut Window, cx: &mut Context<Self>) {
        let start = if target.default_path.is_empty() { "~".to_string() } else { target.default_path.clone() };
        if let ConnectKind::Sftp { reconnect: Some(tab_id) } = kind {
            let Some(tab) = self.files.iter_mut().find(|t| t.id == tab_id) else { return disconnect_sftp(sftp_id) };
            let old = std::mem::replace(&mut tab.sftp_id, sftp_id);
            tab.lost = false;
            let dir = if tab.remote.dir.is_empty() { start } else { tab.remote.dir.clone() };
            self.queue.fail_session(&old, "Connection lost");
            disconnect_sftp(old);
            self.pump_queue(window, cx);
            return self.load_pane(tab_id, true, dir, window, cx);
        }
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
        });
        self.active_files = self.files.len() - 1;
        self.view = View::Files;
        let home = std::env::home_dir().unwrap_or_default().to_string_lossy().into_owned();
        self.load_pane(id, false, home, window, cx);
        self.load_pane(id, true, start, window, cx);
    }

    /// Lists `dir` off the gpui thread. Remote paths go through `sftp_resolve`, so `~` works.
    pub(crate) fn load_pane(&mut self, tab: u64, remote: bool, dir: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let sftp_id = t.sftp_id.clone();
        let pane = if remote { &mut t.remote } else { &mut t.local };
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
                let home = std::env::home_dir().unwrap_or_default();
                std::fs::canonicalize(expand_home(&dir, &home))
                    .and_then(|path| Ok((path.to_string_lossy().into_owned(), files::list_local(&path)?)))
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

    /// Cancels the tab's transfers and disconnects its session.
    pub(crate) fn close_files_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A fast double click on × fires twice for one tab.
        if ix >= self.files.len() {
            return;
        }
        let tab = self.files.remove(ix);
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

    fn reconnect_files(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter().find(|t| t.id == tab) else { return };
        match profile_for(&t.profile_id, &self.profiles).cloned() {
            Some(profile) => self.connect_profile_as(profile, ConnectKind::Sftp { reconnect: Some(tab) }, window, cx),
            None => {
                self.open_error = Some(("Cannot reconnect".into(), "The profile no longer exists.".into()));
                cx.notify();
            }
        }
    }

    /// Queues `sources` into the target pane's folder; names already there ask first.
    pub(crate) fn request_transfer(&mut self, tab: u64, direction: Direction, sources: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter().find(|t| t.id == tab) else { return };
        let target = if direction == Direction::Upload { &t.remote } else { &t.local };
        // Nothing listed yet: no folder to send to.
        if target.dir.is_empty() {
            return;
        }
        let target_dir = target.dir.clone();
        let sources: Vec<Entry> = sources.into_iter().filter(|e| e.name != "..").collect();
        let names: Vec<String> = sources.iter().map(|e| e.name.clone()).collect();
        let clash = clashes(&names, &target.entries, &self.queue.jobs, tab, direction, &target_dir);
        let (pending, free): (Vec<Entry>, Vec<Entry>) = sources.into_iter().partition(|e| clash.contains(&e.name));
        for e in free {
            self.queue.push(tab, t.sftp_id.clone(), direction, e.path, target_dir.clone(), false);
        }
        if !pending.is_empty() {
            // Joins a waiting dialog for the same folder, else waits its turn.
            let same = self.file_dialogs.iter_mut().find_map(|d| match d {
                FileDialog::Replace { tab: t, direction: dir, target_dir: td, pending: p }
                    if (*t, *dir) == (tab, direction) && *td == target_dir => Some(p),
                _ => None,
            });
            match same {
                Some(p) => p.extend(pending),
                None => self.file_dialogs.push(FileDialog::Replace { tab, direction, target_dir, pending }),
            }
            self.focus_file_dialog(window, cx);
        }
        self.pump_queue(window, cx);
        cx.notify();
    }

    /// Sends `paths` of one pane to the other pane's folder.
    fn send(&mut self, tab: u64, from_remote: bool, paths: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let Some(src) = self.pane_mut(tab, from_remote) else { return };
        let sources = src.entries.iter().filter(|e| paths.contains(&e.path)).cloned().collect();
        let direction = if from_remote { Direction::Download } else { Direction::Upload };
        self.request_transfer(tab, direction, sources, window, cx);
    }

    fn send_selection(&mut self, tab: u64, from_remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.pane_mut(tab, from_remote).map(|p| p.selected.clone()).unwrap_or_default();
        self.send(tab, from_remote, &paths, window, cx);
    }

    /// Finder drops: stat off the gpui thread, then upload.
    fn upload_paths(&mut self, tab: u64, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let task = runtime().spawn_blocking(move || paths.iter().filter_map(|p| files::local_entry(p).ok()).collect::<Vec<_>>());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(entries) = task.await else { return };
            let _ = this.update_in(cx, |this, window, cx| this.request_transfer(tab, Direction::Upload, entries, window, cx));
        })
        .detach();
    }

    fn answer_replace(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(FileDialog::Replace { tab, direction, target_dir, pending }) = self.file_dialogs.first_mut() else { return };
        let (tab, direction, target_dir, entry) = (*tab, *direction, target_dir.clone(), pending.remove(0));
        if pending.is_empty() {
            self.file_dialogs.remove(0);
            self.focus_file_dialog(window, cx);
        }
        if replace && let Some(t) = self.files.iter().find(|t| t.id == tab) {
            self.queue.push(tab, t.sftp_id.clone(), direction, entry.path, target_dir, true);
        }
        self.pump_queue(window, cx);
        cx.notify();
    }

    /// Starts the next job if none is running; when all have ended, clears the list after `CLEAR_AFTER`.
    fn pump_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.queue.start_next() else { return self.schedule_clear(window, cx) };
        let id = job.id;
        let spec = JobSpec {
            direction: job.direction,
            sftp_id: job.sftp_id.clone(),
            source: job.source.clone(),
            target_dir: job.target_dir.clone(),
            replace: job.replace,
            cancel: job.cancel.clone(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = runtime().spawn(transfers::run(spec, move |p| {
            let _ = tx.send(p);
        }));
        cx.spawn_in(window, async move |this, cx| {
            // Ends when `run` returns and drops the sender.
            while let Some(p) = rx.recv().await {
                if this.update(cx, |this, cx| this.progress(id, p, cx)).is_err() {
                    return;
                }
            }
            let result = task.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| this.transfer_done(id, result, window, cx));
        })
        .detach();
        cx.notify();
    }

    fn progress(&mut self, id: u64, p: Progress, cx: &mut Context<Self>) {
        let Some(j) = self.queue.jobs.iter_mut().find(|j| j.id == id) else { return };
        let before = job_progress(j.bytes, j.files).1;
        match p {
            Progress::Bytes(done, total) => j.bytes = (done, total),
            Progress::File(n, m) => j.files = (n, m),
        }
        if job_progress(j.bytes, j.files).1 != before {
            cx.notify();
        }
    }

    fn transfer_done(&mut self, id: u64, result: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
        self.queue.finish(id, result, Instant::now());
        if let Some(j) = self.queue.jobs.iter().find(|j| j.id == id) {
            let (tab, remote, dir) = (j.tab, j.direction == Direction::Upload, j.target_dir.clone());
            if matches!(j.state, JobState::Failed(_)) {
                self.check_alive(tab, j.sftp_id.clone(), window, cx);
            }
            if self.pane_mut(tab, remote).is_some_and(|p| p.dir == dir) {
                self.load_pane(tab, remote, dir, window, cx);
            }
        }
        self.pump_queue(window, cx);
        cx.notify();
    }

    /// Marks `tab` lost when its session `sftp_id` is gone (and the tab still uses it).
    fn check_alive(&mut self, tab: u64, sftp_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = runtime().spawn(sftp::sftp_is_alive(sftp_id.clone()));
        cx.spawn_in(window, async move |this, cx| {
            if task.await.unwrap_or(true) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(t) = this.files.iter_mut().find(|t| t.id == tab && t.sftp_id == sftp_id) {
                    t.lost = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn schedule_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Also starts the idle clock when the last job ended by Cancel instead of `finish`.
        if self.queue.jobs.is_empty() || self.queue.clear_if_idle(Instant::now()) || self.queue.idle_since.is_none() {
            return cx.notify();
        }
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(transfers::CLEAR_AFTER).await;
            let _ = this.update(cx, |this, cx| {
                if this.queue.clear_if_idle(Instant::now()) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn render_file_dialog(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        // Both overlays track `dialog_focus`; the connect dialog goes first.
        if self.asking.is_some() {
            return None;
        }
        let muted = |s: String| div().text_sm().text_color(rgb(p.muted)).child(s).into_any_element();
        let error = |e: &Option<String>| e.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e).into_any_element());
        let (title, body, primary): (String, Vec<gpui::AnyElement>, &str) = match self.file_dialogs.first()? {
            FileDialog::Replace { direction, pending, .. } => {
                let e = pending.first()?;
                (replace_title(*direction == Direction::Upload, e.is_dir).into(), vec![muted(e.name.clone())], "Replace")
            }
            FileDialog::Name { op, original, input, error: e, .. } => {
                let name = original.as_ref().map(|o| o.name.clone()).unwrap_or_default();
                let (title, primary) = match op {
                    NameOp::Rename => (format!("Rename {name}"), "Rename"),
                    NameOp::Duplicate => (format!("Duplicate {name}"), "Duplicate"),
                    NameOp::NewFolder => ("New folder".into(), "Create"),
                    NameOp::NewFile => ("New file".into(), "Create"),
                };
                (title, [Some(field(p, "Name", input.clone().into_any_element()).into_any_element()), error(e)].into_iter().flatten().collect(), primary)
            }
            FileDialog::Move { sources, input, error: e, .. } => {
                let title = if let [one] = sources.as_slice() { format!("Move {}", base_name(one)) } else { format!("Move {} items", sources.len()) };
                (title, [Some(field(p, "Target folder", input.clone().into_any_element()).into_any_element()), error(e)].into_iter().flatten().collect(), "Move")
            }
            FileDialog::Delete { remote, paths, .. } => {
                let title = if let [one] = paths.as_slice() { format!("Delete {}?", base_name(one)) } else { format!("Delete {} items?", paths.len()) };
                let text = if *remote { "This will delete the remote item permanently." } else { "This will delete the local item permanently." };
                (title, vec![muted(text.into())], "Delete")
            }
            FileDialog::Permissions { path, mode, input, error: e, .. } => {
                let mode = files::parse_mode(&input.read(cx).text()).unwrap_or(*mode);
                let ws = cx.entity();
                let rows = ["Owner", "Group", "Other"].into_iter().enumerate().map(|(who, label)| {
                    let boxes = [(4, "r"), (2, "w"), (1, "x")].map(|(bit, l)| {
                        let ws = ws.clone();
                        checkbox(p, &format!("perm-{who}-{bit}"), l, mode & (bit << (3 * (2 - who))) != 0, move |_, cx| {
                            ws.update(cx, |this, cx| this.toggle_perm(who, bit, cx))
                        })
                    });
                    div().flex().items_center().gap_4().child(div().w(px(56.)).text_sm().child(label)).children(boxes).into_any_element()
                });
                let mut body: Vec<_> = rows.collect();
                body.push(field(p, "Numeric mode", input.clone().into_any_element()).into_any_element());
                body.extend(error(e));
                (format!("Permissions of {}", base_name(path)), body, "Apply")
            }
        };
        let buttons = [("Cancel", false), (primary, true)].into_iter().enumerate().map(|(ix, (label, confirm))| {
            button(p, ("file-dialog", ix), label, confirm)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.answer_file_dialog(confirm, window, cx)))
                // Enter on a focused button runs that button, not the primary one.
                .on_action(cx.listener(move |this, _: &DialogConfirm, window, cx| this.answer_file_dialog(confirm, window, cx)))
        });
        Some(
            div()
                .key_context("FileDialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.answer_file_dialog(false, window, cx)))
                .on_action(cx.listener(|this, _: &DialogConfirm, window, cx| this.answer_file_dialog(true, window, cx)))
                .absolute()
                .inset_0()
                .child(dialogs::overlay(p, title, body, buttons.collect::<Vec<_>>())),
        )
    }

    /// Focuses the shown file dialog (its input, else the dialog itself); with none left, the current view.
    /// An open connect dialog keeps focus; it calls this again when it ends.
    pub(crate) fn focus_file_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            return;
        }
        match self.file_dialogs.first().and_then(FileDialog::input) {
            Some(input) => window.focus(&input.focus_handle(cx)),
            None if !self.file_dialogs.is_empty() => window.focus(&self.dialog_focus),
            None if self.view == View::Files => window.focus(&self.files_focus),
            None => window.focus(&self.grid_focus),
        }
    }

    fn push_file_dialog(&mut self, d: FileDialog, window: &mut Window, cx: &mut Context<Self>) {
        self.file_dialogs.push(d);
        self.focus_file_dialog(window, cx);
        cx.notify();
    }

    fn close_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_dialogs.is_empty() {
            self.file_dialogs.remove(0);
        }
        self.focus_file_dialog(window, cx);
        cx.notify();
    }

    fn answer_file_dialog(&mut self, confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.file_dialogs.first() {
            Some(FileDialog::Replace { .. }) => self.answer_replace(confirm, window, cx),
            Some(_) if !confirm => self.close_file_dialog(window, cx),
            Some(_) => self.confirm_file_dialog(window, cx),
            None => {}
        }
    }

    /// The focused pane of `tab`, if it has a listing to act on.
    fn focused_pane(&self, tab: u64) -> Option<(bool, &Pane, String)> {
        let t = self.files.iter().find(|t| t.id == tab)?;
        let pane = if t.focused_remote { &t.remote } else { &t.local };
        (!pane.dir.is_empty()).then(|| (t.focused_remote, pane, t.sftp_id.clone()))
    }

    fn open_name(&mut self, tab: u64, op: NameOp, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let original = match op {
            NameOp::Rename | NameOp::Duplicate => {
                let [path] = pane.selected.as_slice() else { return };
                let Some(e) = pane.entries.iter().find(|e| e.path == *path) else { return };
                Some(e.clone())
            }
            NameOp::NewFolder | NameOp::NewFile => None,
        };
        let dir = pane.dir.clone();
        let input = cx.new(|cx| TextInput::new(false, cx));
        if let Some(e) = &original {
            input.update(cx, |i, _| i.set_text(&e.name));
        }
        self.push_file_dialog(FileDialog::Name { op, remote, tab, dir, original, input, error: None, busy: false }, window, cx);
    }

    fn open_move(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        if pane.selected.is_empty() {
            return;
        }
        let (sources, dir) = (pane.selected.clone(), pane.dir.clone());
        let input = cx.new(|cx| TextInput::new(false, cx));
        input.update(cx, |i, _| i.set_text(&dir));
        self.push_file_dialog(FileDialog::Move { remote, tab, dir, sources, input, error: None, busy: false }, window, cx);
    }

    fn open_delete(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        if pane.selected.is_empty() {
            return;
        }
        let paths = pane.selected.clone();
        self.push_file_dialog(FileDialog::Delete { remote, tab, paths }, window, cx);
    }

    fn open_permissions(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let [path] = pane.selected.as_slice() else { return };
        if !remote {
            if let Some(pane) = self.pane_mut(tab, false) {
                pane.error = Some("Changing local permissions is not available here yet.".into());
            }
            return cx.notify();
        }
        let Some(mode) = pane.entries.iter().find(|e| e.path == *path).and_then(|e| e.mode) else {
            if let Some(pane) = self.pane_mut(tab, true) {
                pane.error = Some("The permissions of this item are not known.".into());
            }
            return cx.notify();
        };
        let (path, mode) = (path.clone(), mode & 0o7777);
        let input = cx.new(|cx| TextInput::new(false, cx));
        input.update(cx, |i, _| i.set_text(&format!("{mode:03o}")));
        // Typing in the field redraws the checkboxes.
        cx.observe(&input, |_, _, cx| cx.notify()).detach();
        self.push_file_dialog(FileDialog::Permissions { tab, path, mode, input, error: None, busy: false }, window, cx);
    }

    fn toggle_perm(&mut self, who: usize, bit: u32, cx: &mut Context<Self>) {
        let Some(FileDialog::Permissions { mode, input, .. }) = self.file_dialogs.first_mut() else { return };
        *mode = toggle_bit(files::parse_mode(&input.read(cx).text()).unwrap_or(*mode), who, bit);
        let text = format!("{:03o}", *mode);
        input.update(cx, |i, cx| {
            i.set_text(&text);
            cx.notify();
        });
        cx.notify();
    }

    fn set_dialog_error(&mut self, msg: &str, cx: &mut Context<Self>) {
        if let Some((error, _)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
            *error = Some(msg.into());
        }
        cx.notify();
    }

    /// Runs the shown dialog's operation off the gpui thread.
    fn confirm_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_dialogs.first_mut().and_then(FileDialog::state).is_some_and(|(_, busy)| *busy) {
            return;
        }
        let Some(d) = self.file_dialogs.first() else { return };
        let Some(t) = self.files.iter().find(|t| t.id == d.tab()) else { return };
        let (tab, id) = (t.id, t.sftp_id.clone());
        let key = d.input().map(|i| i.entity_id());
        let text = d.input().map(|i| i.read(cx).text()).unwrap_or_default();
        let (remote, task) = match d {
            FileDialog::Replace { .. } => return,
            FileDialog::Name { op, remote, dir, original, .. } => {
                let name = match files::valid_name(&text) {
                    Ok(n) => n.to_string(),
                    Err(e) => return self.set_dialog_error(e, cx),
                };
                let from = original.as_ref().map(|o| o.path.clone()).unwrap_or_default();
                if *op == NameOp::Rename && original.as_ref().is_some_and(|o| o.name == name) {
                    return self.close_file_dialog(window, cx);
                }
                let pane = if *remote { &t.remote } else { &t.local };
                if pane.entries.iter().any(|e| e.name == name) {
                    return self.set_dialog_error(&format!("{name} already exists"), cx);
                }
                let (op, dir) = (*op, dir.clone());
                let task = if *remote {
                    let to = files::join_remote(&dir, &name);
                    remote_op(id.clone(), async move {
                        // The listing may be stale and SFTP rename may replace an existing entry.
                        if op == NameOp::Rename && sftp::sftp_list(id.clone(), dir).await?.iter().any(|e| e.name == name) {
                            anyhow::bail!("{name} already exists");
                        }
                        match op {
                            NameOp::Rename => sftp::sftp_rename(id, from, to).await,
                            NameOp::Duplicate => sftp::sftp_copy(id, from, to).await,
                            NameOp::NewFolder => sftp::sftp_create_dir(id, to).await,
                            NameOp::NewFile => sftp::sftp_create_file(id, to).await,
                        }
                    })
                } else {
                    local_op(move || {
                        let dir = PathBuf::from(dir);
                        match op {
                            NameOp::Rename => files::rename_local(Path::new(&from), &dir.join(&name)),
                            NameOp::Duplicate => files::copy_local(Path::new(&from), &dir.join(&name)),
                            NameOp::NewFolder => files::create_local(&dir, &name, true),
                            NameOp::NewFile => files::create_local(&dir, &name, false),
                        }
                    })
                };
                (*remote, task)
            }
            FileDialog::Move { remote, dir, sources, .. } => {
                let target = text.trim().to_string();
                if target.is_empty() {
                    return self.set_dialog_error("Enter a folder path", cx);
                }
                let sources = sources.clone();
                let task = if *remote {
                    let target = remote_target(&target, dir);
                    remote_op(id.clone(), async move {
                        let target = sftp::sftp_resolve(id.clone(), target).await?;
                        // SFTP rename may replace an existing entry; never without asking.
                        let there = sftp::sftp_list(id.clone(), target.clone()).await?;
                        if let Some(n) = sources.iter().map(|s| base_name(s)).find(|n| there.iter().any(|e| e.name == *n)) {
                            anyhow::bail!("{n} already exists in {target}");
                        }
                        for s in sources {
                            let to = files::join_remote(&target, &base_name(&s));
                            sftp::sftp_rename(id.clone(), s, to).await?;
                        }
                        Ok(())
                    })
                } else {
                    let dir = dir.clone();
                    local_op(move || {
                        let target = local_target(&target, &dir, &std::env::home_dir().unwrap_or_default());
                        sources.iter().try_for_each(|s| files::rename_local(Path::new(s), &target.join(base_name(s))))
                    })
                };
                (*remote, task)
            }
            FileDialog::Delete { remote, paths, .. } => {
                let paths = paths.clone();
                let task = if *remote {
                    remote_op(id.clone(), async move {
                        for p in paths {
                            sftp::sftp_remove(id.clone(), p).await?;
                        }
                        Ok(())
                    })
                } else {
                    local_op(move || paths.iter().try_for_each(|p| files::remove_local(Path::new(p))))
                };
                let remote = *remote;
                // Errors go to the pane banner, so the dialog closes now.
                self.close_file_dialog(window, cx);
                (remote, task)
            }
            FileDialog::Permissions { path, .. } => {
                let Some(mode) = files::parse_mode(text.trim()) else {
                    return self.set_dialog_error("Enter an octal mode, like 644", cx);
                };
                let path = path.clone();
                (true, remote_op(id.clone(), async move { sftp::sftp_chmod(id, path, mode).await }))
            }
        };
        // Delete (no key) already closed its dialog; the others are still first.
        if key.is_some()
            && let Some((_, busy)) = self.file_dialogs.first_mut().and_then(FileDialog::state)
        {
            *busy = true;
        }
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err((e.to_string(), false)));
            let _ = this.update_in(cx, |this, window, cx| this.op_done(tab, remote, key, result, window, cx));
        })
        .detach();
    }

    /// Reloads the pane; an error goes to the dialog `key` names if it is still open, else to the pane banner.
    fn op_done(&mut self, tab: u64, remote: bool, key: Option<EntityId>, result: OpResult, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let lost = matches!(result, Err((_, true)));
        t.lost |= lost;
        let dir = if remote { t.remote.dir.clone() } else { t.local.dir.clone() };
        if !lost && !dir.is_empty() {
            // Also after an error: a Move or Delete may have done part of its work.
            self.load_pane(tab, remote, dir, window, cx);
        }
        let ix = key.and_then(|k| self.file_dialogs.iter().position(|d| d.input().is_some_and(|i| i.entity_id() == k)));
        match (result, ix) {
            (Ok(()), Some(ix)) => {
                self.file_dialogs.remove(ix);
                self.focus_file_dialog(window, cx);
            }
            (Ok(()), None) => {}
            (Err((msg, _)), Some(ix)) => {
                if let Some((error, busy)) = self.file_dialogs[ix].state() {
                    (*error, *busy) = (Some(msg), false);
                }
            }
            (Err((msg, _)), None) => {
                if let Some(pane) = self.pane_mut(tab, remote) {
                    pane.error = Some(msg);
                }
            }
        }
        cx.notify();
    }

    fn queue_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.queue.jobs.iter().map(|j| {
            let (fill, label) = job_progress(j.bytes, j.files);
            let (fill, status, color) = match &j.state {
                JobState::Queued | JobState::Running => (fill, label, p.muted),
                JobState::Done => (1., "Done".into(), p.muted),
                JobState::Failed(e) => (fill, e.clone(), p.danger),
                JobState::Cancelled => (fill, "Cancelled".into(), p.muted),
            };
            let active = matches!(j.state, JobState::Queued | JobState::Running);
            let jid = j.id;
            div()
                .flex()
                .items_center()
                .gap_3()
                .text_sm()
                .child(div().w(px(180.)).flex_none().truncate().child(j.name.clone()))
                .child(div().w(px(120.)).flex_none().text_color(rgb(p.muted)).child(j.direction.label()))
                .child(
                    div()
                        .w(px(160.))
                        .flex_none()
                        .h(px(6.))
                        .rounded(px(3.))
                        .bg(rgb(p.surface_dark))
                        .child(div().h_full().rounded(px(3.)).bg(rgb(p.accent)).w(relative(fill))),
                )
                .child(div().flex_1().min_w_0().truncate().text_color(rgb(color)).child(status))
                .when(active, |d| {
                    d.child(button(p, ("cancel-job", jid as usize), "Cancel", false).py(px(2.)).on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.queue.cancel(jid);
                            this.pump_queue(window, cx);
                        },
                    )))
                })
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(rgb(p.border))
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child("Transfer Queue"))
            .child(div().id("transfer-queue").max_h(px(140.)).overflow_y_scroll().flex().flex_col().gap_1().children(rows))
    }

    fn pane_mut(&mut self, tab: u64, remote: bool) -> Option<&mut Pane> {
        let t = self.files.iter_mut().find(|t| t.id == tab)?;
        Some(if remote { &mut t.remote } else { &mut t.local })
    }

    pub(crate) fn files_view(&self, tab: &FilesTab, p: &'static Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        div()
            .track_focus(&self.files_focus)
            .size_full()
            .flex()
            .flex_col()
            .child(self.tab_strip(p, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(pane_view(tab, false, p, now, cx))
                    .child(div().w(px(1.)).bg(rgb(p.border)))
                    .child(pane_view(tab, true, p, now, cx)),
            )
            .child(actions_row(tab, p, cx))
            .when(!self.queue.jobs.is_empty(), |d| d.child(self.queue_panel(p, cx)))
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
            }),
        )
    }
}

type Action = fn(&mut Workspace, u64, &mut Window, &mut Context<Workspace>);

fn actions_row(tab: &FilesTab, p: &'static Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let id = tab.id;
    let n = if tab.focused_remote { &tab.remote } else { &tab.local }.selected.len();
    let actions: [(&str, bool, Action); 9] = [
        ("Upload", true, |this, id, w, cx| this.send_selection(id, false, w, cx)),
        ("Download", true, |this, id, w, cx| this.send_selection(id, true, w, cx)),
        ("Rename", n == 1, |this, id, w, cx| this.open_name(id, NameOp::Rename, w, cx)),
        ("Duplicate", n == 1, |this, id, w, cx| this.open_name(id, NameOp::Duplicate, w, cx)),
        ("Move", n >= 1, |this, id, w, cx| this.open_move(id, w, cx)),
        ("Delete", n >= 1, |this, id, w, cx| this.open_delete(id, w, cx)),
        ("New folder", true, |this, id, w, cx| this.open_name(id, NameOp::NewFolder, w, cx)),
        ("New file", true, |this, id, w, cx| this.open_name(id, NameOp::NewFile, w, cx)),
        ("Permissions", n == 1, |this, id, w, cx| this.open_permissions(id, w, cx)),
    ];
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap_2()
        .p_2()
        .border_t_1()
        .border_color(rgb(p.border))
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child("Actions"))
        .children(actions.into_iter().enumerate().map(|(ix, (label, enabled, f))| {
            let b = button(p, ("file-op", id as usize * 16 + ix), label, false);
            if enabled { b.on_click(cx.listener(move |this, _, w, cx| f(this, id, w, cx))) } else { b.opacity(0.4).cursor_default() }
        }))
}

fn pane_view(tab: &FilesTab, remote: bool, p: &'static Palette, now: i64, cx: &mut Context<Workspace>) -> impl IntoElement {
    let id = tab.id;
    let pane = if remote { &tab.remote } else { &tab.local };
    let focused = tab.focused_remote == remote;
    let side = if remote { "remote" } else { "local" };
    let dir = pane.dir.clone();
    let parent = if dir.is_empty() {
        String::new()
    } else if remote {
        files::parent_remote(&dir)
    } else {
        Path::new(&dir).parent().map_or_else(|| dir.clone(), |p| p.to_string_lossy().into_owned())
    };
    let input = pane.path_input.clone();
    let header = div()
        .key_context("PathBar")
        .on_action(cx.listener(move |this, _: &PathGo, window, cx| {
            let typed = input.read(cx).text();
            if !typed.trim().is_empty() {
                this.load_pane(id, remote, typed.trim().to_string(), window, cx);
            }
        }))
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .p_2()
        .child(
            div()
                .w(px(56.))
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(if focused { p.text } else { p.muted }))
                .child(if remote { "Remote" } else { "Local" }),
        )
        .child(div().flex_1().min_w_0().child(pane.path_input.clone()))
        .child(button(p, (side, 0usize), "\u{2191}", false).tooltip(ui::tooltip("Up".into())).on_click(cx.listener(
            move |this, _, window, cx| {
                // Nothing listed yet, so no parent to go to.
                if !parent.is_empty() {
                    this.load_pane(id, remote, parent.clone(), window, cx);
                }
            },
        )))
        .child(button(p, (side, 1usize), "\u{27f3}", false).tooltip(ui::tooltip("Reload".into())).on_click(cx.listener(
            move |this, _, window, cx| {
                let dir = this.pane_mut(id, remote).map(|p| p.dir.clone()).unwrap_or_default();
                if !dir.is_empty() {
                    this.load_pane(id, remote, dir, window, cx);
                }
            },
        )));

    let cols = |name: gpui::AnyElement, size: String, modified: String, perm: Option<String>| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .child(div().flex_1().min_w_0().child(name))
            .child(div().w(px(72.)).flex_none().text_right().child(size))
            .child(div().w(px(110.)).flex_none().child(modified))
            .when_some(perm, |d, perm| d.child(div().w(px(84.)).flex_none().child(perm)))
    };
    let column_heads = cols(
        div().child("Name").into_any_element(),
        "Size".into(),
        "Modified".into(),
        remote.then(|| "Permissions".to_string()),
    )
    .py_1()
    .text_xs()
    .text_color(rgb(p.muted))
    .border_b_1()
    .border_color(rgb(p.border));

    let body = if remote && tab.lost {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .pt_8()
            .child(div().text_sm().child("Connection lost"))
            .child(button(p, ("reconnect", id as usize), "Reconnect", true).on_click(cx.listener(
                move |this, _, window, cx| this.reconnect_files(id, window, cx),
            )))
            .into_any_element()
    } else {
        // ponytail: every row is an element; switch to uniform_list if huge folders get slow.
        div()
            .id((side, 2usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_sm()
            .when(pane.loading, |d| d.child(div().px_2().py_1().text_color(rgb(p.muted)).child("Loading\u{2026}")))
            .children(pane.error.clone().map(|e| div().px_2().py_1().text_color(rgb(p.danger)).child(e)))
            .children(pane.entries.iter().enumerate().map(|(ix, e)| {
                let selected = pane.selected.contains(&e.path);
                let icon = if e.is_dir {
                    Icon::Folder.render(14., rgb(p.muted)).into_any_element()
                } else {
                    div().w(px(14.)).into_any_element()
                };
                let name = div().flex().items_center().gap_2().child(icon).child(div().truncate().child(e.name.clone()));
                let entry = e.clone();
                // A selected row drags the whole selection.
                let paths = if selected { pane.selected.clone() } else { vec![e.path.clone()] };
                let preview = if paths.len() == 1 { e.name.clone() } else { format!("{} items", paths.len()) };
                let dragged = DraggedEntries { tab: id, remote, paths };
                cols(
                    name.into_any_element(),
                    files::size_label(e),
                    files::date_label(e.modified, now),
                    remote.then(|| e.mode.map(files::perm_text).unwrap_or_default()),
                )
                .id((if remote { "remote-row" } else { "local-row" }, ix))
                .py(px(3.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(p.selected)))
                .when(!selected, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
                .when(e.name != "..", |d| {
                    d.on_drag(dragged, move |_, _, _, cx| cx.new(|_| DragPreview(preview.clone())))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 && entry.is_dir {
                        return this.load_pane(id, remote, entry.path.clone(), window, cx);
                    }
                    if let Some(pane) = this.pane_mut(id, remote) {
                        select(&mut pane.selected, &entry, event.modifiers().platform);
                        cx.notify();
                    }
                }))
            }))
            .into_any_element()
    };

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                if let Some(t) = this.files.iter_mut().find(|t| t.id == id)
                    && t.focused_remote != remote
                {
                    t.focused_remote = remote;
                    cx.notify();
                }
            }),
        )
        .drag_over::<DraggedEntries>(move |s, d, _, _| if d.remote != remote { s.bg(rgb(p.selected_soft)) } else { s })
        .on_drop(cx.listener(move |this, d: &DraggedEntries, window, cx| {
            if d.tab == id && d.remote != remote {
                this.send(id, d.remote, &d.paths, window, cx);
            }
        }))
        .when(remote, |d| {
            d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(rgb(p.selected_soft))).on_drop(cx.listener(
                move |this, ext: &ExternalPaths, window, cx| this.upload_paths(id, ext.paths().to_vec(), window, cx),
            ))
        })
        .child(header)
        .child(column_heads)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str) -> Entry {
        Entry { name: name.into(), path: format!("/d/{name}"), is_dir: false, size: 0, modified: 0, mode: None }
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
        let up = Entry { name: "..".into(), path: "/".into(), is_dir: true, size: 0, modified: 0, mode: None };
        select(&mut s, &up, false);
        select(&mut s, &up, true);
        assert_eq!(s, ["/d/a"]);
    }
}
