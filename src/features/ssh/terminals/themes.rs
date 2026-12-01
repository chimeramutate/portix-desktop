//! Terminal color schemes, as in the Flutter app: a picker of the presets,
//! each card drawn in its own colors. The choice applies to every terminal
//! and is saved in settings.json.

use portix_terminal::portix::theme::{PRESETS, Theme};
use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, Focusable, MouseButton, MouseMoveEvent, Window, div, prelude::*, px, rgb};

use crate::app::actions::DialogCancel;
use crate::infra::settings;
use crate::ui::icons::palette_icon;
use crate::workspace::Workspace;

impl Workspace {
    pub(crate) fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_picker = true;
        window.focus(&self.dialog_focus);
        cx.notify();
    }

    fn close_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.theme_picker = false;
        if let Some(s) = self.sessions.get(self.active_session) {
            window.focus(&s.view.focus_handle(cx));
        }
        cx.notify();
    }

    fn set_terminal_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        for s in &self.sessions {
            s.view.update(cx, |v, cx| v.set_theme(theme, cx));
        }
        if let Err(e) = settings::set(&settings::path(&self.store), settings::TERMINAL_THEME, theme.name) {
            self.open_error = Some(("Theme not saved".into(), e));
        }
        cx.notify();
    }

    /// The footer button that opens the picker.
    pub(crate) fn theme_button(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("terminal-theme")
            .tab_index(0)
            .p(px(3.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|h| h.bg(rgb(p.surface_dark)))
            .focus(|f| f.bg(rgb(p.surface_dark)))
            .tooltip(ui::tooltip(format!("Terminal theme: {}", self.theme.name).into()))
            .child(gpui::img(palette_icon(p.muted)).size(px(16.)))
            .on_click(cx.listener(|this, _, window, cx| this.open_theme_picker(window, cx)))
            .into_any_element()
    }

    /// Over the whole window while open; a click outside or Escape closes it.
    pub(crate) fn theme_picker(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.theme_picker {
            return None;
        }
        let cards = PRESETS.iter().enumerate().map(|(i, t)| {
            let t = *t;
            card(i, &t, t.name == self.theme.name, p).on_click(cx.listener(move |this, _, _, cx| this.set_terminal_theme(t, cx)))
        }).collect::<Vec<_>>();
        let close = div()
            .id("theme-close")
            .px_2()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(rgb(p.muted))
            .hover(|h| h.bg(rgb(p.surface_dark)))
            .tooltip(ui::tooltip("Close (Esc)".into()))
            .child("\u{d7}")
            .on_click(cx.listener(|this, _, window, cx| this.close_theme_picker(window, cx)));
        let sheet = div()
            .id("theme-sheet")
            .w(px(760.))
            .max_h(px(620.))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_color(rgb(p.text))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex().items_center().child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Terminal theme")).child(close))
            .child(self.opacity_row(p, cx))
            .child(div().id("theme-grid").overflow_y_scroll().flex().flex_wrap().gap_3().children(cards));
        Some(
            div()
                .id("theme-overlay")
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.close_theme_picker(window, cx)))
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(ui::alpha(0x000000, 0.5))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_theme_picker(window, cx)))
                // An opacity drag follows the mouse anywhere and is saved when it ends.
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                    if this.slider.dragging {
                        this.slide_to(e.position.x, false, window, cx);
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| {
                    if std::mem::take(&mut this.slider.dragging) {
                        this.set_terminal_opacity(this.opacity, true, window, cx);
                    }
                }))
                .child(sheet)
                .into_any_element(),
        )
    }
}

/// A preset drawn in its own colors: a prompt, a listing, and its eight base colors.
fn card(i: usize, t: &Theme, selected: bool, p: &Palette) -> gpui::Stateful<gpui::Div> {
    let c = |ix: usize| rgb(t.ansi[ix]);
    let line = || div().flex().gap_1();
    div()
        .id(("theme", i))
        .tab_index(0)
        .w(px(228.))
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(rgb(t.background))
        .text_color(rgb(t.foreground))
        .border_color(rgb(if selected { p.accent } else { p.border }))
        .when(selected, |d| d.border_2())
        .when(!selected, |d| d.border_1())
        .focus(|f| f.border_color(rgb(p.accent)))
        .child(
            div()
                .flex()
                .items_center()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().flex_1().truncate().child(t.name))
                .when(selected, |d| d.child(div().text_color(c(2)).child("\u{2713}"))),
        )
        .child(
            div()
                .font_family("Menlo")
                .text_xs()
                .flex()
                .flex_col()
                .child(div().flex().child(div().text_color(c(2)).child("deploy@web-1")).child(":~$ ls"))
                .child(line().child(div().text_color(c(4)).child("logs/")).child(div().text_color(c(2)).child("run.sh")).child("app.py"))
                .child(line().child(div().text_color(c(1)).child("error")).child(div().text_color(c(3)).child("warn")).child(div().text_color(c(5)).child("note")).child(div().text_color(c(6)).child("info"))),
        )
        .child(div().flex().gap_1().children((0..8).map(|ix| div().size(px(12.)).rounded(px(3.)).bg(c(ix)))))
}
