//! Drawing the Extensions view: the side panel list, an extension's page, and
//! the install and uninstall questions.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, ClickEvent, Context, FontWeight, Stateful, Div, div, img, prelude::*, px, rgb};

use crate::app::actions::DialogCancel;
use portix_extension::manifest::{Capability, Manifest};
use crate::infra::extensions::Installed;
use crate::ui::dialogs;
use crate::ui::form_widgets::{button, danger_button, icon_button};
use crate::ui::icons::{Glyph, glyph};
use crate::workspace::Workspace;

/// An on/off switch; the label says what it switches, for screen readers and tooltips.
fn switch(p: &'static Palette, id: impl Into<gpui::ElementId>, on: bool, label: String) -> Stateful<Div> {
    div()
        .id(id)
        .tab_index(0)
        .w(px(30.))
        .h(px(18.))
        .flex_none()
        .flex()
        .items_center()
        .px(px(2.))
        .rounded_full()
        .cursor_pointer()
        .bg(rgb(if on { p.accent } else { p.border }))
        .when(on, |d| d.justify_end())
        .focus(|f| f.border_1().border_color(rgb(p.text)))
        .tooltip(ui::tooltip(label.into()))
        .child(div().size(px(14.)).rounded_full().bg(rgb(if on { p.bg } else { p.muted })))
}

fn size_label(bytes: u64) -> String {
    if bytes >= 1 << 20 { format!("{:.1} MB", bytes as f64 / 1048576.) } else { format!("{} KB", (bytes + 1023) >> 10) }
}

/// Each capability on its own line, as the user will grant it.
fn capabilities(p: &'static Palette, list: &[Capability]) -> Div {
    let rows: Vec<Div> = if list.is_empty() {
        vec![div().text_sm().text_color(rgb(p.muted)).child("Nothing beyond drawing its own view.")]
    } else {
        list.iter()
            .map(|perm| {
                let icon = match perm {
                    Capability::Storage => Glyph::Download,
                    Capability::Network(_) => Glyph::Wifi,
                    Capability::ProcessExec { .. } => Glyph::Cluster,
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(img(glyph(icon, p.muted)).size(px(16.)).flex_none())
                    .child(div().min_w_0().truncate().font_family(if matches!(perm, Capability::Network(_)) { "Menlo" } else { ".SystemUIFont" }).child(perm.describe()))
            })
            .collect()
    };
    div().flex().flex_col().gap(px(6.)).children(rows)
}

/// What it adds to Portix, one line each; views say when they will run.
fn contributions(p: &'static Palette, m: &Manifest) -> Div {
    let mut rows: Vec<Div> = Vec::new();
    if !m.terminal_themes.is_empty() {
        let n = m.terminal_themes.len();
        rows.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(img(glyph(Glyph::Palette, p.muted)).size(px(16.)).flex_none())
                .child(format!("{n} terminal theme{}, in the theme picker", if n == 1 { "" } else { "s" })),
        );
    }
    for v in &m.views {
        rows.push(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(img(glyph(Glyph::Extension, p.muted)).size(px(16.)).flex_none())
                .child(format!("A \"{}\" view, with its own entry in the rail", v.label)),
        );
    }
    if rows.is_empty() {
        rows.push(div().text_sm().text_color(rgb(p.muted)).child("Nothing yet."));
    }
    div().flex().flex_col().gap(px(6.)).children(rows)
}

impl Workspace {
    pub(crate) fn extensions_panel(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let e = &self.extensions;
        let rows = e.installed.iter().enumerate().map(|(ix, i)| {
            let selected = e.selected.as_ref() == Some(&i.manifest.id);
            let (id, toggle_id, on) = (i.manifest.id.clone(), i.manifest.id.clone(), i.enabled);
            div()
                .id(("ext-row", ix))
                .tab_index(0)
                .mx_2()
                .px_2()
                .py(px(6.))
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(p.selected)))
                .when(!selected, |d| d.hover(|h| h.bg(rgb(p.surface_dark))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_sm().child(i.manifest.name.clone()))
                        .child(div().text_xs().text_color(rgb(p.muted)).child(if i.enabled { i.manifest.version.clone() } else { format!("{} \u{b7} off", i.manifest.version) })),
                )
                .child(switch(p, ("ext-switch", ix), on, format!("{} {}", if on { "Turn off" } else { "Turn on" }, i.manifest.name)).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.set_extension_enabled(toggle_id.clone(), !on, cx);
                    },
                )))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.extensions.selected = Some(id.clone());
                    cx.notify();
                }))
        });
        let broken = e.broken.iter().map(|b| {
            div().mx_2().px_2().py(px(6.)).flex().flex_col().text_xs().child(div().text_color(rgb(p.danger)).child(format!("{} does not load", b.folder))).child(
                div().text_color(rgb(p.muted)).child(b.error.clone()),
            )
        });
        ui::side_panel(p, "Extensions")
            .child(
                div().px_3().pb_2().child(
                    icon_button(p, "ext-install", Glyph::Add, if e.busy { "Working\u{2026}" } else { "Install dev extension\u{2026}" }, false)
                        .w_full()
                        .tooltip(ui::tooltip("Install an extension from its folder (the one with extension.toml)".into()))
                        .on_click(cx.listener(|this, _, window, cx| this.pick_extension_file(window, cx))),
                ),
            )
            .child(
                div()
                    .px_4()
                    .py_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.muted))
                    .child(format!("Installed  {}", e.installed.len())),
            )
            .child(
                div()
                    .id("ext-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(rows)
                    .children(broken)
                    .child(self.store_section(p, cx)),
            )
    }

    /// The Store's offers under the installed list, with Refresh.
    fn store_section(&self, p: &'static Palette, cx: &mut Context<Self>) -> Div {
        let e = &self.extensions;
        let offers = e.store_offers();
        let header = div()
            .mt_3()
            .px_4()
            .py_1()
            .flex()
            .items_center()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.muted))
            .child(div().flex_1().child(format!("Store  {}", offers.len())))
            .child(
                div()
                    .id("store-refresh")
                    .tab_index(0)
                    .px_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|h| h.bg(rgb(p.surface_dark)))
                    .child(if e.store_loading { "Loading\u{2026}" } else { "Refresh" })
                    .on_click(cx.listener(|this, _, _, cx| this.load_store(cx))),
            );
        let note = match &e.store {
            Some(Err(err)) => Some(div().mx_4().text_xs().text_color(rgb(p.muted)).child(err.clone())),
            Some(Ok(_)) if offers.is_empty() => Some(div().mx_4().text_xs().text_color(rgb(p.muted)).child("You have everything the Store offers.")),
            _ => None,
        };
        let rows = offers.into_iter().enumerate().map(|(ix, entry)| {
            let selected = e.selected.as_ref() == Some(&entry.id);
            let update = e.installed.iter().any(|i| i.manifest.id == entry.id);
            let id = entry.id.clone();
            div()
                .id(("store-row", ix))
                .tab_index(0)
                .mx_2()
                .px_2()
                .py(px(6.))
                .flex()
                .flex_col()
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(p.selected)))
                .when(!selected, |d| d.hover(|h| h.bg(rgb(p.surface_dark))))
                .child(div().truncate().text_sm().child(entry.name.clone()))
                .child(div().text_xs().text_color(rgb(p.muted)).child(if update { format!("{} \u{b7} update", entry.version) } else { entry.version.clone() }))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.extensions.selected = Some(id.clone());
                    cx.notify();
                }))
        });
        div().flex().flex_col().gap(px(2.)).child(header).children(note).children(rows)
    }

    /// A Store extension not installed yet: what it is, and Install.
    fn store_page(&self, entry: &portix_extension::registry::Entry, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let id = entry.id.clone();
        let byline = [Some(format!("Version {}", entry.version)), (!entry.authors.is_empty()).then(|| entry.authors.join(", ")), Some(size_label(entry.size))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  \u{b7}  ");
        div()
            .p_6()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(720.))
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(entry.name.clone()))
            .child(div().text_xs().text_color(rgb(p.muted)).child(byline))
            .when(!entry.description.is_empty(), |d| d.child(div().text_sm().child(entry.description.clone())))
            .when(!entry.repository.is_empty(), |d| d.child(div().text_xs().font_family("Menlo").text_color(rgb(p.muted)).child(entry.repository.clone())))
            .child(
                div().child(
                    button(p, "store-install", if self.extensions.busy { "Downloading\u{2026}" } else { "Install" }, true)
                        .on_click(cx.listener(move |this, _, window, cx| this.install_from_store(id.clone(), window, cx))),
                ),
            )
            .child(div().text_xs().text_color(rgb(p.muted)).child("Portix checks the download against the Store's checksum, then shows what it adds and asks to do before anything is installed."))
            .into_any_element()
    }

    pub(crate) fn extensions_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.extensions;
        if let Some(entry) = e.selected.as_ref().filter(|s| !e.installed.iter().any(|i| &i.manifest.id == *s)).and_then(|s| e.store_entry(s)) {
            return self.store_page(entry, p, cx);
        }
        let Some(i) = e.selected.as_ref().and_then(|s| e.installed.iter().find(|i| &i.manifest.id == s)) else {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(img(glyph(Glyph::Extension, p.muted)).size(px(40.)))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("No extensions yet"))
                .child(
                    div()
                        .w(px(380.))
                        .text_center()
                        .text_sm()
                        .text_color(rgb(p.muted))
                        .child("Extensions add to Portix: terminal themes, and tools such as Kubernetes. Pick one from the Store on the left, or install one from its folder; you see what it adds and asks to do before anything is installed."),
                )
                .child(
                    icon_button(p, "ext-install-empty", Glyph::Add, "Install dev extension\u{2026}", true)
                        .on_click(cx.listener(|this, _, window, cx| this.pick_extension_file(window, cx))),
                )
                .into_any_element();
        };
        self.extension_page(i, p, cx).into_any_element()
    }

    fn extension_page(&self, i: &Installed, p: &'static Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let m = &i.manifest;
        let (toggle_id, remove_id, on) = (m.id.clone(), m.id.clone(), i.enabled);
        // The Store has another version: offer it.
        let update = self.extensions.store_entry(&m.id).filter(|e| e.version != m.version).map(|e| (e.id.clone(), e.version.clone()));
        let byline = [Some(format!("Version {}", m.version)), (!m.authors.is_empty()).then(|| m.authors.join(", ")), Some(size_label(i.size))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  \u{b7}  ");
        let section = |title: &str| div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(title.to_owned());
        div()
            .id("ext-page")
            .size_full()
            .overflow_y_scroll()
            .p_6()
            .flex()
            .flex_col()
            .gap_5()
            .max_w(px(720.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .size(px(56.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(rgb(p.border))
                            .bg(rgb(p.surface_card))
                            .child(img(glyph(Glyph::Extension, if on { p.accent } else { p.muted })).size(px(28.))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child(m.name.clone()))
                            .child(div().text_xs().text_color(rgb(p.muted)).child(byline))
                            .child(
                                div()
                                    .pt_2()
                                    .flex()
                                    .gap_2()
                                    .child(button(p, "ext-toggle", if on { "Turn off" } else { "Turn on" }, !on).on_click(cx.listener(
                                        move |this, _, _, cx| this.set_extension_enabled(toggle_id.clone(), !on, cx),
                                    )))
                                    .children(update.map(|(id, v)| {
                                        button(p, "ext-update", &format!("Update to {v}"), false)
                                            .on_click(cx.listener(move |this, _, window, cx| this.install_from_store(id.clone(), window, cx)))
                                    }))
                                    .child(danger_button(p, "ext-remove", "Uninstall").on_click(cx.listener(move |this, _, _, cx| {
                                        this.extensions.confirm_remove = Some(remove_id.clone());
                                        cx.notify();
                                    }))),
                            ),
                    ),
            )
            .when(!m.description.is_empty(), |d| d.child(div().flex().flex_col().gap_2().child(section("About")).child(div().text_sm().child(m.description.clone()))))
            .child(div().flex().flex_col().gap_2().child(section("What it adds")).child(contributions(p, m)))
            .child(div().flex().flex_col().gap_2().child(section("What it may do")).child(capabilities(p, &m.capabilities)))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child("It never sees your SSH profiles, terminals, passwords or keys."),
            )
    }

    /// The install question, or the uninstall one, over the whole window.
    pub(crate) fn extension_dialog(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let e = &self.extensions;
        let (title, body, yes, danger): (String, Vec<AnyElement>, &str, bool) = if let Some(pending) = &e.pending {
            let (m, replaces): (&Manifest, &Option<String>) = (pending.manifest(), &pending.replaces);
            let mut body = vec![
                div().text_xs().text_color(rgb(p.muted)).child(format!("Version {}{}", m.version, if m.authors.is_empty() { String::new() } else { format!(" \u{b7} {}", m.authors.join(", ")) })).into_any_element(),
            ];
            if let Some(old) = replaces {
                body.push(div().text_sm().child(format!("Replaces the installed version {old}.")).into_any_element());
            }
            if !m.description.is_empty() {
                body.push(div().text_sm().child(m.description.clone()).into_any_element());
            }
            body.push(div().text_sm().font_weight(FontWeight::MEDIUM).child("It adds:").into_any_element());
            body.push(contributions(p, m).into_any_element());
            body.push(div().text_sm().font_weight(FontWeight::MEDIUM).child("It asks to:").into_any_element());
            body.push(capabilities(p, &m.capabilities).into_any_element());
            body.push(div().text_xs().text_color(rgb(p.muted)).child("Install only extensions you trust. It never sees your SSH profiles, passwords or keys.").into_any_element());
            (format!("Install {}?", m.name), body, "Install", false)
        } else if let Some(id) = &e.confirm_remove {
            let name = e.installed.iter().find(|i| &i.manifest.id == id).map_or(id.as_str(), |i| i.manifest.name.as_str());
            (format!("Uninstall {name}?"), vec![div().text_sm().child("Its file and its switch are removed from this computer.").into_any_element()], "Uninstall", true)
        } else {
            return None;
        };
        let cancel = button(p, "ext-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
            this.extensions.pending = None;
            this.extensions.confirm_remove = None;
            cx.notify();
        }));
        let confirm = if danger { danger_button(p, "ext-yes", yes) } else { button(p, "ext-yes", yes, true) }.on_click(cx.listener(move |this, _, _, cx| {
            if this.extensions.pending.is_some() {
                this.confirm_install(cx)
            } else {
                this.uninstall_extension(cx)
            }
        }));
        Some(
            div()
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, _, cx| {
                    this.extensions.pending = None;
                    this.extensions.confirm_remove = None;
                    cx.notify();
                }))
                .absolute()
                .inset_0()
                .child(dialogs::overlay(p, title, body, [cancel, confirm]))
                .into_any_element(),
        )
    }
}
