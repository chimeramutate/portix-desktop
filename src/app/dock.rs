//! The Dock icon when Portix runs outside an app bundle.

/// Run from `cargo run` there is no bundle, and the Dock shows a generic
/// `exec` icon; this gives it Portix's. A bundled app gets it from Info.plist too.
pub fn set_icon() {
    use cocoa::appkit::{NSApp, NSApplication, NSImage};
    use cocoa::base::{id, nil};
    use cocoa::foundation::NSData;
    const ICON: &[u8] = include_bytes!("../../assets/app-icon/portix-1024.png");
    // SAFETY: on the main thread once NSApp exists; a nil image (bad data) is ignored.
    unsafe {
        let data: id = NSData::dataWithBytes_length_(nil, ICON.as_ptr().cast(), ICON.len() as u64);
        let image: id = NSImage::initWithData_(NSImage::alloc(nil), data);
        if image != nil {
            NSApp().setApplicationIconImage_(image);
        }
    }
}
