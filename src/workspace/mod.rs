//! The window's state: profiles, terminal sessions, Files tabs, dialogs,
//! and which view shows. Each feature module adds its own `impl Workspace`.

mod app_menu;
mod appearance;
mod tours;
mod rail;
mod settings_page;
mod shortcuts;
pub(crate) use app_menu::key_caps;
pub(crate) use shortcuts::key_cap;
mod render;
mod terminals;
pub(crate) mod toast;
pub(crate) mod zoom;

use std::path::PathBuf;

use portix_terminal::portix::theme::{Theme, clamp_opacity};
use portix_terminal::portix::view::TerminalView;
use portix_ui::gpui::{self, AppContext, Context, Entity, EventEmitter, FocusHandle, ScrollHandle, Subscription, Window};

use crate::domain::ssh::connect::Attempts;
use crate::ui::dialogs::DialogEvent;
use crate::features::extensions::Extensions;
use crate::features::tunnels::Tunnels;
use crate::features::ssh::profiles::card_menu;
use crate::features::ssh::profiles::item::Layout;
use crate::features::ssh::profiles::panel::ProfilePanel;
use crate::domain::ssh::profiles::Profile;
use crate::domain::ssh::split;
use crate::infra::settings;
use crate::infra::ssh::store;
use crate::features::ssh::session::Asking;
use crate::infra::ssh::backend;
use crate::features::ssh::terminals::find_bar;
use crate::features::ssh::connecting::Connects;
use crate::features::ssh::sftp;
use crate::features::ssh::terminals::footer;
use crate::features::ssh::terminals::{opacity, typing};
use crate::domain::sftp::transfers;

pub use terminals::font_size;

const TITLE: &str = "SSH profiles";

/// The visible title says when nothing on screen is real.
pub fn title() -> &'static str {
    if backend::on() { "SSH profiles (demo)" } else { TITLE }
}

/// `list` (the SSH profiles) followed by the storage connections from
/// storage.json, and the error if that file could not be read.
fn with_storage(mut list: Vec<Profile>) -> (Vec<Profile>, Option<String>) {
    list.retain(|p| p.storage.is_none());
    let home = crate::infra::ssh::backend::home().unwrap_or_default();
    match crate::infra::storage::load(&home) {
        Ok(conns) => {
            list.extend(conns.iter().map(|c| c.as_profile()));
            (list, None)
        }
        Err(e) => (list, Some(e)),
    }
}

pub fn profile_for<'a>(id: &str, profiles: &'a [Profile]) -> Option<&'a Profile> {
    profiles.iter().find(|p| p.id == id)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum View {
    Profiles,
    Terminals,
    Files,
    Extensions,
    Tunnels,
    /// An extension's own view, `extensions.pages.current`.
    ExtensionView,
    Settings,
}

/// `name` is the profile name only: the remote title is never shown.
pub struct TermSession {
    pub(crate) name: String,
    pub(crate) view: Entity<TerminalView>,
    /// portix-ssh session id, disconnected when the tab closes.
    pub(crate) ssh_id: String,
    /// Font size the profile asked for; zoom reset returns to it.
    pub(crate) profile_font: f32,
    pub(crate) find: Option<find_bar::FindBar>,
    /// Profile this tab was opened from; Duplicate reconnects to it.
    pub(crate) profile_id: String,
    /// Stays the same when Reconnect swaps the session under it.
    pub(crate) tab: u64,
    /// The shell ended or the connection dropped: the pane offers Reconnect.
    pub(crate) ended: bool,
    /// Why the last Reconnect failed, the error with the host left out.
    pub(crate) reconnect_error: Option<String>,
    /// A Reconnect is under way: the Disconnected bar steps aside until it ends.
    pub(crate) reconnecting: bool,
    pub(crate) _watch: gpui::Subscription,
}

/// One SFTP connection's tab.
pub struct FilesTab {
    pub id: u64,
    pub name: String,
    pub profile_id: String,
    pub sftp_id: String,
    pub local: sftp::Pane,
    pub remote: sftp::Pane,
    /// The pane clicked last; file actions work on its selection.
    pub focused_remote: bool,
    /// The remote session is gone: the remote pane offers Reconnect.
    pub lost: bool,
    /// Why the last Reconnect failed, the error with the host left out.
    pub reconnect_error: Option<String>,
    /// A Reconnect is under way: the Connection lost screen steps aside until it ends.
    pub reconnecting: bool,
    /// The last Open or upload result, shown by the actions.
    pub notice: Option<String>,
}

pub struct Workspace {
    pub(crate) grid_focus: FocusHandle,
    /// The Files view, focused when a file dialog closes so Tab and window keys keep working.
    pub(crate) files_focus: FocusHandle,
    pub(crate) store: PathBuf,
    pub(crate) settings_timeout_inputs: Vec<gpui::Entity<crate::ui::text_input::TextInput>>,
    pub(crate) profiles: Vec<Profile>,
    pub(crate) load_error: Option<String>,
    /// `None` shows all profiles.
    pub(crate) group: Option<String>,
    /// Index into the visible (filtered) profiles.
    pub(crate) selected: usize,
    /// Grid columns at the last render, for Up/Down.
    pub(crate) cols: usize,
    pub(crate) panel_collapsed: bool,
    pub(crate) scroll: ScrollHandle,
    pub(crate) view: View,
    pub(crate) sessions: Vec<TermSession>,
    pub(crate) active_session: usize,
    /// Sessions shown side by side.
    pub(crate) groups: split::Groups,
    /// A divider is being dragged; drop strips stay hidden.
    pub(crate) resizing: bool,
    /// The pane a dragged session is over, and the side it would split toward.
    pub(crate) drop_hint: Option<(String, split::Side)>,
    /// The workspace whose name is being edited in the side panel.
    pub(crate) renaming: Option<(u64, gpui::Entity<crate::ui::text_input::TextInput>, gpui::Subscription)>,
    /// Where keystrokes go; shared with the terminals' write sinks.
    pub(crate) typing: typing::Shared,
    /// The workspace whose panes all get what is typed in any of them.
    pub(crate) broadcast: Option<u64>,
    /// Colors of every terminal, from settings.json.
    pub(crate) theme: Theme,
    pub(crate) theme_picker: bool,
    /// The Import or Export dialog is open: where profiles come from, or what file to write.
    pub(crate) io_dialog: Option<crate::features::ssh::profiles::profile_io::IoDialog>,
    /// Terminal background opacity; below 1 the window blurs what is behind it.
    pub(crate) opacity: f32,
    pub(crate) slider: opacity::Slider,
    /// macOS: Option+key reaches the shell as Meta (ESC + key).
    pub(crate) option_as_meta: bool,
    /// Log-level words (ERROR, WARN) colored in terminals.
    pub(crate) log_colors: bool,
    /// Connects in progress, for the loading screen.
    pub(crate) connects: Connects,
    /// Reconnects waiting for another connect to the same server to end;
    /// they start by themselves then. (profile, kind, every hop's host and port)
    pub(crate) queued_connects: Vec<crate::features::ssh::session::Queued>,
    pub(crate) connect_focus: FocusHandle,
    pub(crate) files: Vec<FilesTab>,
    pub(crate) active_files: usize,
    pub(crate) next_files_id: u64,
    pub(crate) next_term_id: u64,
    pub(crate) queue: transfers::Queue,
    /// Files view dialogs, first one shown; the rest wait their turn.
    pub(crate) file_dialogs: Vec<sftp::FileDialog>,
    /// Remote files open in local apps, watched for saves.
    pub(crate) edits: Vec<sftp::EditCopy>,
    pub(crate) next_edit_id: u64,
    /// The Files right-click menu, when open.
    pub(crate) file_menu: Option<sftp::FileMenu>,
    pub(crate) menu_focus: FocusHandle,
    /// A profile card's "⋯" menu, when open.
    pub(crate) card_menu: Option<card_menu::CardMenu>,
    /// An import or export running: what the progress bar says.
    pub(crate) profile_busy: Option<String>,
    /// Profiles as gallery cards or list rows.
    pub(crate) layout: Layout,
    pub(crate) extensions: Extensions,
    pub(crate) tunnels: Tunnels,
    /// The saved theme's name: an extension's theme is applied once extensions load.
    pub(crate) wanted_theme: String,
    /// The content area's width at the last render, for what fits in a row.
    pub(crate) content_width: f32,
    /// The window's height, for views that need room past their end.
    pub(crate) window_height: f32,
    /// The note in the corner after something worked, and how many were made.
    pub(crate) toast: Option<toast::Toast>,
    toast_made: u64,
    /// (title, detail) of the last failed open.
    pub(crate) open_error: Option<(String, String)>,
    /// A newer Portix on GitHub, found at start; its Update button sits in the top bar.
    pub(crate) update: Option<crate::infra::app_update::Release>,
    /// Its installer is downloading.
    pub(crate) updating: bool,
    /// It is in place: the top bar's button relaunches into it.
    pub(crate) ready: Option<crate::infra::app_update::Ready>,
    /// The top bar's menu that is open, on Linux and Windows.
    pub(crate) app_menu: Option<usize>,
    /// The menu a click outside it just closed: a click on its name keeps it closed.
    app_menu_closed: Option<usize>,
    /// The row arrow keys have reached in the open menu.
    app_menu_row: Option<usize>,
    /// Takes the keys while a menu is open; focus goes back after.
    app_menu_focus: FocusHandle,
    app_menu_return: Option<FocusHandle>,
    /// The first-run tour on screen, and the tours already shown.
    pub(crate) tour: Option<portix_tour::TourState>,
    tours_seen: portix_tour::Seen,
    tour_focus: FocusHandle,
    /// The window's own focus: menus' actions reach the workspace through it when nothing else has focus.
    pub(crate) root_focus: FocusHandle,
    /// The appearance picker is open.
    appearance_open: bool,
    appearance_focus: FocusHandle,
    tour_return: Option<FocusHandle>,
    /// The last connect that failed, shown as a card with Try again.
    pub(crate) connect_failed: Option<crate::features::ssh::session::ConnectFailed>,
    pub(crate) attempts: Attempts,
    /// The open connect dialog, if any.
    pub(crate) asking: Option<Asking>,
    /// Focused by dialogs without an input, so Enter and Escape still work.
    pub(crate) dialog_focus: FocusHandle,
    /// The keyboard shortcuts list is open; where focus goes back to when it closes.
    pub(crate) shortcuts: Option<Option<FocusHandle>>,
    pub(crate) shortcuts_focus: FocusHandle,
    /// The profile side panel; kept across view and group switches.
    pub(crate) panel: Option<ProfilePanel>,
    /// The profile the card menu's Delete is asking about.
    pub(crate) deleting_profile: Option<crate::features::ssh::profiles::panel::DeletingProfile>,
    pub(crate) footer: footer::Footer,
    /// ssh id the footer poll is for.
    pub(crate) polled: Option<String>,
    pub(crate) poll: Option<gpui::Task<()>>,
    pub(crate) _appearance: Subscription,
    pub(crate) _dialog_events: Subscription,
}

impl EventEmitter<DialogEvent> for Workspace {}

impl Workspace {
    /// Replaces the list with these SSH profiles and the saved storage connections.
    pub(crate) fn set_profiles(&mut self, list: Vec<Profile>) {
        let (list, error) = with_storage(list);
        if let Some(e) = error {
            self.open_error = Some(("Storage connections not loaded".into(), e));
        }
        self.profiles = list;
    }

    pub fn new(store: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (profiles, load_error) = match store::load_profiles(&store) {
            Ok(list) => (list, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let (profiles, storage_error) = with_storage(profiles);
        let load_error = load_error.or(storage_error);
        let wanted_theme = settings::get(&settings::path(&store), settings::TERMINAL_THEME).unwrap_or_default();
        // An extension's theme is not known yet; it is applied when extensions load.
        let theme = Theme::named(&wanted_theme);
        let opacity = clamp_opacity(
            settings::get(&settings::path(&store), settings::TERMINAL_OPACITY).and_then(|s| s.parse().ok()).unwrap_or(1.),
        );
        window.set_background_appearance(opacity::appearance(opacity));
        let option_as_meta = settings::get(&settings::path(&store), settings::OPTION_AS_META).as_deref() != Some("false");
        let log_colors = settings::get(&settings::path(&store), settings::LOG_COLORS).as_deref() != Some("false");
        let layout = Layout::from_setting(settings::get(&settings::path(&store), settings::PROFILE_VIEW).as_deref());
        portix_ui::set_appearance(appearance::saved(settings::get(&settings::path(&store), settings::APPEARANCE).as_deref()));
        window.set_zoom(zoom::saved(settings::get(&settings::path(&store), settings::UI_ZOOM).as_deref()));
        let timeouts = settings::ssh_timeouts(&settings::path(&store));
        settings::apply_ssh_timeouts(timeouts);
        let settings_timeout_inputs: Vec<_> = timeouts
            .into_iter()
            .enumerate()
            .map(|(ix, seconds)| {
                let input = cx.new(|cx| {
                    let mut input = crate::ui::text_input::TextInput::new(false, cx);
                    input.allow_only(|c| c.is_ascii_digit());
                    input.set_text(&seconds.to_string());
                    input
                });
                cx.observe(&input, move |this, input, cx| this.save_ssh_timeout(ix, &input.read(cx).text(), cx)).detach();
                input
            })
            .collect();
        let grid_focus = cx.focus_handle().tab_stop(true);
        window.focus(&grid_focus);
        let ws = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| ws.update(cx, |this, cx| this.may_close_window(window, cx)).unwrap_or(true));
        // Extensions load in the background; their terminal themes join the picker.
        // The Store's list too, so the rail can say how many extensions have an update.
        cx.spawn(async move |this, cx| {
            drop(this.update(cx, |this, cx| {
                this.reload_extensions(cx);
                this.load_store(cx);
            }))
        })
        .detach();
        // A newer Portix, looked for once at start; offline or failing, nothing shows.
        cx.spawn(async move |this, cx| {
            let found = crate::infra::runtime::runtime().spawn_blocking(crate::infra::app_update::check).await;
            if let Ok(Ok(Some(release))) = found {
                let _ = this.update(cx, |this, cx| {
                    this.update = Some(release);
                    cx.notify();
                });
            }
        })
        .detach();
        let tours_seen = tours::seen(&store);
        Self {
            grid_focus,
            files_focus: cx.focus_handle().tab_stop(true),
            store,
            settings_timeout_inputs,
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
            groups: split::Groups::default(),
            resizing: false,
            drop_hint: None,
            renaming: None,
            typing: Default::default(),
            broadcast: None,
            theme,
            theme_picker: false,
            opacity,
            option_as_meta,
            log_colors,
            slider: Default::default(),
            connects: Connects::default(),
            queued_connects: Vec::new(),
            connect_focus: cx.focus_handle(),
            files: Vec::new(),
            active_files: 0,
            next_files_id: 0,
            next_term_id: 0,
            queue: transfers::Queue::default(),
            file_dialogs: Vec::new(),
            file_menu: None,
            edits: Vec::new(),
            next_edit_id: 1,
            menu_focus: cx.focus_handle(),
            card_menu: None,
            profile_busy: None,
            layout,
            extensions: Extensions::default(),
            tunnels: Tunnels::default(),
            wanted_theme,
            content_width: 0.,
            window_height: 0.,
            toast: None,
            toast_made: 0,
            open_error: None,
            update: None,
            updating: false,
            ready: None,
            app_menu: None,
            app_menu_closed: None,
            app_menu_row: None,
            app_menu_focus: cx.focus_handle(),
            app_menu_return: None,
            tour: None,
            tours_seen,
            tour_focus: cx.focus_handle(),
            root_focus: cx.focus_handle(),
            appearance_open: false,
            io_dialog: None,
            appearance_focus: cx.focus_handle(),
            tour_return: None,
            connect_failed: None,
            attempts: Attempts::default(),
            asking: None,
            dialog_focus: cx.focus_handle(),
            shortcuts: None,
            shortcuts_focus: cx.focus_handle(),
            panel: None,
            deleting_profile: None,
            footer: footer::Footer::Loading,
            polled: None,
            poll: None,
            _appearance: cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            _dialog_events: cx.subscribe_in(&cx.entity(), window, |this, _, e: &DialogEvent, window, cx| {
                this.on_dialog(e, window, cx)
            }),
        }
    }

    pub(crate) fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.visible().get(self.selected).map(|p| (*p).clone()) else {
            return;
        };
        self.connect_profile(profile, window, cx);
    }

    pub(crate) fn show_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.view = View::Profiles;
        window.focus(&self.grid_focus);
        cx.notify();
    }
}
