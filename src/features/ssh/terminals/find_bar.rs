//! Find bar and zoom for the active terminal session.

use portix_terminal::portix::view::{FindStatus, TerminalView};
use portix_ui::{Palette, gpui};
use gpui::{Context, Entity, Focusable, Subscription, div, prelude::*, px, rgb};

use crate::ui::form_widgets::button;
use crate::ui::text_input::TextInput;
use crate::app::actions::{Find, FindClose, FindNext, FindPrev, ZoomIn, ZoomOut, ZoomReset};
use crate::workspace::{TermSession, Workspace};

pub struct FindBar {
    pub input: Entity<TextInput>,
    pub status: FindStatus,
    /// Last query sent to the terminal, so focus-only notifies do not re-search.
    last: String,
    _observe: Subscription,
    /// Output and resizes refresh the view's matches; mirrors its status here.
    _observe_view: Subscription,
}

pub fn status_label(s: FindStatus) -> String {
    format!("{} of {}", s.current, s.total)
}

impl Workspace {
    fn session(&self) -> Option<&TermSession> {
        self.sessions.get(self.active_session)
    }

    fn zoom(&mut self, cx: &mut Context<Self>, next: impl Fn(f32, f32) -> f32) {
        if let Some(s) = self.session() {
            let profile = s.profile_font;
            s.view.update(cx, |v, cx| {
                let size = next(v.font_size(), profile);
                v.set_font_size(size, cx)
            });
        }
    }

    fn open_find(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.get_mut(self.active_session) else { return };
        if s.find.is_none() {
            let input = cx.new(|cx| TextInput::new(false, cx));
            // Sessions are looked up by entity: closing a tab shifts indices.
            let observe = cx.observe(&input, |this, input, cx| this.query_changed(&input, cx));
            let observe_view = cx.observe(&s.view, |this, view, cx| this.sync_status(&view, cx));
            s.find = Some(FindBar {
                input,
                status: FindStatus::default(),
                last: String::new(),
                _observe: observe,
                _observe_view: observe_view,
            });
        }
        if let Some(f) = &s.find {
            window.focus(&f.input.focus_handle(cx));
        }
        cx.notify();
    }

    fn query_changed(&mut self, input: &Entity<TextInput>, cx: &mut Context<Self>) {
        let found = self.sessions.iter_mut().find(|s| s.find.as_ref().is_some_and(|f| &f.input == input));
        let Some(s) = found else { return };
        let Some(bar) = s.find.as_mut() else { return };
        let text = input.read(cx).text();
        if text == bar.last {
            return;
        }
        bar.last = text.clone();
        bar.status = if text.is_empty() {
            s.view.update(cx, |v, cx| v.clear_find(cx));
            FindStatus::default()
        } else {
            s.view.update(cx, |v, cx| v.find(&text, cx))
        };
        cx.notify();
    }

    /// Re-renders the label only when the view's refreshed status differs.
    fn sync_status(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter_mut().find(|s| &s.view == view) else { return };
        let Some(bar) = s.find.as_mut() else { return };
        let status = view.read(cx).find_status();
        if status != bar.status {
            bar.status = status;
            cx.notify();
        }
    }

    fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.get_mut(self.active_session) else { return };
        let Some(bar) = s.find.as_mut() else { return };
        bar.status =
            s.view.update(cx, |v, cx| if forward { v.find_next(cx) } else { v.find_prev(cx) });
        cx.notify();
    }

    fn close_find(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.get_mut(self.active_session) else { return };
        if let Some(bar) = s.find.take() {
            bar.input.update(cx, |i, _| i.clear());
            s.view.update(cx, |v, cx| v.clear_find(cx));
            window.focus(&s.view.focus_handle(cx));
            cx.notify();
        }
    }
}

/// The active terminal with its find bar above it.
pub fn terminal(
    s: &TermSession,
    p: &Palette,
    footer: &crate::features::ssh::terminals::footer::Footer,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .key_context("Terminal")
        .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
        .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(cx, |cur, _| cur + 1.)))
        .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(cx, |cur, _| cur - 1.)))
        .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom(cx, |_, profile| profile)))
        .children(s.find.as_ref().map(|f| bar(f, p, cx)))
        .child(div().flex_1().min_h_0().child(s.view.clone()))
        .child(crate::features::ssh::terminals::footer::footer(footer, p))
        .into_any_element()
}

fn bar(f: &FindBar, p: &Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    let empty = f.input.read(cx).is_empty();
    div()
        .key_context("FindBar")
        .on_action(cx.listener(|this, _: &FindNext, _, cx| this.find_step(true, cx)))
        .on_action(cx.listener(|this, _: &FindPrev, _, cx| this.find_step(false, cx)))
        .on_action(cx.listener(|this, _: &FindClose, window, cx| this.close_find(window, cx)))
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(rgb(p.border))
        .child(
            // The placeholder is drawn over the empty input and has no hitbox,
            // so clicks reach the input.
            div().relative().w(px(260.)).child(f.input.clone()).when(empty, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .px_2()
                        .py(px(7.))
                        .text_sm()
                        .text_color(rgb(p.muted))
                        .child("Find in terminal"),
                )
            }),
        )
        .child(div().text_sm().text_color(rgb(p.muted)).child(status_label(f.status)))
        .child(
            button(p, "find-prev", "Up", false)
                .on_click(cx.listener(|this, _, _, cx| this.find_step(false, cx))),
        )
        .child(
            button(p, "find-next", "Down", false)
                .on_click(cx.listener(|this, _, _, cx| this.find_step(true, cx))),
        )
        .child(
            button(p, "find-close", "Close", false)
                .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_label_formats() {
        assert_eq!(status_label(FindStatus { current: 3, total: 12 }), "3 of 12");
        assert_eq!(status_label(FindStatus { current: 0, total: 0 }), "0 of 0");
    }
}
