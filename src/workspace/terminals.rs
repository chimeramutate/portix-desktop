//! The Terminals view's side panel: a row per workspace and per session on its own.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{Context, Focusable, Window, div, prelude::*, px, rgb};

use super::{Workspace, profile_for};
use crate::features::ssh::terminals::split_view::{DraggedSession, drag_session};
use crate::features::ssh::terminals::typing::lock;
use crate::features::ssh::session;
use crate::app::actions::{DialogCancel, DialogConfirm};
use crate::ui::text_input::TextInput;

/// Terminal font size from profiles.json; 0, negative, NaN or huge sizes hang the UI.
pub fn font_size(size: Option<f32>) -> f32 {
    size.filter(|s| s.is_finite()).unwrap_or(13.).clamp(8., 48.)
}

impl Workspace {
    pub(crate) fn close_session(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A fast double click on the close button fires twice for one tab.
        if ix >= self.sessions.len() {
            return;
        }
        let id = self.sessions.remove(ix).ssh_id;
        self.groups.remove(&id);
        lock(&self.typing).remove(&id);
        self.sync_typing();
        session::disconnect(id);
        if self.sessions.is_empty() {
            self.show_profiles(window, cx);
            return;
        }
        if ix < self.active_session {
            self.active_session -= 1;
        }
        self.active_session = self.active_session.min(self.sessions.len() - 1);
        window.focus(&self.sessions[self.active_session].view.focus_handle(cx));
        cx.notify();
    }

    /// An ended session connects again in its own tab and pane.
    pub(crate) fn reconnect_session(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter_mut().find(|s| s.tab == tab) else { return };
        s.reconnect_error = None;
        s.reconnecting = true;
        let s = &*s;
        match profile_for(&s.profile_id, &self.profiles).cloned() {
            Some(profile) => self.connect_profile_as(profile, session::ConnectKind::Terminal { replace: Some(tab) }, window, cx),
            None => {
                self.open_error = Some(("Cannot reconnect".into(), "The profile no longer exists.".into()));
                cx.notify();
            }
        }
    }

    /// Closes every session of workspace `group`.
    fn close_group(&mut self, group: u64, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.groups.get(group).map(|g| g.root.ids().into_iter().map(String::from).collect()).unwrap_or_default();
        for id in ids {
            if let Some(ix) = self.sessions.iter().position(|s| s.ssh_id == id) {
                self.close_session(ix, window, cx);
            }
        }
    }

    /// Edits workspace `group`'s name in its row.
    fn start_rename(&mut self, group: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(label) = self.groups.get(group).map(|g| g.label.clone()) else { return };
        let input = cx.new(|cx| {
            let mut t = TextInput::new(false, cx);
            t.set_text(&label);
            t.select_everything();
            t
        });
        let handle = input.focus_handle(cx);
        window.focus(&handle);
        // Clicking elsewhere keeps the name typed so far.
        let sub = cx.on_focus_out(&handle, window, |this, _, _, cx| this.end_rename(true, cx));
        self.renaming = Some((group, input, sub));
        cx.notify();
    }

    fn end_rename(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some((group, input, _)) = self.renaming.take() else { return };
        if save {
            self.groups.set_label(group, &input.read(cx).text());
        }
        cx.notify();
    }

    fn focus_terminal(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.get(self.active_session) {
            window.focus(&s.view.focus_handle(cx));
        }
    }

    /// One row per workspace (at its first session) and per session on its own.
    pub(super) fn session_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut rows = Vec::new();
        let mut listed = Vec::new();
        for (ix, s) in self.sessions.iter().enumerate() {
            match self.groups.of(&s.ssh_id) {
                Some(g) if listed.contains(&g.id) => {}
                Some(g) => {
                    listed.push(g.id);
                    rows.push(self.group_row(g.id, &g.label, g.root.ids().len(), p, cx));
                }
                None => rows.push(self.session_row(ix, s, p, cx)),
            }
        }
        ui::side_panel(p, "Terminals").child(div().flex().flex_col().children(rows))
    }

    fn group_row(&self, group: u64, label: &str, count: usize, p: &'static Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let selected = self.sessions.get(self.active_session).is_some_and(|s| self.groups.of(&s.ssh_id).is_some_and(|g| g.id == group));
        if let Some((_, input, _)) = self.renaming.as_ref().filter(|(g, ..)| *g == group) {
            return div()
                .key_context("Dialog")
                .mx_2()
                .mb(px(2.))
                .flex()
                .flex_col()
                .on_action(cx.listener(|this, _: &DialogConfirm, window, cx| {
                    this.end_rename(true, cx);
                    this.focus_terminal(window, cx);
                }))
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| {
                    this.end_rename(false, cx);
                    this.focus_terminal(window, cx);
                }))
                .child(input.clone())
                .into_any_element();
        }
        div()
            .flex()
            .items_center()
            .child(
                div().flex_1().min_w_0().child(
                    ui::side_panel_tile(p, ("workspace", group as usize), Icon::Folder, label.to_owned(), Some(count), selected)
                        .tooltip(ui::tooltip("Double-click to rename".into()))
                        .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                            if e.click_count() == 2 {
                                return this.start_rename(group, window, cx);
                            }
                            // Shows the workspace at the pane last focused in it, else its first.
                            let Some(g) = this.groups.get(group) else { return };
                            let in_group = this.sessions.get(this.active_session).is_some_and(|s| g.root.contains(&s.ssh_id));
                            if !in_group {
                                let first = g.root.ids()[0].to_owned();
                                this.active_session = this.sessions.iter().position(|s| s.ssh_id == first).unwrap_or(0);
                            }
                            window.focus(&this.sessions[this.active_session].view.focus_handle(cx));
                            cx.notify();
                        })),
                ),
            )
            .child(
                div()
                    .id(("close-workspace", group as usize))
                    .tab_index(0)
                    .mr_2()
                    .px_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(rgb(p.muted))
                    .hover(|h| h.bg(rgb(p.surface_dark)))
                    .focus(|f| f.bg(rgb(p.surface_dark)))
                    .tooltip(ui::tooltip("Close all its sessions".into()))
                    .child("\u{d7}")
                    .on_click(cx.listener(move |this, _, window, cx| this.close_group(group, window, cx))),
            )
            .into_any_element()
    }

    fn session_row(&self, ix: usize, s: &super::TermSession, p: &'static Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let tile = ui::side_panel_tile(p, ("session", ix), Icon::Terminal, s.name.clone(), None, ix == self.active_session)
            .when(s.ended, |t| {
                t.child(div().flex_1()).child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(p.danger))).tooltip(ui::tooltip("Disconnected".into()))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.active_session = ix;
                window.focus(&this.sessions[ix].view.focus_handle(cx));
                cx.notify();
            }));
        // Dragged onto a pane's edge, it splits that pane.
        let tile = drag_session(tile, DraggedSession { id: s.ssh_id.clone(), name: s.name.clone() });
        div()
            .flex()
            .items_center()
            .child(
                div().flex_1().min_w_0().child(tile),
            )
            .child(
                div()
                    .id(("duplicate", ix))
                    .tab_index(0)
                    .px_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(rgb(p.muted))
                    .hover(|h| h.bg(rgb(p.surface_dark)))
                    .focus(|f| f.bg(rgb(p.surface_dark)))
                    .tooltip(ui::tooltip("Duplicate".into()))
                    .child(gpui::img(crate::ui::icons::glyph(crate::ui::icons::Glyph::Copy, p.muted)).size(px(14.)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // A tab to the left may have closed since this rendered.
                        let Some(s) = this.sessions.get(ix) else { return };
                        match profile_for(&s.profile_id, &this.profiles).cloned() {
                            Some(profile) => this.connect_profile(profile, window, cx),
                            None => {
                                this.open_error = Some((
                                    "Cannot duplicate".into(),
                                    "The profile no longer exists.".into(),
                                ));
                                cx.notify();
                            }
                        }
                    })),
            )
            .child(
                div()
                    .id(("close", ix))
                    .tab_index(0)
                    .mr_2()
                    .px_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(rgb(p.muted))
                    .hover(|h| h.bg(rgb(p.surface_dark)))
                    .focus(|f| f.bg(rgb(p.surface_dark)))
                    .child("\u{d7}")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_session(ix, window, cx)
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ssh::profiles::Profile;

    #[test]
    fn profile_for_finds_by_id() {
        let ps: Vec<Profile> = serde_json::from_str(r#"[{"id":"a","name":"A"},{"id":"b","name":"B"}]"#).unwrap();
        assert_eq!(profile_for("b", &ps).map(|p| p.name.as_str()), Some("B"));
        assert!(profile_for("zz", &ps).is_none());
    }

    #[test]
    fn font_size_is_bounded() {
        for (input, want) in [
            (Some(0.), 8.),
            (Some(-5.), 8.),
            (Some(f32::NAN), 13.),
            (Some(f32::INFINITY), 13.),
            (Some(1000.), 48.),
            (Some(14.), 14.),
            (None, 13.),
        ] {
            assert_eq!(font_size(input), want, "{input:?}");
        }
    }
}
