//! Open and Open With: a local file opens in place; a remote file opens as a
//! temporary copy that is watched, and each save asks whether to upload it.
//!
//! A copy lives only as long as its connection. When the session ends, or its
//! tab closes, the copy is locked (`open_copies::lock`): deleted, and its
//! folder made read-only, so the app that had it can neither reopen it nor
//! save it back, saved-but-not-uploaded changes included. Portix cannot take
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
        let task = runtime().spawn_blocking(apps::installed);
        cx.spawn_in(window, async move |this, cx| {
            let editors = task.await.unwrap_or_else(|_| vec![editors::DEFAULT_APP]);
            let _ = this.update_in(cx, |this, window, cx| {
                this.push_file_dialog(FileDialog::OpenWith { tab, remote, file, editors }, window, cx)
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
                        if let Err(e) = sftp::sftp_download(sftp_id, file.path.clone(), to, |_| true).await {
                            let _ = open_copies::remove(&dir);
                            return Err(sftp_error(e).to_string());
                        }
                        open_copies::seal(&local).map_err(|e| e.to_string())?;
                        local
                    } else {
                        PathBuf::from(&file.path)
                    };
                    let at = modified(&local).map_err(|e| e.to_string())?;
                    let base = if remote { std::fs::read(&local).ok().and_then(text_diff::as_text) } else { None };
                    let path = local.clone();
                    tokio::task::spawn_blocking(move || apps::open(editor, &path)).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
                    Ok::<_, String>((local, at, base))
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| {
                let notice = match opened {
                    Ok((local, at, base)) if remote => {
                        this.watch_copy(tab, remote_path, local, at, base, window, cx);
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_edit_id;
        self.next_edit_id += 1;
        let path = local.clone();
        let watch = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(WATCH).await;
                // The connection first: a copy of an ended session is locked at once.
                let live = match this.update(cx, |this, _| this.copy_session(id)) {
                    Ok(Some(Ok(sftp_id))) => sftp::sftp_is_alive(sftp_id).await,
                    Ok(Some(Err(()))) => false,
                    _ => return,
                };
                if !live {
                    let _ = this.update_in(cx, |this, window, cx| this.lose_copies(tab, window, cx));
                    return;
                }
                let p = path.clone();
                // A copy deleted from disk ends its watch.
                let Ok(Ok(now)) = runtime().spawn_blocking(move || modified(&p)).await else { return };
                let Ok(saved) = this.update(cx, |this, _| this.copy_saved(id, now)) else { return };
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
                    this.push_file_dialog(FileDialog::Upload { tab, edit: id, name, remote_path, diff, error: None, busy: false }, window, cx);
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        self.edits.push(EditCopy { id, tab, remote_path, local, synced: at, seen: at, base, pending: None, _watch: watch });
    }

    /// The session of copy `id`'s tab: None when the copy is gone, `Err` when
    /// its tab is gone or already marked lost.
    fn copy_session(&self, id: u64) -> Option<Result<String, ()>> {
        let copy = self.edits.iter().find(|c| c.id == id)?;
        Some(self.files.iter().find(|t| t.id == copy.tab && !t.lost).map(|t| t.sftp_id.clone()).ok_or(()))
    }

    /// The connection of `tab` ended: its copies are locked and their upload prompts closed.
    pub(super) fn lose_copies(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let gone: Vec<EditCopy> = self.edits.extract_if(.., |c| c.tab == tab).collect();
        if let Some(t) = self.files.iter_mut().find(|t| t.id == tab) {
            t.lost = true;
            if !gone.is_empty() {
                let names: Vec<String> = gone.iter().map(|c| base_name(&c.remote_path)).collect();
                t.notice = Some(format!("Connection lost. Opened copies were closed and can no longer be saved: {}.", names.join(", ")));
            }
        }
        self.close_upload_prompts(&gone, window, cx);
        lock_all(&gone);
        cx.notify();
    }

    fn close_upload_prompts(&mut self, gone: &[EditCopy], window: &mut Window, cx: &mut Context<Self>) {
        let was_first = matches!(self.file_dialogs.first(), Some(FileDialog::Upload { edit, .. }) if gone.iter().any(|c| c.id == *edit));
        self.file_dialogs.retain(|d| !matches!(d, FileDialog::Upload { edit, .. } if gone.iter().any(|c| c.id == *edit)));
        if was_first {
            self.focus_file_dialog(window, cx);
        }
    }

    /// A new save: the text to diff it against. Each save asks once.
    fn copy_saved(&mut self, id: u64, now: SystemTime) -> Option<Option<String>> {
        let copy = self.edits.iter_mut().find(|c| c.id == id)?;
        if now == copy.seen {
            return None;
        }
        copy.seen = now;
        Some(copy.base.clone())
    }

    /// Writes the copy over the remote file in place, so it keeps its owner and permissions.
    pub(super) fn upload_copy(&mut self, edit: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(copy) = self.edits.iter().find(|c| c.id == edit) else { return self.close_file_dialog(window, cx) };
        let Some(t) = self.files.iter().find(|t| t.id == copy.tab) else { return };
        let Some((bytes, at)) = copy.pending.clone() else { return self.close_file_dialog(window, cx) };
        let (sftp_id, remote_path, tab) = (t.sftp_id.clone(), copy.remote_path.clone(), t.id);
        if t.lost {
            if let Some((error, _)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
                *error = Some("The connection is gone, so nothing was uploaded.".into());
            }
            return cx.notify();
        }
        let name = base_name(&remote_path);
        if let Some((_, busy)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
            *busy = true;
        }
        let task = runtime().spawn(async move {
            let text = text_diff::as_text(bytes.clone());
            sftp::sftp_write(sftp_id, remote_path, bytes).await.map_err(|e| sftp_error(e).to_string())?;
            Ok::<_, String>((at, text))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok((at, text)) => {
                    if let Some(c) = this.edits.iter_mut().find(|c| c.id == edit) {
                        c.synced = at;
                        c.seen = c.seen.max(at);
                        c.pending = None;
                        // The next save diffs against what the server now has.
                        c.base = text;
                    }
                    if let Some(t) = this.files.iter_mut().find(|t| t.id == tab) {
                        t.notice = Some(format!("Uploaded {name}."));
                    }
                    this.close_file_dialog(window, cx);
                    let dir = this.files.iter().find(|t| t.id == tab).map(|t| t.remote.dir.clone()).unwrap_or_default();
                    if !dir.is_empty() {
                        this.load_pane(tab, true, dir, window, cx);
                    }
                }
                Err(e) => {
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
