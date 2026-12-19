//! First-run tours: the first time a view shows, its tour points at the
//! controls that matter there. Help → Show Tour Again shows them once more.

use portix_tour::{Seen, Step, Tour, TourEvent, TourState, anchor_bounds};
use portix_ui::gpui::{AnyElement, Context, Window};

use super::{View, Workspace};
use crate::infra::settings;

/// The tour for what is on screen: the new-profile form, the gallery, or Files.
fn tour_for(view: View, new_form: bool) -> Option<&'static str> {
    match view {
        View::Profiles if new_form => Some("new_profile"),
        View::Profiles => Some("gallery"),
        View::Files => Some("files"),
        _ => None,
    }
}

fn tour(id: &'static str) -> Tour {
    let step = |anchor: &'static str, title: &'static str, body: &'static str| Step { anchor: anchor.into(), title: title.into(), body: body.into() };
    let steps = match id {
        "gallery" => vec![
            step("tour-new-profile", "Add a server", "New profile adds an SSH server, or S3 or WebDAV storage, then asks for a name, where it is and how to sign in."),
            step("tour-profile-files", "Import and export", "Bring profiles in from a file, or save them to one for another computer."),
            step("tour-layout", "Gallery or list", "Show the profiles as cards or as rows."),
            step("tour-groups", "Groups", "Profiles sorted by group. Pick one to see only its profiles."),
        ],
        "new_profile" => vec![
            step("tour-identity", "1. Identity", "A name and a group. Tags and a color are optional and help you find it later."),
            step("tour-endpoint", "2. Endpoint", "The host or IP, the port (22 unless the server says otherwise) and the user."),
            step("tour-auth", "3. Authentication", "A password or an SSH key. Passwords go to the system keychain, never to a file."),
            step("tour-save", "4. Save", "The profile joins the list, ready to open in a terminal or in Files."),
        ],
        _ => vec![
            step("tour-files-local", "This computer", "Your own files. Select some and Upload sends them to the server."),
            step("tour-files-remote", "The server", "The server's files, over SFTP. Download brings the selected ones here."),
            step("tour-files-actions", "What to do with them", "Upload, Download, Rename, Move and more, for what is selected."),
        ],
    };
    Tour { id: id.into(), steps }
}

/// Every tour id, the appearance picker's included.
const ALL: [&str; 4] = [super::appearance::SEEN_ID, "gallery", "new_profile", "files"];

/// The file listing the tours already shown, beside settings.json.
/// Tours are for a new install: where an earlier Portix left profiles or
/// settings but never asked how it looks, an update brought the tours, and
/// they count as shown. The demo seeds its profiles, yet starts like a new install.
pub(crate) fn seen(store: &std::path::Path) -> Seen {
    let mut seen = Seen::load(settings::path(store).with_file_name("tours_seen"));
    let used = store.exists() || settings::path(store).exists();
    if !seen.contains(super::appearance::SEEN_ID) && used && !crate::infra::ssh::backend::on() {
        for id in ALL {
            let _ = seen.mark(id);
        }
    }
    seen
}

impl Workspace {
    /// Starts the tour of what is on screen, the first time it shows.
    /// Called in render, from the bounds the last frame laid out.
    pub(super) fn maybe_start_tour(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A key changed the view under the tour: its control is gone, so is the tour.
        if self.tour.as_ref().is_some_and(|t| anchor_bounds(&t.step().anchor, cx).is_none()) {
            self.end_tour(window);
        }
        // Not over another menu, dialog or message: those come first.
        // First start: how Portix looks is asked before any tour.
        if !self.appearance_open && !self.tours_seen.contains(super::appearance::SEEN_ID) && self.asking.is_none() {
            // Noted now: a first start quit with the picker open is still a new install.
            let _ = self.tours_seen.mark(super::appearance::SEEN_ID);
            self.open_appearance(window, cx);
        }
        let busy = self.appearance_open
            || self.tour.is_some()
            || self.asking.is_some()
            || self.app_menu.is_some()
            || self.card_menu.is_some()
            || self.file_menu.is_some()
            || self.theme_picker
            || self.open_error.is_some()
            || self.extensions.pending.is_some();
        let new_form = self.panel.as_ref().is_some_and(|p| p.editing.is_none());
        let Some(id) = tour_for(self.view, new_form).filter(|id| !busy && !self.tours_seen.contains(id)) else { return };
        match TourState::start(tour(id), |a| anchor_bounds(a, cx).is_some()) {
            Some(t) => {
                // Shown even if the note cannot be written; it just shows again next start.
                let _ = self.tours_seen.mark(id);
                self.tour = Some(t);
                self.tour_return = window.focused(cx);
                window.focus(&self.tour_focus);
            }
            // The view has just appeared: its anchors ask for the next frame themselves.
            None => {}
        }
    }

    pub(super) fn tour_view(&self, p: &'static portix_ui::Palette, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let entity = cx.entity();
        portix_tour::overlay(self.tour.as_ref()?, p, &self.tour_focus, window, cx, move |e, window, cx| {
            entity.update(cx, |this, cx| this.on_tour(e, window, cx));
        })
    }

    fn on_tour(&mut self, e: TourEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tour.as_mut() else { return };
        match e {
            TourEvent::Back => t.back(),
            TourEvent::Next if t.next() => {}
            _ => self.end_tour(window),
        }
        cx.notify();
    }

    fn end_tour(&mut self, window: &mut Window) {
        if self.tour.take().is_some() {
            // Focus never stays on the card that is gone, or menu actions would reach nothing.
            window.focus(&self.tour_return.take().unwrap_or_else(|| self.root_focus.clone()));
        }
    }

    /// Help → Show Tour Again: every tour shows once more, this view's now.
    pub(super) fn show_tours_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The appearance picker stays asked: View → Appearance… is where it lives now.
        if let Err(e) = self.tours_seen.clear().and_then(|()| self.tours_seen.mark(super::appearance::SEEN_ID)) {
            self.open_error = Some(("Could not reset the tours".into(), e));
        }
        self.end_tour(window);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_view_has_its_tour() {
        assert_eq!(tour_for(View::Profiles, false), Some("gallery"));
        assert_eq!(tour_for(View::Profiles, true), Some("new_profile"));
        assert_eq!(tour_for(View::Profiles, false), Some("gallery"), "editing a profile is not the new-profile form");
        assert_eq!(tour_for(View::Files, false), Some("files"));
        assert_eq!(tour_for(View::Terminals, false), None);
        for id in &ALL[1..] {
            let t = tour(id);
            let anchors: std::collections::HashSet<_> = t.steps.iter().map(|s| s.anchor.clone()).collect();
            assert!(!t.steps.is_empty() && anchors.len() == t.steps.len(), "{id}");
        }
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("portix-tours-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_new_install_has_seen_nothing() {
        let s = seen(&dir("new").join("profiles.json"));
        assert!(ALL.iter().all(|id| !s.contains(id)));
    }

    #[test]
    fn an_update_has_seen_every_tour() {
        for file in ["profiles.json", "settings.json"] {
            let d = dir(file);
            std::fs::write(d.join(file), "[]").unwrap();
            let s = seen(&d.join("profiles.json"));
            assert!(ALL.iter().all(|id| s.contains(id)), "{file}");
        }
    }

    #[test]
    fn show_tour_again_lasts_past_a_restart() {
        let d = dir("again");
        let store = d.join("profiles.json");
        std::fs::write(&store, "[]").unwrap();
        let mut s = seen(&store);
        s.clear().and_then(|()| s.mark(crate::workspace::appearance::SEEN_ID)).unwrap();
        let s = seen(&store);
        assert!(!s.contains("gallery") && s.contains("appearance"));
    }
}
