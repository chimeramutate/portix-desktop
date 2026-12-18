//! Terminal color schemes, as in the Flutter app: a picker of the presets,
//! each card drawn in its own colors. The choice applies to every terminal
//! and is saved in settings.json.

use portix_terminal::portix::theme::{PRESETS, Theme};
use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, Focusable, MouseButton, MouseMoveEvent, Window, div, prelude::*, px, relative, rgb};

use crate::app::actions::DialogCancel;
use crate::infra::settings;
use crate::ui::form_widgets::checkbox;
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

    fn set_option_as_meta(&mut self, on: bool, cx: &mut Context<Self>) {
        self.option_as_meta = on;
        for s in &self.sessions {
            s.view.update(cx, |v, _| v.set_option_as_meta(on));
        }
        if let Err(e) = settings::set(&settings::path(&self.store), settings::OPTION_AS_META, if on { "true" } else { "false" }) {
            self.open_error = Some(("Setting not saved".into(), e));
        }
        cx.notify();
    }

    fn set_log_colors(&mut self, on: bool, cx: &mut Context<Self>) {
        self.log_colors = on;
        for s in &self.sessions {
            s.view.update(cx, |v, cx| v.set_log_colors(on, cx));
        }
        if let Err(e) = settings::set(&settings::path(&self.store), settings::LOG_COLORS, if on { "true" } else { "false" }) {
            self.open_error = Some(("Setting not saved".into(), e));
        }
        cx.notify();
    }

    fn log_colors_row(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = cx.entity();
        let on = self.log_colors;
        checkbox(p, "log-colors", "Color log levels", on, move |_, cx| ws.update(cx, |this, cx| this.set_log_colors(!on, cx)))
            .tooltip(ui::tooltip("ERROR, WARN, INFO and DEBUG in theme colors, in less, tail and vi too".into()))
    }

    /// macOS: whether Option is Meta for the shell (Alt+B, Alt+F, Meta in
    /// Emacs and Vim) or types the characters it composes.
    fn option_meta_row(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = cx.entity();
        let on = self.option_as_meta;
        checkbox(p, "option-as-meta", "Use Option as Meta key", on, move |_, cx| {
            ws.update(cx, |this, cx| this.set_option_as_meta(!on, cx))
        })
        .tooltip(ui::tooltip("Option+B sends Esc B to the shell instead of typing \u{222b}".into()))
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

    /// A popover rising from the footer button at the bottom right; a click
    /// outside or Escape closes it.
    pub(crate) fn theme_picker(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.theme_picker {
            return None;
        }
        // Dark and light apart: a light theme is a different decision, not one more row.
        // Built-in themes first, then those switched-on extensions add; ids keep rows apart.
        let all: Vec<(usize, Theme)> = PRESETS.iter().copied().chain(self.extensions.themes.iter().copied()).enumerate().collect();
        let builtin = PRESETS.len();
        let group = |title: &'static str, keep: &dyn Fn(usize, &Theme) -> bool, cx: &mut Context<Self>| {
            let rows = all
                .iter()
                .filter(|(i, t)| keep(*i, t))
                .map(|&(i, t)| row(i, &t, t.name == self.theme.name, p).on_click(cx.listener(move |this, _, _, cx| this.set_terminal_theme(t, cx))))
                .collect::<Vec<_>>();
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .child(div().px_2().pt_2().pb_1().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(title))
                    .children(rows)
            })
        };
        let dark = group("Dark", &|i, t| i < builtin && !t.is_light(), cx);
        let light = group("Light", &|i, t| i < builtin && t.is_light(), cx);
        let from_extensions = group("From extensions", &|i, _| i >= builtin, cx);
        let close = div()
            .id("theme-close")
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(rgb(p.muted))
            .hover(|h| h.bg(rgb(p.surface_dark)).text_color(rgb(p.text)))
            .tooltip(ui::tooltip("Close (Esc)".into()))
            .child("\u{d7}")
            .on_click(cx.listener(|this, _, window, cx| this.close_theme_picker(window, cx)));
        let popover = div()
            .id("theme-popover")
            .absolute()
            // Just above the footer, its right edge over the palette button.
            .right(px(8.))
            .bottom(px(36.))
            .w(px(300.))
            .max_h(relative(0.7))
            .flex()
            .flex_col()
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
                    .pl_3()
                    .pr_2()
                    .pt_2()
                    .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child("Terminal theme"))
                    .child(close),
            )
            .child(div().px_3().py_2().child(self.opacity_row(p, cx)))
            .child(div().px_3().pb_2().child(self.log_colors_row(p, cx)))
            .when(cfg!(target_os = "macos"), |d| d.child(div().px_3().pb_2().child(self.option_meta_row(p, cx))))
            .child(div().h(px(1.)).flex_none().bg(rgb(p.border)))
            .child(div().id("theme-list").flex_1().min_h_0().overflow_y_scroll().p_1().flex().flex_col().children(dark).children(light).children(from_extensions));
        Some(
            div()
                .id("theme-overlay")
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.close_theme_picker(window, cx)))
                .absolute()
                .inset_0()
                .occlude()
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
                .child(popover)
                .into_any_element(),
        )
    }
}

/// One theme as a row: a chip in its own background with its colors, its name, and a check when chosen.
fn row(i: usize, t: &Theme, selected: bool, p: &Palette) -> gpui::Stateful<gpui::Div> {
    let chip = div()
        .flex_none()
        .w(px(58.))
        .h(px(20.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_between()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(t.background))
        // Red, green, yellow, blue, magenta, cyan: what a listing and a log show most.
        .children((1..7).map(|ix| div().size(px(6.)).rounded_full().bg(rgb(t.ansi[ix]))));
    div()
        .id(("theme", i))
        .tab_index(0)
        .h(px(32.))
        .px_2()
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .rounded(px(6.))
        .cursor_pointer()
        .text_sm()
        .when(selected, |d| d.bg(rgb(p.selected)))
        .when(!selected, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
        .focus(|f| f.bg(rgb(p.selected)))
        .child(chip)
        .child(div().flex_1().min_w_0().truncate().child(t.name))
        .when(selected, |d| d.child(div().text_color(rgb(p.accent)).font_weight(FontWeight::SEMIBOLD).child("\u{2713}")))
}
