use super::*;


pub(super) fn actions_row(tab: &FilesTab, p: &'static Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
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
        ("Permissions", n == 1 && !crate::infra::storage::is_store(&tab.sftp_id), |this, id, w, cx| this.open_permissions(id, w, cx)),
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
        .children(tab.notice.clone().map(|n| div().flex_1().min_w_0().truncate().text_sm().text_color(rgb(p.muted)).child(n)))
}

/// `progress`: a Reconnect under way for this tab, shown in the remote pane.
pub(super) fn pane_view(tab: &FilesTab, remote: bool, progress: Option<gpui::Div>, p: &'static Palette, now: i64, cx: &mut Context<Workspace>) -> impl IntoElement {
    let id = tab.id;
    let pane = if remote { &tab.remote } else { &tab.local };
    let focused = tab.focused_remote == remote;
    let side = if remote { "remote" } else { "local" };
    // S3 and WebDAV have no permissions or owners to show.
    let unix = remote && !crate::infra::storage::is_store(&tab.sftp_id);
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
            if this.pick_suggest(id, remote, None, window, cx) {
                return;
            }
            let typed = input.read(cx).text();
            if !typed.trim().is_empty() {
                this.load_pane(id, remote, typed.trim().to_string(), window, cx);
            }
        }))
        .on_action(cx.listener(move |this, _: &crate::app::actions::PathComplete, window, cx| this.complete_path(id, remote, window, cx)))
        .on_action(cx.listener(move |this, _: &crate::app::actions::Up, _, cx| this.step_suggest(id, remote, -1, cx)))
        .on_action(cx.listener(move |this, _: &crate::app::actions::Down, _, cx| this.step_suggest(id, remote, 1, cx)))
        .on_action(cx.listener(move |this, _: &crate::app::actions::FindClose, _, cx| this.close_suggest(id, remote, cx)))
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
        .child(div().relative().flex_1().min_w_0().flex().flex_col().child(pane.path_input.clone()).children(super::complete::suggest_view(pane, id, remote, p, cx)))
        .child(button(p, (side, 0usize), "\u{2191}", false).tooltip(ui::tooltip("Up".into())).on_click(cx.listener(
            move |this, _, window, cx| {
                // Nothing listed yet, so no parent to go to.
                if !parent.is_empty() {
                    this.load_pane(id, remote, parent.clone(), window, cx);
                }
            },
        )))
        .child(crate::ui::form_widgets::icon_only_button(p, (side, 1usize), crate::ui::icons::Glyph::Refresh, false).tooltip(ui::tooltip("Reload".into())).on_click(cx.listener(
            move |this, _, window, cx| {
                let dir = this.pane_mut(id, remote).map(|p| p.dir.clone()).unwrap_or_default();
                if !dir.is_empty() {
                    this.load_pane(id, remote, dir, window, cx);
                }
            },
        )));

    let typed = pane.find_input.read(cx).text();
    let placeholder = if remote { "Find remote file or folder" } else { "Find local file or folder" };
    let find_box = div()
        .key_context("FindBox")
        .on_action(cx.listener(move |this, _: &PathGo, _, cx| this.run_find(id, remote, cx)))
        .on_action(cx.listener(move |this, _: &crate::app::actions::FindClose, _, cx| this.clear_find(id, remote, cx)))
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_2()
        .pb_2()
        .child(
            // The placeholder has no hitbox, so clicks reach the input under it.
            div().relative().flex_1().min_w_0().flex().flex_col().child(pane.find_input.clone()).when(typed.is_empty(), |d| {
                d.child(div().absolute().top_0().left_0().px_2().py(px(7.)).text_sm().text_color(rgb(p.muted)).child(placeholder))
            }),
        )
        .when(!typed.is_empty() || pane.find.is_some(), |d| {
            d.child(
                button(p, (side, 3usize), "\u{d7}", false)
                    .tooltip(ui::tooltip("Clear find".into()))
                    .on_click(cx.listener(move |this, _, _, cx| this.clear_find(id, remote, cx))),
            )
        });

    // Remote: the search results, with their folders. Local: the listing, filtered as you type.
    let filtering = !remote && !typed.trim().is_empty();
    let (mut rows, located): (Vec<&Entry>, bool) = match &pane.find {
        Some(f) if remote => (f.rows.iter().flatten().collect(), true),
        _ if filtering => (pane.entries.iter().filter(|e| search::local_match(e, &typed)).collect(), false),
        _ => (pane.entries.iter().collect(), false),
    };
    let (sort_by, descending) = pane.sort;
    files::sort_view(&mut rows, sort_by, descending);
    let status: Option<(String, bool)> = match &pane.find {
        Some(f) if remote && f.rows.is_none() => Some(("Searching\u{2026}".into(), false)),
        Some(f) if remote => f.note.clone().or_else(|| rows.is_empty().then(|| ("No matches.".into(), false))),
        _ if filtering && rows.iter().all(|e| e.name == "..") => Some(("No matches in this folder.".into(), false)),
        _ => None,
    };

    // Remote rows add permissions and owner.
    let cols = |name: gpui::AnyElement, size: gpui::AnyElement, modified: gpui::AnyElement, extra: Option<(gpui::AnyElement, gpui::AnyElement)>| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .child(div().flex_1().min_w_0().child(name))
            .child(div().w(px(72.)).flex_none().flex().justify_end().child(size))
            .child(div().w(px(110.)).flex_none().child(modified))
            .when_some(extra, |d, (perm, owner)| {
                d.child(div().w(px(84.)).flex_none().child(perm)).child(div().w(px(88.)).flex_none().min_w_0().truncate().child(owner))
            })
    };
    // A click on a head sorts by it; again turns it around. The sorted one shows its direction.
    let head = |by: files::SortBy, label: &'static str| {
        let on = sort_by == by;
        div()
            .id((if remote { "remote-sort" } else { "local-sort" }, by as usize))
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .when(on, |d| d.text_color(rgb(p.text)))
            .hover(|h| h.text_color(rgb(p.text)))
            .child(label)
            .when(on, |d| d.child(if descending { "\u{2193}" } else { "\u{2191}" }))
            .on_click(cx.listener(move |this, _, _, cx| this.sort_pane(id, remote, by, cx)))
            .into_any_element()
    };
    let column_heads = cols(
        head(files::SortBy::Name, "Name"),
        head(files::SortBy::Size, "Size"),
        head(files::SortBy::Modified, "Modified"),
        unix.then(|| (head(files::SortBy::Permissions, "Permissions"), head(files::SortBy::Owner, "Owner"))),
    )
    .py_1()
    .text_xs()
    .text_color(rgb(p.muted))
    .border_b_1()
    .border_color(rgb(p.border));

    let body = if remote && tab.lost && tab.reconnecting {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .px_6()
            .children(progress.map(|row| div().w(px(380.)).max_w_full().child(row)))
            .into_any_element()
    } else if remote && tab.lost {
        // The listing is gone with the session: one message, and the one way on.
        // After a failed Reconnect the same place says why it failed instead.
        let why = tab.reconnect_error.as_deref().map(crate::domain::ssh::connect::explain);
        let (title, lead, hint, action) = match &why {
            Some(w) => ("Couldn't reconnect", w.reason, w.hint, "Try again"),
            None => (
                "Connection lost",
                "The server stopped answering.",
                "Transfers to or from it were stopped. Your local files are untouched.",
                "Reconnect",
            ),
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px_6()
            .child(
                div()
                    .max_w(px(340.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(8.)).rounded_full().bg(rgb(p.danger)))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title)),
                    )
                    .child(div().mt_3().text_sm().child(lead))
                    .child(div().mt_1().text_sm().text_color(rgb(p.muted)).child(hint))
                    .child(div().mt_5().child(button(p, ("reconnect", id as usize), action, true).on_click(cx.listener(
                        move |this, _, window, cx| this.reconnect_files(id, window, cx),
                    )))),
            )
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
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_file_menu(id, remote, None, event.position, window, cx)
                }),
            )
            .children(status.map(|(msg, err)| div().px_2().py_1().text_color(rgb(if err { p.danger } else { p.muted })).child(msg)))
            .children(rows.into_iter().enumerate().map(|(ix, e)| {
                let selected = pane.selected.contains(&e.path);
                let icon = gpui::img(crate::ui::icons::file_icon(&e.name, e.is_dir)).size(px(16.)).flex_none();
                let name = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon)
                    // Capped only when the folder it was found in follows it.
                    .child(div().min_w_0().truncate().when(located, |d| d.flex_none().max_w(relative(0.6))).child(e.name.clone()))
                    .when(located, |d| {
                        d.child(div().min_w_0().truncate().text_xs().text_color(rgb(p.muted)).child(files::parent_remote(&e.path)))
                    });
                let entry = e.clone();
                let menu_entry = e.clone();
                // A selected row drags the whole selection.
                let paths = if selected { pane.selected.clone() } else { vec![e.path.clone()] };
                let preview = if paths.len() == 1 { e.name.clone() } else { format!("{} items", paths.len()) };
                let dragged = DraggedEntries { tab: id, remote, paths };
                cols(
                    name.into_any_element(),
                    files::size_label(e).into_any_element(),
                    files::date_label(e.modified, now).into_any_element(),
                    unix.then(|| {
                        (
                            e.mode.map(files::perm_text).unwrap_or_default().into_any_element(),
                            e.owner.clone().unwrap_or_default().into_any_element(),
                        )
                    }),
                )
                .id((if remote { "remote-row" } else { "local-row" }, ix))
                .py(px(3.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(p.selected)))
                .when(!selected, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
                .when(e.name != "..", |d| {
                    d.on_drag(dragged, move |_, _, _, cx| cx.new(|_| DragPreview(preview.clone())))
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        // The pane's own right-click (empty space) must not run too.
                        cx.stop_propagation();
                        this.open_file_menu(id, remote, Some(menu_entry.clone()), event.position, window, cx);
                    }),
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 && entry.is_dir {
                        return this.load_pane(id, remote, entry.path.clone(), window, cx);
                    }
                    if event.click_count() == 2 {
                        return this.open_file(id, remote, entry.clone(), None, false, window, cx);
                    }
                    // Enter then opens the row, not whatever text field had the keys.
                    window.focus(&this.files_focus);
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
        .child(find_box)
        .when(!(remote && tab.lost), |d| d.child(column_heads))
        .child(body)
}
