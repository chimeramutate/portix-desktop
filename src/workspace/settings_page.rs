//! App-wide settings: for now the SSH and SFTP timeouts, for every profile.

use portix_ui::{Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px, rgb};

use super::Workspace;
use crate::infra::settings;

impl Workspace {
    pub(super) fn settings_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let rows = [
            ("Connect timeout", "How long to wait for a server to answer before giving up."),
            ("Sign-in timeout", "How long each sign-in step may take: a key, a password, a code."),
            ("SFTP command timeout", "How long one file command (list, read, rename…) may wait for the server."),
        ];
        let row = |ix: usize, (title, note): (&str, &str)| {
            let input = self.settings_timeout_inputs[ix].clone();
            // Not saved while out of range; the field says so.
            let invalid = timeout_secs(&input.read(cx).text()).is_none();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .py_3()
                .border_b_1()
                .border_color(rgb(p.border))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title.to_owned()))
                        .child(div().text_xs().text_color(rgb(p.muted)).child(note.to_owned())),
                )
                // The field and its unit wrap together, never the unit alone on a line.
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_none()
                        .gap_1()
                        .child(div().flex().items_center().gap_3().child(div().w(px(112.)).flex_none().child(input)).child(div().text_sm().text_color(rgb(p.muted)).child("seconds")))
                        .when(invalid, |d| d.child(div().text_xs().text_color(rgb(p.danger)).child("1 to 86400 seconds"))),
                )
        };
        let rows: Vec<_> = rows.into_iter().enumerate().map(|(ix, r)| row(ix, r)).collect();
        div()
            .id("settings-page")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("Settings"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("SSH and SFTP"))
                    .child(div().text_xs().text_color(rgb(p.muted)).child("For every profile, from the next connection on.")),
            )
            .child(div().flex().flex_col().children(rows))
            .into_any_element()
    }

    pub(crate) fn save_ssh_timeout(&mut self, ix: usize, text: &str, cx: &mut Context<Self>) {
        // Redrawn either way, so the range note shows and goes as it is typed.
        let Some(secs) = timeout_secs(text) else { return cx.notify() };
        let path = settings::path(&self.store);
        if let Err(e) = settings::set(&path, settings::SSH_TIMEOUTS[ix].0, &secs.to_string()) {
            self.open_error = Some(("Setting not saved".into(), e));
        }
        settings::apply_ssh_timeouts(settings::ssh_timeouts(&path));
        cx.notify();
    }
}

/// A timeout typed in the settings, when it is 1 to 86400 seconds.
fn timeout_secs(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|s| (1..=86_400).contains(s))
}

#[cfg(test)]
mod tests {
    use super::timeout_secs;

    #[test]
    fn a_timeout_is_one_second_to_a_day() {
        assert_eq!(timeout_secs("30"), Some(30));
        assert_eq!(timeout_secs("86400"), Some(86_400));
        assert_eq!(timeout_secs("0"), None);
        assert_eq!(timeout_secs(""), None);
        assert_eq!(timeout_secs("86401"), None);
    }
}
