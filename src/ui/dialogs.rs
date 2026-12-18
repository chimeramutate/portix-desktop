//! Modal dialogs for the connect flow: host key, keyboard-interactive
//! prompts, password and passphrase. The workspace owns the `Dialog` and
//! handles the `DialogEvent`s that `render_dialog` emits.

use portix_ssh::api::ssh::HostKeyInfo;
use portix_ssh::infrastructure::keyboard_interactive::PendingPrompts;
use portix_ui::{self as ui, Palette, gpui};
use gpui::{ClickEvent, Context, Entity, EventEmitter, FontWeight, SharedString, div, prelude::*, px, rgb};

use crate::ui::form_widgets;
use crate::ui::text_input::TextInput;

/// No Debug: the inputs hold secrets.
pub enum Dialog {
    /// Unknown host: the user may trust the key.
    HostKey { target: String, info: HostKeyInfo },
    /// Changed key: a warning only, never trusted from the UI.
    HostKeyChanged { target: String, info: HostKeyInfo },
    Prompts { target: String, round: PendingPrompts, inputs: Vec<Entity<TextInput>> },
    /// `vault`: the Vault entry the hop signs in with; Save writes there.
    Password { profile_name: String, input: Entity<TextInput>, save: bool, vault: Option<String> },
    Passphrase { profile_name: String, input: Entity<TextInput>, save: bool, vault: Option<String> },
}

pub enum DialogEvent {
    /// One of `actions(dialog)`.
    Action(&'static str),
    /// The `Save to Keychain` checkbox was clicked.
    ToggleSave,
}

#[cfg(target_os = "macos")]
pub const SAVE_LABEL: &str = "Save to Keychain";
#[cfg(all(unix, not(target_os = "macos")))]
pub const SAVE_LABEL: &str = "Save to keyring";
#[cfg(windows)]
pub const SAVE_LABEL: &str = "Save to Credential Manager";

pub fn actions(d: &Dialog) -> &'static [&'static str] {
    match d {
        Dialog::HostKey { .. } => &["Cancel", "Trust and connect"],
        Dialog::HostKeyChanged { .. } => &["Close"],
        Dialog::Prompts { .. } | Dialog::Password { .. } | Dialog::Passphrase { .. } => &["Cancel", "Connect"],
    }
}

/// What Enter runs: the focused button's action, or the primary one when
/// focus is on the dialog itself or an input.
pub fn enter_label(d: &Dialog, focused_button: Option<usize>) -> &'static str {
    let a = actions(d);
    focused_button.and_then(|ix| a.get(ix).copied()).unwrap_or(a[a.len() - 1])
}

/// Which prompt answers to mask: the server asked for no echo.
pub fn prompt_masks(round: &PendingPrompts) -> Vec<bool> {
    round.prompts.iter().map(|(_, echo)| !echo).collect()
}

/// The host as known_hosts and ssh-keygen name it.
pub fn target_label(host: &str, port: u16) -> String {
    if port == 22 { host.to_owned() } else { format!("[{host}]:{port}") }
}

fn text(p: &Palette, s: impl Into<SharedString>) -> gpui::Div {
    div().text_sm().text_color(rgb(p.muted)).child(s.into())
}

fn mono(p: &Palette, s: impl Into<SharedString>) -> gpui::Div {
    div()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .bg(rgb(p.surface_dark))
        .font_family(crate::ui::MONO)
        .text_xs()
        .text_color(rgb(p.text))
        .child(s.into())
}

fn checkbox<T: EventEmitter<DialogEvent>>(p: &Palette, checked: bool, vault: &Option<String>, cx: &mut Context<T>) -> impl IntoElement {
    let toggle = cx.listener(|_, _: &(), _, cx| cx.emit(DialogEvent::ToggleSave));
    let label = vault.as_ref().map_or_else(|| SAVE_LABEL.to_owned(), |name| format!("Save to Vault ({name})"));
    form_widgets::checkbox(p, "dialog-save", &label, checked, move |w, cx| toggle(&(), w, cx))
}

fn labeled(p: &Palette, label: impl Into<SharedString>, input: &Entity<TextInput>) -> gpui::Div {
    div().flex().flex_col().gap_1().child(text(p, label)).child(input.clone())
}

/// A modal overlay over the whole window. Place it as the last child of a
/// `relative` root so it covers and blocks everything beneath.
pub fn render_dialog<T: EventEmitter<DialogEvent>>(d: &Dialog, p: &Palette, cx: &mut Context<T>) -> impl IntoElement {
    let (title, body): (String, Vec<gpui::AnyElement>) = match d {
        Dialog::HostKey { target, info } => (
            "Unknown host".into(),
            vec![
                text(p, format!("Portix has not connected to {target} before. Check the key fingerprint with the server admin before you trust it.")).into_any_element(),
                mono(p, format!("{} {}", info.algorithm, info.fingerprint)).into_any_element(),
            ],
        ),
        Dialog::HostKeyChanged { target, info } => {
            let line = info.changed_line.map_or("~/.ssh/known_hosts".into(), |n| format!("~/.ssh/known_hosts:{n}"));
            // Bracketed targets are quoted so the shell does not glob them.
            let host = if target.starts_with('[') { format!("'{target}'") } else { target.clone() };
            (
                "Host key changed".into(),
                vec![
                    text(p, format!("The key {target} sent does not match the one saved in {line}. Someone may be intercepting the connection, or the server was reinstalled. Portix will not connect.")).into_any_element(),
                    mono(p, format!("{} {}", info.algorithm, info.fingerprint)).into_any_element(),
                    text(p, "If the server admin confirms the new key, remove the old one and connect again:").into_any_element(),
                    mono(p, format!("ssh-keygen -R {host}")).into_any_element(),
                ],
            )
        }
        Dialog::Prompts { target, round, inputs } => {
            let mut body = Vec::new();
            if !round.instructions.is_empty() {
                body.push(text(p, round.instructions.clone()).into_any_element());
            }
            for ((prompt, _), input) in round.prompts.iter().zip(inputs) {
                body.push(labeled(p, prompt.clone(), input).into_any_element());
            }
            let title = if round.name.is_empty() { format!("{target} asks for verification") } else { round.name.clone() };
            (title, body)
        }
        Dialog::Password { profile_name, input, save, vault } => (
            format!("Password for {profile_name}"),
            vec![labeled(p, "Password", input).into_any_element(), checkbox(p, *save, vault, cx).into_any_element()],
        ),
        Dialog::Passphrase { profile_name, input, save, vault } => (
            format!("Key passphrase for {profile_name}"),
            vec![labeled(p, "Passphrase", input).into_any_element(), checkbox(p, *save, vault, cx).into_any_element()],
        ),
    };

    let buttons = actions(d).iter().enumerate().map(|(ix, &label)| {
        let primary = !matches!(label, "Cancel" | "Close");
        let enter = enter_label(d, Some(ix));
        form_widgets::button(p, ("dialog-action", ix), label, primary)
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(DialogEvent::Action(label))))
            // Handled here, before the dialog's own Enter (primary) handler:
            // Enter on a focused Cancel must never trust a host key.
            .on_action(cx.listener(move |_, _: &crate::app::actions::DialogConfirm, _, cx| cx.emit(DialogEvent::Action(enter))))
    });

    overlay(p, title, body, buttons)
}

/// The modal frame: a dimmed full-window overlay with a centred card.
pub fn overlay(
    p: &Palette,
    title: impl Into<SharedString>,
    body: impl IntoIterator<Item = gpui::AnyElement>,
    buttons: impl IntoIterator<Item = impl IntoElement>,
) -> impl IntoElement {
    overlay_wide(p, 440., title, body, buttons)
}

/// `overlay` with a card `width` wide, kept within the window.
pub fn overlay_wide(
    p: &Palette,
    width: f32,
    title: impl Into<SharedString>,
    body: impl IntoIterator<Item = gpui::AnyElement>,
    buttons: impl IntoIterator<Item = impl IntoElement>,
) -> impl IntoElement {
    div()
        .id("dialog-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(ui::alpha(0x000000, 0.5))
        .child(
            div()
                .w(px(width))
                .max_w(gpui::relative(0.9))
                // A tall body scrolls; the title and buttons stay in view.
                .max_h(gpui::relative(0.9))
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface))
                .text_color(rgb(p.text))
                .shadow_lg()
                .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(title.into()))
                .child(div().id("dialog-body").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap_3().children(body))
                .child(div().flex_none().flex().justify_end().gap_2().children(buttons)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> HostKeyInfo {
        HostKeyInfo { algorithm: "ssh-ed25519".into(), fingerprint: "SHA256:abc".into(), changed_line: Some(3) }
    }

    #[test]
    fn changed_key_has_no_trust_action() {
        let d = Dialog::HostKeyChanged { target: "h".into(), info: info() };
        assert!(!actions(&d).contains(&"Trust and connect"));
        assert_eq!(actions(&d), ["Close"]);
    }

    #[test]
    fn unknown_key_actions() {
        let d = Dialog::HostKey { target: "h".into(), info: info() };
        assert_eq!(actions(&d), ["Cancel", "Trust and connect"]);
    }

    #[test]
    fn enter_runs_focused_button() {
        let d = Dialog::HostKey { target: "h".into(), info: info() };
        assert_eq!(enter_label(&d, Some(0)), "Cancel");
        assert_eq!(enter_label(&d, Some(1)), "Trust and connect");
        // Focus on the dialog itself or an input: the primary action.
        assert_eq!(enter_label(&d, None), "Trust and connect");
        let d = Dialog::HostKeyChanged { target: "h".into(), info: info() };
        assert_eq!(enter_label(&d, None), "Close");
    }

    #[test]
    fn prompt_masks_follow_echo() {
        let round = PendingPrompts {
            name: String::new(),
            instructions: String::new(),
            prompts: vec![("Code".into(), true), ("PIN".into(), false)],
        };
        assert_eq!(prompt_masks(&round), [false, true]);
    }

    #[test]
    fn target_label_formats() {
        assert_eq!(target_label("h", 22), "h");
        assert_eq!(target_label("h", 2222), "[h]:2222");
    }
}
