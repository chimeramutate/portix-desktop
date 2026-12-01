//! The navigation rail: Profiles, Terminals, Files, and the views not ported yet.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{Context, Focusable, prelude::*};

use super::{TITLE, View, Workspace};

/// Views that exist in the Flutter app but not in this build yet: shown on the
/// rail so the layout matches, disabled so they never open an empty screen.
const NOT_PORTED: [(Icon, &str); 3] = [
    (Icon::Computer, "RDP (not in this build yet)"),
    (Icon::Cube, "Kubernetes (not in this build yet)"),
    (Icon::ManageSearch, "Kibana (not in this build yet)"),
];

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
                    if this.sessions.is_empty() {
                        return;
                    }
                    if this.view == View::Terminals {
                        this.panel_collapsed = !this.panel_collapsed;
                    } else {
                        this.view = View::Terminals;
                        window.focus(&this.sessions[this.active_session].view.focus_handle(cx));
                    }
                    cx.notify();
                })),
            )
            .child(
                ui::rail_item(p, "rail-files", Icon::Cable, "Files", self.view == View::Files, !self.files.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.files.is_empty() {
                            this.view = View::Files;
                            cx.notify();
                        }
                    })),
            )
            .children(NOT_PORTED.iter().enumerate().map(|(ix, (icon, label))| {
                ui::rail_item(p, ("rail", ix), *icon, *label, false, false)
            }))
    }
}
