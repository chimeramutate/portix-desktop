//! The Profiles view: the group list, and the profiles as gallery cards or list rows.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{Context, MouseButton, Window, div, prelude::*};

use super::item::Layout;
use crate::app::actions::{Down, EditProfile, Left, NewProfile, Open, Right, Up};
use crate::domain::ssh::profiles::Profile;
use crate::workspace::{Workspace, title};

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
        // A click here is outside the profile form: it closes, asking first if changed.
        ui::side_panel(p, title())
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.request_close_panel(window, cx)))
            .child(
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
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.request_close_panel(window, cx)))
                .size_full()
                .child(ui::message(
                    p,
                    "No SSH profiles yet",
                    format!(
                        "Add one with New profile, or bring them in from Portix, ~/.ssh, CSV, PuTTY, MobaXterm or SecureCRT with Import / Export. They are saved to {}.",
                        self.store.display()
                    ),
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
            // Empty grid space is outside the profile form; cards stop this.
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.request_close_panel(window, cx)))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_4()
            .map(|d| match self.layout {
                Layout::Gallery => d.grid().grid_cols(self.cols as u16).gap_3().content_start(),
                Layout::List => d.flex().flex_col().gap_2(),
            })
            .children(visible.into_iter().enumerate().map(|(ix, profile)| {
                let it = self.item(ix, profile, cx);
                match self.layout {
                    Layout::Gallery => self.profile_card(&it, focused, p, cx),
                    Layout::List => self.profile_row(&it, focused, p, cx),
                }
            }))
            .into_any_element()
    }
}
