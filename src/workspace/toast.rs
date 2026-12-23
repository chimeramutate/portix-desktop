//! A short note in the window's bottom-right corner when something worked:
//! what happened, the file it touched, and a way to see that file. It goes
//! after a few seconds. A failure or warning shows in the same corner, red,
//! and stays until it is closed or the next action clears it.

use std::path::PathBuf;
use std::time::Duration;

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, FontWeight, div, img, prelude::*, px, rgb};

use super::Workspace;
use crate::infra::app_update::{self, Installed, Ready};
use crate::infra::runtime::runtime;
use crate::infra::sftp::apps;
use crate::ui::form_widgets::small_button;
use crate::ui::icons::{Glyph, glyph};

const SHOWN: Duration = Duration::from_secs(6);

pub struct Toast {
    title: String,
    detail: String,
    /// The file to show in Finder, and the full path for the tooltip.
    file: Option<PathBuf>,
    id: u64,
}

impl Workspace {
    /// Downloads the newer Portix's installer and starts it, or says why not.
    pub(crate) fn update_portix(&mut self, cx: &mut Context<Self>) {
        let Some(release) = self.update.clone().filter(|_| !self.updating) else { return };
        self.updating = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            // The one found at start may be old by now: a Portix left open for days
            // would otherwise step through each release in turn.
            let release = runtime().spawn_blocking(crate::infra::app_update::check).await.ok().and_then(Result::ok).flatten().unwrap_or(release);
            let version = release.version().to_owned();
            let done = runtime().spawn_blocking(move || crate::infra::app_update::install(&release)).await.unwrap_or_else(|e| Err(e.to_string()));
            let watch = this.update(cx, |this, cx| {
                this.updating = false;
                let mut watch = None;
                match done {
                    Ok(Installed::Ready(ready)) => this.updated(ready, &version, cx),
                    Ok(Installed::ByHand(next, program)) => {
                        this.toast("Updating Portix".into(), next, None, cx);
                        watch = program;
                    }
                    Err(e) => this.open_error = Some(("Could not update Portix".into(), e)),
                }
                cx.notify();
                watch
            });
            // Installed by its package manager: once its file is replaced, it can relaunch.
            let Some(program) = watch.ok().flatten() else { return };
            let Some(at) = app_update::modified(&program) else { return };
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                if app_update::changed_since(&program, at) {
                    let _ = this.update(cx, |this, cx| this.updated(Ready::Start(program.clone()), &version, cx));
                    return;
                }
            }
        })
        .detach();
    }

    /// The newer Portix is in place: the top bar's button relaunches into it.
    fn updated(&mut self, ready: Ready, version: &str, cx: &mut Context<Self>) {
        self.ready = Some(ready);
        self.toast(format!("Portix {version} is ready"), "Relaunch in the top bar starts it; open sessions close.".into(), None, cx);
    }

    /// Quits into the newer Portix.
    pub(crate) fn relaunch_portix(&mut self, cx: &mut Context<Self>) {
        let Some(ready) = &self.ready else { return };
        match app_update::relaunch(ready) {
            Ok(()) => cx.quit(),
            Err(e) => self.open_error = Some(("Could not relaunch Portix".into(), e.to_string())),
        }
        cx.notify();
    }

    /// Looks for a newer Portix now, from Help, and says what it found.
    pub(crate) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = runtime().spawn_blocking(crate::infra::app_update::check).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match found {
                    Ok(Some(release)) => {
                        let title = format!("Portix {} is out", release.version());
                        this.update = Some(release);
                        this.toast(title, "Update in the top bar gets it.".into(), None, cx);
                    }
                    Ok(None) => this.toast("Portix is up to date".into(), format!("Version {} is the latest.", crate::infra::extensions::PORTIX), None, cx),
                    Err(e) => this.toast("Could not check for updates".into(), e, None, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toast(&mut self, title: String, detail: String, file: Option<PathBuf>, cx: &mut Context<Self>) {
        self.toast_made += 1;
        let id = self.toast_made;
        self.toast = Some(Toast { title, detail, file, id });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOWN).await;
            // Only this toast; a newer one keeps its own time.
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|t| t.id == id) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The corner notes: a failed connect, then a failure, then a toast, newest at the bottom.
    /// They float over the views, so nothing under them moves.
    pub(super) fn notes_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let failed = self.open_error.clone().map(|(title, detail)| {
            let close = close_button(p, "error-close").on_click(cx.listener(|this, _, _, cx| {
                this.open_error = None;
                cx.notify();
            }));
            let icon = img(glyph(Glyph::Close, p.danger)).size(px(18.)).flex_none().into_any_element();
            note(p, icon, title, div().text_xs().text_color(rgb(p.muted)).child(detail).into_any_element(), None, close)
        });
        let toast = self.toast_view(p, cx);
        let connect = self.connect_failed_view(p, cx);
        (connect.is_some() || failed.is_some() || toast.is_some()).then(|| {
            div().absolute().right_4().bottom_4().w(px(360.)).flex().flex_col().gap_2().children(connect).children(failed).children(toast).into_any_element()
        })
    }

    fn toast_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.toast.as_ref()?;
        let file = t.file.clone();
        let close = close_button(p, "toast-close").on_click(cx.listener(|this, _, _, cx| {
            this.toast = None;
            cx.notify();
        }));
        let detail = div().text_xs().text_color(rgb(p.muted)).child(t.detail.clone());
        let detail = match &t.file {
            Some(f) => detail.id("toast-detail").tooltip(ui::tooltip(f.display().to_string().into())).into_any_element(),
            None => detail.into_any_element(),
        };
        let file_button = file.map(|f| {
            div().pt_1().child(small_button(p, "toast-reveal", if cfg!(target_os = "macos") { "Show in Finder" } else if cfg!(windows) { "Show in Explorer" } else { "Show in folder" }).on_click(move |_, _, _| {
                let f = f.clone();
                runtime().spawn_blocking(move || apps::reveal(&f));
            }))
            .into_any_element()
        });
        let icon = img(glyph(Glyph::Check, p.green)).size(px(18.)).flex_none().into_any_element();
        Some(note(p, icon, t.title.clone(), detail, file_button, close))
    }
}

pub(crate) fn close_button(p: &'static Palette, id: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_1()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(rgb(p.muted))
        .hover(|h| h.bg(rgb(p.surface_card)))
        .tooltip(ui::tooltip("Dismiss".into()))
        .child("\u{d7}")
}

/// A card for the corner: icon, title over detail and anything under it, and its close button.
pub(crate) fn note(p: &'static Palette, icon: AnyElement, title: String, detail: AnyElement, more: Option<AnyElement>, close: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .occlude()
        .flex()
        .items_start()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(p.border))
        .bg(rgb(p.surface))
        // Floats over the content, so it needs an edge to read as on top.
        .shadow_md()
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                .child(detail)
                .children(more),
        )
        .child(close)
        .into_any_element()
}
