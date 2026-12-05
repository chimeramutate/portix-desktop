use super::*;
use crate::infra::sftp::transfer_run;
use crate::infra::sftp::local_fs;

impl Workspace {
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
    pub(super) fn send(&mut self, tab: u64, from_remote: bool, paths: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let Some(src) = self.pane_mut(tab, from_remote) else { return };
        let sources = src.known().filter(|e| paths.contains(&e.path)).cloned().collect();
        let direction = if from_remote { Direction::Download } else { Direction::Upload };
        self.request_transfer(tab, direction, sources, window, cx);
    }

    pub(super) fn send_selection(&mut self, tab: u64, from_remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.pane_mut(tab, from_remote).map(|p| p.selected.clone()).unwrap_or_default();
        self.send(tab, from_remote, &paths, window, cx);
    }

    /// Finder drops: stat off the gpui thread, then upload.
    pub(super) fn upload_paths(&mut self, tab: u64, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let task = runtime().spawn_blocking(move || paths.iter().filter_map(|p| local_fs::local_entry(p).ok()).collect::<Vec<_>>());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(entries) = task.await else { return };
            let _ = this.update_in(cx, |this, window, cx| this.request_transfer(tab, Direction::Upload, entries, window, cx));
        })
        .detach();
    }

    pub(super) fn answer_replace(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Starts queued jobs up to `RUNNING_AT_ONCE`; when all have ended, clears the list after `CLEAR_AFTER`.
    pub(super) fn pump_queue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.queue.jobs.iter().all(|j| j.state != JobState::Queued) {
            return self.schedule_clear(window, cx);
        }
        while self.start_job(window, cx) {}
        cx.notify();
    }

    /// Starts the next queued job; false when none may start.
    fn start_job(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(job) = self.queue.start_next() else { return false };
        let id = job.id;
        let spec = job.clone();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = runtime().spawn(transfer_run::run(spec, move |p| {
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
        true
    }

    pub(super) fn progress(&mut self, id: u64, p: Progress, cx: &mut Context<Self>) {
        let Some(j) = self.queue.jobs.iter_mut().find(|j| j.id == id) else { return };
        let before = job_progress(j.bytes, j.files).1;
        match p {
            Progress::Bytes(done, total) => j.bytes = (done, total),
            Progress::File(n, m) => j.files = (n, m),
            Progress::Scan(n) => j.files = (n, 0),
        }
        if job_progress(j.bytes, j.files).1 != before {
            cx.notify();
        }
    }

    pub(super) fn transfer_done(&mut self, id: u64, result: Result<(), String>, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn check_alive(&mut self, tab: u64, sftp_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = runtime().spawn(sftp::sftp_is_alive(sftp_id.clone()));
        cx.spawn_in(window, async move |this, cx| {
            if task.await.unwrap_or(true) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| this.files_lost(tab, &sftp_id, window, cx));
        })
        .detach();
    }

    pub(super) fn schedule_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn queue_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.queue.jobs.iter().map(|j| {
            let (fill, label) = job_progress(j.bytes, j.files);
            let (fill, status, color) = match &j.state {
                JobState::Queued => (0., "Waiting".into(), p.muted),
                JobState::Running => (fill, label, p.muted),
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
}
