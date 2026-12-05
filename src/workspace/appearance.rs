//! How Portix looks: dark, light, or as the OS is set. Asked once on first
//! start, before the tours; View → Appearance… asks again. Saved in settings.

use portix_ui::{self as ui, Appearance, DARK, LIGHT, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, KeyDownEvent, Window, div, prelude::*, px, rgb};

use super::Workspace;
use crate::infra::settings;

/// Its id among the tours already shown: it shows once, like them.
pub(super) const SEEN_ID: &str = "appearance";

const CHOICES: [(Appearance, &str, &str); 3] = [
    (Appearance::Dark, "Dark", "dark"),
    (Appearance::Light, "Light", "light"),
    (Appearance::System, "System", "system"),
];

/// The saved choice; anything else, or nothing, is dark.
pub fn saved(text: Option<&str>) -> Appearance {
    CHOICES.iter().find(|c| Some(c.2) == text).map_or(Appearance::Dark, |c| c.0)
}

/// The dialog is 560 wide with 24 padding and two 16 gaps: three cards of 160,
/// each preview inside a 2px border.
const CARD: f32 = 160.;
const PREVIEW: f32 = CARD - 4.;

/// A window of Portix the size of a thumbnail, in `p`'s colors.
fn mini(p: &'static Palette) -> gpui::Div {
    let bar = |w: f32, c: u32| div().h(px(4.)).w(px(w)).rounded(px(2.)).bg(rgb(c));
    let card = || div().flex_1().h(px(30.)).rounded(px(4.)).bg(rgb(p.surface_card)).p_1().flex().flex_col().gap_1().child(bar(28., p.muted)).child(bar(18., p.border));
    div()
        .flex_none()
        .w(px(PREVIEW))
        .h(px(96.))
        .flex()
        .flex_col()
        .bg(rgb(p.bg))
        .child(div().h(px(12.)).flex_none().border_b_1().border_color(rgb(p.border)).bg(rgb(p.surface_dark)))
        .child(
            div()
                .flex_1()
                .flex()
                .child(div().w(px(10.)).border_r_1().border_color(rgb(p.border)).bg(rgb(p.surface_dark)))
                .child(div().w(px(34.)).p_1().flex().flex_col().gap_1().border_r_1().border_color(rgb(p.border)).bg(rgb(p.surface)).child(bar(22., p.accent)).child(bar(18., p.muted)).child(bar(20., p.muted)))
                .child(div().flex_1().p_1().flex().flex_col().gap_1().child(div().flex().gap_1().child(card()).child(card())).child(div().flex().gap_1().child(card()).child(card()))),
        )
}

impl Workspace {
    /// Uses `a` now, in every window, and saves it.
    fn choose_appearance(&mut self, a: Appearance, window: &mut Window, cx: &mut Context<Self>) {
        ui::set_appearance(a);
        let name = CHOICES.iter().find(|c| c.0 == a).map_or("dark", |c| c.2);
        if let Err(e) = settings::set(&settings::path(&self.store), settings::APPEARANCE, name) {
            self.open_error = Some(("Appearance not saved".into(), e));
        }
        window.refresh();
        cx.notify();
    }

    pub(super) fn open_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance_open = true;
        window.focus(&self.appearance_focus);
        cx.notify();
    }

    fn close_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance_open = false;
        let _ = self.tours_seen.mark(SEEN_ID);
        window.focus(&self.root_focus);
        cx.notify();
    }

    pub(super) fn appearance_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.appearance_open {
            return None;
        }
        let chosen = ui::appearance();
        let choice = |(a, name, _): (Appearance, &'static str, &'static str), cx: &mut Context<Self>| {
            let on = a == chosen;
            let preview = match a {
                Appearance::Dark => mini(&DARK),
                Appearance::Light => mini(&LIGHT),
                // One window, its left half dark and its right half light: whichever the OS is set to.
                Appearance::System => {
                    let half = || div().w(px(PREVIEW / 2.)).flex_none().flex().overflow_hidden();
                    div().flex().child(half().child(mini(&DARK))).child(half().justify_end().child(mini(&LIGHT)))
                }
            };
            div()
                .id(name)
                .w(px(CARD))
                .flex_none()
                .flex()
                .flex_col()
                .gap_2()
                .cursor_pointer()
                .child(
                    div()
                        .flex()
                        .overflow_hidden()
                        .rounded(px(8.))
                        .border_2()
                        .border_color(rgb(if on { p.accent } else { p.border }))
                        .child(preview),
                )
                .child(div().text_sm().text_center().text_color(rgb(if on { p.text } else { p.muted })).when(on, |d| d.font_weight(FontWeight::SEMIBOLD)).child(name))
                .on_click(cx.listener(move |this, _, window, cx| this.choose_appearance(a, window, cx)))
        };
        let cards: Vec<_> = CHOICES.into_iter().map(|c| choice(c, cx)).collect();
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .track_focus(&self.appearance_focus)
                .key_context("Tour")
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    let at = CHOICES.iter().position(|c| c.0 == ui::appearance()).unwrap_or(0);
                    match e.keystroke.key.as_str() {
                        "left" => this.choose_appearance(CHOICES[(at + 2) % 3].0, window, cx),
                        "right" => this.choose_appearance(CHOICES[(at + 1) % 3].0, window, cx),
                        "enter" | "escape" => this.close_appearance(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .flex()
                .items_center()
                .justify_center()
                .bg(ui::alpha(0x000000, 0.6))
                .child(
                    div()
                        .w(px(560.))
                        .p_6()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.surface))
                        .text_color(rgb(p.text))
                        .shadow_lg()
                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("Choose how Portix looks"))
                        .child(div().text_sm().text_color(rgb(p.muted)).child("You can change it any time from View \u{2192} Appearance. The terminal keeps its own theme."))
                        .child(div().flex().gap_4().children(cards))
                        .child(
                            div().flex().justify_end().child(
                                crate::ui::form_widgets::button(p, "appearance-continue", "Continue", true)
                                    .on_click(cx.listener(|this, _, window, cx| this.close_appearance(window, cx))),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_unless_saved_otherwise() {
        assert_eq!(saved(None), Appearance::Dark);
        assert_eq!(saved(Some("light")), Appearance::Light);
        assert_eq!(saved(Some("system")), Appearance::System);
        assert_eq!(saved(Some("purple")), Appearance::Dark);
    }
}
