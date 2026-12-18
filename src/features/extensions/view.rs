//! Drawing the Extensions view: the side panel list, an extension's page, and
//! the install and uninstall questions.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, ClickEvent, Context, FontWeight, Stateful, Div, div, img, prelude::*, px, rgb};

use crate::app::actions::DialogCancel;
use portix_extension::manifest::{Capability, Manifest};
use crate::infra::extensions::{Installed, PORTIX};
use crate::ui::dialogs;
use super::{Category, Filter};
use crate::ui::form_widgets::{INPUT_BORDER, button, danger_button, icon_button};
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

/// What the extension may do, as the user will grant it: one line per kind,
/// with the programs grouped and their exact commands in a short list that
/// scrolls, so a long list never pushes the dialog's buttons off screen.
fn capabilities(p: &'static Palette, list: &[Capability]) -> Div {
    if list.is_empty() {
        return div().text_sm().text_color(rgb(p.muted)).child("Nothing beyond drawing its own view.");
    }
    let line = |icon: Glyph, text: String| div().flex().items_center().gap_2().text_sm().child(img(glyph(icon, p.muted)).size(px(16.)).flex_none()).child(div().min_w_0().child(text));
    let mut rows: Vec<Div> = Vec::new();
    if list.contains(&Capability::Storage) {
        rows.push(line(Glyph::Lock, "Keep its own settings and files on this computer, readable by you only".into()));
    }
    for perm in list {
        if let Capability::Network(origin) = perm {
            rows.push(line(Glyph::Wifi, format!("Connect to {origin}")));
        }
    }
    // Programs in the order they first appear, each with its allowed commands;
    // on this computer and on servers the user allows are told apart.
    let mut programs: Vec<(&str, &str, Vec<String>)> = Vec::new();
    for perm in list {
        let (command, args, place) = match perm {
            Capability::ProcessExec { command, args } => (command, args, "on this computer"),
            Capability::SshExec { command, args } => (command, args, "over SSH, on servers you allow in their profile"),
            _ => continue,
        };
        let full = std::iter::once(command.as_str()).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" ");
        match programs.iter_mut().find(|(c, w, _)| c == command && *w == place) {
            Some((.., cmds)) => cmds.push(full),
            None => programs.push((command, place, vec![full])),
        }
    }
    for (ix, (command, place, cmds)) in programs.into_iter().enumerate() {
        let count = if cmds.len() == 1 { "1 command".to_string() } else { format!("{} commands", cmds.len()) };
        rows.push(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(line(Glyph::Cluster, format!("Run {command} {place}: {count}")))
                .child(
                    div()
                        .id(("ext-cmds", ix))
                        .ml(px(24.))
                        .max_h(px(132.))
                        .overflow_y_scroll()
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.surface_dark))
                        .font_family(crate::ui::MONO)
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .children(cmds.into_iter().map(|c| div().child(c))),
                ),
        );
    }
    div().flex().flex_col().gap(px(10.)).children(rows)
}

fn section(p: &'static Palette, title: &str) -> Div {
    div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(title.to_owned())
}

/// A text link inside a card; it does not toggle the card.
fn small_link(p: &'static Palette, id: impl Into<gpui::ElementId>, label: &str) -> Stateful<Div> {
    let text = p.text;
    div().id(id).tab_index(0).cursor_pointer().text_color(rgb(p.muted)).hover(move |h| h.text_color(rgb(text))).child(label.to_owned())
}

/// What it adds to Portix, one line each.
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

/// One card: an installed extension, a Store entry, or both (an update).
struct Card<'a> {
    id: String,
    name: String,
    version: String,
    description: String,
    authors: Vec<String>,
    repository: String,
    tags: Vec<String>,
    installed: Option<&'a Installed>,
    store: Option<&'a portix_extension::registry::Entry>,
}

/// Opens an https link in the browser; anything else is ignored.
fn open_link(url: &str) {
    if url.starts_with("https://") {
        let url = url.to_owned();
        std::thread::spawn(move || drop(crate::infra::sftp::apps::open_url(&url)));
    }
}

impl Workspace {
    /// Installed extensions and the Store's, merged by id and filtered as the
    /// search, the Installed / Not Installed switch and the category say.
    fn cards(&self, cx: &Context<Self>) -> Vec<Card<'_>> {
        let e = &self.extensions;
        let mut cards: Vec<Card> = e
            .installed
            .iter()
            .map(|i| {
                let m = &i.manifest;
                Card {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    version: m.version.clone(),
                    description: m.description.clone(),
                    authors: m.authors.clone(),
                    repository: m.repository.clone(),
                    tags: portix_extension::registry::provides(m),
                    installed: Some(i),
                    store: e.store_entry(&m.id),
                }
            })
            .collect();
        if let Some(Ok(list)) = &e.store {
            for entry in list.iter().filter(|s| !e.installed.iter().any(|i| i.manifest.id == s.id)) {
                cards.push(Card {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    version: entry.version.clone(),
                    description: entry.description.clone(),
                    authors: entry.authors.clone(),
                    repository: entry.repository.clone(),
                    tags: entry.provides.clone(),
                    installed: None,
                    store: Some(entry),
                });
            }
        }
        let query = e.search.as_ref().map(|s| s.read(cx).text().trim().to_lowercase()).unwrap_or_default();
        cards.retain(|c| {
            let shown = match e.filter {
                Filter::All => true,
                Filter::Installed => c.installed.is_some(),
                Filter::NotInstalled => c.installed.is_none(),
            };
            let kind = match e.category {
                Category::All => true,
                Category::Themes => c.tags.iter().any(|t| t == "Themes"),
                Category::Views => c.tags.iter().any(|t| t == "Views"),
            };
            let found = query.is_empty()
                || [&c.name, &c.id, &c.description].iter().any(|t| t.to_lowercase().contains(&query))
                || c.authors.iter().any(|a| a.to_lowercase().contains(&query));
            shown && kind && found
        });
        cards.sort_by_key(|c| c.name.to_lowercase());
        cards
    }

    /// The Extensions page, as in Zed: search and filters, then a card per extension.
    pub(crate) fn extensions_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.extensions;
        let segment = |label: &'static str, on: bool, f: Filter, cx: &mut Context<Self>| {
            div()
                .id(label)
                .tab_index(0)
                .px_3()
                .h(px(30.))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_sm()
                .when(on, |d| d.bg(rgb(p.selected_soft)).text_color(rgb(p.accent)))
                .when(!on, |d| d.hover(|h| h.bg(rgb(p.surface_dark))))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.extensions.filter = f;
                    cx.notify();
                }))
        };
        let tab = |label: &'static str, on: bool, c: Category, cx: &mut Context<Self>| {
            div()
                .id(label)
                .tab_index(0)
                .px_2()
                .py_1()
                .rounded(px(5.))
                .cursor_pointer()
                .text_sm()
                .when(on, |d| d.bg(rgb(p.selected_soft)).text_color(rgb(p.accent)))
                .when(!on, |d| d.text_color(rgb(p.muted)).hover(|h| h.text_color(rgb(p.text))))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.extensions.category = c;
                    cx.notify();
                }))
        };
        let header = div()
            .flex()
            .items_center()
            .child(div().flex_1().text_xl().font_weight(FontWeight::SEMIBOLD).child("Extensions"))
            .child(
                button(p, "ext-install-dev", if e.busy { "Working\u{2026}" } else { "Install Dev Extension" }, false)
                    .tooltip(ui::tooltip("Install an extension from its folder (the one with extension.toml)".into()))
                    .on_click(cx.listener(|this, _, window, cx| this.pick_extension_file(window, cx))),
            );
        let folder_error = e.folder_error.as_ref().map(|err| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.danger))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(div().flex_1().min_w_0().text_sm().text_color(rgb(p.danger)).child(err.text.clone()))
                        .child(
                            div()
                                .id("ext-folder-error-close")
                                .tab_index(0)
                                .flex_none()
                                .cursor_pointer()
                                .tooltip(ui::tooltip("Close".into()))
                                .child(img(glyph(Glyph::Close, p.muted)).size(px(16.)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.extensions.folder_error = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(err.choices.iter().enumerate().map(|(i, dir)| {
                            let name = dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned());
                            let dir = dir.clone();
                            button(p, ("ext-folder-pick", i), &format!("Install {name}"), false)
                                .on_click(cx.listener(move |this, _, window, cx| this.open_extension_folder(dir.clone(), window, cx)))
                        }))
                        .child(button(p, "ext-folder-again", "Choose another folder", false).on_click(cx.listener(|this, _, window, cx| this.pick_extension_file(window, cx)))),
                )
        });
        let search = div()
            .flex()
            .items_center()
            .gap_3()
            // A column, so the box stretches the input; as a block it could be
            // measured to the input's empty content and shrink to a sliver.
            .child(div().flex_1().relative().flex().flex_col().children(e.search.clone()).when(e.search.as_ref().is_some_and(|s| s.read(cx).is_empty()), |d| {
                // Drawn over the empty box without a hitbox, so clicks reach the input.
                d.child(div().absolute().top_0().left_0().px_2().py(px(7.)).text_sm().text_color(rgb(p.muted)).child("Search extensions\u{2026}"))
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(INPUT_BORDER))
                    .child(segment("All", e.filter == Filter::All, Filter::All, cx))
                    .child(segment("Installed", e.filter == Filter::Installed, Filter::Installed, cx))
                    .child(segment("Not Installed", e.filter == Filter::NotInstalled, Filter::NotInstalled, cx)),
            );
        let tabs = div()
            .flex()
            .gap_1()
            .pb_3()
            .border_b_1()
            .border_color(rgb(p.border))
            .child(tab("All kinds", e.category == Category::All, Category::All, cx))
            .child(tab("Themes", e.category == Category::Themes, Category::Themes, cx))
            .child(tab("Views", e.category == Category::Views, Category::Views, cx));
        let store_note = match (&e.store, e.store_loading) {
            (_, true) => Some(("Loading the Store\u{2026}".to_owned(), false)),
            (Some(Err(err)), _) => Some((format!("The Store is not available: {err}"), true)),
            _ => None,
        };
        let cards: Vec<AnyElement> = self.cards(cx).into_iter().enumerate().map(|(ix, c)| self.card(ix, c, p, cx)).collect();
        let empty = cards.is_empty().then(|| {
            div().py_8().flex().flex_col().items_center().gap_1().child(div().font_weight(FontWeight::SEMIBOLD).child("No extensions here")).child(
                div().text_sm().text_color(rgb(p.muted)).child(if e.installed.is_empty() && !matches!(e.store, Some(Ok(_))) {
                    "Install one with Install Dev Extension, or try again when the Store is reachable."
                } else {
                    "Nothing matches the search and filters."
                }),
            )
        });
        div()
            .id("extensions-page")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .children(folder_error)
            .child(search)
            .child(tabs)
            .children(store_note.map(|(text, retry)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child(text)
                    .when(retry, |d| d.child(small_link(p, "store-retry", "Try again").on_click(cx.listener(|this, _, _, cx| this.load_store(cx)))))
            }))
            .children(cards)
            .children(empty)
            .into_any_element()
    }

    fn card(&self, ix: usize, c: Card, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let expanded = self.extensions.expanded.as_ref() == Some(&c.id);
        // A newer version this Portix can run is offered; one needing a newer Portix is only named.
        let (update, needs) = match (c.installed, c.store) {
            (Some(i), Some(s)) if newer(&s.version, &i.manifest.version) && s.fits(PORTIX) => (Some(s.version.clone()), None),
            (Some(i), Some(s)) if newer(&s.version, &i.manifest.version) => (None, Some(format!("{} needs Portix {}", s.version, s.min_portix.clone().unwrap_or_default()))),
            _ => (None, None),
        };
        let id = c.id.clone();
        let downloading = self.extensions.downloading.as_ref() == Some(&c.id);
        let actions = div().flex().items_center().gap_2().map(|d| match c.installed {
            None => {
                let id = id.clone();
                d.child(
                    icon_button(p, ("ext-install", ix), Glyph::Download, if downloading { "Downloading\u{2026}" } else { "Install" }, false)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.install_from_store(id.clone(), window, cx)
                        })),
                )
            }
            Some(i) => {
                let (up_id, rm_id, toggle_id, on) = (id.clone(), id.clone(), id.clone(), i.enabled);
                d.children(needs.map(|n| div().text_xs().text_color(rgb(p.muted)).child(n)))
                .children(update.clone().map(|v| {
                    button(p, ("ext-update", ix), &if downloading { "Downloading\u{2026}".to_owned() } else { format!("Update to {v}") }, true).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.install_from_store(up_id.clone(), window, cx)
                    }))
                }))
                .child(switch(p, ("ext-switch", ix), on, format!("{} {}", if on { "Turn off" } else { "Turn on" }, c.name)).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.set_extension_enabled(toggle_id.clone(), !on, cx);
                    },
                )))
                .child(button(p, ("ext-uninstall", ix), "Uninstall", false).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.extensions.confirm_remove = Some(rm_id.clone());
                    cx.notify();
                })))
            }
        });
        let tags = c.tags.iter().map(|t| {
            div().px(px(6.)).py(px(1.)).rounded(px(4.)).border_1().border_color(rgb(p.border)).font_family(crate::ui::MONO).text_xs().text_color(rgb(p.muted)).child(t.clone())
        });
        let status = c.installed.map(|i| if i.enabled { "Installed" } else { "Installed \u{b7} off" });
        let repo = c.repository.clone();
        let details = expanded.then(|| match c.installed {
            Some(i) => div()
                .pt_2()
                .flex()
                .flex_col()
                .gap_3()
                .border_t_1()
                .border_color(rgb(p.border))
                .child(div().flex().flex_col().gap_2().child(section(p, "What it adds")).child(contributions(p, &i.manifest)))
                .child(div().flex().flex_col().gap_2().child(section(p, "What it may do")).child(capabilities(p, &i.manifest.capabilities)))
                .child(div().text_xs().text_color(rgb(p.muted)).child(format!("{} on disk. It never sees your terminals, passwords or keys, nor the SSH profiles you do not allow it.", size_label(i.size)))),
            None => div()
                .pt_2()
                .border_t_1()
                .border_color(rgb(p.border))
                .text_xs()
                .text_color(rgb(p.muted))
                .child(format!(
                    "{}. Install checks the download against the Store's checksum, then shows what it adds and asks to do before anything is written.",
                    c.store.map_or_else(String::new, |s| size_label(s.size))
                )),
        });
        div()
            .id(("ext-card", ix))
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(if expanded { INPUT_BORDER } else { p.border }))
            .bg(rgb(p.surface))
            .cursor_pointer()
            .hover(|h| h.border_color(rgb(INPUT_BORDER)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_lg().font_weight(FontWeight::MEDIUM).child(c.name.clone()))
                    .child(div().text_sm().text_color(rgb(p.muted)).child(format!("v{}", c.version)))
                    .children(tags)
                    .child(div().flex_1())
                    .child(actions),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_sm().child(if c.description.is_empty() { "No description.".to_owned() } else { c.description.clone() }))
                    .children(status.map(|s| div().text_xs().text_color(rgb(p.muted)).child(s))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child(div().flex_1().truncate().child(if c.authors.is_empty() { String::new() } else { format!("by {}", c.authors.join(", ")) }))
                    .when(repo.starts_with("https://"), |d| {
                        d.child(small_link(p, ("ext-repo", ix), "Repository").tooltip(ui::tooltip(repo.clone().into())).on_click(move |_, _, _| open_link(&repo)))
                    })
                    .child(div().child(if expanded { "Less" } else { "Details" })),
            )
            .children(details)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let e = &mut this.extensions;
                e.expanded = if e.expanded.as_ref() == Some(&id) { None } else { Some(id.clone()) };
                cx.notify();
            }))
            .into_any_element()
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
            body.push(div().text_xs().text_color(rgb(p.muted)).child("Install only extensions you trust. It never sees your terminals, passwords or keys, nor the SSH profiles you do not allow it.").into_any_element());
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

/// Whether version `a` comes after `b`, number by number (`0.1.10` after
/// `0.1.9`): only then does the Store offer an update, never a step back.
pub(super) fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| v.split(['.', '-', '+']).map(|n| n.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(a) > parts(b)
}

#[cfg(test)]
mod version_tests {
    use super::newer;

    #[test]
    fn only_a_later_version_is_an_update() {
        assert!(newer("0.1.5", "0.1.4") && newer("0.1.10", "0.1.9") && newer("1.0.0", "0.9.9"));
        assert!(!newer("0.1.4", "0.1.5"), "the Store's older version is not an update");
        assert!(!newer("0.1.4", "0.1.4"));
    }
}
