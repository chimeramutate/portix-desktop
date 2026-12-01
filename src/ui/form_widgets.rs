//! Stateless builders for the profile form, styled like `dialogs.rs`.
//! The caller owns all state (selection, dropdown open flag).

use portix_ui::{Palette, gpui};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, SharedString, Stateful, Window, div, prelude::*, px, rgb,
    transparent_black,
};

/// Profile colors label profiles; they are never used for interaction.
pub fn profile_color(p: &Palette, name: &str) -> u32 {
    match name {
        "cyan" => p.cyan,
        "blue" => p.muted,
        "pink" => p.danger,
        "amber" => p.amber,
        _ => p.green,
    }
}

const COLORS: [&str; 5] = ["green", "cyan", "blue", "pink", "amber"];

pub fn section(p: &Palette, title: &str, subtitle: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(rgb(p.text)).child(title.to_owned()))
        .child(div().text_xs().text_color(rgb(p.muted)).child(subtitle.to_owned()))
}

pub fn field(p: &Palette, label: &str, input: AnyElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().text_color(rgb(p.muted)).child(label.to_owned()))
        .child(input)
}

pub fn segmented(
    p: &Palette,
    id: &str,
    options: &[&str],
    selected: usize,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_pick = std::rc::Rc::new(on_pick);
    let id = SharedString::from(id.to_owned());
    let items = options.iter().enumerate().map(|(ix, &label)| {
        let on_pick = on_pick.clone();
        let on = ix == selected;
        div()
            .id((id.clone(), ix))
            .tab_index(0)
            .px_3()
            .py(px(6.))
            .cursor_pointer()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .when(on, |b| b.bg(rgb(p.accent)).text_color(rgb(p.bg)))
            .when(!on, |b| b.text_color(rgb(p.text)))
            // A ring, not a fill, so the selected segment stays visible under focus.
            .border_1()
            .border_color(transparent_black())
            .focus(|f| f.border_color(rgb(p.text)))
            .child(label.to_owned())
            .on_click(move |_: &ClickEvent, w, cx| on_pick(ix, w, cx))
    });
    div()
        .id(id.clone())
        .flex()
        .overflow_hidden()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(p.border))
        .children(items)
}

pub fn button(p: &Palette, id: impl Into<ElementId>, label: &str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .px_3()
        .py(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .border_color(rgb(if primary { p.accent } else { p.border }))
        .when(primary, |b| b.bg(rgb(p.accent)).text_color(rgb(p.bg)))
        .focus(|f| f.border_color(rgb(p.text)))
        .child(label.to_owned())
}

pub fn checkbox(
    p: &Palette,
    id: &str,
    label: &str,
    checked: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id.to_owned()))
        .tab_index(0)
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(6.))
        .cursor_pointer()
        .text_sm()
        .text_color(rgb(p.text))
        .focus(|f| f.bg(rgb(p.surface_dark)))
        .child(
            div()
                .size(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(if checked { p.accent } else { p.border }))
                .when(checked, |b| b.bg(rgb(p.accent)).text_color(rgb(p.bg)).text_xs().child("\u{2713}")),
        )
        .child(label.to_owned())
        .on_click(move |_: &ClickEvent, w, cx| on_toggle(w, cx))
}

pub fn swatches(p: &Palette, selected: &str, on_pick: impl Fn(&'static str, &mut Window, &mut App) + 'static) -> Div {
    let on_pick = std::rc::Rc::new(on_pick);
    let items = COLORS.into_iter().map(|name| {
        let on_pick = on_pick.clone();
        div()
            .id(SharedString::from(format!("swatch-{name}")))
            .tab_index(0)
            .size(px(24.))
            .rounded_full()
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(profile_color(p, name)))
            // Selection is the check mark; the border is focus only.
            .border_2()
            .border_color(rgb(p.surface))
            .focus(|f| f.border_color(rgb(p.text)))
            .when(name == selected, |s| s.text_xs().text_color(rgb(p.bg)).child("\u{2713}"))
            .on_click(move |_: &ClickEvent, w, cx| on_pick(name, w, cx))
    });
    div().flex().gap_2().children(items)
}

pub fn chip(
    p: &Palette,
    id: impl Into<ElementId>,
    label: &str,
    on_remove: Option<Box<dyn Fn(&mut Window, &mut App)>>,
) -> Stateful<Div> {
    let id = id.into();
    let chip = div()
        .id(id.clone())
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.))
        .rounded_full()
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.surface_dark))
        .text_xs()
        .text_color(rgb(p.text))
        .child(label.to_owned());
    match on_remove {
        Some(f) => chip.child(
            div()
                .id((id, "remove"))
                .tab_index(0)
                .cursor_pointer()
                .text_color(rgb(p.muted))
                .focus(|s| s.text_color(rgb(p.text)))
                .child("\u{00D7}")
                .on_click(move |_: &ClickEvent, w, cx| f(w, cx)),
        ),
        None => chip,
    }
}

/// A button showing `current` that toggles a list of `options` below it.
pub fn dropdown(
    p: &Palette,
    id: &str,
    current: &str,
    open: bool,
    options: Vec<String>,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_pick = std::rc::Rc::new(on_pick);
    let id = SharedString::from(id.to_owned());
    let list = options.into_iter().enumerate().map(|(ix, label)| {
        let on_pick = on_pick.clone();
        div()
            .id((id.clone(), ix))
            .tab_index(0)
            .px_3()
            .py(px(6.))
            .cursor_pointer()
            .text_sm()
            .text_color(rgb(p.text))
            .hover(|h| h.bg(rgb(p.selected)))
            .focus(|f| f.bg(rgb(p.selected)))
            .child(label)
            .on_click(move |_: &ClickEvent, w, cx| on_pick(ix, w, cx))
    });
    div()
        .id(id.clone())
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .id(SharedString::from(format!("{id}-button")))
                .tab_index(0)
                .flex()
                .justify_between()
                .px_3()
                .py(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.border))
                .cursor_pointer()
                .text_sm()
                .text_color(rgb(p.text))
                .focus(|f| f.border_color(rgb(p.text)))
                .child(current.to_owned())
                .child(div().text_color(rgb(p.muted)).child(if open { "\u{25B4}" } else { "\u{25BE}" }))
                .on_click(move |_: &ClickEvent, w, cx| on_toggle(w, cx)),
        )
        .when(open, |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.surface))
                    .children(list),
            )
        })
}
