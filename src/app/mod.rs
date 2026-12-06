//! Starting the app: demo mode, keys, menus, the Dock icon and the window.

pub mod actions;
#[cfg(target_os = "macos")]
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
    // Copies of remote files a crashed or force-quit Portix left behind.
    std::thread::spawn(|| crate::infra::sftp::open_copies::sweep(&crate::infra::sftp::open_copies::root()));

    ui::application().run(move |cx: &mut App| {
        add_fonts(cx);
        #[cfg(target_os = "macos")]
        dock::set_icon();
        actions::bind_keys(cx);
        menus::install(cx);
        cx.on_window_closed(|cx| cx.quit()).detach();
        // Every way out (Cmd-Q, the menu, the close button) removes the copies of remote files.
        cx.on_app_quit(|_| {
            crate::infra::sftp::open_copies::remove_own(&crate::infra::sftp::open_copies::root());
            async {}
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(workspace::title().into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(11.))),
                }),
                // Linux matches the window to portix.desktop by this (Wayland's
                // app id, X11's WM_CLASS): its name and icon in the dock and switcher.
                app_id: Some("portix".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Workspace::new(store, window, cx)),
        )
        .expect("failed to open the Portix window");
        cx.activate(true);
    });
}

/// gpui draws Linux's UI text in IBM Plex Sans; without it installed, it falls
/// back to a font at regular weight only, so nothing is bold. Portix brings it.
fn add_fonts(cx: &App) {
    #[cfg(target_os = "linux")]
    {
        let fonts: [&'static [u8]; 6] = [
            include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexSans-Bold.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf"),
            include_bytes!("../../assets/fonts/IBMPlexMono-SemiBold.ttf"),
        ];
        if let Err(e) = cx.text_system().add_fonts(fonts.map(std::borrow::Cow::Borrowed).into()) {
            eprintln!("Portix: could not load its fonts: {e}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = cx;
}
