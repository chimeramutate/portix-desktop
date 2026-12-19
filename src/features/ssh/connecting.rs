//! The loading screen while an SSH or SFTP connect runs, as the Flutter app
//! draws it: a stepper (profile, password, connecting, connected) with a
//! spinning ring on the current step, "(slow)" after 10 s, and a Cancel the
//! Flutter app lacks. It covers the content area only; the rail and side
//! panel stay usable.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use portix_ui::{self as ui, Palette, gpui};
use gpui::{
    Animation, AnimationExt, AnyElement, Context, FocusHandle, FontWeight, MouseButton, PathBuilder, Window, canvas, div, img,
    point, prelude::*, px, rgb,
};

use crate::app::actions::DialogCancel;
use crate::ui::form_widgets::{button, profile_color};
use crate::ui::icons::{Glyph, glyph, os_logo};
use crate::workspace::{View, Workspace};

/// After this long the screen says the host may be slow or unreachable.
const SLOW: Duration = Duration::from_secs(10);
/// The time shows from here on; a quick connect never shows a counter.
const SHOW_TIME: Duration = Duration::from_secs(5);

/// Hops' (host, port), outermost first: one live attempt's identity.
pub type Keys = Vec<(String, u16)>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stage {
    /// Reading saved passwords from Keychain.
    Credentials,
    /// The engine is connecting, signing in and opening the shell or SFTP.
    Connecting,
    /// A dialog (password, host key, prompt) is open; it covers this screen.
    Waiting,
}

/// Where a connect shows its progress.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    /// A first connect: over the view it was started from, only there.
    View(View),
    /// A Reconnect: inside the terminal or Files tab it is for.
    Terminal(u64),
    Files(u64),
    /// A tunnel starting: on its own row of the Tunnels page, never full screen.
    Tunnel(u64),
}

pub struct Connecting {
    pub keys: Keys,
    pub place: Place,
    pub name: String,
    /// "via <jump profile>" if any; the user name and host are not shown.
    pub via: Option<String>,
    pub files: bool,
    /// The target signs in with a password: the stepper gets a "Loading" step.
    pub password: bool,
    /// The card's OS logo asset and profile color, for the first step.
    pub os_icon: String,
    pub color: String,
    pub stage: Stage,
    pub started: Instant,
    /// The result is thrown away when it comes; the screen hides now.
    pub cancelled: bool,
}

#[derive(Default)]
pub struct Connects {
    list: Vec<Connecting>,
    ticking: bool,
}

impl Connects {
    pub fn begin(&mut self, c: Connecting) {
        self.list.retain(|x| x.keys != c.keys);
        self.list.push(c);
    }

    pub fn set_stage(&mut self, keys: &Keys, stage: Stage) {
        if let Some(c) = self.list.iter_mut().find(|c| &c.keys == keys) {
            c.stage = stage;
        }
    }

    pub fn end(&mut self, keys: &Keys) {
        self.list.retain(|c| &c.keys != keys);
    }

    pub fn cancel(&mut self, keys: &Keys) {
        if let Some(c) = self.list.iter_mut().find(|c| &c.keys == keys) {
            c.cancelled = true;
        }
    }

    pub fn is_cancelled(&self, keys: &Keys) -> bool {
        self.list.iter().any(|c| &c.keys == keys && c.cancelled)
    }

    /// What the screen shows: not cancelled, not behind a dialog. Newest last.
    pub fn shown(&self) -> Vec<&Connecting> {
        self.list.iter().filter(|c| !c.cancelled && c.stage != Stage::Waiting).collect()
    }

    /// The live connect for `place`, if any.
    pub fn at(&self, place: Place) -> Option<&Connecting> {
        self.list.iter().rev().find(|c| c.place == place && !c.cancelled)
    }
}

/// "12s", "1m 5s", as the Flutter overlay writes it.
pub fn elapsed_label(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 { format!("{s}s") } else { format!("{}m {}s", s / 60, s % 60) }
}

/// The steps after the profile, Flutter's titles: with a password step or without.
fn steps(password: bool) -> &'static [(Glyph, &'static str)] {
    if password {
        &[(Glyph::Lock, "Loading"), (Glyph::Wifi, "Connecting..."), (Glyph::Wifi, "Connected")]
    } else {
        &[(Glyph::Cable, "Connecting..."), (Glyph::Wifi, "Connected")]
    }
}

/// Index into `steps` of the one in progress.
fn current(stage: Stage, password: bool) -> usize {
    match (stage, password) {
        (Stage::Connecting, true) => 1,
        _ => 0,
    }
}

/// A ring with a gap, turning: the current step's progress mark.
pub(crate) fn spinner(id: &'static str, size: f32, color: u32) -> impl IntoElement {
    div().size(px(size)).with_animation(id, Animation::new(Duration::from_millis(900)).repeat(), move |d, t| {
        d.child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let r = f32::from(b.size.width) / 2. - 1.5;
                    let c = b.center();
                    let mut path = PathBuilder::stroke(px(2.));
                    let start = t * TAU;
                    for k in 0..=36 {
                        // Three quarters of the circle.
                        let a = start + k as f32 / 36. * TAU * 0.75;
                        let at = point(c.x + px(r * a.cos()), c.y + px(r * a.sin()));
                        if k == 0 { path.move_to(at) } else { path.line_to(at) }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, rgb(color));
                    }
                },
            )
            .size_full(),
        )
    })
}

impl Workspace {
    /// Redraws once a second while the screen shows, so the time moves.
    pub(crate) fn tick_connects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.connects.ticking {
            return;
        }
        self.connects.ticking = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this
                    .update_in(cx, |this, window, cx| {
                        this.start_queued(window, cx);
                        let more = !this.connects.list.is_empty() || !this.queued_connects.is_empty();
                        this.connects.ticking = more;
                        cx.notify();
                        more
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    /// Starts the queued Reconnects whose server is free again.
    fn start_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A tab closed while it waited takes its Reconnect with it.
        let view = self.view;
        let open = |ws: &Self, kind| match crate::features::ssh::session::place_of(kind, view) {
            Place::Terminal(tab) => ws.sessions.iter().any(|s| s.tab == tab),
            Place::Files(tab) => ws.files.iter().any(|f| f.id == tab),
            Place::Tunnel(rule) => ws.tunnel_starting(rule),
            Place::View(_) => true,
        };
        let queued: Vec<_> = std::mem::take(&mut self.queued_connects).into_iter().filter(|(_, k, _)| open(self, *k)).collect();
        let (ready, wait): (Vec<_>, Vec<_>) = queued.into_iter().partition(|(_, _, keys)| !self.attempts.busy(keys));
        self.queued_connects = wait;
        for (profile, kind, _) in ready {
            self.connect_profile_as(profile, kind, window, cx);
        }
    }

    /// Drops a queued Reconnect: its tab shows its Disconnected state again.
    pub(crate) fn cancel_queued(&mut self, place: Place, cx: &mut Context<Self>) {
        self.queued_connects.retain(|(_, k, _)| crate::features::ssh::session::place_of(*k, self.view) != place);
        self.unmark_reconnecting(place);
        cx.notify();
    }

    fn unmark_reconnecting(&mut self, place: Place) {
        match place {
            Place::Terminal(tab) => self.sessions.iter_mut().filter(|s| s.tab == tab).for_each(|s| s.reconnecting = false),
            Place::Files(tab) => self.files.iter_mut().filter(|f| f.id == tab).for_each(|f| f.reconnecting = false),
            Place::Tunnel(rule) => self.tunnel_ended(rule, None),
            Place::View(_) => {}
        }
    }

    pub(crate) fn cancel_connect(&mut self, keys: Keys, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.connects.list.iter().find(|c| c.keys == keys).map(|c| c.place);
        self.connects.cancel(&keys);
        // A cancelled Reconnect hands its tab back at once, not when the result comes.
        match place {
            Some(place @ (Place::Terminal(_) | Place::Files(_) | Place::Tunnel(_))) => self.unmark_reconnecting(place),
            _ => window.focus(&self.grid_focus),
        }
        cx.notify();
    }

    /// A Reconnect's progress inside its own tab: a turning ring, what it is
    /// doing and for how long, and Cancel. None once it ended.
    pub(crate) fn reconnect_progress(&self, place: Place, p: &'static Palette, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let queued = self.queued_connects.iter().any(|(_, k, _)| crate::features::ssh::session::place_of(*k, self.view) == place);
        if queued {
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_none().child(spinner("reconnect-wait", 18., p.muted)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .flex()
                            .flex_col()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child("Waiting to reconnect\u{2026}"))
                            .child(div().text_xs().text_color(rgb(p.muted)).child("Another connect to this server is going. This one starts when it ends.")),
                    )
                    .child(button(p, "reconnect-wait-cancel", "Cancel", false).on_click(cx.listener(move |this, _, _, cx| this.cancel_queued(place, cx)))),
            );
        }
        let c = self.connects.at(place)?;
        let elapsed = c.started.elapsed();
        let slow = elapsed >= SLOW;
        let doing = match c.stage {
            Stage::Credentials => "Reading saved credentials\u{2026}",
            Stage::Waiting => "Waiting for your answer\u{2026}",
            _ => "Reconnecting\u{2026}",
        };
        let time = if elapsed >= SHOW_TIME { format!("  {}", elapsed_label(elapsed)) } else { String::new() };
        let keys = c.keys.clone();
        Some(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_none().child(spinner("reconnect-spin", 18., if slow { p.amber } else { p.accent })))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.))
                        .flex()
                        .flex_col()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("{doing}{time}")))
                        .child(div().text_xs().text_color(rgb(p.muted)).child(if slow {
                            "Taking longer than usual. The server may be slow or unreachable.".to_string()
                        } else {
                            format!("Connecting to {} again.", c.name)
                        })),
                )
                .child(button(p, "reconnect-cancel", "Cancel", false).on_click(cx.listener(move |this, _, window, cx| this.cancel_connect(keys.clone(), window, cx)))),
        )
    }

    pub(crate) fn connecting_screen(&self, focus: &FocusHandle, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown: Vec<_> = self.connects.shown().into_iter().filter(|c| c.place == Place::View(self.view)).collect();
        let c = shown.last()?;
        let others = shown.len() - 1;
        let keys = c.keys.clone();
        let cancel_keys = keys.clone();
        let elapsed = c.started.elapsed();
        let slow = elapsed >= SLOW;
        let ring = if slow { p.amber } else { p.accent };
        let now = current(c.stage, c.password);

        // One node: a circle with its icon, the title under it.
        let node = |icon: AnyElement, title: String, done: bool, active: bool| {
            let edge = if done || active { p.accent } else { p.border };
            div()
                .w(px(84.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .relative()
                        .size(px(44.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .when(!active, |d| d.border_1().border_color(rgb(edge)))
                        .when(active, |d| d.child(div().absolute().inset_0().child(spinner("connect-spin", 44., ring))))
                        .child(icon),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_center()
                        .text_xs()
                        .text_color(rgb(if done || active { p.accent } else { p.muted }))
                        .child(title),
                )
        };
        let line = |reached: bool| div().mt(px(22.)).w(px(28.)).h(px(1.)).flex_none().bg(rgb(if reached { p.accent } else { p.border }));
        let profile_icon = match os_logo(&c.os_icon) {
            Some(logo) => img(logo).size(px(24.)).into_any_element(),
            None => ui::server_icon(profile_color(p, &c.color), 24.).into_any_element(),
        };
        let mut stepper = div().flex().items_start().justify_center().child(node(profile_icon, c.name.clone(), true, false));
        for (ix, (icon, title)) in steps(c.password).iter().enumerate() {
            let (done, active) = (ix < now, ix == now);
            let tint = if done || active { p.accent } else { p.muted };
            let icon = img(glyph(if done { Glyph::Check } else { *icon }, tint)).size(px(18.)).into_any_element();
            stepper = stepper.child(line(ix <= now)).child(node(icon, (*title).to_owned(), done, active));
        }

        let title = match (slow, c.files) {
            (true, _) => "Connecting (slow)...",
            (false, true) => "Connecting to server",
            (false, false) => "Connecting session",
        };
        let message = match (c.stage, c.files) {
            (Stage::Credentials, _) => "Reading saved credentials...",
            (_, true) => "Establishing SFTP connection...",
            (_, false) => "Establishing SSH connection...",
        };
        let time = (elapsed >= SHOW_TIME).then(|| elapsed_label(elapsed));
        let card = div()
            .w(px(520.))
            .p(px(20.))
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface_dark))
            .shadow_lg()
            .child(stepper)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(rgb(if slow { p.amber } else { p.text })).child(title))
                    .children(c.via.clone().map(|v| div().text_xs().text_color(rgb(p.muted)).child(v)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .child(match &time {
                                Some(t) => format!("{message}  {t}"),
                                None => message.to_owned(),
                            }),
                    )
                    .when(slow, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_center()
                                .text_color(rgb(p.muted))
                                .child("This is taking longer than usual. The remote host may be slow or unreachable."),
                        )
                    })
                    .when(others > 0, |d| d.child(div().text_xs().text_color(rgb(p.muted)).child(format!("{others} more connecting")))),
            )
            .child(
                button(p, "connect-cancel", "Cancel", false)
                    .tooltip(ui::tooltip("Stop connecting (Esc)".into()))
                    .on_click(cx.listener(move |this, _, window, cx| this.cancel_connect(cancel_keys.clone(), window, cx))),
            );
        Some(
            div()
                .id("connecting")
                .key_context("Dialog")
                .track_focus(focus)
                .on_action(cx.listener(move |this, _: &DialogCancel, window, cx| this.cancel_connect(keys.clone(), window, cx)))
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(ui::alpha(p.bg, 0.86))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(host: &str) -> Connecting {
        Connecting {
            keys: vec![(host.into(), 22)],
            place: Place::View(View::Profiles),
            name: host.into(),
            via: None,
            files: false,
            password: false,
            os_icon: String::new(),
            color: String::new(),
            stage: Stage::Credentials,
            started: Instant::now(),
            cancelled: false,
        }
    }

    #[test]
    fn shown_hides_cancelled_and_waiting() {
        let mut cs = Connects::default();
        cs.begin(c("a"));
        cs.begin(c("b"));
        assert_eq!(cs.shown().len(), 2);
        let b = vec![("b".to_owned(), 22)];
        cs.set_stage(&b, Stage::Waiting);
        assert_eq!(cs.shown().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["a"]);
        let a = vec![("a".to_owned(), 22)];
        cs.cancel(&a);
        assert!(cs.is_cancelled(&a));
        assert!(cs.shown().is_empty());
        cs.end(&a);
        assert!(!cs.is_cancelled(&a));
    }

    #[test]
    fn elapsed() {
        assert_eq!(elapsed_label(Duration::from_millis(3400)), "3s");
        assert_eq!(elapsed_label(Duration::from_secs(65)), "1m 5s");
    }

    #[test]
    fn steps_follow_flutter() {
        let titles = |pw| steps(pw).iter().map(|s| s.1).collect::<Vec<_>>();
        assert_eq!(titles(true), ["Loading", "Connecting...", "Connected"]);
        assert_eq!(titles(false), ["Connecting...", "Connected"]);
        assert_eq!(current(Stage::Credentials, true), 0);
        assert_eq!(current(Stage::Connecting, true), 1);
        assert_eq!(current(Stage::Credentials, false), 0);
        assert_eq!(current(Stage::Connecting, false), 0);
    }
}
