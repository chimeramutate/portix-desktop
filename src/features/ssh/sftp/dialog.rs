use super::*;
use crate::infra::sftp::local_fs;

/// The diff in a scrolling monospace box. Each line keeps its `+` / `-`
/// mark in a column of its own, so the change shows without relying on
/// color, and a long line wraps instead of running out of view.
fn diff_view(d: &crate::domain::sftp::text_diff::TextDiff, p: &Palette) -> gpui::AnyElement {
    use crate::domain::sftp::text_diff::Kind;
    let rows = d.lines.iter().map(|(kind, text)| {
        let (mark, color, tint) = match kind {
            Kind::Added => ("+", p.green, Some(p.green)),
            Kind::Removed => ("\u{2212}", p.danger, Some(p.danger)),
            Kind::Same => ("", p.text, None),
            Kind::Note => ("", p.muted, None),
        };
        div()
            .flex()
            .px_2()
            .when_some(tint, |d, t| d.bg(ui::alpha(t, 0.12)))
            .text_color(rgb(color))
            .child(div().w(px(16.)).flex_none().child(mark))
            .child(div().flex_1().min_w_0().child(text.clone()))
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .gap_3()
                .text_sm()
                .child(div().text_color(rgb(p.green)).child(format!("+{} added", d.added)))
                .child(div().text_color(rgb(p.danger)).child(format!("\u{2212}{} removed", d.removed))),
        )
        .child(
            div()
                .id("upload-diff")
                .max_h(px(360.))
                .overflow_y_scroll()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface_dark))
                .font_family(crate::ui::MONO)
                .text_xs()
                .children(rows),
        )
        .into_any_element()
}

impl Workspace {
    pub(crate) fn render_file_dialog(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        // Both overlays track `dialog_focus`; the connect dialog goes first.
        if self.asking.is_some() {
            return None;
        }
        let muted = |s: String| div().text_sm().text_color(rgb(p.muted)).child(s).into_any_element();
        let error = |e: &Option<String>| e.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e).into_any_element());
        let mut cancel = "Cancel";
        let mut discard = None;
        let (title, body, primary): (String, Vec<gpui::AnyElement>, Option<&str>) = match self.file_dialogs.first()? {
            FileDialog::Replace { direction, pending, .. } => {
                let e = pending.first()?;
                (replace_title(*direction == Direction::Upload, e.is_dir).into(), vec![muted(e.name.clone())], Some("Replace"))
            }
            FileDialog::Name { op, original, input, error: e, .. } => {
                let name = original.as_ref().map(|o| o.name.clone()).unwrap_or_default();
                let (title, primary) = match op {
                    NameOp::Rename => (format!("Rename {name}"), "Rename"),
                    NameOp::Duplicate => (format!("Duplicate {name}"), "Duplicate"),
                    NameOp::NewFolder => ("New folder".into(), "Create"),
                    NameOp::NewFile => ("New file".into(), "Create"),
                };
                (title, [Some(field(p, "Name", input.clone().into_any_element()).into_any_element()), error(e)].into_iter().flatten().collect(), Some(primary))
            }
            FileDialog::Move { sources, input, error: e, .. } => {
                let title = if let [one] = sources.as_slice() { format!("Move {}", base_name(one)) } else { format!("Move {} items", sources.len()) };
                (title, [Some(field(p, "Target folder", input.clone().into_any_element()).into_any_element()), error(e)].into_iter().flatten().collect(), Some("Move"))
            }
            FileDialog::Delete { remote, paths, .. } => {
                let title = if let [one] = paths.as_slice() { format!("Delete {}?", base_name(one)) } else { format!("Delete {} items?", paths.len()) };
                let text = if *remote { "This will delete the remote item permanently." } else { "This will delete the local item permanently." };
                (title, vec![muted(text.into())], Some("Delete"))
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
                (format!("Permissions of {}", base_name(path)), body, Some("Apply"))
            }
            FileDialog::OpenWith { file, editors, remote, icons, .. } => {
                // One row per app, the one Portix would pick marked; Enter on a focused row opens with it.
                let preferred = crate::domain::sftp::editors::preferred(&file.name, editors);
                let (accent, hover) = (p.accent, p.surface_card);
                let apps = editors.iter().enumerate().map(|(ix, e)| {
                    let note = if e.is_default() {
                        "Your system's choice"
                    } else if *e == preferred {
                        "Recommended"
                    } else {
                        ""
                    };
                    // The app's own icon; a letter where the system gives none.
                    let icon = match icons.get(ix).cloned().flatten() {
                        Some(image) => gpui::img(image).size(px(28.)).flex_none().into_any_element(),
                        None => div()
                            .size(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(rgb(p.surface_dark))
                            .text_sm()
                            .text_color(rgb(p.muted))
                            .child(e.name.chars().next().unwrap_or('?').to_string())
                            .into_any_element(),
                    };
                    div()
                        .id(("open-with", ix))
                        .tab_index(0)
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .cursor_pointer()
                        .hover(move |h| h.bg(rgb(hover)).border_color(rgb(accent)))
                        .focus(move |f| f.border_color(rgb(accent)))
                        .child(icon)
                        .child(div().flex_1().min_w_0().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(e.name))
                        .when(!note.is_empty(), |d| d.child(div().flex_none().text_xs().text_color(rgb(if *e == preferred && !e.is_default() { p.accent } else { p.muted })).child(note)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.choose_editor(ix, window, cx)))
                        .on_action(cx.listener(move |this, _: &DialogConfirm, window, cx| this.choose_editor(ix, window, cx)))
                        .into_any_element()
                });
                let mut body = Vec::new();
                if *remote {
                    body.push(muted("When you save it there, Portix asks before uploading the changes to the server.".into()));
                }
                body.push(div().flex().flex_col().gap_2().children(apps).into_any_element());
                (format!("Open {} with", file.name), body, None)
            }
            FileDialog::Runnable { file, .. } => (
                "Run this file?".into(),
                vec![
                    div().text_sm().font_weight(FontWeight::MEDIUM).child(file.name.clone()).into_any_element(),
                    muted("It comes from the server and your system may run it as a program on this computer. Open it only if you trust the file.".into()),
                ],
                Some("Open anyway"),
            ),
            FileDialog::Upload { name, remote_path, diff, error: e, overwrite, .. } => {
                cancel = "Not now";
                let text = format!("{name} was saved in the editor. Write it over {remote_path} on the server?");
                let action = if *overwrite { "Overwrite" } else { "Upload" };
                ("Upload changes?".into(), [Some(muted(text)), Some(diff_view(diff, p)), error(e)].into_iter().flatten().collect(), Some(action))
            }
            FileDialog::Unsaved { names, error: e, overwrite, .. } => {
                discard = Some("Don't upload");
                let text = "They were saved in the editor but not uploaded to the server. Changes you don't upload are lost.";
                let action = if overwrite.is_some() { "Overwrite" } else { "Upload" };
                (format!("Upload changes to {}?", names.join(", ")), [Some(muted(text.into())), error(e)].into_iter().flatten().collect(), Some(action))
            }
        };
        // A diff needs room for its lines.
        let width = if matches!(self.file_dialogs.first(), Some(FileDialog::Upload { .. })) { 720. } else { 440. };
        // `None` answers Don't upload.
        let buttons = [Some((cancel, Some(false))), discard.map(|d| (d, None)), primary.map(|p| (p, Some(true)))].into_iter().flatten().enumerate().map(|(ix, (label, answer))| {
            let run = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| match answer {
                Some(confirm) => this.answer_file_dialog(confirm, window, cx),
                None => this.answer_unsaved(false, window, cx),
            };
            button(p, ("file-dialog", ix), label, answer == Some(true))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| run(this, window, cx)))
                // Enter on a focused button runs that button, not the primary one.
                .on_action(cx.listener(move |this, _: &DialogConfirm, window, cx| run(this, window, cx)))
        });
        Some(
            div()
                .key_context("FileDialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.answer_file_dialog(false, window, cx)))
                .on_action(cx.listener(|this, _: &DialogConfirm, window, cx| this.answer_file_dialog(true, window, cx)))
                .absolute()
                .inset_0()
                .child(dialogs::overlay_wide(p, width, title, body, buttons.collect::<Vec<_>>())),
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

    pub(super) fn push_file_dialog(&mut self, d: FileDialog, window: &mut Window, cx: &mut Context<Self>) {
        self.file_dialogs.push(d);
        self.focus_file_dialog(window, cx);
        cx.notify();
    }

    pub(super) fn close_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_dialogs.is_empty() {
            self.file_dialogs.remove(0);
        }
        self.focus_file_dialog(window, cx);
        cx.notify();
    }

    pub(super) fn answer_file_dialog(&mut self, confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.file_dialogs.first() {
            Some(FileDialog::Replace { .. }) => self.answer_replace(confirm, window, cx),
            Some(_) if !confirm => self.close_file_dialog(window, cx),
            Some(_) => self.confirm_file_dialog(window, cx),
            None => {}
        }
    }

    /// The focused pane of `tab`, if it has a listing to act on.
    pub(super) fn focused_pane(&self, tab: u64) -> Option<(bool, &Pane, String)> {
        let t = self.files.iter().find(|t| t.id == tab)?;
        let pane = if t.focused_remote { &t.remote } else { &t.local };
        (!pane.dir.is_empty()).then(|| (t.focused_remote, pane, t.sftp_id.clone()))
    }

    pub(super) fn open_name(&mut self, tab: u64, op: NameOp, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let original = match op {
            NameOp::Rename | NameOp::Duplicate => {
                let [path] = pane.selected.as_slice() else { return };
                let Some(e) = pane.known().find(|e| e.path == *path) else { return };
                Some(e.clone())
            }
            NameOp::NewFolder | NameOp::NewFile => None,
        };
        // A search result lives in its own folder, not the pane's.
        let dir = match &original {
            Some(e) if remote => files::parent_remote(&e.path),
            Some(e) => Path::new(&e.path).parent().map_or_else(|| pane.dir.clone(), |p| p.to_string_lossy().into_owned()),
            None => pane.dir.clone(),
        };
        let input = cx.new(|cx| TextInput::new(false, cx));
        if let Some(e) = &original {
            input.update(cx, |i, _| i.set_text(&e.name));
        }
        self.push_file_dialog(FileDialog::Name { op, remote, tab, dir, original, input, error: None, busy: false }, window, cx);
    }

    fn choose_editor(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(FileDialog::OpenWith { tab, remote, file, editors, .. }) = self.file_dialogs.first() else { return };
        let Some(editor) = editors.get(ix).copied() else { return };
        let (tab, remote, file) = (*tab, *remote, file.clone());
        self.close_file_dialog(window, cx);
        self.open_file(tab, remote, file, Some(editor), false, window, cx);
    }

    pub(super) fn open_move(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        if pane.selected.is_empty() {
            return;
        }
        let (sources, dir) = (pane.selected.clone(), pane.dir.clone());
        let input = cx.new(|cx| TextInput::new(false, cx));
        input.update(cx, |i, _| i.set_text(&dir));
        self.push_file_dialog(FileDialog::Move { remote, tab, dir, sources, input, error: None, busy: false }, window, cx);
    }

    pub(super) fn open_delete(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        if pane.selected.is_empty() {
            return;
        }
        let paths = pane.selected.clone();
        self.push_file_dialog(FileDialog::Delete { remote, tab, paths }, window, cx);
    }

    pub(super) fn open_permissions(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let [path] = pane.selected.as_slice() else { return };
        if !remote {
            if let Some(pane) = self.pane_mut(tab, false) {
                pane.error = Some("Changing local permissions is not available here yet.".into());
            }
            return cx.notify();
        }
        let Some(mode) = pane.known().find(|e| e.path == *path).and_then(|e| e.mode) else {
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

    pub(super) fn toggle_perm(&mut self, who: usize, bit: u32, cx: &mut Context<Self>) {
        let Some(FileDialog::Permissions { mode, input, .. }) = self.file_dialogs.first_mut() else { return };
        *mode = toggle_bit(files::parse_mode(&input.read(cx).text()).unwrap_or(*mode), who, bit);
        let text = format!("{:03o}", *mode);
        input.update(cx, |i, cx| {
            i.set_text(&text);
            cx.notify();
        });
        cx.notify();
    }

    pub(super) fn set_dialog_error(&mut self, msg: &str, cx: &mut Context<Self>) {
        if let Some((error, _)) = self.file_dialogs.first_mut().and_then(FileDialog::state) {
            *error = Some(msg.into());
        }
        cx.notify();
    }

    /// Runs the shown dialog's operation off the gpui thread.
    pub(super) fn confirm_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_dialogs.first_mut().and_then(FileDialog::state).is_some_and(|(_, busy)| *busy) {
            return;
        }
        let Some(d) = self.file_dialogs.first() else { return };
        let Some(t) = self.files.iter().find(|t| t.id == d.tab()) else { return };
        let (tab, id) = (t.id, t.sftp_id.clone());
        let key = d.input().map(|i| i.entity_id());
        let text = d.input().map(|i| i.read(cx).text()).unwrap_or_default();
        let (remote, task) = match d {
            FileDialog::Replace { .. } | FileDialog::OpenWith { .. } => return,
            FileDialog::Runnable { tab, file, editor } => {
                let (tab, file, editor) = (*tab, file.clone(), *editor);
                self.close_file_dialog(window, cx);
                return self.open_file(tab, true, file, Some(editor), true, window, cx);
            }
            FileDialog::Upload { edit, .. } => {
                let edit = *edit;
                return self.upload_copy(edit, window, cx);
            }
            FileDialog::Unsaved { .. } => return self.answer_unsaved(true, window, cx),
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
                if *dir == pane.dir && pane.entries.iter().any(|e| e.name == name) {
                    return self.set_dialog_error(&format!("{name} already exists"), cx);
                }
                let (op, dir) = (*op, dir.clone());
                let task = if *remote {
                    let to = files::join_remote(&dir, &name);
                    remote_op(id.clone(), async move {
                        // The listing may be stale and SFTP rename may replace an existing entry.
                        if op == NameOp::Rename && timed(sftp::sftp_list(id.clone(), dir)).await?.iter().any(|e| e.name == name) {
                            anyhow::bail!("{name} already exists");
                        }
                        match op {
                            NameOp::Rename => timed(sftp::sftp_rename(id, from, to)).await,
                            // A copy moves a whole file, so no one-command timeout.
                            NameOp::Duplicate => sftp::sftp_copy(id, from, to).await,
                            NameOp::NewFolder => timed(sftp::sftp_create_dir(id, to)).await,
                            NameOp::NewFile => timed(sftp::sftp_create_file(id, to)).await,
                        }
                    })
                } else {
                    local_op(move || {
                        let dir = PathBuf::from(dir);
                        match op {
                            NameOp::Rename => local_fs::rename_local(Path::new(&from), &dir.join(&name)),
                            NameOp::Duplicate => local_fs::copy_local(Path::new(&from), &dir.join(&name)),
                            NameOp::NewFolder => local_fs::create_local(&dir, &name, true),
                            NameOp::NewFile => local_fs::create_local(&dir, &name, false),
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
                        let target = timed(sftp::sftp_resolve(id.clone(), target)).await?;
                        // SFTP rename may replace an existing entry; never without asking.
                        let there = timed(sftp::sftp_list(id.clone(), target.clone())).await?;
                        if let Some(n) = sources.iter().map(|s| base_name(s)).find(|n| there.iter().any(|e| e.name == *n)) {
                            anyhow::bail!("{n} already exists in {target}");
                        }
                        for s in sources {
                            let to = files::join_remote(&target, &base_name(&s));
                            timed(sftp::sftp_rename(id.clone(), s, to)).await?;
                        }
                        Ok(())
                    })
                } else {
                    let dir = dir.clone();
                    local_op(move || {
                        let target = local_target(&target, &dir, &crate::infra::ssh::backend::home().unwrap_or_default());
                        sources.iter().try_for_each(|s| local_fs::rename_local(Path::new(s), &target.join(base_name(s))))
                    })
                };
                (*remote, task)
            }
            FileDialog::Delete { remote, paths, .. } => {
                let paths = paths.clone();
                let task = if *remote {
                    remote_op(id.clone(), async move {
                        // A folder is removed file by file, so no one-command timeout.
                        for p in paths {
                            sftp::sftp_remove(id.clone(), p).await?;
                        }
                        Ok(())
                    })
                } else {
                    local_op(move || paths.iter().try_for_each(|p| local_fs::remove_local(Path::new(p))))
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
                (true, remote_op(id.clone(), async move { timed(sftp::sftp_chmod(id, path, mode)).await }))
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
    pub(super) fn op_done(&mut self, tab: u64, remote: bool, key: Option<EntityId>, result: OpResult, window: &mut Window, cx: &mut Context<Self>) {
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
}
