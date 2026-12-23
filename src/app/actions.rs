//! Every action the app dispatches, and the keys bound to them.

use portix_ui::gpui::{self, App, KeyBinding, actions};

use crate::ui::text_input;

actions!(
    portix,
    [
        Left, Right, Up, Down, Open, Tab, TabPrev, Quit, DialogConfirm, DialogCancel, NewProfile, EditProfile,
        PanelCancel, Hide, HideOthers, ShowAll, Minimize, Zoom, ToggleFullScreen, Find, ZoomIn, ZoomOut, ZoomReset,
        FindNext, FindPrev, FindClose, PathGo, PathComplete, Broadcast, UiZoomIn, UiZoomOut, UiZoomReset,
        OpenRepository, ReleaseNotes, ReportIssue, About, CheckForUpdates, ShowMenu, ShowTour, ShowAppearance, ShowSettings,
        GoProfiles, GoTerminals, GoFiles, GoTunnels, GoExtensions, NewS3, NewWebDav, ImportProfiles, CloseTab, DeleteProfile,
        ShowShortcuts
    ]
);

#[cfg(target_os = "macos")]
const TERM_FIND: &str = "cmd-f";
#[cfg(not(target_os = "macos"))]
const TERM_FIND: &str = "ctrl-shift-f";
#[cfg(target_os = "macos")]
const TERM_BROADCAST: &str = "cmd-b";
#[cfg(not(target_os = "macos"))]
const TERM_BROADCAST: &str = "ctrl-shift-b";
// Off macOS Ctrl+W erases a word in the shell.
#[cfg(target_os = "macos")]
const CLOSE_TAB: &str = "cmd-w";
#[cfg(not(target_os = "macos"))]
const CLOSE_TAB: &str = "ctrl-shift-w";
/// Delete in the profile grid; macOS has no forward Delete key on most keyboards.
#[cfg(target_os = "macos")]
const DELETE_PROFILE: &str = "cmd-backspace";
#[cfg(not(target_os = "macos"))]
const DELETE_PROFILE: &str = "delete";

/// Window keys. Off macOS there is no Hide, and Ctrl+Q, Ctrl+H and Ctrl+M are
/// keys the shell needs (XON, backspace, enter).
#[cfg(target_os = "macos")]
fn window_keys() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
    ]
}

#[cfg(not(target_os = "macos"))]
fn window_keys() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-shift-q", Quit, None),
        KeyBinding::new("f11", ToggleFullScreen, None),
        // F10 opens the menus, as in GNOME and Windows; a terminal keeps it (mc, htop).
        KeyBinding::new("f10", ShowMenu, Some("Workspace && !Terminal && !Tour")),
    ]
}

/// Key bindings, by the key context they apply in.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(bindings());
}

pub(crate) fn bindings() -> Vec<KeyBinding> {
    let mut all = window_keys();
    all.extend([
        KeyBinding::new("left", Left, Some("ProfileGrid")),
        KeyBinding::new("right", Right, Some("ProfileGrid")),
        KeyBinding::new("up", Up, Some("ProfileGrid")),
        KeyBinding::new("down", Down, Some("ProfileGrid")),
        KeyBinding::new("enter", Open, Some("ProfileGrid")),
        KeyBinding::new("enter", Open, Some("FilesView")),
        KeyBinding::new("tab", Tab, Some("!Terminal && !PathBar && !Tour")),
        KeyBinding::new("shift-tab", TabPrev, Some("!Terminal && !Tour")),
        KeyBinding::new("tab", PathComplete, Some("PathBar")),
        KeyBinding::new("up", Up, Some("PathBar")),
        KeyBinding::new("down", Down, Some("PathBar")),
        KeyBinding::new("escape", FindClose, Some("PathBar")),
        // Off macOS, Ctrl+F and Ctrl+B belong to the shell (less, vim, tmux,
        // readline), so the terminal's own find and broadcast take Shift too.
        KeyBinding::new(TERM_FIND, Find, Some("Terminal")),
        KeyBinding::new("secondary-f", Find, Some("Workspace && !Terminal")),
        KeyBinding::new(TERM_BROADCAST, Broadcast, Some("Terminal")),
        // The whole window zooms, as in a browser; the terminal's own text size takes Alt too.
        KeyBinding::new("secondary-=", UiZoomIn, None),
        KeyBinding::new("secondary-+", UiZoomIn, None),
        KeyBinding::new("secondary--", UiZoomOut, None),
        KeyBinding::new("secondary-0", UiZoomReset, None),
        KeyBinding::new("secondary-alt-=", ZoomIn, Some("Terminal")),
        KeyBinding::new("secondary-alt--", ZoomOut, Some("Terminal")),
        KeyBinding::new("secondary-alt-0", ZoomReset, Some("Terminal")),
        KeyBinding::new("enter", FindNext, Some("FindBar")),
        KeyBinding::new("shift-enter", FindPrev, Some("FindBar")),
        KeyBinding::new("escape", FindClose, Some("FindBar")),
        KeyBinding::new("enter", PathGo, Some("PathBar")),
        KeyBinding::new("enter", PathGo, Some("FindBox")),
        KeyBinding::new("enter", PathGo, Some("ExtInput")),
        KeyBinding::new("escape", FindClose, Some("FindBox")),
        KeyBinding::new("enter", DialogConfirm, Some("Dialog")),
        KeyBinding::new("escape", DialogCancel, Some("Dialog")),
        KeyBinding::new("enter", DialogConfirm, Some("FileDialog")),
        KeyBinding::new("escape", DialogCancel, Some("FileDialog")),
        KeyBinding::new("up", Up, Some("FileMenu")),
        KeyBinding::new("down", Down, Some("FileMenu")),
        KeyBinding::new("enter", DialogConfirm, Some("FileMenu")),
        KeyBinding::new("escape", DialogCancel, Some("FileMenu")),
        // Off macOS a terminal needs Ctrl+N and Ctrl+I (Tab) itself.
        KeyBinding::new("secondary-n", NewProfile, Some("Workspace && !Terminal")),
        KeyBinding::new("secondary-shift-s", NewS3, Some("Workspace && !Terminal")),
        KeyBinding::new("secondary-shift-d", NewWebDav, Some("Workspace && !Terminal")),
        KeyBinding::new("secondary-i", ImportProfiles, Some("Workspace && !Terminal")),
        KeyBinding::new(DELETE_PROFILE, DeleteProfile, Some("ProfileGrid")),
        KeyBinding::new("secondary-1", GoProfiles, Some("Workspace")),
        KeyBinding::new("secondary-2", GoTerminals, Some("Workspace")),
        KeyBinding::new("secondary-3", GoFiles, Some("Workspace")),
        KeyBinding::new("secondary-4", GoTunnels, Some("Workspace")),
        KeyBinding::new("secondary-5", GoExtensions, Some("Workspace")),
        KeyBinding::new("secondary-,", ShowSettings, Some("Workspace")),
        KeyBinding::new("secondary-/", ShowShortcuts, Some("Workspace")),
        KeyBinding::new(CLOSE_TAB, CloseTab, Some("Workspace")),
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
        KeyBinding::new("enter", text_input::Newline, Some("Multiline")),
        KeyBinding::new("up", text_input::LineUp, Some("Multiline")),
        KeyBinding::new("down", text_input::LineDown, Some("Multiline")),
        KeyBinding::new("home", text_input::Home, Some("TextInput")),
        KeyBinding::new("end", text_input::End, Some("TextInput")),
        KeyBinding::new("ctrl-secondary-space", text_input::ShowCharacterPalette, Some("TextInput")),
        // The `{{name}}` list: Ctrl+Space opens it inside a name; while it shows, these keys work it.
        KeyBinding::new("ctrl-space", text_input::SuggestOpen, Some("TextInput")),
        KeyBinding::new("up", text_input::SuggestUp, Some("Suggest")),
        KeyBinding::new("down", text_input::SuggestDown, Some("Suggest")),
        KeyBinding::new("enter", text_input::SuggestAccept, Some("Suggest")),
        // Before the list's Tab, which wins while the list shows.
        KeyBinding::new("tab", text_input::Indent, Some("Code")),
        KeyBinding::new("shift-tab", text_input::Outdent, Some("Code")),
        KeyBinding::new("secondary-/", text_input::ToggleComment, Some("Code")),
        KeyBinding::new("tab", text_input::SuggestAccept, Some("Suggest")),
        KeyBinding::new("escape", text_input::SuggestClose, Some("Suggest")),
    ]);
    all
}
