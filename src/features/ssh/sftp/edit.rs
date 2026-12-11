//! Open and Open With: a local file opens in place; a remote file opens as a
//! temporary copy that is watched, and each save asks whether to upload it.
//!
//! A lost connection keeps the copy: saves made meanwhile stay on this
//! computer and are offered for upload once its tab reconnects. An upload
//! replaces the server's file whole and first checks it has not changed
//! there since the copy was made. When the tab closes the copy is locked
//! (`open_copies::lock`): deleted, and its folder made read-only, so the app
//! that had it can neither reopen it nor save it back. Portix cannot take
//! back what that app already holds in memory or in its own backups.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::infra::sftp::{apps, open_copies};
use crate::domain::sftp::editors::{self, Editor};
use crate::domain::sftp::text_diff;

use super::*;

/// How often a copy is checked for a save, as in the Flutter app.
const WATCH: Duration = Duration::from_secs(2);

/// A remote file opened in a local app.
pub struct EditCopy {
    pub id: u64,
    pub tab: u64,
    pub remote_path: String,
    pub local: PathBuf,
    /// Modified time when last downloaded or uploaded.
    synced: SystemTime,
    /// Modified time last seen; a save the user has not uploaded leaves it ahead of `synced`.
    seen: SystemTime,
    /// The text as last downloaded or uploaded, which the upload prompt diffs against; None if binary.
    base: Option<String>,
    /// The bytes the open upload prompt showed, and their modified time:
    /// exactly what Upload sends, whatever the file holds by then.
    pending: Option<(Vec<u8>, SystemTime)>,
    /// The save last asked about, so each save asks once.
    asked: SystemTime,
    /// The server's file (modified time, size) when the copy was made or last
    /// uploaded; a different one means someone else changed it.
    stamp: Option<(i64, u64)>,
    /// Its tab's connection is down: saves are noted, not asked about.
    offline: bool,
    _watch: gpui::Task<()>,
}

impl EditCopy {
    fn dir(&self) -> Option<PathBuf> {
        self.local.parent().map(PathBuf::from)
    }
}

fn modified(path: &std::path::Path) -> std::io::Result<SystemTime> {
    std::fs::metadata(path)?.modified()
}

impl Workspace {
    /// Open on the single selected row: a folder is entered, a file opened in its preferred app.
    pub(super) fn open_selected_row(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let [path] = pane.selected.as_slice() else { return };
        let Some(entry) = pane.known().find(|e| e.path == *path).cloned() else { return };
        if entry.is_dir {
            return self.load_pane(tab, remote, entry.path, window, cx);
        }
        self.open_file(tab, remote, entry, None, false, window, cx);
    }

    /// Open With: the installed editors and the default app to pick from.
    pub(super) fn open_with(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let [path] = pane.selected.as_slice() else { return };
        let Some(file) = pane.known().find(|e| e.path == *path && !e.is_dir).cloned() else { return };
        let name = file.name.clone();
        let task = runtime().spawn_blocking(move || {
            let editors = apps::installed();
            let icons = editors.iter().map(|e| apps::icon(*e, &name).map(|png| Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.to_vec())))).collect();
            (editors, icons)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (editors, icons) = task.await.unwrap_or_else(|_| (vec![editors::DEFAULT_APP], vec![None]));
            let _ = this.update_in(cx, |this, window, cx| {
                this.push_file_dialog(FileDialog::OpenWith { tab, remote, file, editors, icons }, window, cx)
            });
        })
        .detach();
    }

    /// Opens `file` in `editor`, or its preferred app. A remote file the default app
    /// might run asks first, unless `confirmed`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_file(
        &mut self,
        tab: u64,
        remote: bool,
        file: Entry,
        editor: Option<Editor>,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.files.iter().find(|t| t.id == tab) else { return };
        let sftp_id = t.sftp_id.clone();
        let installed = runtime().spawn_blocking(apps::installed);
        cx.spawn_in(window, async move |this, cx| {
            let editor = match editor {
                Some(e) => e,
                None => editors::preferred(&file.name, &installed.await.unwrap_or_default()),
            };
            if remote && editor.is_default() && editors::is_runnable(&file.name) && !confirmed {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.push_file_dialog(FileDialog::Runnable { tab, file, editor }, window, cx)
                });
                return;
            }
            let remote_path = file.path.clone();
            let opened = runtime()
                .spawn(async move {
                    let local = if remote {
                        let dir = open_copies::new_dir(&open_copies::root()).map_err(|e| e.to_string())?;
                        // The engine already refuses listed names with a slash or "..".
                        let local = dir.join(&file.name);
                        let to = local.to_string_lossy().into_owned();
                        if let Err(e) = sftp::sftp_download(sftp_id.clone(), file.path.clone(), to, |_| true).await {
                            let _ = open_copies::remove(&dir);
                            return Err(sftp_error(e).to_string());
                        }
                        open_copies::seal(&local).map_err(|e| e.to_string())?;
                        (local, stamp_of(sftp_id, file.path.clone()).await)
                    } else {
                        (PathBuf::from(&file.path), None)
                    };
                    let (local, stamp) = local;
                    let at = modified(&local).map_err(|e| e.to_string())?;
                    let base = if remote { std::fs::read(&local).ok().and_then(text_diff::as_text) } else { None };
                    let path = local.clone();
                    tokio::task::spawn_blocking(move || apps::open(editor, &path)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
                    Ok::<_, String>((local, at, base, stamp))
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| {
                let notice = match opened {
                    Ok((local, at, base, stamp)) if remote => {
                        this.watch_copy(tab, remote_path, local, at, base, stamp, window, cx);
                        format!("Opened a temporary copy in {}. Save it to be asked whether to upload it.", editor.name)
                    }
                    Ok(_) => format!("Opened in {}.", editor.name),
                    Err(e) => format!("Could not open the file: {e}"),
                };
                if let Some(t) = this.files.iter_mut().find(|t| t.id == tab) {
                    t.notice = Some(notice);
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn watch_copy(
        &mut self,
        tab: u64,
        remote_path: String,
        local: PathBuf,
        at: SystemTime,
        base: Option<String>,
        stamp: Option<(i64, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_edit_id;
        self.next_edit_id += 1;
        let path = local.clone();
        let watch = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(WATCH).await;
                // The connection first; a copy whose tab is gone ends its watch.
                let live = match this.update(cx, |this, _| this.copy_session(id)) {
                    Ok(Some(Some(sftp_id))) => sftp::sftp_is_alive(sftp_id).await,
                    Ok(Some(None)) => false,
                    _ => return,
                };
                if !live {
                    let _ = this.update_in(cx, |this, window, cx| this.copies_offline(tab, window, cx));
                }
                let p = path.clone();
                // A copy deleted from disk ends its watch.
                let Ok(Ok(now)) = runtime().spawn_blocking(move || modified(&p)).await else { return };
                let Ok(saved) = this.update(cx, |this, _| this.copy_due(id, now, live)) else { return };
                let Some(base) = saved else { continue };
                // Read once, off the UI thread: the diff shown and the bytes uploaded are the same.
                let p = path.clone();
                let read = runtime()
                    .spawn_blocking(move || {
                        let bytes = std::fs::read(&p).ok()?;
                        let diff = text_diff::diff(base.as_deref(), text_diff::as_text(bytes.clone()).as_deref());
                        Some((bytes, diff))
                    })
                    .await;
                let Ok(Some((bytes, diff))) = read else { continue };
                let shown = this.update_in(cx, |this, window, cx| {
                    let Some(copy) = this.edits.iter_mut().find(|c| c.id == id) else { return };
                    copy.pending = Some((bytes, now));
                    let (tab, name, remote_path) = (copy.tab, base_name(&copy.remote_path), copy.remote_path.clone());
                    let d = FileDialog::Upload { tab, edit: id, name, remote_path, diff, error: None, busy: false, overwrite: false };
                    this.push_file_dialog(d, window, cx);
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        self.edits.push(EditCopy { id, tab, remote_path, local, synced: at, seen: at, base, pending: None, asked: at, stamp, offline: false, _watch: watch });
    }

    /// The session of copy `id`'s tab: None when the copy is gone, `Some(None)`
    /// while that tab's connection is down.
    fn copy_session(&self, id: u64) -> Option<Option<String>> {
        let copy = self.edits.iter().find(|c| c.id == id)?;
        Some(self.files.iter().find(|t| t.id == copy.tab && !t.lost).map(|t| t.sftp_id.clone()))
    }

    /// The connection of `tab` ended: its copies stay, their upload prompts
    /// close, and a save asks again once the tab reconnects.
    pub(super) fn copies_offline(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let mut went: Vec<u64> = Vec::new();
        for c in self.edits.iter_mut().filter(|c| c.tab == tab && !c.offline) {
            c.offline = true;
            c.asked = c.synced;
            c.pending = None;
            went.push(c.id);
        }
        if let Some(sftp_id) = self.files.iter().find(|t| t.id == tab).map(|t| t.sftp_id.clone()) {
            self.files_lost(tab, &sftp_id, window, cx);
        }
        if went.is_empty() {
            return;
        }
        if let Some(t) = self.files.iter_mut().find(|t| t.id == tab) {
            t.notice = Some("Connection lost. Open files stay open: save as usual, and you'll be asked to upload after Reconnect.".into());
        }
        let was_first = matches!(self.file_dialogs.first(), Some(FileDialog::Upload { edit, .. }) if went.contains(edit));
        self.file_dialogs.retain(|d| !matches!(d, FileDialog::Upload { edit, .. } if went.contains(edit)));
        if was_first {
            self.focus_file_dialog(window, cx);
        }
        cx.notify();
    }

    fn close_upload_prompts(&mut self, gone: &[EditCopy], window: &mut Window, cx: &mut Context<Self>) {
        let was_first = matches!(self.file_dialogs.first(), Some(FileDialog::Upload { edit, .. }) if gone.iter().any(|c| c.id == *edit));
        self.file_dialogs.retain(|d| !matches!(d, FileDialog::Upload { edit, .. } if gone.iter().any(|c| c.id == *edit)));
        if was_first {
            self.focus_file_dialog(window, cx);
        }
    }

    /// Notes the copy's modified time `now`. A save not yet asked about gives
    /// the text to diff it against, but only while connected: one made offline
    /// is asked about after Reconnect.
    fn copy_due(&mut self, id: u64, now: SystemTime, live: bool) -> Option<Option<String>> {
        let copy = self.edits.iter_mut().find(|c| c.id == id)?;
        copy.seen = now;
        if !live {
            return None;
        }
        copy.offline = false;
        if copy.seen == copy.synced || copy.asked == copy.seen {
            return None;
        }
        copy.asked = copy.seen;
        Some(copy.base.clone())
    }

    /// Writes the copy over the remote file in place, so it keeps its owner and permissions.
    pub(super) fn upload_copy(&mut self, edit: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(copy) = self.edits.iter().find(|c| c.id == edit) else { return self.close_file_dialog(window, cx) };
        let Some(t) = self.files.iter().find(|t| t.id == copy.tab) else { return };
        let Some((bytes, at)) = copy.pending.clone() else { return self.close_file_dialog(window, cx) };
        let (sftp_id, remote_path, tab, stamp) = (t.sftp_id.clone(), copy.remote_path.clone(), t.id, copy.stamp);
        let overwrite = matches!(self.file_dialogs.first(), Some(FileDialog::Upload { overwrite: true, .. }));
        if t.lost {
            if let Some((error, _)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
                *error = Some("The connection is gone, so nothing was uploaded.".into());
            }
            return cx.notify();
        }
        let name = base_name(&remote_path);
        let row_path = remote_path.clone();
        if let Some((_, busy)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
            *busy = true;
        }
        let task = runtime().spawn(async move {
            // Someone else's change on the server is shown before it is overwritten.
            if !overwrite && let Some(was) = stamp && stamp_of(sftp_id.clone(), remote_path.clone()).await.is_some_and(|now| now != was) {
                return Err(Refused::Changed);
            }
            let text = text_diff::as_text(bytes.clone());
            sftp::sftp_write(sftp_id.clone(), remote_path.clone(), bytes).await.map_err(|e| Refused::Failed(sftp_error(e).to_string()))?;
            Ok((at, text, stamp_of(sftp_id, remote_path).await))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(Refused::Failed(e.to_string())));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((at, text, stamp)) => {
                    if let Some(c) = this.edits.iter_mut().find(|c| c.id == edit) {
                        c.synced = at;
                        c.seen = c.seen.max(at);
                        c.pending = None;
                        // The next save diffs against what the server now has.
                        c.base = text;
                        c.stamp = stamp;
                    }
                    if let Some(t) = this.files.iter_mut().find(|t| t.id == tab) {
                        t.notice = Some(format!("Uploaded {name}."));
                    }
                    this.close_file_dialog(window, cx);
                    // Only the file's row changes: its time and size, the list stays still.
                    let row = this.files.iter_mut().find(|t| t.id == tab).and_then(|t| t.remote.entries.iter_mut().find(|e| e.path == row_path));
                    match (row, stamp) {
                        (Some(e), Some((modified, size))) => (e.modified, e.size) = (modified, size),
                        _ => {
                            let dir = this.files.iter().find(|t| t.id == tab).map(|t| t.remote.dir.clone()).unwrap_or_default();
                            if !dir.is_empty() {
                                this.load_pane(tab, true, dir, window, cx);
                            }
                        }
                    }
                }
                Err(Refused::Changed) => {
                    if let Some(FileDialog::Upload { error, busy, overwrite, .. }) = this.file_dialogs.first_mut() {
                        let text = "This file was changed on the server since you opened it. Overwrite replaces those changes with yours.";
                        (*error, *busy, *overwrite) = (Some(text.into()), false, true);
                    }
                    cx.notify();
                }
                Err(Refused::Failed(e)) => {
                    if let Some((error, busy)) = this.file_dialogs.first_mut().and_then(FileDialog::state) {
                        (*error, *busy) = (Some(e), false);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A closed tab locks its copies like a lost connection; saves that were
    /// not uploaded go with them, and the banner says which.
    pub(super) fn drop_edits(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let gone: Vec<EditCopy> = self.edits.extract_if(.., |c| c.tab == tab).collect();
        let unsaved: Vec<String> = gone.iter().filter(|c| c.seen != c.synced).map(|c| base_name(&c.remote_path)).collect();
        if !unsaved.is_empty() {
            self.open_error = Some(("Not uploaded".into(), format!("Changes to {} were discarded with the tab.", unsaved.join(", "))));
        }
        self.close_upload_prompts(&gone, window, cx);
        lock_all(&gone);
        cx.notify();
    }

    /// Quit: every copy of this run is removed. Blocks; the app is closing.
    pub(crate) fn remove_all_copies(&mut self) {
        for c in self.edits.drain(..) {
            if let Some(dir) = c.dir() {
                let _ = open_copies::remove(&dir);
            }
        }
    }
}

/// Why an upload did not happen.
enum Refused {
    /// The server's file is not the one the copy was made from.
    Changed,
    Failed(String),
}

/// The server's file as (modified time, size); None when it cannot be read.
async fn stamp_of(sftp_id: String, path: String) -> Option<(i64, u64)> {
    sftp::sftp_stat(sftp_id, path).await.ok().map(|e| (e.modified_unix_seconds, e.size_bytes))
}

/// Locks off the UI thread; a copy that cannot be locked is removed instead.
fn lock_all(gone: &[EditCopy]) {
    let dirs: Vec<PathBuf> = gone.iter().filter_map(EditCopy::dir).collect();
    if dirs.is_empty() {
        return;
    }
    runtime().spawn_blocking(move || {
        for d in dirs {
            if open_copies::lock(&d).is_err() {
                let _ = open_copies::remove(&d);
            }
        }
    });
}
