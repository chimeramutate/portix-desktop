mod connect;
mod dialogs;
mod files;
mod find_bar;
mod form_widgets;
mod keychain;
mod profile_form;
mod profile_panel;
mod profiles;
mod sftp_view;
mod ssh_flow;
mod status_footer;
mod store;
mod text_input;
mod transfers;

use std::path::PathBuf;

use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{
    App, Bounds, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, Menu,
    MenuItem, ScrollHandle, Subscription, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowOptions, actions, div,
    point, prelude::*, px, rgb, size,
};
use portix_terminal::portix::view::TerminalView;
use connect::Attempts;
use dialogs::DialogEvent;
use form_widgets::{button, profile_color};
use profile_panel::{PANEL_WIDTH, ProfilePanel};
use profiles::Profile;
use ssh_flow::Asking;

actions!(
    portix,
    [
        Left, Right, Up, Down, Open, Tab, TabPrev, Quit, DialogConfirm, DialogCancel, NewProfile, EditProfile,
        PanelCancel, Hide, HideOthers, ShowAll, Minimize, Zoom, ToggleFullScreen, Find, ZoomIn, ZoomOut, ZoomReset,
        FindNext, FindPrev, FindClose, PathGo
    ]
);

const TITLE: &str = "SSH profiles";

/// Views that exist in the Flutter app but not in this build yet: shown on the
/// rail so the layout matches, disabled so they never open an empty screen.
const NOT_PORTED: [(Icon, &str); 3] = [
    (Icon::Computer, "RDP (not in this build yet)"),
    (Icon::Cube, "Kubernetes (not in this build yet)"),
    (Icon::ManageSearch, "Kibana (not in this build yet)"),
];

#[derive(PartialEq)]
enum View {
    Profiles,
    Terminals,
    Files,
}

/// `name` is the profile name only: the remote title is never shown.
struct TermSession {
    name: String,
    view: Entity<TerminalView>,
    /// portix-ssh session id, disconnected when the tab closes.
    ssh_id: String,
    /// Font size the profile asked for; zoom reset returns to it.
    profile_font: f32,
    find: Option<find_bar::FindBar>,
    /// Profile this tab was opened from; Duplicate reconnects to it.
    profile_id: String,
}

/// One SFTP connection's tab.
pub struct FilesTab {
    pub id: u64,
    pub name: String,
    pub profile_id: String,
    pub sftp_id: String,
    pub local: sftp_view::Pane,
    pub remote: sftp_view::Pane,
    /// The pane clicked last; file actions work on its selection.
    pub focused_remote: bool,
    /// The remote session is gone: the remote pane offers Reconnect.
    pub lost: bool,
}

fn profile_for<'a>(id: &str, profiles: &'a [Profile]) -> Option<&'a Profile> {
    profiles.iter().find(|p| p.id == id)
}

struct Workspace {
    grid_focus: FocusHandle,
    /// The Files view, focused when a file dialog closes so Tab and window keys keep working.
    files_focus: FocusHandle,
    store: PathBuf,
    profiles: Vec<Profile>,
    load_error: Option<String>,
    /// `None` shows all profiles.
    group: Option<String>,
    /// Index into the visible (filtered) profiles.
    selected: usize,
    /// Grid columns at the last render, for Up/Down.
    cols: usize,
    panel_collapsed: bool,
    scroll: ScrollHandle,
    view: View,
    sessions: Vec<TermSession>,
    active_session: usize,
    files: Vec<FilesTab>,
    active_files: usize,
    next_files_id: u64,
    queue: transfers::Queue,
    /// Files view dialogs, first one shown; the rest wait their turn.
    file_dialogs: Vec<sftp_view::FileDialog>,
    /// (title, detail) of the last failed open.
    open_error: Option<(String, String)>,
    attempts: Attempts,
    /// The open connect dialog, if any.
    asking: Option<Asking>,
    /// Focused by dialogs without an input, so Enter and Escape still work.
    dialog_focus: FocusHandle,
    /// The profile side panel; kept across view and group switches.
    panel: Option<ProfilePanel>,
    footer: status_footer::Footer,
    /// ssh id the footer poll is for.
    polled: Option<String>,
    poll: Option<gpui::Task<()>>,
    _appearance: Subscription,
    _dialog_events: Subscription,
}

impl EventEmitter<DialogEvent> for Workspace {}

impl Workspace {
    fn new(store: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (profiles, load_error) = match profiles::load(&store) {
            Ok(list) => (list, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let grid_focus = cx.focus_handle().tab_stop(true);
        window.focus(&grid_focus);
        Self {
            grid_focus,
            files_focus: cx.focus_handle().tab_stop(true),
            store,
            profiles,
            load_error,
            group: None,
            selected: 0,
            cols: 1,
            panel_collapsed: false,
            scroll: ScrollHandle::new(),
            view: View::Profiles,
            sessions: Vec::new(),
            active_session: 0,
            files: Vec::new(),
            active_files: 0,
            next_files_id: 0,
            queue: transfers::Queue::default(),
            file_dialogs: Vec::new(),
            open_error: None,
            attempts: Attempts::default(),
            asking: None,
            dialog_focus: cx.focus_handle(),
            panel: None,
            footer: status_footer::Footer::Loading,
            polled: None,
            poll: None,
            _appearance: cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            _dialog_events: cx.subscribe_in(&cx.entity(), window, |this, _, e: &DialogEvent, window, cx| {
                this.on_dialog(e, window, cx)
            }),
        }
    }

    fn visible(&self) -> Vec<&Profile> {
        self.profiles
            .iter()
            .filter(|p| self.group.as_ref().is_none_or(|g| &p.group == g))
            .collect()
    }

    /// Groups in first-seen order, with their profile counts.
    fn groups(&self) -> Vec<(String, usize)> {
        let mut groups: Vec<(String, usize)> = Vec::new();
        for profile in &self.profiles {
            match groups.iter_mut().find(|(g, _)| *g == profile.group) {
                Some((_, n)) => *n += 1,
                None => groups.push((profile.group.clone(), 1)),
            }
        }
        groups
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.visible().len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).clamp(0, n as isize - 1) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.visible().get(self.selected).map(|p| (*p).clone()) else {
            return;
        };
        self.connect_profile(profile, window, cx);
    }

    fn close_session(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A fast double click on the close button fires twice for one tab.
        if ix >= self.sessions.len() {
            return;
        }
        ssh_flow::disconnect(self.sessions.remove(ix).ssh_id);
        if self.sessions.is_empty() {
            self.show_profiles(window, cx);
            return;
        }
        if ix < self.active_session {
            self.active_session -= 1;
        }
        self.active_session = self.active_session.min(self.sessions.len() - 1);
        window.focus(&self.sessions[self.active_session].view.focus_handle(cx));
        cx.notify();
    }

    fn show_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Profiles;
        window.focus(&self.grid_focus);
        cx.notify();
    }

    fn set_group(&mut self, group: Option<String>, cx: &mut Context<Self>) {
        self.group = group;
        self.selected = 0;
        cx.notify();
    }

    fn session_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        ui::side_panel(p, "Terminals").child(div().flex().flex_col().children(
            self.sessions.iter().enumerate().map(|(ix, s)| {
                div()
                    .flex()
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(
                            ui::side_panel_tile(
                                p,
                                ("session", ix),
                                Icon::Terminal,
                                s.name.clone(),
                                None,
                                ix == self.active_session,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.active_session = ix;
                                window.focus(&this.sessions[ix].view.focus_handle(cx));
                                cx.notify();
                            })),
                        ),
                    )
                    .child(
                        div()
                            .id(("duplicate", ix))
                            .tab_index(0)
                            .px_2()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(rgb(p.muted))
                            .hover(|h| h.bg(rgb(p.surface_dark)))
                            .focus(|f| f.bg(rgb(p.surface_dark)))
                            .tooltip(ui::tooltip("Duplicate".into()))
                            .child("\u{29c9}")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // A tab to the left may have closed since this rendered.
                                let Some(s) = this.sessions.get(ix) else { return };
                                match profile_for(&s.profile_id, &this.profiles).cloned() {
                                    Some(profile) => this.connect_profile(profile, window, cx),
                                    None => {
                                        this.open_error = Some((
                                            "Cannot duplicate".into(),
                                            "The profile no longer exists.".into(),
                                        ));
                                        cx.notify();
                                    }
                                }
                            })),
                    )
                    .child(
                        div()
                            .id(("close", ix))
                            .tab_index(0)
                            .mr_2()
                            .px_2()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(rgb(p.muted))
                            .hover(|h| h.bg(rgb(p.surface_dark)))
                            .focus(|f| f.bg(rgb(p.surface_dark)))
                            .child("\u{d7}")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_session(ix, window, cx)
                            })),
                    )
            }),
        ))
    }

    fn side_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let tile = |id: usize, icon, label: String, count, group: Option<String>, cx: &mut Context<Self>| {
            let selected = self.group == group;
            ui::side_panel_tile(p, ("group", id), icon, label, Some(count), selected)
                .on_click(cx.listener(move |this, _, _, cx| this.set_group(group.clone(), cx)))
        };
        ui::side_panel(p, TITLE).child(
            div()
                .flex()
                .flex_col()
                .child(tile(0, Icon::Server, "All profiles".into(), self.profiles.len(), None, cx))
                .children(self.groups().into_iter().enumerate().map(|(ix, (group, count))| {
                    tile(ix + 1, Icon::Folder, group.clone(), count, Some(group), cx)
                })),
        )
    }

    fn grid(&self, p: &'static Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                            .child(ui::server_icon(profile_color(p, &color), 32.))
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

/// Terminal font size from profiles.json; 0, negative, NaN or huge sizes hang the UI.
fn font_size(size: Option<f32>) -> f32 {
    size.filter(|s| s.is_finite()).unwrap_or(13.).clamp(8., 48.)
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_footer(window, cx);
        let p = ui::palette(window);
        let width = f32::from(window.viewport_size().width);
        let terminals = self.view == View::Terminals;
        let profiles_view = self.view == View::Profiles;
        let show_panel = !self.panel_collapsed && width >= ui::SIDE_PANEL_MIN_WINDOW_WIDTH;
        let form = self.panel.is_some() && profiles_view;
        let content_width = width - ui::RAIL_WIDTH - if show_panel { ui::SIDE_PANEL_WIDTH } else { 0. }
            - if form { PANEL_WIDTH } else { 0. }
            - 32.;
        // Cards stay roughly 300-400px wide, as in the Flutter gallery.
        self.cols = ((content_width / 320.) as usize).clamp(1, 6);

        div()
            // A root context, so `!Terminal` holds when focus is on a rail item or button.
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                this.shutdown();
                cx.quit();
            }))
            .on_action(|_: &Minimize, window, _| window.minimize_window())
            .on_action(|_: &Zoom, window, _| window.zoom_window())
            .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
            .on_action(|_: &Tab, window, _| window.focus_next())
            .on_action(|_: &TabPrev, window, _| window.focus_prev())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            .child(
                ui::top_bar(p, TITLE)
                    .relative()
                    .window_control_area(WindowControlArea::Drag)
                    .when(profiles_view && self.load_error.is_none(), |bar| {
                        // Occludes the drag area under it, so the click is not a window drag.
                        bar.child(
                            div().absolute().right_2().top_0().h_full().flex().items_center().child(
                                button(p, "new-profile", "New profile", true)
                                    .occlude()
                                    .py(px(2.))
                                    .font_weight(FontWeight::NORMAL)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.request_panel(None, window, cx)
                                    })),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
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
                            })),
                    )
                    .when(show_panel && profiles_view, |row| row.child(self.side_panel(p, cx)))
                    .when(show_panel && terminals, |row| row.child(self.session_panel(p, cx)))
                    // The banner sits above either view: a Keychain error comes
                    // after a connect, when Terminals is showing.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(self.open_error.clone().map(|(t, d)| ui::message(p, t, d)))
                            .child(div().flex_1().min_h_0().child(match self.sessions.get(self.active_session) {
                                Some(s) if terminals => {
                                    find_bar::terminal(s, p, &self.footer, cx)
                                }
                                _ if self.view == View::Files && self.files.get(self.active_files).is_some() => {
                                    self.files_view(&self.files[self.active_files], p, cx)
                                }
                                _ => self.grid(p, window, cx).into_any_element(),
                            })),
                    )
                    .when(form, |row| row.children(self.render_panel(p, cx))),
            )
            .children(self.render_file_dialog(p, cx))
            // Last child, so the overlay covers the whole window.
            .children(self.asking.as_ref().map(|asking| {
                let (cancel, primary) = ssh_flow::dialog_keys(asking);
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
    }
}

fn main() {
    let store = std::env::home_dir()
        .unwrap_or_default()
        .join(".portix/profiles.json");

    ui::application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("left", Left, Some("ProfileGrid")),
            KeyBinding::new("right", Right, Some("ProfileGrid")),
            KeyBinding::new("up", Up, Some("ProfileGrid")),
            KeyBinding::new("down", Down, Some("ProfileGrid")),
            KeyBinding::new("enter", Open, Some("ProfileGrid")),
            KeyBinding::new("tab", Tab, Some("!Terminal")),
            KeyBinding::new("shift-tab", TabPrev, Some("!Terminal")),
            KeyBinding::new("secondary-f", Find, Some("Terminal")),
            KeyBinding::new("secondary-=", ZoomIn, Some("Terminal")),
            KeyBinding::new("secondary--", ZoomOut, Some("Terminal")),
            KeyBinding::new("secondary-0", ZoomReset, Some("Terminal")),
            KeyBinding::new("enter", FindNext, Some("FindBar")),
            KeyBinding::new("shift-enter", FindPrev, Some("FindBar")),
            KeyBinding::new("escape", FindClose, Some("FindBar")),
            KeyBinding::new("enter", PathGo, Some("PathBar")),
            KeyBinding::new("secondary-q", Quit, None),
            KeyBinding::new("secondary-h", Hide, None),
            KeyBinding::new("alt-secondary-h", HideOthers, None),
            KeyBinding::new("secondary-m", Minimize, None),
            KeyBinding::new("ctrl-secondary-f", ToggleFullScreen, None),
            KeyBinding::new("enter", DialogConfirm, Some("Dialog")),
            KeyBinding::new("escape", DialogCancel, Some("Dialog")),
            KeyBinding::new("enter", DialogConfirm, Some("FileDialog")),
            KeyBinding::new("escape", DialogCancel, Some("FileDialog")),
            KeyBinding::new("secondary-n", NewProfile, Some("ProfileGrid")),
            KeyBinding::new("secondary-e", EditProfile, Some("ProfileGrid")),
            KeyBinding::new("escape", PanelCancel, Some("ProfilePanel")),
            KeyBinding::new("backspace", text_input::Backspace, Some("TextInput")),
            KeyBinding::new("delete", text_input::Delete, Some("TextInput")),
            KeyBinding::new("left", text_input::Left, Some("TextInput")),
            KeyBinding::new("right", text_input::Right, Some("TextInput")),
            KeyBinding::new("shift-left", text_input::SelectLeft, Some("TextInput")),
            KeyBinding::new("shift-right", text_input::SelectRight, Some("TextInput")),
            KeyBinding::new("secondary-a", text_input::SelectAll, Some("TextInput")),
            KeyBinding::new("secondary-v", text_input::Paste, Some("TextInput")),
            KeyBinding::new("secondary-c", text_input::Copy, Some("TextInput")),
            KeyBinding::new("secondary-x", text_input::Cut, Some("TextInput")),
            KeyBinding::new("home", text_input::Home, Some("TextInput")),
            KeyBinding::new("end", text_input::End, Some("TextInput")),
            KeyBinding::new("ctrl-secondary-space", text_input::ShowCharacterPalette, Some("TextInput")),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Hide, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
        // Native menu bar: in full screen it is the only visible way to
        // reach the window controls, and it gives the standard shortcuts.
        cx.set_menus(vec![
            Menu {
                name: "Portix".into(),
                items: vec![
                    MenuItem::action("Hide Portix", Hide),
                    MenuItem::action("Hide Others", HideOthers),
                    MenuItem::action("Show All", ShowAll),
                    MenuItem::separator(),
                    MenuItem::action("Quit Portix", Quit),
                ],
            },
            Menu { name: "View".into(), items: vec![MenuItem::action("Toggle Full Screen", ToggleFullScreen)] },
            Menu {
                name: "Window".into(),
                items: vec![MenuItem::action("Minimize", Minimize), MenuItem::action("Zoom", Zoom)],
            },
        ]);
        cx.on_window_closed(|cx| cx.quit()).detach();

        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(TITLE.into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(11.))),
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Workspace::new(store, window, cx)),
        )
        .expect("failed to open the Portix window");
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{Profile, font_size, profile_for};

    #[test]
    fn profile_for_finds_by_id() {
        let ps: Vec<Profile> = serde_json::from_str(r#"[{"id":"a","name":"A"},{"id":"b","name":"B"}]"#).unwrap();
        assert_eq!(profile_for("b", &ps).map(|p| p.name.as_str()), Some("B"));
        assert!(profile_for("zz", &ps).is_none());
    }

    #[test]
    fn font_size_is_bounded() {
        for (input, want) in [
            (Some(0.), 8.),
            (Some(-5.), 8.),
            (Some(f32::NAN), 13.),
            (Some(f32::INFINITY), 13.),
            (Some(1000.), 48.),
            (Some(14.), 14.),
            (None, 13.),
        ] {
            assert_eq!(font_size(input), want, "{input:?}");
        }
    }
}
