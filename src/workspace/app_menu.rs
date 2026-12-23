//! The menus on Linux and Windows, where the system draws no menu bar: the
//! same menus macOS shows in its menu bar, at the left of the top bar.
//! A click or F10 opens one; arrows move, Enter picks, Escape closes.

use portix_ui::{Palette, gpui};
use gpui::{Action, AnyElement, App, Context, KeyDownEvent, MouseButton, MouseDownEvent, OwnedMenuItem, Window, anchored, deferred, div, prelude::*, px, rgb};

use super::Workspace;

/// An action's first key binding as this system writes it: "⇧⌘N" on macOS,
/// "Ctrl+Shift+N" elsewhere; nothing if it has none.
pub(crate) fn keys(action: &dyn Action, cx: &App) -> String {
    key_caps(action, cx).join(if cfg!(target_os = "macos") { "" } else { "+" })
}

/// `keys` one key cap each: ["⇧", "⌘", "N"] or ["Ctrl", "Shift", "N"].
pub(crate) fn key_caps(action: &dyn Action, cx: &App) -> Vec<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let Some(k) = keymap.bindings_for_action(action).next().and_then(|b| b.keystrokes().first().cloned()) else {
        return Vec::new();
    };
    let m = *k.modifiers();
    let mac = cfg!(target_os = "macos");
    let mods = if mac {
        [(m.control, "\u{2303}"), (m.alt, "\u{2325}"), (m.shift, "\u{21e7}"), (m.platform, "\u{2318}")]
    } else {
        [(m.control, "Ctrl"), (m.alt, "Alt"), (m.shift, "Shift"), (m.platform, "Super")]
    };
    let mut caps: Vec<String> = mods.into_iter().filter(|(on, _)| *on).map(|(_, s)| s.to_owned()).collect();
    caps.push(key_name(k.key(), mac));
    caps
}

fn key_name(key: &str, mac: bool) -> String {
    match (key, mac) {
        ("backspace", true) => "\u{232b}".into(),
        ("delete", true) => "\u{2326}".into(),
        ("enter", true) => "\u{21a9}".into(),
        ("escape", _) => "Esc".into(),
        ("backspace", false) => "Backspace".into(),
        ("delete", false) => "Del".into(),
        ("enter", false) => "Enter".into(),
        ("space", _) => "Space".into(),
        _ => {
            let mut c = key.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        }
    }
}

/// The next row an arrow reaches from `from`, past separators, going round.
fn next_row(items: &[OwnedMenuItem], from: Option<usize>, down: bool) -> Option<usize> {
    let rows: Vec<usize> = items.iter().enumerate().filter(|(_, i)| matches!(i, OwnedMenuItem::Action { .. })).map(|(r, _)| r).collect();
    let at = from.and_then(|f| rows.iter().position(|&r| r == f));
    let n = rows.len();
    if n == 0 {
        return None;
    }
    let ix = match (at, down) {
        (None, true) => 0,
        (None, false) => n - 1,
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
    };
    Some(rows[ix])
}

impl Workspace {
    /// Opens menu `ix` with the keys on it; what had focus gets it back on close.
    pub(crate) fn open_app_menu(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_menu.is_none() {
            self.app_menu_return = window.focused(cx);
        }
        self.app_menu = Some(ix);
        self.app_menu_row = None;
        window.focus(&self.app_menu_focus);
        cx.notify();
    }

    fn close_app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.app_menu_row = None;
        if self.app_menu.take().is_some() {
            if let Some(f) = self.app_menu_return.take() {
                window.focus(&f);
            }
            cx.notify();
        }
    }

    fn pick_app_menu_item(&mut self, action: Box<dyn Action>, window: &mut Window, cx: &mut Context<Self>) {
        // Focus goes back first, so Copy and Paste reach what had it.
        self.close_app_menu(window, cx);
        window.dispatch_action(action, cx);
    }

    fn app_menu_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.app_menu else { return };
        let menus = cx.get_menus().unwrap_or_default();
        let Some(menu) = menus.get(open) else { return };
        match e.keystroke.key.as_str() {
            "escape" => self.close_app_menu(window, cx),
            "down" | "up" => {
                self.app_menu_row = next_row(&menu.items, self.app_menu_row, e.keystroke.key == "down");
                cx.notify();
            }
            "left" | "right" => {
                let n = menus.len();
                let ix = if e.keystroke.key == "right" { (open + 1) % n } else { (open + n - 1) % n };
                self.open_app_menu(ix, window, cx);
            }
            "enter" | "space" => {
                if let Some(OwnedMenuItem::Action { action, .. }) = self.app_menu_row.and_then(|r| menu.items.get(r)) {
                    self.pick_app_menu_item(action.boxed_clone(), window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn menu_bar(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let menus = cx.get_menus().unwrap_or_default();
        div()
            .track_focus(&self.app_menu_focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.app_menu_key(e, window, cx)))
            .flex()
            .items_center()
            .h_full()
            .children(menus.into_iter().enumerate().map(|(ix, menu)| {
                let open = self.app_menu == Some(ix);
                div()
                    .id(("app-menu", ix))
                    .relative()
                    .occlude()
                    .px_2()
                    .h(px(26.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .text_sm()
                    .font_weight(gpui::FontWeight::NORMAL)
                    .cursor_pointer()
                    .when(open, |d| d.bg(rgb(p.selected)))
                    .hover(|h| h.bg(rgb(p.selected_soft)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        // A click on the open menu's name closes it; the click outside it closed it already.
                        if this.app_menu_closed.take() != Some(ix) {
                            this.open_app_menu(ix, window, cx);
                        }
                        cx.stop_propagation();
                    }))
                    // With a menu open, the mouse moving over another name opens that one.
                    .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                        if *hovered && this.app_menu.is_some_and(|o| o != ix) {
                            this.open_app_menu(ix, window, cx);
                        }
                    }))
                    .child(menu.name.clone())
                    .when(open, |d| d.child(div().absolute().top_full().left_0().child(self.menu_items(ix, menu.items, p, cx))))
            }))
    }

    fn menu_items(&self, ix: usize, items: Vec<OwnedMenuItem>, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let rows = items.into_iter().enumerate().filter_map(|(row, item)| match item {
            OwnedMenuItem::Separator => Some(div().my_1().h(px(1.)).bg(rgb(p.border)).into_any_element()),
            OwnedMenuItem::Action { name, action, .. } => {
                let shortcut = keys(action.as_ref(), cx);
                Some(
                    div()
                        .id(("app-menu-item", row))
                        .flex()
                        .items_center()
                        .gap_6()
                        .px_2()
                        .h(px(28.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(self.app_menu_row == Some(row), |d| d.bg(rgb(p.selected_soft)))
                        .hover(|h| h.bg(rgb(p.selected_soft)))
                        .child(div().flex_1().child(name))
                        .child(div().text_xs().text_color(rgb(p.muted)).child(shortcut))
                        .on_click(cx.listener(move |this, _, window, cx| this.pick_app_menu_item(action.boxed_clone(), window, cx)))
                        .into_any_element(),
                )
            }
            _ => None,
        });
        let list = div()
            .id(("app-menu-items", ix))
            .occlude()
            .on_mouse_down_out(cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.app_menu_closed = this.app_menu;
                this.close_app_menu(window, cx);
            }))
            .min_w(px(220.))
            .mt_1()
            .p_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_sm()
            .text_color(rgb(p.text))
            .shadow_md()
            .children(rows);
        deferred(anchored().snap_to_window_with_margin(px(8.)).child(list)).with_priority(1).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portix_ui::gpui::{OsAction, SharedString};

    #[test]
    fn arrows_skip_separators_and_go_round() {
        let item = || OwnedMenuItem::Action { name: SharedString::from("x").into(), action: Box::new(crate::app::actions::Quit), os_action: None::<OsAction> };
        let items = vec![item(), OwnedMenuItem::Separator, item()];
        assert_eq!(next_row(&items, None, true), Some(0));
        assert_eq!(next_row(&items, None, false), Some(2));
        assert_eq!(next_row(&items, Some(0), true), Some(2));
        assert_eq!(next_row(&items, Some(2), true), Some(0));
        assert_eq!(next_row(&items, Some(0), false), Some(2));
        assert_eq!(next_row(&[OwnedMenuItem::Separator], None, true), None);
    }
}
