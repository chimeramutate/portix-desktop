//! The Profiles view: the group list, and the profiles as gallery cards or list rows.

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{ClickEvent, Context, FontWeight, MouseButton, Window, div, prelude::*, px, rgb};

use super::item::Layout;
use crate::app::actions::{DeleteProfile, Down, EditProfile, ImportProfiles, Left, NewProfile, NewS3, NewWebDav, Open, Right, Up};
use crate::workspace::{key_cap, key_caps};
use crate::domain::ssh::profiles::Profile;
use crate::workspace::{Workspace, title};

/// A path under the home folder as `~/…`, as people write it.
fn tilde(path: &std::path::Path) -> String {
    match crate::infra::ssh::backend::home().and_then(|h| path.strip_prefix(h).ok().map(std::path::Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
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

    /// With no profiles yet: what to start with, each a click away, as the API client's start page.
    fn profiles_start(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |ix: usize, label: &'static str, keys: Vec<String>, run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>)| {
            div()
                .id(("profiles-start", ix))
                .tab_index(0)
                .flex()
                .items_center()
                .justify_between()
                .gap_6()
                .w_full()
                .px_2()
                .py_1()
                .min_h(px(30.))
                .rounded(px(5.))
                .cursor_pointer()
                .text_sm()
                .text_color(rgb(p.muted))
                .hover(|d| d.bg(rgb(p.selected)).text_color(rgb(p.text)))
                .focus(|d| d.bg(rgb(p.selected)).text_color(rgb(p.text)))
                .child(label)
                .child(div().flex().gap_1().children(keys.into_iter().map(|k| key_cap(p, k))))
                // The grid closes the form on a press; this one opens it instead.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // The second press of a double click on a dialog's Delete lands here once the
                // dialog is gone; only a press of its own opens anything.
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.click_count() < 2 {
                        run(this, window, cx)
                    }
                }))
        };
        use super::panel::{Target, Type};
        let keys = |a: &dyn gpui::Action| key_caps(a, cx);
        let (ssh, s3, dav, import) = (keys(&NewProfile), keys(&NewS3), keys(&NewWebDav), keys(&ImportProfiles));
        div().size_full().flex().items_center().justify_center().child(
            div()
                .w(px(340.))
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(rgb(p.text)).child("No profiles yet"))
                .child(div().text_sm().text_color(rgb(p.muted)).text_center().child("Add a server or a storage connection, or bring in the ones you have."))
                .child(
                    div()
                        .mt_3()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(row(0, "New SSH server", ssh, |this, w, cx| this.request_target(Target::New(Type::Ssh), w, cx)))
                        .child(row(1, "New S3 storage", s3, |this, w, cx| this.request_target(Target::New(Type::S3), w, cx)))
                        .child(row(2, "New WebDAV connection", dav, |this, w, cx| this.request_target(Target::New(Type::WebDav), w, cx)))
                        .child(row(3, "Import profiles\u{2026}", import, |this, w, cx| this.open_io(super::profile_io::IoDialog::Import, w, cx))),
                )
                .child(
                    div()
                        .mt_3()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .text_center()
                        .child(format!("Import takes Portix, ~/.ssh, CSV, PuTTY, MobaXterm and SecureCRT. Profiles are saved to {}.", tilde(&self.store))),
                ),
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
                .child(self.profiles_start(p, cx))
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
            .on_action(cx.listener(|this, _: &DeleteProfile, window, cx| {
                if let Some(id) = this.visible().get(this.selected).map(|p| p.id.clone()) {
                    this.request_delete(id, window, cx);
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
