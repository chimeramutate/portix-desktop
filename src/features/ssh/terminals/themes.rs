//! Terminal color schemes, as in the Flutter app: a picker of the presets,
//! each card drawn in its own colors. The choice applies to every terminal
//! and is saved in settings.json.

use portix_terminal::portix::theme::{PRESETS, Theme};
use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, Focusable, MouseButton, MouseMoveEvent, Window, div, prelude::*, px, relative, rgb};

use crate::app::actions::DialogCancel;
use crate::infra::settings;
use crate::ui::form_widgets::INPUT_BORDER;
use crate::ui::icons::{Glyph, glyph};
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

    /// Colors every terminal with `theme`; nothing is saved.
    pub(crate) fn apply_terminal_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.theme = theme;
        for s in &self.sessions {
            s.view.update(cx, |v, cx| v.set_theme(theme, cx));
        }
        cx.notify();
    }

    /// The user's choice: applied, saved, and remembered for when an
    /// extension that has it loads later.
    fn set_terminal_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.apply_terminal_theme(theme, cx);
        self.wanted_theme = theme.name.to_owned();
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
            .child(gpui::img(glyph(Glyph::Palette, p.muted)).size(px(16.)))
            .on_click(cx.listener(|this, _, window, cx| this.open_theme_picker(window, cx)))
            .into_any_element()
    }

    /// Over the whole window while open; a click outside or Escape closes it.
    pub(crate) fn theme_picker(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.theme_picker {
            return None;
        }
        // Dark and light apart: a light theme is a different decision, not one more card.
        // Built-in themes first, then those switched-on extensions add; ids keep cards apart.
        let all: Vec<(usize, Theme)> = PRESETS.iter().copied().chain(self.extensions.themes.iter().copied()).enumerate().collect();
        let builtin = PRESETS.len();
        let group = |title: &'static str, keep: &dyn Fn(usize, &Theme) -> bool, cx: &mut Context<Self>| {
            let cards = all
                .iter()
                .filter(|(i, t)| keep(*i, t))
                .map(|&(i, t)| card(i, &t, t.name == self.theme.name, p).on_click(cx.listener(move |this, _, _, cx| this.set_terminal_theme(t, cx))))
                .collect::<Vec<_>>();
            (!cards.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(title))
                    .child(div().flex().flex_wrap().gap_3().children(cards))
            })
        };
        let dark = group("Dark", &|i, t| i < builtin && !t.is_light(), cx);
        let light = group("Light", &|i, t| i < builtin && t.is_light(), cx);
        let from_extensions = group("From extensions", &|i, _| i >= builtin, cx);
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
            .max_h(relative(0.88))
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Terminal theme"))
                    .child(div().flex_1().text_sm().text_color(rgb(p.muted)).child(self.theme.name))
                    .child(close),
            )
            .child(self.opacity_row(p, cx))
            .child(div().h(px(1.)).flex_none().bg(rgb(p.border)))
            .child(div().id("theme-grid").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap_4().children(dark).children(light).children(from_extensions));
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
        .p(px(9.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(8.))
        .cursor_pointer()
        .bg(rgb(t.background))
        .text_color(rgb(t.foreground))
        // Always 2 px, so choosing a theme never shifts the grid.
        .border_2()
        .border_color(rgb(if selected { p.accent } else { p.border }))
        .when(!selected, |d| d.hover(|h| h.border_color(rgb(INPUT_BORDER))))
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
