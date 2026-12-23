//! The window's layout: top bar, rail, side panel, the active view, and dialogs on top.

use portix_ui::{self as ui, gpui};
use gpui::{ClickEvent, Context, Focusable, MouseButton, Render, Window, WindowControlArea, div, prelude::*, px, rgb};

use super::{View, Workspace, title};
use super::zoom;
use crate::features::ssh::profiles::{panel::{Target, Type}, profile_io::IoDialog};
use crate::app::actions::{CloseTab, GoExtensions, GoFiles, GoProfiles, GoTerminals, GoTunnels, ImportProfiles, NewS3, NewWebDav, ShowShortcuts, About, CheckForUpdates, ShowAppearance, ShowMenu, ShowSettings, ShowTour, DialogCancel, DialogConfirm, Find, Minimize, NewProfile, Quit, Tab, TabPrev, ToggleFullScreen, UiZoomIn, UiZoomOut, UiZoomReset, Zoom};
use crate::ui::dialogs::{self, DialogEvent};
use crate::ui::form_widgets::{button, icon_button, icon_only_button};
use crate::ui::icons::Glyph;
use crate::features::ssh::profiles::card_menu::MenuFor;
use crate::features::ssh::profiles::item::Layout;
use crate::features::ssh::profiles::panel::PANEL_WIDTH;
use crate::features::ssh::session;

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        portix_tour::begin_frame(cx);
        self.sync_footer(window, cx);
        self.maybe_start_tour(window, cx);
        if window.focused(cx).is_none() {
            window.focus(&self.root_focus);
        }
        let p = ui::palette(window);
        let width = f32::from(window.viewport_size().width);
        self.window_height = f32::from(window.viewport_size().height);
        let terminals = self.view == View::Terminals;
        let profiles_view = self.view == View::Profiles;
        // Below this the full top-bar buttons would run into the centred title.
        let compact = width < 960.;
        let show_panel = !self.panel_collapsed && width >= ui::SIDE_PANEL_MIN_WINDOW_WIDTH;
        let form = self.panel.is_some() && profiles_view;
        let content_width = width - ui::RAIL_WIDTH - if show_panel { ui::SIDE_PANEL_WIDTH } else { 0. }
            - if form { PANEL_WIDTH } else { 0. }
            - 32.;
        self.content_width = content_width;
        // Cards stay roughly 300-400px wide, as in the Flutter gallery.
        // Rows stack, so arrow keys move one at a time in the list.
        self.cols = match self.layout {
            Layout::Gallery => ((content_width / 320.) as usize).clamp(1, 6),
            Layout::List => 1,
        };
        // A newer Portix: its button leads the top bar's right side, in every view.
        let mut update = self.update.as_ref().map(|r| {
            let ready = self.ready.is_some();
            button(p, "portix-update", if ready { "Relaunch" } else if self.updating { "Downloading\u{2026}" } else { "Update" }, true)
                .occlude()
                .h(px(26.))
                .text_xs()
                .tooltip(ui::tooltip(if ready { format!("Portix {} is in place: relaunch to use it", r.version()) } else { format!("Portix {} is out; this is {}", r.version(), crate::infra::extensions::PORTIX) }.into()))
                .when(self.updating, |b| b.opacity(0.6).cursor_default())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| match ready {
                    // Copies not uploaded are asked about first; Relaunch again after.
                    true if this.ask_before_quit(false, window, cx) => {}
                    true => this.relaunch_portix(cx),
                    false => this.update_portix(cx),
                }))
        });

        // Overlays, made first so the web pages' native views know to hide under them.
        let file_dialog = self.render_file_dialog(p, cx);
        let card_menu = self.card_menu_view(p, cx);
        let theme_picker = self.theme_picker(p, cx);
        let extension_dialog = self.extension_dialog(p, cx);
        let tunnels_dialog = self.tunnels_dialog(p, cx);
        let profile_delete = self.profile_delete_dialog(p, cx);
        let shortcuts = self.shortcuts_view(p, cx);
        let tour = self.tour_view(p, window, cx);
        let appearance = self.appearance_view(p, cx);
        let io_dialog = self.io_dialog_view(p, cx);
        let covered = io_dialog.is_some() || file_dialog.is_some() || card_menu.is_some() || theme_picker.is_some() || extension_dialog.is_some() || tunnels_dialog.is_some() || profile_delete.is_some() || shortcuts.is_some() || tour.is_some() || appearance.is_some() || self.asking.is_some();

        div()
            // A root context, so `!Terminal` holds when focus is on a rail item or button.
            .key_context("Workspace")
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| this.extension_key(e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                if this.resizing || this.drop_hint.is_some() {
                    this.resizing = false;
                    this.drop_hint = None;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.quit(window, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.find_in_extension(window, cx)))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window())
            .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
            .on_action(|_: &Tab, window, _| window.focus_next())
            .on_action(|_: &TabPrev, window, _| window.focus_prev())
            .on_action(cx.listener(|this, _: &UiZoomIn, window, cx| this.set_ui_zoom(zoom::step(window.zoom(), true), window, cx)))
            .on_action(cx.listener(|this, _: &UiZoomOut, window, cx| this.set_ui_zoom(zoom::step(window.zoom(), false), window, cx)))
            .on_action(cx.listener(|this, _: &UiZoomReset, window, cx| this.set_ui_zoom(1., window, cx)))
            .on_action(cx.listener(|this, _: &About, _, cx| {
                let detail = format!("Version {} for {} {}. Open source under Apache-2.0.", crate::infra::extensions::PORTIX, std::env::consts::OS, std::env::consts::ARCH);
                this.toast("Portix".into(), detail, None, cx);
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, _, cx| this.check_for_updates(cx)))
            .on_action(cx.listener(|this, _: &ShowTour, window, cx| this.show_tours_again(window, cx)))
            .on_action(cx.listener(|this, _: &ShowAppearance, window, cx| this.open_appearance(window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| {
                window.focus(&this.root_focus);
                this.view = View::Settings;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ShowMenu, window, cx| this.open_app_menu(0, window, cx)))
            // Edit's Copy and Paste reach a terminal, which takes its keys itself.
            .on_action(cx.listener(|this, _: &crate::ui::text_input::Copy, window, cx| {
                if let Some(s) = this.sessions.iter().find(|s| s.view.focus_handle(cx).contains_focused(window, cx)) {
                    s.view.update(cx, |v, cx| v.copy(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &crate::ui::text_input::Paste, window, cx| {
                if let Some(s) = this.sessions.iter().find(|s| s.view.focus_handle(cx).contains_focused(window, cx)) {
                    s.view.update(cx, |v, cx| v.paste(cx));
                }
            }))
            // From the File menu, in any view.
            .on_action(cx.listener(|this, _: &NewProfile, window, cx| {
                this.show_profiles(window, cx);
                this.request_panel(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewS3, window, cx| {
                this.show_profiles(window, cx);
                this.request_target(Target::New(Type::S3), window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewWebDav, window, cx| {
                this.show_profiles(window, cx);
                this.request_target(Target::New(Type::WebDav), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ImportProfiles, window, cx| {
                this.show_profiles(window, cx);
                this.open_io(IoDialog::Import, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoProfiles, window, cx| this.show_profiles(window, cx)))
            .on_action(cx.listener(|this, _: &GoTerminals, window, cx| this.show_terminals(window, cx)))
            // These views hold no focus of their own; the root keeps the keys working.
            .on_action(cx.listener(|this, _: &GoFiles, window, cx| {
                if !this.files.is_empty() {
                    window.focus(&this.root_focus);
                    this.show_files(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoTunnels, window, cx| {
                window.focus(&this.root_focus);
                this.show_tunnels(cx);
            }))
            .on_action(cx.listener(|this, _: &GoExtensions, window, cx| {
                window.focus(&this.root_focus);
                this.show_extensions(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| this.close_front_tab(window, cx)))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| this.open_shortcuts(window, cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            // A see-through terminal needs nothing opaque behind it.
            .when(!(terminals && self.opacity < 1.), |d| d.bg(rgb(p.bg)))
            .text_color(rgb(p.text))
            .child(
                ui::top_bar(p, title())
                    .relative()
                    .window_control_area(WindowControlArea::Drag)
                    // A double click fills the screen beside the dock and panels, as in other
                    // apps, and again goes back. macOS does what its setting says (or minimizes);
                    // Windows does it itself, the bar being its caption.
                    .on_mouse_down(MouseButton::Left, |e, window, _| {
                        if e.click_count == 2 {
                            if cfg!(target_os = "macos") {
                                window.titlebar_double_click();
                            } else if cfg!(target_os = "linux") {
                                window.zoom_window();
                            }
                        }
                    })
                    // Linux and Windows draw no menu bar: the menus sit at the bar's left.
                    .when(!cfg!(target_os = "macos"), |bar| {
                        bar.child(div().absolute().left_2().top_0().h_full().child(self.menu_bar(p, cx)))
                    })
                    .when(profiles_view && self.load_error.is_none(), |bar| {
                        // Occludes the drag area under it, so the click is not a window drag.
                        bar.child(
                            div().absolute().right_3().top_0().h_full().flex().items_center().gap_2().children(update.take()).child(portix_tour::anchor("tour-layout", self.layout_switch(p, cx).occlude())).child(portix_tour::anchor("tour-profile-files",
                                // Narrow windows get icons only, so the buttons stay clear of the title.
                                if compact {
                                    icon_only_button(p, "profile-files", Glyph::Download, false).w(px(26.))
                                } else {
                                    icon_button(p, "profile-files", Glyph::Download, match &self.profile_busy {
                                        Some(l) if l.starts_with("Import") => "Importing\u{2026}",
                                        Some(_) => "Exporting\u{2026}",
                                        None => "Import / Export",
                                    }, false)
                                }
                                    .occlude()
                                    .h(px(26.))
                                    .text_xs()
                                    .tooltip(ui::tooltip(match &self.profile_busy {
                                        Some(l) => l.clone().into(),
                                        None => "Import or export profiles as a file".into(),
                                    }))
                                    .when(self.profile_busy.is_some(), |b| b.opacity(0.6).cursor_default())
                                    .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                                        if this.profile_busy.is_none() {
                                            this.open_card_menu(MenuFor::Profiles, e.position(), window, cx)
                                        }
                                    })),
                            ))
                            .child(portix_tour::anchor("tour-new-profile",
                                if compact {
                                    icon_only_button(p, "new-profile", Glyph::Add, true).w(px(26.))
                                } else {
                                    icon_button(p, "new-profile", Glyph::Add, "New profile", true)
                                }
                                    .occlude()
                                    .h(px(26.))
                                    .text_xs()
                                    .tooltip(ui::tooltip("Add an SSH server or cloud storage".into()))
                                    // Asks what to add: an SSH server or a storage connection.
                                    .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                                        // Under the button, not over it.
                                        let at = gpui::point(e.position().x, e.position().y + px(18.));
                                        this.open_card_menu(MenuFor::New, at, window, cx)
                                    })),
                            )),
                        )
                    })
                    // Other views: the button alone at the right.
                    .when_some(update.take(), |bar, b| bar.child(div().absolute().right_3().top_0().h_full().flex().items_center().child(b))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        self.rail(p, cx),
                    )
                    .when(show_panel && profiles_view, |row| row.child(portix_tour::anchor("tour-groups", self.side_panel(p, cx)).flex()))
                    .when(show_panel && terminals, |row| row.child(self.session_panel(p, cx)))
                    // The connect-failed banner sits above either view; other
                    // failures show in the corner, with the toasts.
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(self.profile_busy_bar(p))
                            .children(self.connect_failed_view(p, cx))
                            .child(div().flex_1().min_h_0().child(match self.sessions.get(self.active_session) {
                                Some(_) if terminals => self.terminals_view(p, cx),
                                _ if self.view == View::Extensions => self.extensions_view(p, cx),
                                _ if self.view == View::Tunnels => self.tunnels_view(p, cx),
                                _ if self.view == View::ExtensionView => self.extension_page_view(p, cx),
                                _ if self.view == View::Settings => self.settings_view(p, cx),
                                _ if self.view == View::Files && self.files.get(self.active_files).is_some() => {
                                    self.files_view(&self.files[self.active_files], p, cx)
                                }
                                _ => self.grid(p, window, cx).into_any_element(),
                            }))
                            .children(self.connecting_screen(&self.connect_focus.clone(), p, cx)),
                    )
                    .when(form, |row| row.children(self.render_panel(p, cx))),
            )
            .children(file_dialog)
            .children(card_menu)
            .children(self.notes_view(p, cx))
            .children(theme_picker)
            .children(extension_dialog)
            .children(tunnels_dialog)
            .children(profile_delete)
            .children(shortcuts)
            .children(tour)
            .children(appearance)
            .children(io_dialog)
            // Last child, so the overlay covers the whole window.
            .children(self.asking.as_ref().map(|asking| {
                let (cancel, primary) = session::dialog_keys(asking);
                div()
                    .key_context("Dialog")
                    .track_focus(&self.dialog_focus)
                    .on_action(cx.listener(move |this, _: &DialogCancel, window, cx| {
                        this.on_dialog(&DialogEvent::Action(cancel), window, cx)
                    }))
                    .on_action(cx.listener(move |this, _: &DialogConfirm, window, cx| {
                        this.on_dialog(&DialogEvent::Action(primary), window, cx)
                    }))
                    .absolute()
                    .inset_0()
                    .child(dialogs::render_dialog(&asking.dialog, p, cx))
            }))
            .child(self.web_sync(covered))
    }
}
