//! How see-through the terminal background is: a slider in the theme picker
//! (drag, click, mouse wheel, arrow keys). Below 100% the window blurs what is
//! behind it, so text stays readable.

use std::cell::Cell;
use std::rc::Rc;

use portix_terminal::portix::theme::clamp_opacity;
use portix_ui::{Palette, gpui};
use gpui::{
    Bounds, Context, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, ScrollWheelEvent, Window, WindowBackgroundAppearance,
    canvas, div, prelude::*, px, relative, rgb,
};

use crate::infra::settings;
use crate::workspace::Workspace;

const MIN: f32 = 0.3;
const STEP: f32 = 0.05;
/// Wheel travel, in pixels, for one step.
const WHEEL_STEP: f32 = 24.;

/// A place on the track, 0 at the left end, to an opacity in 5% steps.
pub fn from_fraction(f: f32) -> f32 {
    clamp_opacity(((MIN + f.clamp(0., 1.) * (1. - MIN)) / STEP).round() * STEP)
}

fn fraction(opacity: f32) -> f32 {
    (opacity - MIN) / (1. - MIN)
}

pub fn appearance(opacity: f32) -> WindowBackgroundAppearance {
    if opacity < 1. { WindowBackgroundAppearance::Blurred } else { WindowBackgroundAppearance::Opaque }
}

/// The track's last laid-out bounds, a drag in progress, and wheel travel not yet a step.
#[derive(Default)]
pub struct Slider {
    track: Rc<Cell<Bounds<Pixels>>>,
    pub(crate) dragging: bool,
    wheel: f32,
}

impl Workspace {
    /// Applies at once; `save` writes settings.json (not on every drag move).
    pub(crate) fn set_terminal_opacity(&mut self, opacity: f32, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let opacity = clamp_opacity(opacity);
        if opacity != self.opacity {
            self.opacity = opacity;
            window.set_background_appearance(appearance(opacity));
            for s in &self.sessions {
                s.view.update(cx, |v, cx| v.set_opacity(opacity, cx));
            }
        }
        if save && let Err(e) = settings::set(&settings::path(&self.store), settings::TERMINAL_OPACITY, &opacity.to_string()) {
            self.open_error = Some(("Opacity not saved".into(), e));
        }
        cx.notify();
    }

    pub(crate) fn slide_to(&mut self, x: Pixels, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let b = self.slider.track.get();
        if f32::from(b.size.width) > 0. {
            self.set_terminal_opacity(from_fraction(f32::from(x - b.origin.x) / f32::from(b.size.width)), save, window, cx);
        }
    }

    pub(crate) fn opacity_row(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fraction(self.opacity);
        let track = self.slider.track.clone();
        let slider = div()
            .id("opacity-slider")
            .tab_index(0)
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(20.))
            .cursor_pointer()
            .rounded(px(4.))
            .focus(|s| s.bg(rgb(p.surface_dark)))
            // Records where the track is, for clicks and drags.
            .child(canvas(move |b, _, _| track.set(b), |_, _, _, _| {}).absolute().inset_0())
            .child(div().absolute().left_0().right_0().top(px(8.)).h(px(4.)).rounded(px(2.)).bg(rgb(p.border)))
            .child(div().absolute().left_0().top(px(8.)).h(px(4.)).w(relative(f)).rounded(px(2.)).bg(rgb(p.accent)))
            .child(
                div().absolute().top(px(3.)).left(relative(f)).ml(px(-7.)).size(px(14.)).rounded_full().bg(rgb(p.text)).border_2().border_color(rgb(p.accent)),
            )
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, window, cx| {
                this.slider.dragging = true;
                this.slide_to(e.position.x, false, window, cx);
            }))
            .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, window, cx| {
                this.slider.wheel += f32::from(e.delta.pixel_delta(px(WHEEL_STEP)).y);
                let steps = (this.slider.wheel / WHEEL_STEP).trunc();
                if steps != 0. {
                    this.slider.wheel -= steps * WHEEL_STEP;
                    this.set_terminal_opacity(this.opacity + steps * STEP, true, window, cx);
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let d = match e.keystroke.key.as_str() {
                    "left" | "down" => -STEP,
                    "right" | "up" => STEP,
                    _ => return,
                };
                cx.stop_propagation();
                this.set_terminal_opacity(this.opacity + d, true, window, cx);
            }));
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_sm()
            .child(div().text_color(rgb(p.muted)).child("Opacity"))
            .child(slider)
            .child(div().w(px(36.)).flex().justify_end().child(format!("{}%", (self.opacity * 100.).round())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_to_opacity() {
        assert_eq!(from_fraction(0.), MIN);
        assert_eq!(from_fraction(1.), 1.);
        assert_eq!(from_fraction(-3.), MIN);
        assert_eq!(from_fraction(9.), 1.);
        assert!((from_fraction(0.5) - 0.65).abs() < 1e-6);
        assert!((from_fraction(0.52) - 0.65).abs() < 1e-6, "snaps to 5% steps");
        assert_eq!(from_fraction(f32::NAN), 1.);
        assert!((fraction(from_fraction(0.25)) - 0.25).abs() < 0.04);
    }
}
