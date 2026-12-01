//! The native menu bar and the app-wide actions it triggers.

use portix_ui::gpui::{App, Menu, MenuItem};

use super::actions::{Hide, HideOthers, Minimize, Quit, ShowAll, ToggleFullScreen, Zoom};

pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    // In full screen the menu bar is the only visible way to reach the
    // window controls, and it gives the standard shortcuts.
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
}
