//! Zooming the whole window, as a browser zooms a page. The level is saved.

use portix_ui::gpui::{Context, Window};

use super::Workspace;
use crate::infra::settings;

/// The levels Zoom In and Zoom Out step through, as browsers have them.
const LEVELS: [f32; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1., 1.1, 1.25, 1.5, 1.75, 2.];

/// The next level up or down from `zoom`; at either end it stays.
pub fn step(zoom: f32, up: bool) -> f32 {
    let found = if up { LEVELS.iter().find(|&&l| l > zoom + 0.001) } else { LEVELS.iter().rev().find(|&&l| l < zoom - 0.001) };
    found.copied().unwrap_or(if up { LEVELS[LEVELS.len() - 1] } else { LEVELS[0] })
}

/// The saved zoom, if it is one of the levels' range.
pub fn saved(text: Option<&str>) -> f32 {
    text.and_then(|t| t.parse::<f32>().ok()).filter(|z| (LEVELS[0]..=LEVELS[LEVELS.len() - 1]).contains(z)).unwrap_or(1.)
}

impl Workspace {
    pub(crate) fn set_ui_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        window.set_zoom(zoom);
        let reset = super::app_menu::keys(&crate::app::actions::UiZoomReset, cx);
        self.toast(format!("Zoom {}%", (window.zoom() * 100.).round()), format!("{reset} returns to 100%."), None, cx);
        if let Err(e) = settings::set(&settings::path(&self.store), settings::UI_ZOOM, &window.zoom().to_string()) {
            self.open_error = Some(("Zoom not saved".into(), e));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_through_the_levels() {
        assert_eq!(step(1., true), 1.1);
        assert_eq!(step(1., false), 0.9);
        assert_eq!(step(2., true), 2.);
        assert_eq!(step(0.5, false), 0.5);
        assert_eq!(step(1.05, true), 1.1, "a level between steps goes to the next one");
        assert_eq!(saved(Some("1.25")), 1.25);
        assert_eq!(saved(Some("9")), 1.);
        assert_eq!(saved(Some("x")), 1.);
        assert_eq!(saved(None), 1.);
    }
}
