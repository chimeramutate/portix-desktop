//! The right-click menu on a Files pane: file actions for the rows it was
//! opened on, or New folder / New file / Reload for the pane's folder.

use gpui::{Pixels, Point, anchored, deferred};

use super::*;

/// The next enabled entry from `from` going `delta` (±1), wrapping; `from` itself if none is.
fn next_enabled(enabled: &[bool], from: usize, delta: isize) -> usize {
    let len = enabled.len() as isize;
    (1..=len).map(|k| (from as isize + delta * k).rem_euclid(len) as usize).find(|&i| enabled[i]).unwrap_or(from)
}

/// `items` for the pane the menu belongs to.
fn items_for(m: &FileMenu, tab: &FilesTab) -> Vec<(&'static str, bool, Action)> {
    let pane = if m.remote { &tab.remote } else { &tab.local };
    let one_dir = matches!(pane.selected.as_slice(), [p] if pane.known().any(|e| e.is_dir && e.path == *p));
    let mut list = items(m, pane.selected.len(), one_dir);
    // S3 and WebDAV have no permissions.
    if crate::infra::storage::is_store(&tab.sftp_id) {
        list.retain(|(label, _, _)| *label != "Permissions");
    }
    list
}

pub struct FileMenu {
    pub tab: u64,
    pub remote: bool,
    /// Opened on a row (its selection is the target), not on empty space.
    pub row: bool,
    /// Opened on the tab itself: Duplicate tab / Close tab.
    pub on_tab: bool,
    pub at: Point<Pixels>,
    pub highlight: usize,
}

/// The menu's entries: label, enabled, and what it runs on the pane's selection.
fn items(m: &FileMenu, n: usize, one_dir: bool) -> Vec<(&'static str, bool, Action)> {
    if m.on_tab {
        return vec![
            ("Duplicate tab", true, |this, id, w, cx| this.duplicate_files_tab(id, w, cx)),
            ("Close tab", true, |this, id, w, cx| this.close_files_tab_id(id, w, cx)),
        ];
    }
    let new: [(&'static str, bool, Action); 2] = [
        ("New folder", true, |this, id, w, cx| this.open_name(id, NameOp::NewFolder, w, cx)),
        ("New file", true, |this, id, w, cx| this.open_name(id, NameOp::NewFile, w, cx)),
    ];
    let reload: (&'static str, bool, Action) = ("Reload", true, |this, id, w, cx| this.reload_focused(id, w, cx));
    if !m.row {
        return new.into_iter().chain([reload]).collect();
    }
    let send: (&'static str, bool, Action) = if m.remote {
        ("Download", n >= 1, |this, id, w, cx| this.send_selection(id, true, w, cx))
    } else {
        ("Upload", n >= 1, |this, id, w, cx| this.send_selection(id, false, w, cx))
    };
    let mut list: Vec<(&'static str, bool, Action)> = Vec::new();
    if n == 1 {
        list.push(("Open", true, |this, id, w, cx| this.open_selected_row(id, w, cx)));
    }
    if n == 1 && !one_dir {
        list.push(("Open With\u{2026}", true, |this, id, w, cx| this.open_with(id, w, cx)));
    }
    list.extend([
        send,
        ("Rename", n == 1, |this, id, w, cx| this.open_name(id, NameOp::Rename, w, cx)),
        ("Duplicate", n == 1, |this, id, w, cx| this.open_name(id, NameOp::Duplicate, w, cx)),
        ("Move", n >= 1, |this, id, w, cx| this.open_move(id, w, cx)),
        ("Delete", n >= 1, |this, id, w, cx| this.open_delete(id, w, cx)),
    ]);
    list.extend(new);
    if m.remote {
        list.push(("Permissions", n == 1, |this, id, w, cx| this.open_permissions(id, w, cx)));
    }
    list.push(reload);
    list
}

impl Workspace {
    /// Opens the menu at `at`. A row not already selected becomes the only selection,
    /// so the actions never hit rows the user did not point at.
    pub(super) fn open_file_menu(
        &mut self,
        tab: u64,
        remote: bool,
        entry: Option<Entry>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        t.focused_remote = remote;
        let entry = entry.filter(|e| e.name != "..");
        if let Some(e) = &entry {
            let pane = if remote { &mut t.remote } else { &mut t.local };
            if !pane.selected.contains(&e.path) {
                pane.selected = vec![e.path.clone()];
            }
        }
        let mut menu = FileMenu { tab, remote, row: entry.is_some(), on_tab: false, at, highlight: 0 };
        let t = self.files.iter().find(|t| t.id == tab).expect("found above");
        let enabled: Vec<bool> = items_for(&menu, t).iter().map(|(_, on, _)| *on).collect();
        // Starts on the first entry that does something.
        menu.highlight = next_enabled(&enabled, enabled.len() - 1, 1);
        self.file_menu = Some(menu);
        window.focus(&self.menu_focus);
        // Otherwise the Files view, which tracks focus, takes it back on this same mouse down.
        window.prevent_default();
        cx.notify();
    }

    pub(super) fn open_tab_menu(&mut self, tab: u64, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.file_menu = Some(FileMenu { tab, remote: false, row: false, on_tab: true, at, highlight: 0 });
        window.focus(&self.menu_focus);
        window.prevent_default();
        cx.notify();
    }

    fn close_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_menu.take().is_some() {
            window.focus(&self.files_focus);
            cx.notify();
        }
    }

    fn run_menu_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = &self.file_menu else { return };
        let Some(tab) = self.files.iter().find(|t| t.id == m.tab) else { return };
        let (id, item) = (tab.id, items_for(m, tab).get(ix).copied());
        self.close_file_menu(window, cx);
        if let Some((_, true, run)) = item {
            run(self, id, window, cx);
        }
    }

    fn menu_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(m) = &self.file_menu else { return };
        let Some(tab) = self.files.iter().find(|t| t.id == m.tab) else { return };
        let enabled: Vec<bool> = items_for(m, tab).iter().map(|(_, on, _)| *on).collect();
        if let Some(m) = &mut self.file_menu {
            m.highlight = next_enabled(&enabled, m.highlight, delta);
            cx.notify();
        }
    }

    fn reload_focused(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((remote, pane, _)) = self.focused_pane(tab) else { return };
        let dir = pane.dir.clone();
        self.load_pane(tab, remote, dir, window, cx);
    }

    pub(super) fn file_menu_view(&self, tab: &FilesTab, p: &'static Palette, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let m = self.file_menu.as_ref().filter(|m| m.tab == tab.id)?;
        let rows = items_for(m, tab).into_iter().enumerate().map(|(ix, (label, enabled, _))| {
            div()
                .id(("file-menu-item", ix))
                .px_3()
                .py(px(5.))
                .rounded(px(4.))
                .child(label)
                .when(!enabled, |d| d.opacity(0.4))
                .when(enabled && ix == m.highlight, |d| d.bg(rgb(p.selected)))
                .when(enabled, |d| {
                    d.cursor_pointer()
                        .hover(|h| h.bg(rgb(p.selected_soft)))
                        .on_click(cx.listener(move |this, _, window, cx| this.run_menu_item(ix, window, cx)))
                })
        });
        let menu = div()
            .id("file-menu")
            .key_context("FileMenu")
            .track_focus(&self.menu_focus)
            .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.close_file_menu(window, cx)))
            .on_action(cx.listener(|this, _: &crate::app::actions::Up, _, cx| this.menu_step(-1, cx)))
            .on_action(cx.listener(|this, _: &crate::app::actions::Down, _, cx| this.menu_step(1, cx)))
            .on_action(cx.listener(|this, _: &DialogConfirm, window, cx| {
                let ix = this.file_menu.as_ref().map_or(0, |m| m.highlight);
                this.run_menu_item(ix, window, cx)
            }))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_file_menu(window, cx)))
            .occlude()
            .min_w(px(180.))
            .p_1()
            .flex()
            .flex_col()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_sm()
            .text_color(rgb(p.text))
            // Floats above the panes, so it needs an edge to read as on top.
            .shadow_md()
            .children(rows);
        Some(deferred(anchored().position(m.at).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(1).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(m: &FileMenu, selected: &[&str]) -> Vec<(&'static str, bool)> {
        let entries = [
            Entry { name: "app".into(), path: "/h/app".into(), is_dir: true, size: 0, modified: 0, mode: Some(0o755), owner: None },
            Entry { name: "a.txt".into(), path: "/h/a.txt".into(), is_dir: false, size: 1, modified: 0, mode: Some(0o644), owner: None },
        ];
        let selected: Vec<String> = selected.iter().map(|s| s.to_string()).collect();
        let one_dir = matches!(selected.as_slice(), [p] if entries.iter().any(|e| e.is_dir && e.path == *p));
        items(m, selected.len(), one_dir).into_iter().map(|(l, e, _)| (l, e)).collect()
    }

    fn menu(remote: bool, row: bool) -> FileMenu {
        FileMenu { tab: 1, remote, row, on_tab: false, at: Point::default(), highlight: 0 }
    }

    #[test]
    fn tab_menu() {
        let m = FileMenu { on_tab: true, ..menu(false, false) };
        assert_eq!(labels(&m, &[]), [("Duplicate tab", true), ("Close tab", true)]);
    }

    #[test]
    fn keyboard_skips_disabled_entries() {
        let on = [false, true, false, true];
        assert_eq!(next_enabled(&on, 3, 1), 1);
        assert_eq!(next_enabled(&on, 1, 1), 3);
        assert_eq!(next_enabled(&on, 1, -1), 3);
        assert_eq!(next_enabled(&[false, false], 0, 1), 0);
    }

    #[test]
    fn empty_space_offers_new_and_reload() {
        assert_eq!(labels(&menu(true, false), &[]), [("New folder", true), ("New file", true), ("Reload", true)]);
    }

    #[test]
    fn one_remote_folder() {
        let got = labels(&menu(true, true), &["/h/app"]);
        assert_eq!(got[0], ("Open", true));
        assert_eq!(got[1], ("Download", true), "a folder has no Open With");
        assert!(got.contains(&("Permissions", true)));
        assert!(got.contains(&("New file", true)));
    }

    #[test]
    fn two_rows_disable_single_row_actions() {
        let got = labels(&menu(true, true), &["/h/app", "/h/a.txt"]);
        assert!(!got.iter().any(|(l, _)| *l == "Open"));
        for (label, on) in [("Rename", false), ("Duplicate", false), ("Move", true), ("Delete", true), ("Permissions", false)] {
            assert!(got.contains(&(label, on)), "{label}");
        }
    }

    #[test]
    fn local_rows_upload_and_have_no_permissions() {
        let got = labels(&menu(false, true), &["/h/a.txt"]);
        assert_eq!(got[..3], [("Open", true), ("Open With\u{2026}", true), ("Upload", true)]);
        assert!(!got.iter().any(|(l, _)| *l == "Permissions"));
    }
}
