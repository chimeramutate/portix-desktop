//! Help ▸ Keyboard Shortcuts (⌘/ or Ctrl+/): every key Portix answers to, read
//! from the key bindings themselves so the list never says a key that does not work.

use portix_ui::{Palette, gpui};
use gpui::{Action, AnyElement, App, ClickEvent, Context, FontWeight, Window, div, prelude::*, px, rgb};

use super::{Workspace, app_menu::key_caps};
use crate::app::actions::*;
use crate::ui::form_widgets::button;

/// One key cap, as the profiles start page and this list draw them.
pub(crate) fn key_cap(p: &Palette, key: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .min_w(px(22.))
        .h(px(22.))
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.surface_card))
        .text_xs()
        .text_color(rgb(p.muted))
        .child(key.into())
}

/// A labelled action, one row of the list.
type Row = (&'static str, Box<dyn Action>);

fn groups() -> Vec<(&'static str, Vec<Row>)> {
    vec![
        (
            "General",
            vec![
                ("Keyboard shortcuts", Box::new(ShowShortcuts)),
                ("Settings", Box::new(ShowSettings)),
                ("Zoom in", Box::new(UiZoomIn)),
                ("Zoom out", Box::new(UiZoomOut)),
                ("Actual size", Box::new(UiZoomReset)),
                ("Full screen", Box::new(ToggleFullScreen)),
                ("Quit", Box::new(Quit)),
            ],
        ),
        (
            "Go to",
            vec![
                ("Profiles", Box::new(GoProfiles)),
                ("Terminals", Box::new(GoTerminals)),
                ("Files", Box::new(GoFiles)),
                ("Tunnels", Box::new(GoTunnels)),
                ("Extensions", Box::new(GoExtensions)),
            ],
        ),
        (
            "Profiles",
            vec![
                ("New SSH server", Box::new(NewProfile)),
                ("New S3 storage", Box::new(NewS3)),
                ("New WebDAV connection", Box::new(NewWebDav)),
                ("Import profiles\u{2026}", Box::new(ImportProfiles)),
                ("Connect to the selected profile", Box::new(Open)),
                ("Edit the selected profile", Box::new(EditProfile)),
                ("Delete the selected profile", Box::new(DeleteProfile)),
            ],
        ),
        (
            "Terminals and files",
            vec![
                ("Close tab", Box::new(CloseTab)),
                ("Find", Box::new(Find)),
                ("Type in every terminal", Box::new(Broadcast)),
                ("Larger terminal text", Box::new(ZoomIn)),
                ("Smaller terminal text", Box::new(ZoomOut)),
                ("Terminal text as set", Box::new(ZoomReset)),
            ],
        ),
    ]
}

/// The rows of one group: label and key caps, leaving out actions with no key here.
fn rows(list: &[Row], cx: &App) -> Vec<(&'static str, Vec<String>)> {
    list.iter().map(|(label, a)| (*label, key_caps(a.as_ref(), cx))).filter(|(_, k)| !k.is_empty()).collect()
}

impl Workspace {
    pub(crate) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts.is_none() {
            self.shortcuts = Some(window.focused(cx));
            window.focus(&self.shortcuts_focus);
            cx.notify();
        }
    }

    fn close_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(back) = self.shortcuts.take() {
            window.focus(back.as_ref().unwrap_or(&self.root_focus));
            cx.notify();
        }
    }

    pub(crate) fn shortcuts_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.shortcuts.as_ref()?;
        let group = |(title, list): (&'static str, Vec<Row>)| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(p.muted)).child(title.to_uppercase()))
                .children(rows(&list, cx).into_iter().map(|(label, keys)| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .min_h(px(26.))
                        .text_sm()
                        .child(label)
                        .child(div().flex().gap_1().children(keys.into_iter().map(|k| key_cap(p, k))))
                }))
        };
        // Two columns, so the whole list fits without scrolling.
        let mut all = groups().into_iter();
        let mut column = |n: usize| div().flex_1().min_w_0().flex().flex_col().gap_4().children(all.by_ref().take(n).map(group).collect::<Vec<_>>());
        let (left, right) = (column(2), column(2));
        let body = div().flex().gap_8().child(left).child(right).into_any_element();
        let close = button(p, "shortcuts-close", "Close", false).on_click(cx.listener(|this, _: &ClickEvent, w, cx| this.close_shortcuts(w, cx)));
        Some(
            div()
                .key_context("Dialog")
                .track_focus(&self.shortcuts_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, w, cx| this.close_shortcuts(w, cx)))
                .on_action(cx.listener(|this, _: &DialogConfirm, w, cx| this.close_shortcuts(w, cx)))
                // ⌘/ again closes it, as it opened it.
                .on_action(cx.listener(|this, _: &ShowShortcuts, w, cx| this.close_shortcuts(w, cx)))
                .absolute()
                .inset_0()
                .child(crate::ui::dialogs::overlay_wide(p, 760., "Keyboard shortcuts", [body], [close]))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every listed action has a key, so no row drops out of the list unseen.
    #[test]
    fn every_listed_action_has_a_key() {
        let all = bindings();
        for (group, list) in groups() {
            for (label, a) in &list {
                assert!(all.iter().any(|b| b.action().partial_eq(a.as_ref())), "{group}: {label} has no key");
            }
        }
    }
}
