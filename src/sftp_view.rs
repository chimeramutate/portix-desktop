//! The Files view: a tab per SFTP session, each with a local and a remote pane.

use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use portix_ssh::api::sftp;
use portix_ssh::domain::errors::PortixError;
use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{
    ClickEvent, Context, Entity, ExternalPaths, FontWeight, MouseButton, MouseDownEvent, Window, div, prelude::*, px, relative, rgb,
};

use crate::connect::runtime;
use crate::files::{self, Entry};
use crate::form_widgets::button;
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
    /// Asks about `pending[0]`; the rest wait their turn. Never empty.
    Replace { tab: u64, direction: Direction, target_dir: String, pending: Vec<Entry> },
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
        self.file_dialogs.retain(|d| !matches!(d, FileDialog::Replace { tab: t, .. } if *t == tab.id));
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
            self.queue.push(tab, t.sftp_id.clone(), direction, e.path, target_dir.clone());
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
            window.focus(&self.dialog_focus);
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
        }
        if replace && let Some(t) = self.files.iter().find(|t| t.id == tab) {
            self.queue.push(tab, t.sftp_id.clone(), direction, entry.path, target_dir);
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
            if self.pane_mut(tab, remote).is_some_and(|p| p.dir == dir) {
                self.load_pane(tab, remote, dir, window, cx);
            }
        }
        self.pump_queue(window, cx);
        cx.notify();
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
        let FileDialog::Replace { direction, pending, .. } = self.file_dialogs.first()?;
        let e = pending.first()?;
        let title = replace_title(*direction == Direction::Upload, e.is_dir);
        let body = div().text_sm().text_color(rgb(p.muted)).child(e.name.clone()).into_any_element();
        let buttons = [("Cancel", false), ("Replace", true)].into_iter().enumerate().map(|(ix, (label, replace))| {
            button(p, ("file-dialog", ix), label, replace)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.answer_replace(replace, window, cx)))
                // Enter on a focused button runs that button, not Replace.
                .on_action(cx.listener(move |this, _: &DialogConfirm, window, cx| this.answer_replace(replace, window, cx)))
        });
        Some(
            div()
                .key_context("FileDialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.answer_replace(false, window, cx)))
                .on_action(cx.listener(|this, _: &DialogConfirm, window, cx| this.answer_replace(true, window, cx)))
                .absolute()
                .inset_0()
                .child(dialogs::overlay(p, title, [body], buttons.collect::<Vec<_>>())),
        )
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
            .child(actions_row(tab.id, p, cx))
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

fn actions_row(id: u64, p: &'static Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    div()
        .flex()
        .flex_none()
        .gap_2()
        .p_2()
        .border_t_1()
        .border_color(rgb(p.border))
        .child(button(p, ("upload", id as usize), "Upload", false).on_click(cx.listener(move |this, _, window, cx| this.send_selection(id, false, window, cx))))
        .child(button(p, ("download", id as usize), "Download", false).on_click(cx.listener(move |this, _, window, cx| this.send_selection(id, true, window, cx))))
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
        q.push(1, "s".into(), Direction::Upload, "/l/queued".into(), "/r".into());
        q.push(1, "s".into(), Direction::Upload, "/l/running".into(), "/r".into());
        q.start_next();
        // Same name, but another tab, direction or folder: no clash.
        q.push(2, "s".into(), Direction::Upload, "/l/other".into(), "/r".into());
        q.push(1, "s".into(), Direction::Download, "/r2/other".into(), "/r".into());
        q.push(1, "s".into(), Direction::Upload, "/l/other".into(), "/elsewhere".into());
        // Ended jobs no longer count.
        let done = q.push(1, "s".into(), Direction::Upload, "/l/done".into(), "/r".into());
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
    fn select_ignores_parent_row() {
        let mut s = vec!["/d/a".to_string()];
        let up = Entry { name: "..".into(), path: "/".into(), is_dir: true, size: 0, modified: 0, mode: None };
        select(&mut s, &up, false);
        select(&mut s, &up, true);
        assert_eq!(s, ["/d/a"]);
    }
}
