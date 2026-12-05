//! Tab in a pane's path box completes the folder name, as a shell does; when
//! several folders fit, they are listed under the box to pick from.

use super::*;
use crate::domain::sftp::complete;
use gpui::deferred;

/// The folders listed under a path box after a Tab that fit more than one.
pub struct Suggest {
    /// The typed text up to its last separator; a pick is appended to it.
    head: String,
    items: Vec<String>,
    /// Highlighted by Tab, the arrow keys or the mouse.
    sel: Option<usize>,
    /// The box's text when the list was made; once the user types, the list is stale.
    text: String,
    /// Keeps the highlighted row in view as Tab and the arrows move it.
    scroll: gpui::ScrollHandle,
}

/// Rows shown before the list scrolls.
const VISIBLE: usize = 8;
const ROW: f32 = 28.;

impl Workspace {
    /// Tab: completes as far as the folders agree. With a list already up for
    /// this text, moves the highlight down it instead.
    pub(super) fn complete_path(&mut self, tab: u64, remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let sftp_id = t.sftp_id.clone();
        let pane = if remote { &mut t.remote } else { &mut t.local };
        let typed = pane.path_input.read(cx).text();
        if let Some(s) = pane.suggest.as_mut().filter(|s| s.text == typed) {
            let ix = s.sel.map_or(0, |i| (i + 1) % s.items.len());
            s.sel = Some(ix);
            s.scroll.scroll_to_item(ix);
            cx.notify();
            return;
        }
        let (head, name) = complete::split(&typed, remote);
        let (head, name) = (head.to_owned(), name.to_owned());
        let folder = complete::folder(&head, &pane.dir);
        let pane_dir = pane.dir.clone();
        pane.suggest = None;
        pane.suggest_seq += 1;
        let seq = pane.suggest_seq;
        let task = if remote {
            // A relative folder is taken from the pane's, not the server's home.
            let folder = if folder.starts_with(['/', '~']) { folder } else { format!("{}/{folder}", pane_dir.trim_end_matches('/')) };
            runtime().spawn(async move {
                let path = sftp::sftp_resolve(sftp_id.clone(), folder).await?;
                let list = sftp::sftp_list(sftp_id, path).await?;
                anyhow::Ok(list.into_iter().map(Entry::from).filter(|e| e.is_dir).map(|e| e.name).collect::<Vec<_>>())
            })
        } else {
            runtime().spawn_blocking(move || {
                let home = crate::infra::ssh::backend::home().unwrap_or_default();
                let list = local_fs::list_local(&local_target(&folder, &pane_dir, &home))?;
                anyhow::Ok(list.into_iter().filter(|e| e.is_dir).map(|e| e.name).collect::<Vec<_>>())
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            // An unreadable folder completes nothing, as in a shell.
            let names = task.await.ok().and_then(Result::ok).unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                let Some(pane) = this.pane_mut(tab, remote).filter(|p| p.suggest_seq == seq) else { return };
                // Typed on while the folder was read: that text wins.
                if pane.path_input.read(cx).text() != typed {
                    return;
                }
                let items = complete::candidates(names.iter().map(String::as_str), &name);
                let text = complete::completed(&head, &name, &items);
                if text != typed {
                    pane.path_input.update(cx, |i, cx| {
                        i.set_text(&text);
                        cx.notify();
                    });
                }
                pane.suggest = (items.len() > 1).then_some(Suggest { head, items, sel: None, text, scroll: gpui::ScrollHandle::new() });
                cx.notify();
            });
        })
        .detach();
    }

    /// Up and Down move the highlight while a list is up.
    pub(super) fn step_suggest(&mut self, tab: u64, remote: bool, by: isize, cx: &mut Context<Self>) {
        let Some(pane) = self.pane_mut(tab, remote) else { return };
        let typed = pane.path_input.read(cx).text();
        if let Some(s) = pane.suggest.as_mut().filter(|s| s.text == typed) {
            let n = s.items.len() as isize;
            let ix = match s.sel {
                None if by < 0 => n - 1,
                None => 0,
                Some(i) => (i as isize + by).rem_euclid(n),
            } as usize;
            s.sel = Some(ix);
            s.scroll.scroll_to_item(ix);
            cx.notify();
        }
    }

    /// Enter on a highlighted folder: opens it. Returns false when nothing is highlighted.
    pub(super) fn pick_suggest(&mut self, tab: u64, remote: bool, ix: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pane) = self.pane_mut(tab, remote) else { return false };
        let typed = pane.path_input.read(cx).text();
        let Some(s) = pane.suggest.take_if(|s| s.text == typed) else {
            pane.suggest = None;
            return false;
        };
        let Some(name) = ix.or(s.sel).and_then(|i| s.items.get(i)) else {
            pane.suggest = Some(s);
            return false;
        };
        let path = format!("{}{name}", s.head);
        self.load_pane(tab, remote, path, window, cx);
        true
    }

    pub(super) fn close_suggest(&mut self, tab: u64, remote: bool, cx: &mut Context<Self>) {
        if let Some(pane) = self.pane_mut(tab, remote) {
            pane.suggest = None;
            cx.notify();
        }
    }
}

/// The list under the box, as wide as it and over the files; none once the
/// text has moved on. Each folder shows its icon, with the part already typed
/// in the accent color.
pub(super) fn suggest_view(pane: &Pane, tab: u64, remote: bool, p: &'static Palette, cx: &mut Context<Workspace>) -> Option<gpui::AnyElement> {
    let s = pane.suggest.as_ref().filter(|s| s.text == pane.path_input.read(cx).text())?;
    let side = if remote { "remote" } else { "local" };
    // What the folders share, as already written in the box.
    let typed = s.text[s.head.len()..].chars().count();
    let rows = s.items.iter().enumerate().map(|(ix, name)| {
        let cut = name.char_indices().nth(typed).map_or(name.len(), |(i, _)| i);
        let on = s.sel == Some(ix);
        div()
            .id((side, 100 + ix))
            .h(px(ROW))
            .px_2()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .rounded(px(5.))
            .cursor_pointer()
            .when(on, |d| d.bg(rgb(p.selected)))
            .when(!on, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
            .child(gpui::img(crate::ui::icons::file_icon(name, true)).size(px(16.)).flex_none())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(gpui::StyledText::new(name.clone()).with_highlights([(
                        0..cut,
                        gpui::HighlightStyle { color: Some(gpui::rgb(p.accent).into()), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() },
                    )])),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.pick_suggest(tab, remote, Some(ix), window, cx);
            }))
    });
    let key = |k: &'static str, what: &'static str| {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().px(px(4.)).rounded(px(3.)).border_1().border_color(rgb(p.border)).text_color(rgb(p.text)).child(k))
            .child(what)
    };
    let footer = div()
        .flex()
        .items_center()
        .gap_3()
        .px_2()
        .py(px(5.))
        .border_t_1()
        .border_color(rgb(p.border))
        .text_xs()
        .text_color(rgb(p.muted))
        .child(div().flex_1().child(format!("{} folders", s.items.len())))
        .child(key("Tab", "next"))
        .child(key("\u{21b5}", "open"))
        .child(key("Esc", "close"));
    let list = div()
        .id((side, 99usize))
        .occlude()
        .on_mouse_down_out(cx.listener(move |this, _: &MouseDownEvent, _, cx| this.close_suggest(tab, remote, cx)))
        .absolute()
        .top(px(40.))
        .left_0()
        .right_0()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.surface))
        .text_sm()
        .text_color(rgb(p.text))
        // Floats over the file list, so it needs an edge to read as on top.
        .shadow_lg()
        .child(
            div()
                .id((side, 98usize))
                .track_scroll(&s.scroll)
                .max_h(px(ROW * VISIBLE as f32 + 8.))
                .overflow_y_scroll()
                .p_1()
                .flex()
                .flex_col()
                .children(rows),
        )
        .child(footer);
    Some(deferred(list).with_priority(1).into_any_element())
}
