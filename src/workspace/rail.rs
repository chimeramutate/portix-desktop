//! The navigation rail: the SSH module (Profiles, Terminals, Files). A later
//! module (RDP, Kubernetes, Elastic) gets its own place below a divider when
//! it is built, never fields on an SSH profile.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{Context, Focusable, prelude::*};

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
    }
}
