//! Open and Open With: a local file opens in place; a remote file opens as a
//! temporary copy that is watched, and each save asks whether to upload it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use crate::infra::sftp::apps;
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
    _watch: gpui::Task<()>,
}

/// A fresh folder per copy, so two files with one name never collide.
fn temp_dir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    std::env::temp_dir().join(format!("portix-remote-open-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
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
                        let dir = temp_dir();
                        let local = dir.join(&file.name);
                        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                        let to = local.to_string_lossy().into_owned();
                        sftp::sftp_download(sftp_id, file.path.clone(), to, |_| true).await.map_err(|e| sftp_error(e).to_string())?;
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
                let p = path.clone();
                // A copy deleted from disk ends its watch.
                let Ok(Ok(now)) = runtime().spawn_blocking(move || modified(&p)).await else { return };
                let Ok(saved) = this.update(cx, |this, _| this.copy_saved(id, now)) else { return };
                let Some(base) = saved else { continue };
                // Read and diffed off the UI thread; the dialog asks once per save.
                let p = path.clone();
                let diff = runtime()
                    .spawn_blocking(move || text_diff::diff(base.as_deref(), std::fs::read(&p).ok().and_then(text_diff::as_text).as_deref()))
                    .await;
                let Ok(diff) = diff else { continue };
                let shown = this.update_in(cx, |this, window, cx| {
                    let Some(copy) = this.edits.iter().find(|c| c.id == id) else { return };
                    let (tab, name, remote_path) = (copy.tab, base_name(&copy.remote_path), copy.remote_path.clone());
                    this.push_file_dialog(FileDialog::Upload { tab, edit: id, name, remote_path, diff, error: None, busy: false }, window, cx);
                });
                if shown.is_err() {
                    return;
                }
            }
        });
        self.edits.push(EditCopy { id, tab, remote_path, local, synced: at, seen: at, base, _watch: watch });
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
        let (sftp_id, remote_path, local, tab) = (t.sftp_id.clone(), copy.remote_path.clone(), copy.local.clone(), t.id);
        let name = base_name(&remote_path);
        if let Some((_, busy)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
            *busy = true;
        }
        let task = runtime().spawn(async move {
            let (bytes, at) = tokio::task::spawn_blocking(move || Ok::<_, std::io::Error>((std::fs::read(&local)?, modified(&local)?)))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())?;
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

    /// A closed tab stops watching its copies and deletes them, except copies
    /// with saves not uploaded: those stay, and the banner says where.
    pub(super) fn drop_edits(&mut self, tab: u64, cx: &mut Context<Self>) {
        let (gone, kept): (Vec<EditCopy>, Vec<EditCopy>) = self.edits.extract_if(.., |c| c.tab == tab).partition(|c| c.seen == c.synced);
        let dirs: Vec<PathBuf> = gone.iter().filter_map(|c| c.local.parent().map(PathBuf::from)).collect();
        runtime().spawn_blocking(move || dirs.iter().for_each(|d| drop(std::fs::remove_dir_all(d))));
        if !kept.is_empty() {
            let paths: Vec<String> = kept.iter().map(|c| c.local.display().to_string()).collect();
            self.open_error = Some(("Not uploaded".into(), format!("Kept on this computer: {}", paths.join(", "))));
            cx.notify();
        }
    }
}
