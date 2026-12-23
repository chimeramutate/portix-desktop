//! The note a failed connect leaves in the corner, with the other notes: what
//! happened in plain words, what to check, the error as reported, and Try
//! again / Edit profile. It floats, so the grid or terminal under it stays put.

use portix_ui::{Palette, gpui};
use gpui::{AnyElement, Context, div, img, prelude::*, px, rgb};

use crate::domain::ssh::connect::explain;
use crate::features::ssh::profiles::panel::Target;
use crate::ui::form_widgets::{button, small_button};
use crate::ui::icons::{Glyph, glyph};
use crate::workspace::toast::{close_button, note};
use crate::workspace::{Workspace, profile_for};

impl Workspace {
    pub(crate) fn connect_failed_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let f = self.connect_failed.as_ref().filter(|f| f.origin == self.view)?;
        let why = explain(&f.detail);
        let (id, kind) = (f.profile_id.clone(), f.kind);
        let edit_id = id.clone();
        let close = close_button(p, "connect-failed-close").on_click(cx.listener(|this, _, _, cx| {
            this.connect_failed = None;
            cx.notify();
        }));
        let detail = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().child(why.reason))
            .child(div().text_xs().text_color(rgb(p.muted)).child(why.hint))
            // The error as reported, for a search or a bug report.
            .child(div().mt_1().px_2().py_1().rounded(px(4.)).bg(rgb(p.surface_dark)).text_xs().font_family(crate::ui::MONO).text_color(rgb(p.muted)).child(f.detail.clone()))
            .into_any_element();
        let actions = div()
            .pt_2()
            .flex()
            .gap_2()
            .child(button(p, "connect-retry", "Try again", true).h(px(28.)).on_click(cx.listener(move |this, _, window, cx| {
                match profile_for(&id, &this.profiles).cloned() {
                    Some(profile) => this.connect_profile_as(profile, kind, window, cx),
                    None => {
                        this.connect_failed = None;
                        this.open_error = Some(("Cannot try again".into(), "The profile no longer exists.".into()));
                        cx.notify();
                    }
                }
            })))
            .child(small_button(p, "connect-edit", "Edit profile").h(px(28.)).on_click(cx.listener(move |this, _, window, cx| {
                this.connect_failed = None;
                this.show_profiles(window, cx);
                this.request_target(Target::Edit(edit_id.clone()), window, cx);
            })))
            .into_any_element();
        let icon = img(glyph(Glyph::Close, p.danger)).size(px(18.)).flex_none().into_any_element();
        Some(note(p, icon, format!("Couldn't connect to {}", f.name), detail, Some(actions), close))
    }
}
