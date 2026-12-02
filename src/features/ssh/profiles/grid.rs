//! The Profiles view: group list and the profile card grid.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, Window, div, img, prelude::*, px, rgb};

use crate::app::actions::{Down, EditProfile, Left, NewProfile, Open, Right, Up};
use crate::ui::form_widgets::{profile_color, small_button};
use crate::ui::icons::os_logo;
use crate::domain::ssh::profiles::{Profile, endpoint_label};
use crate::features::ssh::session;
use super::card_menu::more_button;
use crate::workspace::{Workspace, title};

/// Flutter's ProfileOsIcon: the OS logo on a card tile, or the colored server icon.
fn profile_icon(p: &Palette, asset: &str, color: u32, size: f32) -> gpui::AnyElement {
    match os_logo(asset) {
        Some(logo) => div()
            .size(px(size))
            .flex_none()
            .p(px(size * 0.16))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface_card))
            .child(img(logo).size_full())
            .into_any_element(),
        None => ui::server_icon(color, size).into_any_element(),
    }
}

impl Workspace {
    pub(crate) fn visible(&self) -> Vec<&Profile> {
        self.profiles
            .iter()
            .filter(|p| self.group.as_ref().is_none_or(|g| &p.group == g))
            .collect()
    }

    /// Groups in first-seen order, with their profile counts.
    pub(crate) fn groups(&self) -> Vec<(String, usize)> {
        let mut groups: Vec<(String, usize)> = Vec::new();
        for profile in &self.profiles {
            match groups.iter_mut().find(|(g, _)| *g == profile.group) {
                Some((_, n)) => *n += 1,
                None => groups.push((profile.group.clone(), 1)),
            }
        }
        groups
    }

    pub(crate) fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.visible().len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, n as isize - 1) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    pub(crate) fn set_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        self.group = group;
        self.selected = 0;
        cx.notify();
    }

    pub(crate) fn side_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let tile = |id: usize, icon, label: String, count, group: Option<String>, cx: &mut Context<Self>| {
            let selected = self.group == group;
            ui::side_panel_tile(p, ("group", id), icon, label, Some(count), selected)
                .on_click(cx.listener(move |this, _, _, cx| this.set_group(group.clone(), cx)))
        };
        ui::side_panel(p, title()).child(
            div()
                .flex()
                .flex_col()
                .child(tile(0, Icon::Server, "All profiles".into(), self.profiles.len(), None, cx))
                .children(self.groups().into_iter().enumerate().map(|(ix, (group, count))| {
                    tile(ix + 1, Icon::Folder, group.clone(), count, Some(group), cx)
                })),
        )
    }

    pub(crate) fn grid(&self, p: &'static Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(err) = &self.load_error {
            return ui::message(
                p,
                format!("Could not read {}", self.store.display()),
                format!("{err}. Fix or move the file, then reopen Portix."),
            )
            .into_any_element();
        }
        let visible = self.visible();
        if visible.is_empty() {
            return div()
                .key_context("ProfileGrid")
                .track_focus(&self.grid_focus)
                .on_action(cx.listener(|this, _: &NewProfile, window, cx| this.request_panel(None, window, cx)))
                .size_full()
                .child(ui::message(
                    p,
                    "No SSH profiles yet",
                    format!("Profiles saved to {} show up here.", self.store.display()),
                ))
                .into_any_element();
        }

        let focused = self.grid_focus.is_focused(window);
        div()
            .id("profile-grid")
            .key_context("ProfileGrid")
            .track_focus(&self.grid_focus)
            .on_action(cx.listener(|this, _: &Left, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-(this.cols as isize), cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(this.cols as isize, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.open_selected(window, cx)))
            .on_action(cx.listener(|this, _: &NewProfile, window, cx| this.request_panel(None, window, cx)))
            .on_action(cx.listener(|this, _: &EditProfile, window, cx| {
                let id = this.visible().get(this.selected).map(|p| p.id.clone());
                if id.is_some() {
                    this.request_panel(id, window, cx);
                }
            }))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_4()
            .grid()
            .grid_cols(self.cols as u16)
            .gap_3()
            .content_start()
            .children(visible.into_iter().enumerate().map(|(ix, profile)| {
                let selected = ix == self.selected;
                // The card being edited shows the draft.
                let live = self.panel.as_ref().filter(|pl| pl.editing.as_ref() == Some(&profile.id)).map(|pl| pl.current(cx));
                let (name, group, color) = match &live {
                    Some(d) => (d.name.clone(), if d.group.is_empty() { "Production".into() } else { d.group.clone() }, d.color.clone()),
                    None => (profile.name.clone(), profile.group.clone(), profile.color.clone()),
                };
                let id = profile.id.clone();
                let endpoint = match &live {
                    Some(d) => endpoint_label(&d.username, &d.host, d.port.trim().parse().ok()),
                    None => endpoint_label(&profile.username, &profile.host, profile.port),
                };
                let via = profile
                    .jump_profile_id
                    .as_ref()
                    .and_then(|j| self.profiles.iter().find(|x| &x.id == j))
                    .map(|j| format!("via {}", j.name));
                let tags = profile.tags.iter().take(2).map(|t| ui::pill(p.muted, format!("#{t}")));
                let (ssh_id, sftp_id, menu_id, right_id) = (id.clone(), id.clone(), id.clone(), id.clone());
                ui::card(p, ("profile", ix), selected)
                    .h(px(104.))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .p_3()
                    // Keyboard focus thickens the selected card's accent border.
                    .when(selected && focused, |c| c.border_2().p(px(11.)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(profile_icon(p, &profile.os_icon_asset, profile_color(p, &color), 32.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(name))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family("Menlo")
                                            .text_xs()
                                            .text_color(rgb(p.muted))
                                            .child(match &via {
                                                Some(v) => format!("{endpoint}  {v}"),
                                                None => endpoint,
                                            }),
                                    ),
                            )
                            .child(more_button(p, ix).on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_card_menu(menu_id.clone(), e.position(), window, cx);
                            }))),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .gap_1()
                                    .overflow_hidden()
                                    .child(ui::pill(p.muted, group))
                                    .children(tags),
                            )
                            .child(small_button(p, ("sftp", ix), "Files").tooltip(ui::tooltip("Open the file browser".into())).on_click(
                                cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(profile) = this.profiles.iter().find(|p| p.id == sftp_id).cloned() {
                                        let kind = session::ConnectKind::Sftp { reconnect: None, from: None };
                                        this.connect_profile_as(profile, kind, window, cx);
                                    }
                                }),
                            ))
                            .child(small_button(p, ("ssh", ix), "Terminal").tooltip(ui::tooltip("Open a terminal (Enter)".into())).on_click(
                                cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(profile) = this.profiles.iter().find(|p| p.id == ssh_id).cloned() {
                                        this.connect_profile(profile, window, cx);
                                    }
                                }),
                            )),
                    )
                    .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        this.open_card_menu(right_id.clone(), e.position, window, cx);
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        window.focus(&this.grid_focus);
                        // Double-click connects the saved profile, panel or not.
                        if event.click_count() == 2 {
                            if let Some(profile) = this.profiles.iter().find(|p| p.id == id).cloned() {
                                this.connect_profile(profile, window, cx);
                            }
                        } else if this.panel.is_some() {
                            this.request_panel(Some(id.clone()), window, cx);
                        } else {
                            this.selected = ix;
                        }
                        cx.notify();
                    }))
            }))
            .children(self.card_menu_view(p, cx))
            .into_any_element()
    }
}
