//! Widgets shared by every feature: dialogs, form controls, text input, icons.

pub mod dialogs;
pub mod form_widgets;
pub mod icons;
pub mod text_input;

/// The monospace font: Menlo on macOS, Consolas on Windows, and elsewhere
/// IBM Plex Mono, which Portix brings (see `app::add_fonts`).
pub const MONO: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "IBM Plex Mono"
};
