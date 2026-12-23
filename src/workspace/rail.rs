//! The navigation rail: the SSH module (Profiles, Terminals, Files), a
//! divider, then Extensions, where tools such as Kubernetes or Kibana are
//! added, never as fields on an SSH profile.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{Context, Focusable, div, img, prelude::*, px, rgb};

use crate::ui::icons::{Glyph, glyph, svg_tinted};

use super::{TITLE, View, Workspace};

impl Workspace {
    pub(super) fn rail(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let (profiles_view, terminals) = (self.view == View::Profiles, self.view == View::Terminals);
        ui::rail(p)
            .child(
                ui::rail_item(p, "rail-profiles", Icon::List, TITLE, profiles_view, true)
                    // Reselecting the active view toggles its side panel.
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.view == View::Profiles {
                            this.panel_collapsed = !this.panel_collapsed;
                            cx.notify();
                        } else {
                            this.show_profiles(window, cx);
                        }
                    })),
            )
            .child(
                ui::rail_item(
                    p,
                    "rail-terminals",
                    Icon::Terminal,
                    if self.sessions.is_empty() {
                        "Terminals (none open)"
                    } else {
                        "Terminals"
                    },
                    terminals,
                    !self.sessions.is_empty(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.view == View::Terminals {
                        this.panel_collapsed = !this.panel_collapsed;
                        cx.notify();
                    } else {
                        this.show_terminals(window, cx);
                    }
                })),
            )
            .child(
                ui::rail_item(p, "rail-files", Icon::Cable, "Files", self.view == View::Files, !self.files.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.show_files(cx))),
            )
            .child(glyph_rail_item(p, "rail-tunnels", Glyph::SyncAlt, "Tunnels", self.view == View::Tunnels).on_click(cx.listener(|this, _, _, cx| this.show_tunnels(cx))))
            // Tools added to Portix, apart from SSH: each view of a switched-on extension, then Extensions.
            .child(div().mx_3().my_2().h(px(1.)).bg(rgb(p.border)))
            .children(self.extension_rail_items(p, cx))
            .child(glyph_rail_item(p, "rail-extensions", Glyph::Extension, "Extensions", self.view == View::Extensions).children(update_badge(p, self.extensions.updates())).on_click(cx.listener(
                |this, _, _, cx| {
                    if this.view == View::Extensions {
                        this.panel_collapsed = !this.panel_collapsed;
                        cx.notify();
                    } else {
                        this.show_extensions(cx);
                    }
                },
            )))
    }
}

impl Workspace {
    /// The open terminals, focused; nothing while none is open.
    pub(crate) fn show_terminals(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.get(self.active_session) {
            self.view = View::Terminals;
            window.focus(&s.view.focus_handle(cx));
            cx.notify();
        }
    }

    /// The open file tabs; nothing while none is open.
    pub(crate) fn show_files(&mut self, cx: &mut Context<Self>) {
        if !self.files.is_empty() {
            self.view = View::Files;
            cx.notify();
        }
    }

    /// Closes the terminal or file tab in front, in those views.
    pub(crate) fn close_front_tab(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        match self.view {
            View::Terminals => self.close_session(self.active_session, window, cx),
            View::Files => self.close_files_tab(self.active_files, window, cx),
            _ => {}
        }
    }
}

impl Workspace {
    fn extension_rail_items(&self, p: &'static Palette, cx: &mut Context<Self>) -> Vec<gpui::Stateful<gpui::Div>> {
        let current = self.extensions.pages.current.as_ref().filter(|_| self.view == View::ExtensionView);
        let mut items = Vec::new();
        for i in self.extensions.installed.iter().filter(|i| i.enabled) {
            for v in &i.manifest.views {
                let key = (i.manifest.id.clone(), v.id.clone());
                let selected = current == Some(&key);
                let id: &'static str = Box::leak(format!("rail-ext-{}-{}", key.0, key.1).into_boxed_str());
                let label: &'static str = Box::leak(v.label.clone().into_boxed_str());
                // The extension's own icon, or a generic one when it brought none.
                let icon = i.icons.get(&v.id).cloned();
                let image = move |color: u32| match &icon {
                    Some(bytes) => svg_tinted(bytes, color),
                    None => glyph(Glyph::Extension, color),
                };
                items.push(image_rail_item(p, id, &image, label, selected).on_click(cx.listener(move |this, _, _, cx| this.show_extension_view(key.clone(), cx))));
            }
        }
        items
    }
}

/// The number of extension updates on the Extensions item's corner, none at 0.
fn update_badge(p: &'static Palette, n: usize) -> Option<gpui::Div> {
    (n > 0).then(|| {
        div()
            .absolute()
            .top(px(6.))
            .right(px(6.))
            .min_w(px(16.))
            .h(px(16.))
            .px(px(4.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(p.accent))
            .border_2()
            .border_color(rgb(p.surface_dark))
            .text_color(rgb(p.bg))
            .text_size(px(10.))
            .font_weight(gpui::FontWeight::BOLD)
            .child(if n > 9 { "9+".to_owned() } else { n.to_string() })
    })
}

/// `ui::rail_item` for a Material glyph, which portix-ui's own icons lack.
/// Same size, marker and focus ring.
fn glyph_rail_item(p: &'static Palette, id: &'static str, icon: Glyph, label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
    image_rail_item(p, id, &move |color| glyph(icon, color), label, selected)
}

/// A rail item drawn from any image, in the color the item's state asks for.
fn image_rail_item(p: &'static Palette, id: &'static str, icon: &dyn Fn(u32) -> std::sync::Arc<gpui::Image>, label: &'static str, selected: bool) -> gpui::Stateful<gpui::Div> {
    let card = p.surface_dark;
    div()
        .id(id)
        .relative()
        .size(px(ui::RAIL_WIDTH))
        .flex()
        .items_center()
        .justify_center()
        .tab_index(0)
        .cursor_pointer()
        .rounded(px(8.))
        .border_2()
        .border_color(gpui::transparent_black())
        .focus(|s| s.border_color(rgb(p.accent)))
        .tooltip(ui::tooltip(label.into()))
        .when(selected, |item| item.child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(rgb(p.accent))))
        .child(
            div()
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .hover(move |h| h.bg(rgb(card)))
                .child(img(icon(if selected { p.text } else { p.muted })).size(px(22.))),
        )
}
