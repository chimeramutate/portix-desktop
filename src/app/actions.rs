//! Every action the app dispatches, and the keys bound to them.

use portix_ui::gpui::{self, App, KeyBinding, actions};

use crate::ui::text_input;

actions!(
    portix,
    [
        Left, Right, Up, Down, Open, Tab, TabPrev, Quit, DialogConfirm, DialogCancel, NewProfile, EditProfile,
        PanelCancel, Hide, HideOthers, ShowAll, Minimize, Zoom, ToggleFullScreen, Find, ZoomIn, ZoomOut, ZoomReset,
        FindNext, FindPrev, FindClose, PathGo, Broadcast
    ]
);

/// Key bindings, by the key context they apply in.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("left", Left, Some("ProfileGrid")),
        KeyBinding::new("right", Right, Some("ProfileGrid")),
        KeyBinding::new("up", Up, Some("ProfileGrid")),
        KeyBinding::new("down", Down, Some("ProfileGrid")),
        KeyBinding::new("enter", Open, Some("ProfileGrid")),
        KeyBinding::new("tab", Tab, Some("!Terminal")),
        KeyBinding::new("shift-tab", TabPrev, Some("!Terminal")),
        KeyBinding::new("secondary-f", Find, Some("Terminal")),
        KeyBinding::new("secondary-f", Find, Some("Workspace")),
        KeyBinding::new("secondary-b", Broadcast, Some("Terminal")),
        KeyBinding::new("secondary-=", ZoomIn, Some("Terminal")),
        KeyBinding::new("secondary--", ZoomOut, Some("Terminal")),
        KeyBinding::new("secondary-0", ZoomReset, Some("Terminal")),
        KeyBinding::new("enter", FindNext, Some("FindBar")),
        KeyBinding::new("shift-enter", FindPrev, Some("FindBar")),
        KeyBinding::new("escape", FindClose, Some("FindBar")),
        KeyBinding::new("enter", PathGo, Some("PathBar")),
        KeyBinding::new("enter", PathGo, Some("FindBox")),
        KeyBinding::new("escape", FindClose, Some("FindBox")),
        KeyBinding::new("secondary-q", Quit, None),
        KeyBinding::new("secondary-h", Hide, None),
        KeyBinding::new("alt-secondary-h", HideOthers, None),
        KeyBinding::new("secondary-m", Minimize, None),
        KeyBinding::new("ctrl-secondary-f", ToggleFullScreen, None),
        KeyBinding::new("enter", DialogConfirm, Some("Dialog")),
        KeyBinding::new("escape", DialogCancel, Some("Dialog")),
        KeyBinding::new("enter", DialogConfirm, Some("FileDialog")),
        KeyBinding::new("escape", DialogCancel, Some("FileDialog")),
        KeyBinding::new("up", Up, Some("FileMenu")),
        KeyBinding::new("down", Down, Some("FileMenu")),
        KeyBinding::new("enter", DialogConfirm, Some("FileMenu")),
        KeyBinding::new("escape", DialogCancel, Some("FileMenu")),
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
}
