//! The menus and the app-wide actions they trigger. macOS shows them in its
//! menu bar; on Linux and Windows the top bar draws them (workspace::app_menu).

use portix_ui::gpui::{App, Menu, MenuItem, OsAction};

use super::actions::{
    About, CheckForUpdates, Hide, ShowAppearance, ShowTour, HideOthers, Minimize, NewProfile, OpenRepository, Quit, ReleaseNotes, ReportIssue, ShowAll, ToggleFullScreen,
    UiZoomIn, UiZoomOut, UiZoomReset, Zoom, ShowSettings, NewS3, NewWebDav, ImportProfiles, CloseTab, ShowShortcuts, GoProfiles, GoTerminals,
    GoFiles, GoTunnels, GoExtensions,
};
use crate::infra::sftp::apps;
use crate::ui::text_input;

const REPOSITORY: &str = "https://github.com/chimeramutate/portix-desktop";

fn open(url: &str) {
    let _ = apps::open_url(url);
}

pub fn install(cx: &mut App) {
    // Reached when no view handles Quit; the workspace still asks about copies not uploaded.
    cx.on_action(|_: &Quit, cx| match cx.windows().into_iter().find_map(|w| w.downcast::<crate::workspace::Workspace>()) {
        Some(w) => drop(w.update(cx, |this, window, cx| this.quit(window, cx))),
        None => cx.quit(),
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &OpenRepository, _| open(REPOSITORY));
    cx.on_action(|_: &ReleaseNotes, _| open(&format!("{REPOSITORY}/releases")));
    cx.on_action(|_: &ReportIssue, _| open(&format!("{REPOSITORY}/issues/new")));
    cx.set_menus(menus());
}

fn menus() -> Vec<Menu> {
    let mac = cfg!(target_os = "macos");
    let mut list = Vec::new();
    if mac {
        list.push(Menu {
            name: "Portix".into(),
            items: vec![
                MenuItem::action("About Portix", About),
                MenuItem::separator(),
                MenuItem::action("Hide Portix", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit Portix", Quit),
            ],
        });
    }
    let mut file = vec![
        MenuItem::action("New SSH Server", NewProfile),
        MenuItem::action("New S3 Storage", NewS3),
        MenuItem::action("New WebDAV Connection", NewWebDav),
        MenuItem::separator(),
        MenuItem::action("Import Profiles\u{2026}", ImportProfiles),
        MenuItem::separator(),
        MenuItem::action("Close Tab", CloseTab),
    ];
    if !mac {
        file.extend([MenuItem::separator(), MenuItem::action("Quit", Quit)]);
    }
    list.extend([
        Menu { name: "File".into(), items: file },
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Cut", text_input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", text_input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", text_input::Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::os_action("Select All", text_input::SelectAll, OsAction::SelectAll),
            ],
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Zoom In", UiZoomIn),
                MenuItem::action("Zoom Out", UiZoomOut),
                MenuItem::action("Actual Size", UiZoomReset),
                MenuItem::separator(),
                MenuItem::action("Profiles", GoProfiles),
                MenuItem::action("Terminals", GoTerminals),
                MenuItem::action("Files", GoFiles),
                MenuItem::action("Tunnels", GoTunnels),
                MenuItem::action("Extensions", GoExtensions),
                MenuItem::separator(),
                MenuItem::action("Appearance\u{2026}", ShowAppearance),
                MenuItem::action("Settings\u{2026}", ShowSettings),
                MenuItem::separator(),
                MenuItem::action("Toggle Full Screen", ToggleFullScreen),
            ],
        },
        Menu {
            name: "Window".into(),
            items: vec![MenuItem::action("Minimize", Minimize), MenuItem::action(if mac { "Zoom" } else { "Maximize" }, Zoom)],
        },
    ]);
    let mut help = vec![
        MenuItem::action("Keyboard Shortcuts", ShowShortcuts),
        MenuItem::action("Show Tour Again", ShowTour),
        MenuItem::separator(),
        MenuItem::action("Portix on GitHub", OpenRepository),
        MenuItem::action("Release Notes", ReleaseNotes),
        MenuItem::action("Check for Updates\u{2026}", CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action("Report an Issue", ReportIssue),
    ];
    // macOS keeps About in the app menu; elsewhere it closes Help, as in other apps.
    if !mac {
        help.extend([MenuItem::separator(), MenuItem::action("About Portix", About)]);
    }
    list.push(Menu { name: "Help".into(), items: help });
    list
}
