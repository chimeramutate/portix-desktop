//! The Profiles view: group list and the profile card grid.

use std::sync::{Arc, OnceLock};

use gpui::{Image, ImageFormat, img};

use super::*;

/// The Flutter app's OS logos, by the file name `osIconAsset` ends with.
const OS_ICONS: [(&str, &[u8]); 9] = [
    ("apple.svg", include_bytes!("../assets/os/apple.svg")),
    ("arch-linux.svg", include_bytes!("../assets/os/arch-linux.svg")),
    ("centos-linux.svg", include_bytes!("../assets/os/centos-linux.svg")),
    ("debian-linux.svg", include_bytes!("../assets/os/debian-linux.svg")),
    ("fedora-linux.svg", include_bytes!("../assets/os/fedora-linux.svg")),
    ("linux.svg", include_bytes!("../assets/os/linux.svg")),
    ("redhat-linux.svg", include_bytes!("../assets/os/redhat-linux.svg")),
    ("ubuntu-linux.svg", include_bytes!("../assets/os/ubuntu-linux.svg")),
    ("windows.svg", include_bytes!("../assets/os/windows.svg")),
];

/// Swaps red and blue in every `#rgb` / `#rrggbb` color.
// ponytail: portix-gpui ed4765a draws SVG images as RGBA where it wants BGRA (its
// PNG path swaps, its SVG path does not), so this cancels it out for the logos
// above, which use only hex colors. Drop it once portix-gpui swaps SVG pixels too.
fn bgr(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(i) = rest.find('#') {
        out.push_str(&rest[..=i]);
        rest = &rest[i + 1..];
        let n = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
        let hex = &rest[..n];
        if hex.chars().all(|c| c.is_ascii_hexdigit()) {
            match n {
                6 => out.push_str(&format!("{}{}{}", &hex[4..6], &hex[2..4], &hex[0..2])),
                3 => out.extend(hex.chars().rev()),
                _ => out.push_str(hex),
            }
        } else {
            out.push_str(hex);
        }
        rest = &rest[n..];
    }
    out.push_str(rest);
    out
}

/// The logo for `asset`; None when it is empty or not one of Flutter's.
fn os_logo(asset: &str) -> Option<Arc<Image>> {
    static LOGOS: OnceLock<Vec<(&str, Arc<Image>)>> = OnceLock::new();
    let logos = LOGOS.get_or_init(|| {
        OS_ICONS
            .iter()
            .map(|(name, svg)| (*name, Arc::new(Image::from_bytes(ImageFormat::Svg, bgr(&String::from_utf8_lossy(svg)).into_bytes()))))
            .collect()
    });
    let file = asset.trim().rsplit('/').next()?;
    logos.iter().find(|(name, _)| *name == file).map(|(_, logo)| logo.clone())
}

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
                ui::card(p, ("profile", ix), selected)
                    .h(px(108.))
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
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(name),
                            )
                            .when(selected, |row| {
                                let (id, sftp_id) = (id.clone(), id.clone());
                                row.child(button(p, ("edit", ix), "Edit", false).on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.request_panel(Some(id.clone()), window, cx);
                                    },
                                )))
                                .child(button(p, ("sftp", ix), "Open SFTP", false).on_click(cx.listener(
                                    move |this, _: &ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(profile) = this.profiles.iter().find(|p| p.id == sftp_id).cloned() {
                                            let kind = ssh_flow::ConnectKind::Sftp { reconnect: None };
                                            this.connect_profile_as(profile, kind, window, cx);
                                        }
                                    },
                                )))
                            }),
                    )
                    .child(div().flex().child(ui::pill(p.muted, group)))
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
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgr_swaps_only_hex_colors() {
        assert_eq!(bgr("fill=\"#DD4814\""), "fill=\"#1448DD\"");
        assert_eq!(bgr("stop-color:#E68C3F;fill:#abc"), "stop-color:#3F8CE6;fill:#cba");
        assert_eq!(bgr("url(#linearGradient1) url(#a1b2c3d)"), "url(#linearGradient1) url(#a1b2c3d)");
        assert_eq!(bgr("#FFFFFF white #000000"), "#FFFFFF white #000000");
    }

    #[test]
    fn os_logo_matches_flutter_asset_paths() {
        assert!(os_logo("assets/icons/os/ubuntu-linux.svg").is_some());
        assert!(os_logo("assets/icons/os/windows.svg").is_some());
        assert!(os_logo("").is_none());
        assert!(os_logo("assets/icons/os/plan9.svg").is_none());
    }
}
