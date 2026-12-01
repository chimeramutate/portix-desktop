//! The Terminals view's side panel: one row per session, with Duplicate and Close.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{Context, Focusable, Window, div, prelude::*, px, rgb};

use super::{Workspace, profile_for};
use crate::features::ssh::session;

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
        session::disconnect(self.sessions.remove(ix).ssh_id);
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

    pub(super) fn session_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        ui::side_panel(p, "Terminals").child(div().flex().flex_col().children(
            self.sessions.iter().enumerate().map(|(ix, s)| {
                div()
                    .flex()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            ui::side_panel_tile(
                                p,
                                ("session", ix),
                                Icon::Terminal,
                                s.name.clone(),
                                None,
                                ix == self.active_session,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.active_session = ix;
                                window.focus(&this.sessions[ix].view.focus_handle(cx));
                                cx.notify();
                            })),
                        ),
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
                            .child("\u{29c9}")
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
            }),
        ))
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
