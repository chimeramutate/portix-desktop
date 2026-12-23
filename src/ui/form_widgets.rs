//! Stateless builders for the profile form, styled like `dialogs.rs`.
//! The caller owns all state (selection, dropdown open flag).

use portix_ui::{self as ui, Palette, gpui};

use crate::ui::icons::{Glyph, glyph};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, MouseButton, MouseDownEvent, SharedString, Stateful, Window, anchored, canvas, deferred, div, prelude::*, px,
    rgb, transparent_black,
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

/// Input and control outlines: 3:1 or more against every surface in both
/// themes (DESIGN.md), where `p.border` is only a divider at 1.35:1.
pub const INPUT_BORDER: u32 = 0x64748B;

pub fn section(p: &Palette, title: &str, subtitle: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(rgb(p.text)).child(title.to_owned()))
        .child(div().pb_1().text_xs().text_color(rgb(p.muted)).child(subtitle.to_owned()))
}

pub fn field(p: &Palette, label: &str, input: AnyElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        // No label, no empty line above the input.
        .when(!label.is_empty(), |d| d.child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(label.to_owned())))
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
            .flex_1()
            .min_w(px(42.))
            .text_center()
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
        .flex_wrap()
        .max_w_full()
        .overflow_hidden()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(INPUT_BORDER))
        .children(items)
}

/// 32 px tall: primary is the one accent fill on a screen, the rest are outlined.
pub fn button(p: &Palette, id: impl Into<ElementId>, label: &str, primary: bool) -> Stateful<Div> {
    button_base(p, id, if primary { Kind::Primary } else { Kind::Outline }).child(label.to_owned())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Primary,
    Outline,
    Danger,
}

/// `button` with a Material glyph before the label, in the label's color.
pub fn icon_button(p: &Palette, id: impl Into<ElementId>, icon: Glyph, label: &str, primary: bool) -> Stateful<Div> {
    let color = if primary { p.bg } else { p.text };
    button_base(p, id, if primary { Kind::Primary } else { Kind::Outline }).gap(px(6.)).pl_2().child(gpui::img(glyph(icon, color)).size(px(16.))).child(label.to_owned())
}

/// gpui allows one hover style per element, so each kind sets its own here and
/// callers never add another.
fn button_base(p: &Palette, id: impl Into<ElementId>, kind: Kind) -> Stateful<Div> {
    let (accent, bg, card, danger) = (p.accent, p.bg, p.surface_card, p.danger);
    div()
        .id(id)
        .tab_index(0)
        .h(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .rounded(px(6.))
        .cursor_pointer()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .border_1()
        .border_color(rgb(if kind == Kind::Primary { p.accent } else { p.border }))
        .map(|b| match kind {
            Kind::Primary => b.bg(rgb(accent)).text_color(rgb(bg)).hover(move |h| h.bg(ui::alpha(accent, 0.85))),
            Kind::Outline => b.text_color(rgb(p.text)).hover(move |h| h.bg(rgb(card))),
            Kind::Danger => b.text_color(rgb(danger)).hover(move |h| h.bg(ui::alpha(danger, 0.12))),
        })
        .focus(|f| f.border_color(rgb(p.text)))
}

/// `icon_button` without the label, square, for a narrow window; the label goes in the tooltip.
pub fn icon_only_button(p: &Palette, id: impl Into<ElementId>, icon: Glyph, primary: bool) -> Stateful<Div> {
    let color = if primary { p.bg } else { p.text };
    button_base(p, id, if primary { Kind::Primary } else { Kind::Outline }).px_0().child(gpui::img(glyph(icon, color)).size(px(16.)))
}

/// Same size as `button`; for actions that destroy something.
pub fn danger_button(p: &Palette, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    let danger = p.danger;
    button_base(p, id, Kind::Danger)
        .gap(px(6.))
        .pl_2()
        .child(gpui::img(glyph(Glyph::Delete, danger)).size(px(16.)))
        .child(label.to_owned())
}

/// 24 px tall, for actions inside a card or a row.
pub fn small_button(p: &Palette, id: impl Into<ElementId>, label: &str) -> Stateful<Div> {
    let card = p.surface_card;
    div()
        .id(id)
        .tab_index(0)
        .h(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .px_2()
        .rounded(px(5.))
        .cursor_pointer()
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(p.text))
        .border_1()
        .border_color(rgb(p.border))
        .hover(move |h| h.bg(rgb(card)))
        .focus(|f| f.border_color(rgb(p.accent)))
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

/// Something that can be added: `+ label`, dashed apart from chosen chips.
/// `on` marks the suggestion that matches the current value.
pub fn suggestion(p: &Palette, id: impl Into<ElementId>, label: &str, on: bool) -> Stateful<Div> {
    let card = p.surface_card;
    div()
        .id(id)
        .tab_index(0)
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(2.))
        .rounded_full()
        .cursor_pointer()
        .border_1()
        .border_dashed()
        .border_color(rgb(if on { p.accent } else { INPUT_BORDER }))
        .text_xs()
        .text_color(rgb(if on { p.text } else { p.muted }))
        .hover(move |h| h.bg(rgb(card)))
        .focus(|f| f.border_color(rgb(p.accent)))
        .when(on, |d| d.child("\u{2713}"))
        .when(!on, |d| d.child("+"))
        .child(label.to_owned())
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
    dropdown_in(p, id, current, open, options, None, on_toggle, on_pick, false, false, &[], None)
}

/// A floating dropdown with a search box at the top of its list, for a
/// long one: `search` is the box and the text typed in it, which keeps only
/// the options containing it (any case).
#[allow(clippy::too_many_arguments)]
pub fn floating_dropdown_search(
    p: &Palette,
    id: &str,
    current: &str,
    open: bool,
    options: Vec<String>,
    search: Option<(AnyElement, String)>,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    compact: bool,
    colors: &[u32],
    foot: Option<AnyElement>,
) -> Stateful<Div> {
    dropdown_in(p, id, current, open, options, search, on_toggle, on_pick, true, compact, colors, foot)
}

/// Each floating dropdown's button width, from its last paint, by id.
fn widths() -> &'static std::sync::Mutex<std::collections::HashMap<SharedString, gpui::Pixels>> {
    static W: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<SharedString, gpui::Pixels>>> = std::sync::OnceLock::new();
    W.get_or_init(Default::default)
}

/// The options holding `query`, any case, with their index in `options`.
/// `["default", "kube-system"]` with `"KUBE"` keeps `(1, "kube-system")`.
pub fn matching_options(options: &[String], query: &str) -> Vec<(usize, String)> {
    let q = query.trim().to_lowercase();
    options.iter().enumerate().filter(|(_, o)| q.is_empty() || o.to_lowercase().contains(&q)).map(|(i, o)| (i, o.clone())).collect()
}

#[allow(clippy::too_many_arguments)]
fn dropdown_in(
    p: &Palette,
    id: &str,
    current: &str,
    open: bool,
    options: Vec<String>,
    search: Option<(AnyElement, String)>,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    floating: bool,
    compact: bool,
    colors: &[u32],
    foot: Option<AnyElement>,
) -> Stateful<Div> {
    // An option's own colour, if it has one, as HTTP methods each do.
    let tint = |ix: usize| colors.get(ix).copied();
    let current_tint = options.iter().position(|o| o == current).and_then(tint);
    let on_pick = std::rc::Rc::new(on_pick);
    let on_toggle = std::rc::Rc::new(on_toggle);
    let id = SharedString::from(id.to_owned());
    let (search, query) = match search {
        Some((input, query)) => (Some(input), query),
        None => (None, String::new()),
    };
    let width = widths().lock().unwrap().get(&id).copied().unwrap_or(px(120.));
    let shown = matching_options(&options, &query);
    // A foot of actions with hints needs room for a hint to read on one line.
    let wide = foot.is_some();
    let none = shown.is_empty();
    let list = shown.into_iter().map(|(ix, label)| {
        let on_pick = on_pick.clone();
        let on = label == current;
        div()
            .id((id.clone(), ix))
            .tab_index(0)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py(px(if compact { 4. } else { 5. }))
            .w_full()
            .rounded(px(4.))
            .cursor_pointer()
            .text_sm()
            .when(compact, |d| d.text_size(px(13.)))
            .text_color(rgb(tint(ix).unwrap_or(if on { p.accent } else { p.text })))
            .hover(|h| h.bg(rgb(p.selected)))
            .focus(|f| f.bg(rgb(p.selected)))
            .child(div().flex_1().w_0().truncate().child(label))
            .when(on, |d| d.child(div().flex_none().child("\u{2713}")))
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
                .min_w_0()
                .overflow_hidden()
                .h(px(if compact { 28. } else { 32. }))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(INPUT_BORDER))
                .bg(rgb(p.surface_dark))
                .cursor_pointer()
                .text_sm()
                .when(compact, |d| d.text_size(px(13.)))
                .text_color(rgb(current_tint.unwrap_or(p.text)))
                .focus(|f| f.border_color(rgb(p.accent)))
                // A long choice is cut with an ellipsis inside the box; the arrow stays.
                .child(div().flex_1().min_w_0().truncate().child(current.to_owned()))
                .child(crate::ui::icons::caret(open, p.muted))
                // Its width, for the list's: the list is laid out apart from it, to stay in the window.
                .when(floating, |d| {
                    let id = id.clone();
                    d.child(canvas(move |b, _, _| widths().lock().unwrap().insert(id.clone(), b.size.width), |_, _, _, _| {}).absolute().size_full())
                })
                .on_click({
                    let on_toggle = on_toggle.clone();
                    move |_: &ClickEvent, w, cx| on_toggle(w, cx)
                }),
        )
        .when(open, |d| {
            // A long list scrolls inside the panel instead of running off the window.
            let items = div().id(SharedString::from(format!("{id}-list"))).w_full().flex().flex_col().p_1().max_h(px(280.)).overflow_y_scroll().children(list).when(none && !(options.is_empty() && foot.is_some()), |d| d.child(div().px_3().py(px(6.)).text_sm().text_color(rgb(p.muted)).child("No match")));
            let panel = div()
                .flex()
                .flex_col()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .overflow_hidden()
                .when_some(search, |d, input| d.child(div().when(compact, |d| d.p_1p5()).when(!compact, |d| d.p_2()).flex().flex_col().border_b_1().border_color(rgb(p.border)).child(input)))
                // With no options, the foot alone: no empty list above it.
                .when(!options.is_empty(), |d| d.child(items))
                .children(foot);
            if floating {
                // Drawn after everything else, so it covers what is below and takes its clicks.
                // Under it, a cover over the whole window: a press anywhere
                // else closes the list, the way a menu does.
                let cover = div()
                    .id(SharedString::from(format!("{id}-cover")))
                    .absolute()
                    .top(px(-10_000.))
                    .left(px(-10_000.))
                    .size(px(30_000.))
                    // Clicks stop here; the wheel still scrolls what is under it, as a sidebar.
                    .block_mouse_except_scroll()
                    .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, w, cx| on_toggle(w, cx));
                d.relative()
                    .child(deferred(cover).with_priority(1))
                    // As wide as the button at least, wider for long options, so a long name reads whole;
                    // moved left as far as needed to stay in the window, as a select at its right edge is.
                    .child(div().absolute().top_full().left_0().child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(panel.when(compact, |d| d.w(width.max(px(240.)))).when(!compact, |d| d.min_w(width).max_w(px(560.))).when(wide, |d| d.w(width.max(px(360.)))).mt_1().occlude().shadow_lg())).with_priority(2)))
            } else {
                d.child(panel)
            }
        })
}
