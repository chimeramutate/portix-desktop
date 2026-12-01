//! One-line status bar under the terminal: OS, uptime, memory and disk,
//! polled every 4 s for the visible session only.

use std::time::Duration;

use crate::demo::ssh;
use portix_ssh::domain::session::RemoteSystemSnapshot;
use portix_ui::{Palette, gpui};
use gpui::{Context, Window, div, prelude::*, px, rgb};

use crate::connect::runtime;
use crate::workspace::{View, Workspace};

const POLL: Duration = Duration::from_secs(4);
/// portix-ssh has no exec timeout of its own, so one hung exec would stall polling.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(15);

pub enum Footer {
    Loading,
    Ready(RemoteSystemSnapshot),
    Unavailable,
}

/// Anything but a snapshot (error, timeout, panicked task) is `Unavailable`.
fn footer_from<E>(
    r: Result<Result<Result<RemoteSystemSnapshot, E>, tokio::time::error::Elapsed>, tokio::task::JoinError>,
) -> Footer {
    match r {
        Ok(Ok(Ok(s))) => Footer::Ready(s),
        _ => Footer::Unavailable,
    }
}

pub fn bytes_label(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    let precision = if value >= 10. || unit == 0 { 0 } else { 1 };
    format!("{value:.precision$} {}", UNITS[unit])
}

/// `,\s+\d+\s+users?` at the start of `t`.
fn users_tail(t: &str) -> bool {
    let Some(t) = t.strip_prefix(',').filter(|t| t.starts_with(char::is_whitespace)) else { return false };
    let t = t.trim_start();
    let digits = t.trim_start_matches(|c: char| c.is_ascii_digit());
    digits.len() < t.len() && digits.starts_with(char::is_whitespace) && digits.trim_start().starts_with("user")
}

/// Where the `up ...` text ends: before `, N users`, ` load average:` or the end.
fn up_end(s: &str) -> usize {
    (0..s.len())
        .filter(|&i| s.is_char_boundary(i))
        .find(|&i| {
            let t = &s[i..];
            users_tail(t)
                || t.starts_with(char::is_whitespace) && t.trim_start().starts_with("load average:")
        })
        .unwrap_or(s.len())
}

/// `10:01:02 up 3 days,  4:05,  2 users,  load average: 0.1` becomes `3 d 4:05`.
pub fn short_uptime(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "--".into();
    }
    let lower = trimmed.to_ascii_lowercase();
    let up = lower.match_indices("up").find(|&(i, _)| {
        let before = lower[..i].chars().next_back();
        let after = &lower[i + 2..];
        before.is_none_or(|c| !(c.is_alphanumeric() || c == '_')) && after.starts_with(char::is_whitespace)
    });
    let source = match up {
        Some((i, _)) => {
            let rest = trimmed[i + 2..].trim_start();
            &rest[..up_end(rest)]
        }
        None => trimmed,
    };
    let source = source.trim();
    let source = match source.get(..2) {
        Some(h) if h.eq_ignore_ascii_case("up") && source[2..].starts_with(char::is_whitespace) => source[2..].trim(),
        _ => source,
    };
    let parts: Vec<&str> = source.split(',').map(str::trim).filter(|p| !p.is_empty()).take(2).collect();
    let joined = if parts.is_empty() { source.to_string() } else { parts.join(" ") };
    joined
        .split_whitespace()
        .map(|w| match w {
            "day" | "days" => "d",
            "hour" | "hours" => "h",
            "min" | "mins" | "minute" | "minutes" => "m",
            w => w,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The timer is made inside the task: made on the gpui thread, outside any
/// tokio runtime, it panics and aborts the app.
fn fetch(id: String) -> tokio::task::JoinHandle<Result<anyhow::Result<RemoteSystemSnapshot>, tokio::time::error::Elapsed>> {
    runtime().spawn(async move { tokio::time::timeout(SNAPSHOT_TIMEOUT, ssh::remote_system_snapshot(id)).await })
}

impl Workspace {
    /// Flutter's ProfileOsDetected: the profile behind `ssh_id` gets the logo
    /// for `os`, written to profiles.json only when it changes.
    // ponytail: a profile panel save running at the same moment can overwrite
    // this write; the logo then comes back on the next connect.
    fn os_detected(&mut self, ssh_id: &str, os: &str) {
        if os.trim().is_empty() {
            return;
        }
        let Some(id) = self.sessions.iter().find(|s| s.ssh_id == ssh_id).map(|s| s.profile_id.clone()) else { return };
        let asset = crate::icons::os_icon_asset_for(os);
        let Some(profile) = self.profiles.iter_mut().find(|p| p.id == id && p.os_icon_asset != asset) else { return };
        profile.os_icon_asset = asset.into();
        let store = self.store.clone();
        runtime().spawn_blocking(move || crate::store::set_field(&store, &id, "osIconAsset", asset));
    }

    /// Starts, restarts or stops the poll so it follows the visible session.
    /// Called every render; only acts when the wanted session changed.
    pub(crate) fn sync_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let want = match self.sessions.get(self.active_session) {
            Some(s) if self.view == View::Terminals => Some(s.ssh_id.clone()),
            _ => None,
        };
        if want == self.polled {
            return;
        }
        self.polled = want.clone();
        self.footer = Footer::Loading;
        // Dropping the old task cancels it.
        self.poll = want.map(|id| {
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    let footer = footer_from(fetch(id.clone()).await);
                    if this
                        .update(cx, |this, cx| {
                            if let Footer::Ready(s) = &footer {
                                this.os_detected(&id, &s.os);
                            }
                            this.footer = footer;
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    cx.background_executor().timer(POLL).await;
                }
            })
        });
    }
}

fn meter(p: &Palette, label: &'static str, used: u64, total: u64) -> impl IntoElement {
    let known = total > 0;
    let ratio = if known { (used as f64 / total as f64).clamp(0., 1.) } else { 0. };
    let level = if ratio >= 0.95 {
        p.danger
    } else if ratio >= 0.85 {
        p.amber
    } else {
        p.text
    };
    let value = if known { format!("{} / {}", bytes_label(used), bytes_label(total)) } else { "--".into() };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().text_color(rgb(p.muted)).child(label))
        .child(div().child(value))
        .when(known, |d| {
            d.child(
                div()
                    .w(px(48.))
                    .h(px(4.))
                    .rounded_sm()
                    .bg(rgb(p.border))
                    .child(
                        div()
                            .h_full()
                            .w(px(48. * ratio as f32))
                            .rounded_sm()
                            .bg(rgb(if level == p.text { p.muted } else { level })),
                    ),
            )
            .child(div().text_color(rgb(level)).child(format!("{}%", (ratio * 100.).round())))
        })
}

pub fn footer(f: &Footer, p: &Palette) -> impl IntoElement {
    let bar = div()
        .flex()
        .items_center()
        .gap_4()
        .px_3()
        .py_1()
        .text_xs()
        .border_t_1()
        .border_color(rgb(p.border))
        .text_color(rgb(p.text));
    match f {
        Footer::Unavailable => bar.text_color(rgb(p.amber)).child("System info unavailable"),
        Footer::Loading => bar.text_color(rgb(p.muted)).child("--"),
        Footer::Ready(s) => {
            let os = s.os.split_whitespace().next().unwrap_or("--").to_string();
            bar.child(os)
                .child(format!("Up {}", short_uptime(&s.uptime)))
                .child(meter(p, "Memory", s.memory_used_bytes, s.memory_total_bytes))
                .child(meter(p, "Disk", s.disk_used_bytes, s.disk_total_bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_label_units() {
        assert_eq!(bytes_label(0), "0 B");
        assert_eq!(bytes_label(1536), "1.5 KB");
        assert_eq!(bytes_label(8 << 30), "8.0 GB");
        assert_eq!(bytes_label(512), "512 B");
        assert_eq!(bytes_label(16 << 30), "16 GB");
    }

    #[test]
    fn timeout_maps_to_unavailable() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let hung = rt.block_on(async {
            let never = std::future::pending::<Result<RemoteSystemSnapshot, ()>>();
            tokio::time::timeout(Duration::from_millis(1), never).await
        });
        assert!(matches!(footer_from(Ok(hung)), Footer::Unavailable));
    }

    /// Like the gpui thread: no tokio runtime here. An unknown session is an error, not a crash.
    #[test]
    fn fetch_from_outside_the_runtime() {
        let r = runtime().block_on(fetch("no-such-session".into()));
        assert!(matches!(footer_from(r), Footer::Unavailable));
    }

    #[test]
    fn short_uptime_shortens() {
        assert_eq!(short_uptime(" 10:01:02 up 3 days,  4:05,  2 users,  load average: 0.1"), "3 d 4:05");
        assert_eq!(short_uptime("up 5 min"), "5 m");
        assert_eq!(short_uptime("up 2 hours, 3 minutes"), "2 h 3 m");
        assert_eq!(short_uptime("  "), "--");
        assert_eq!(short_uptime("10:01 up 1 day, 1 user, load average: 0"), "1 d");
    }
}
