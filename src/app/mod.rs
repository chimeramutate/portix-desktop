//! Starting the app: demo mode, keys, menus, the Dock icon and the window.

pub mod actions;
mod dock;
mod menus;

use portix_ui::{self as ui, gpui};
use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, px, size};

use crate::infra::ssh::backend;
use crate::workspace::{self, Workspace};

pub fn run() {
    if std::env::args().any(|a| a == "--demo") {
        backend::enable().expect("could not create the demo folder");
    }
    let store = backend::home().unwrap_or_default().join(".portix/profiles.json");

    ui::application().run(move |cx: &mut App| {
        dock::set_icon();
        actions::bind_keys(cx);
        menus::install(cx);
        cx.on_window_closed(|cx| cx.quit()).detach();

        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(workspace::title().into()),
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
