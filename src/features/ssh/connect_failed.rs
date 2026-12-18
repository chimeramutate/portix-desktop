//! The card a failed connect leaves: what happened in plain words, what to
//! check, the error as reported, and Try again / Edit profile.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px, rgb};

use crate::domain::ssh::connect::explain;
use crate::features::ssh::profiles::panel::Target;
use crate::ui::form_widgets::button;
use crate::workspace::{Workspace, profile_for};

impl Workspace {
    pub(crate) fn connect_failed_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.connect_failed.as_ref().filter(|f| f.origin == self.view)?;
        let why = explain(&f.detail);
        let (id, kind) = (f.profile_id.clone(), f.kind);
        let edit_id = id.clone();
        let close = div()
            .id("connect-failed-close")
            .flex_none()
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(rgb(p.muted))
            .hover(|h| h.bg(rgb(p.surface_dark)).text_color(rgb(p.text)))
            .tooltip(ui::tooltip("Dismiss".into()))
            .child("\u{d7}")
            .on_click(cx.listener(|this, _, _, cx| {
                this.connect_failed = None;
                cx.notify();
            }));
        Some(
            div()
                .m_3()
                .p_4()
                .flex()
                .gap_3()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .text_color(rgb(p.text))
                .child(div().flex_none().mt(px(6.)).size(px(8.)).rounded_full().bg(rgb(p.danger)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("Couldn't connect to {}", f.name)))
                        .child(div().text_sm().child(why.reason))
                        .child(div().text_sm().text_color(rgb(p.muted)).child(why.hint))
                        .children(f.note.clone().map(|n| div().text_sm().child(n)))
                        .child(div().pt_1().text_xs().text_color(rgb(p.muted)).child(format!("Details: {}", f.detail)))
                        .child(
                            div()
                                .pt_3()
                                .flex()
                                .gap_2()
                                .child(button(p, "connect-retry", "Try again", true).on_click(cx.listener(move |this, _, window, cx| {
                                    match profile_for(&id, &this.profiles).cloned() {
                                        Some(profile) => this.connect_profile_as(profile, kind, window, cx),
                                        None => {
                                            this.connect_failed = None;
                                            this.open_error = Some(("Cannot try again".into(), "The profile no longer exists.".into()));
                                            cx.notify();
                                        }
                                    }
                                })))
                                .child(button(p, "connect-edit", "Edit profile", false).on_click(cx.listener(move |this, _, window, cx| {
                                    this.connect_failed = None;
                                    this.show_profiles(window, cx);
                                    this.request_target(Target::Edit(edit_id.clone()), window, cx);
                                }))),
                        ),
                )
                .child(close)
                .into_any_element(),
        )
    }
}
