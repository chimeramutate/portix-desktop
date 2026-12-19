//! One profile in the Profiles view, as a gallery card or a list row, as in
//! the Flutter app. Both show the same facts and take the same clicks: one
//! selects (or switches the form), two connect, right-click or "⋯" opens the
//! menu, Files and Terminal connect.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{ClickEvent, Context, FontWeight, MouseButton, MouseDownEvent, Stateful, Div, div, img, prelude::*, px, rgb};

use super::card_menu::{MenuFor, more_button};
use crate::domain::ssh::profiles::{AuthMethod, Profile};
use crate::features::ssh::session;
use crate::ui::form_widgets::{profile_color, small_button};
use crate::infra::settings;
use crate::ui::icons::{Glyph, glyph, os_logo};
use crate::workspace::Workspace;

/// Gallery cards or list rows; saved in settings.json.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Layout {
    #[default]
    Gallery,
    List,
}

impl Layout {
    pub fn from_setting(s: Option<&str>) -> Self {
        if s == Some("list") { Layout::List } else { Layout::Gallery }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Layout::Gallery => "gallery",
            Layout::List => "list",
        }
    }
}

/// Which optional row columns fit in `width` px: (group and tags, sign-in).
/// The name, address and actions always show; these go first when narrow.
pub fn row_columns(width: f32) -> (bool, bool) {
    (width >= 620., width >= 830.)
}

/// Stand in for an OS logo on a storage connection's card.
const S3_ICON: &str = "portix:s3";
const WEBDAV_ICON: &str = "portix:webdav";

/// Flutter's ProfileOsIcon: the OS logo on a tile, or the colored server icon;
/// the S3 or WebDAV mark in the profile's color for a storage connection.
fn profile_icon(p: &Palette, asset: &str, color: u32, size: f32) -> gpui::AnyElement {
    let mark = match asset {
        S3_ICON => Some(Glyph::S3),
        WEBDAV_ICON => Some(Glyph::WebDav),
        _ => None,
    };
    if let Some(mark) = mark {
        return div()
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface_card))
            .child(img(glyph(mark, color)).size(px(size * 0.62)))
            .into_any_element();
    }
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

/// What a card or row shows: the saved profile, or the draft when it is the one being edited.
pub struct Item {
    pub ix: usize,
    pub id: String,
    pub name: String,
    pub group: String,
    pub color: String,
    pub os_icon: String,
    /// "via <jump profile>" when there is one. User names and hosts are never
    /// shown outside the edit form: anyone looking at the screen could read them.
    pub via: Option<String>,
    pub tags: Vec<String>,
    /// "Key auth" or "Password", and "Key file", "ssh-agent", "Password saved"
    /// or "Asked on connect"; never the key's path, which holds the home folder name.
    pub auth: (&'static str, String),
    pub selected: bool,
    /// An S3 or WebDAV connection: Files only, no Terminal.
    pub storage: bool,
}

impl Workspace {
    /// Switches between cards and rows, keeps the selection, and saves the choice.
    pub(crate) fn set_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        self.scroll.scroll_to_item(self.selected);
        if let Err(e) = settings::set(&settings::path(&self.store), settings::PROFILE_VIEW, layout.setting()) {
            self.open_error = Some(("View not saved".into(), e));
        }
        cx.notify();
    }

    /// The two-icon switch in the top bar; the one in use is filled.
    pub(crate) fn layout_switch(&self, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let card = p.surface_card;
        let option = |layout: Layout, icon: Glyph, tip: &'static str, cx: &mut Context<Self>| {
            let on = self.layout == layout;
            div()
                .id(tip)
                .tab_index(0)
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(p.selected_soft)))
                .when(!on, |d| d.hover(move |h| h.bg(rgb(card))))
                .focus(|f| f.border_1().border_color(rgb(p.accent)))
                .tooltip(ui::tooltip(tip.into()))
                .child(img(glyph(icon, if on { p.accent } else { p.muted })).size(px(16.)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_layout(layout, cx)))
        };
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(1.))
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(p.border))
            .child(option(Layout::Gallery, Glyph::GridView, "Gallery view", cx))
            .child(option(Layout::List, Glyph::ListView, "List view", cx))
    }

    pub(crate) fn item(&self, ix: usize, profile: &Profile, cx: &Context<Self>) -> Item {
        let live = self.panel.as_ref().filter(|pl| pl.editing.as_ref() == Some(&profile.id)).map(|pl| pl.current(cx));
        let (name, group, color) = match &live {
            Some(d) => (d.name.clone(), if d.group.is_empty() { "Production".into() } else { d.group.clone() }, d.color.clone()),
            None => (profile.name.clone(), profile.group.clone(), profile.color.clone()),
        };
        let via = profile.jump_profile_id.as_ref().and_then(|j| self.profiles.iter().find(|x| &x.id == j)).map(|j| j.name.clone());
        let auth = match (&profile.storage, profile.auth_method) {
            (Some(k), _) => (k.label(), "Cloud storage".into()),
            (None, m) => match m {
            AuthMethod::Password => ("Password", if profile.has_saved_password() { "Password saved".into() } else { "Asked on connect".into() }),
            AuthMethod::SshKey => ("Key auth", if profile.key_path().is_some() { "Key file".into() } else { "ssh-agent".into() }),
            },
        };
        let via = match &profile.storage {
            Some(k) => Some(format!("{} storage", k.label())),
            None => via.map(|v| format!("via {v}")),
        };
        Item {
            ix,
            id: profile.id.clone(),
            name,
            group,
            color,
            os_icon: match &profile.storage {
                Some(crate::domain::storage::Kind::S3 { .. }) => S3_ICON.into(),
                Some(crate::domain::storage::Kind::WebDav { .. }) => WEBDAV_ICON.into(),
                None => profile.os_icon_asset.clone(),
            },
            via,
            tags: profile.tags.iter().take(2).cloned().collect(),
            auth,
            selected: ix == self.selected,
            storage: profile.storage.is_some(),
        }
    }

    /// The clicks a card and a row share.
    fn item_events(&self, el: Stateful<Div>, it: &Item, cx: &mut Context<Self>) -> Stateful<Div> {
        let (id, right_id, ix) = (it.id.clone(), it.id.clone(), it.ix);
        // A click switches the form to this profile; it is not a click outside the form.
        el.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                this.open_card_menu(MenuFor::Card(right_id.clone()), e.position, window, cx);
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
    }

    /// Files, Terminal and "⋯".
    fn item_actions(&self, it: &Item, p: &'static Palette, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let (ssh_id, sftp_id, menu_id, ix) = (it.id.clone(), it.id.clone(), it.id.clone(), it.ix);
        let files_tip = if it.storage { "Open in Files (Enter)" } else { "Open the file browser" };
        let mut actions = vec![
            small_button(p, ("sftp", ix), "Files")
                .tooltip(ui::tooltip(files_tip.into()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(profile) = this.profiles.iter().find(|p| p.id == sftp_id).cloned() {
                        this.connect_profile_as(profile, session::ConnectKind::Sftp { reconnect: None, from: None }, window, cx);
                    }
                }))
                .into_any_element(),
        ];
        if !it.storage {
            actions.push(small_button(p, ("ssh", ix), "Terminal")
                .tooltip(ui::tooltip("Open a terminal (Enter)".into()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(profile) = this.profiles.iter().find(|p| p.id == ssh_id).cloned() {
                        this.connect_profile(profile, window, cx);
                    }
                }))
                .into_any_element());
        }
        actions.push(
            more_button(p, ix)
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_card_menu(MenuFor::Card(menu_id.clone()), e.position(), window, cx);
                }))
                .into_any_element(),
        );
        actions
    }

    pub(crate) fn profile_card(&self, it: &Item, focused: bool, p: &'static Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut actions = self.item_actions(it, p, cx);
        let more = actions.pop();
        let card = ui::card(p, ("profile", it.ix), it.selected)
            .h(px(104.))
            .flex()
            .flex_col()
            .justify_between()
            .p_3()
            // Keyboard focus thickens the selected card's accent border.
            .when(it.selected && focused, |c| c.border_2().p(px(11.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(profile_icon(p, &it.os_icon, profile_color(p, &it.color), 32.))
                    .child(name_and_via(it, p))
                    .children(more),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().flex().gap_1().overflow_hidden().children(pills(it, p)))
                    .children(actions),
            );
        self.item_events(card, it, cx)
    }

    /// A list row: name and address, group and tags, how it signs in, actions.
    pub(crate) fn profile_row(&self, it: &Item, focused: bool, p: &'static Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let column = |title: String, detail: String, mono: bool| {
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().text_sm().child(title))
                .child(div().truncate().text_xs().text_color(rgb(p.muted)).when(mono, |d| d.font_family(crate::ui::MONO)).child(detail))
        };
        let (show_group, show_auth) = row_columns(self.content_width);
        let tags = if it.tags.is_empty() { "No tags".to_owned() } else { it.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join("  ") };
        let row = ui::card(p, ("profile", it.ix), it.selected)
            .h(px(56.))
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .when(it.selected && focused, |c| c.border_2().px(px(11.)))
            .child(profile_icon(p, &it.os_icon, profile_color(p, &it.color), 30.))
            .child(div().flex_1().min_w(px(120.)).flex().child(name_and_via(it, p)))
            .when(show_group, |r| r.child(column(it.group.clone(), tags, false).w(px(170.)).flex_none()))
            .when(show_auth, |r| {
                r.child(column(it.auth.0.to_owned(), it.auth.1.clone(), it.auth.0 == "Key auth" && it.auth.1 != "ssh-agent").w(px(190.)).flex_none())
            })
            // Fixed width, so a storage row without Terminal keeps its columns in line.
            .child(div().w(px(156.)).flex().flex_none().items_center().justify_end().gap_2().children(self.item_actions(it, p, cx)));
        self.item_events(row, it, cx)
    }
}

fn name_and_via(it: &Item, p: &Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(it.name.clone()))
        .children(it.via.clone().map(|v| div().truncate().text_xs().text_color(rgb(p.muted)).child(v)))
}

fn pills(it: &Item, p: &Palette) -> Vec<Div> {
    std::iter::once(ui::pill(p.muted, it.group.clone())).chain(it.tags.iter().map(|t| ui::pill(p.muted, format!("#{t}")))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_rows_drop_sign_in_then_group() {
        assert_eq!(row_columns(1000.), (true, true));
        assert_eq!(row_columns(700.), (true, false));
        assert_eq!(row_columns(500.), (false, false));
    }

    #[test]
    fn layout_setting_round_trips() {
        for l in [Layout::Gallery, Layout::List] {
            assert_eq!(Layout::from_setting(Some(l.setting())), l);
        }
        assert_eq!(Layout::from_setting(None), Layout::Gallery);
        assert_eq!(Layout::from_setting(Some("mosaic")), Layout::Gallery);
    }
}
