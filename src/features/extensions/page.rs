//! An extension's view on screen: its UI tree drawn in Portix's style, and
//! each click sent back to the extension, which then draws again. The code
//! runs on the extension's own thread (`infra::extension_host`).

use std::collections::HashMap;

use portix_extension::ui::{Node, Status, TextStyle};
use portix_ui::{Palette, gpui};
use gpui::{AnyElement, ClickEvent, Context, Div, Entity, FontWeight, PathPromptOptions, div, prelude::*, px, rgb};

use super::root;
use crate::infra::extension_host::Runner;
use crate::infra::extensions;
use crate::ui::form_widgets::{button, field, floating_dropdown};
use crate::ui::text_input::TextInput;
use crate::workspace::{View, Workspace};

/// (extension id, view id).
pub type Key = (String, String);

#[derive(Default)]
pub struct Page {
    /// The last tree drawn, or why there is none.
    pub tree: Option<Result<Node, String>>,
    pub busy: bool,
}

#[derive(Default)]
pub struct Pages {
    runners: HashMap<String, Runner>,
    pub pages: HashMap<Key, Page>,
    /// The view on screen when `View::ExtensionView` shows.
    pub current: Option<Key>,
    /// The select whose list is open: (view, element id).
    open_select: Option<(Key, String)>,
    /// A form's text fields: (view, form id, field name).
    inputs: HashMap<(Key, String, String), Entity<TextInput>>,
}

/// Every form field in a tree, with whether it is secret.
fn form_fields(node: &Node, out: &mut Vec<(String, String, bool)>) {
    match node {
        Node::Column { children } | Node::Row { children } => children.iter().for_each(|c| form_fields(c, out)),
        Node::Form { id, fields, .. } => out.extend(fields.iter().map(|f| (id.clone(), f.name.clone(), f.secret))),
        _ => {}
    }
}

impl Pages {
    /// Stops an extension that was switched off, removed or updated.
    pub fn stop(&mut self, id: &str) {
        self.runners.remove(id);
        self.pages.retain(|(ext, _), _| ext != id);
        self.inputs.retain(|((ext, _), ..), _| ext != id);
        if self.current.as_ref().is_some_and(|(ext, _)| ext == id) {
            self.current = None;
        }
    }
}

fn status_color(p: &Palette, s: Status) -> u32 {
    match s {
        Status::Ok => p.green,
        Status::Warning => p.amber,
        Status::Error => p.danger,
        Status::Neutral => p.muted,
    }
}

impl Workspace {
    /// Opens an extension's view, starting its code the first time.
    pub(crate) fn show_extension_view(&mut self, key: Key, cx: &mut Context<Self>) {
        self.view = View::ExtensionView;
        self.extensions.pages.current = Some(key.clone());
        if !self.extensions.pages.pages.contains_key(&key) {
            self.extension_call(key, None, cx);
        }
        cx.notify();
    }

    /// Sends `event` (when given) and draws the view again, off the UI thread.
    fn extension_call(&mut self, key: Key, event: Option<(String, String)>, cx: &mut Context<Self>) {
        let (ext, view) = key.clone();
        let Some(installed) = self.extensions.installed.iter().find(|i| i.manifest.id == ext && i.enabled) else { return };
        let capabilities = installed.manifest.capabilities.clone();
        let pages = &mut self.extensions.pages;
        let runner = pages.runners.entry(ext.clone()).or_insert_with(|| Runner::start(&ext, root().join(&ext).join("extension.wasm"), capabilities, extensions::data_file(&root(), &ext)));
        let sent = event.map(|(id, value)| runner.event(&view, &id, &value));
        let drawn_after = runner.render(&view);
        pages.pages.entry(key.clone()).or_default().busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let failed = match sent {
                Some(rx) => rx.await.unwrap_or_else(|_| Err("The extension stopped.".into())).err(),
                None => None,
            };
            let tree = drawn_after.await.unwrap_or_else(|_| Err("The extension stopped.".into())).and_then(|json| Node::parse(&json));
            let _ = this.update(cx, |this, cx| {
                // A text field is made once and kept, so what the user typed stays across redraws.
                let mut wanted = Vec::new();
                if let Ok(t) = &tree {
                    form_fields(t, &mut wanted);
                }
                for (form, name, secret) in wanted {
                    let k = (key.clone(), form, name);
                    if !this.extensions.pages.inputs.contains_key(&k) {
                        let input = cx.new(|cx| TextInput::new(secret, cx));
                        this.extensions.pages.inputs.insert(k, input);
                    }
                }
                let page = this.extensions.pages.pages.entry(key).or_default();
                page.busy = false;
                page.tree = Some(match failed {
                    Some(e) => Err(e),
                    None => tree,
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn extension_page_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(key) = self.extensions.pages.current.clone() else { return div().into_any_element() };
        let label = self
            .extensions
            .installed
            .iter()
            .find(|i| i.manifest.id == key.0)
            .and_then(|i| i.manifest.views.iter().find(|v| v.id == key.1))
            .map_or_else(|| key.1.clone(), |v| v.label.clone());
        let page = self.extensions.pages.pages.get(&key);
        let busy = page.is_some_and(|p| p.busy);
        let body = match page.and_then(|p| p.tree.as_ref()) {
            Some(Ok(tree)) => self.ext_node(&key, tree, p, cx),
            Some(Err(e)) => {
                let retry = key.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("The extension could not draw this view"))
                    .child(div().text_sm().text_color(rgb(p.muted)).child(e.clone()))
                    .child(div().child(button(p, "ext-retry", "Try again", false).on_click(cx.listener(move |this, _, _, cx| this.extension_call(retry.clone(), None, cx)))))
                    .into_any_element()
            }
            None => div().text_sm().text_color(rgb(p.muted)).child(format!("Starting {label}\u{2026}")).into_any_element(),
        };
        div()
            .id("ext-view")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(label))
                    .when(busy, |d| d.child(div().text_xs().text_color(rgb(p.muted)).child("Working\u{2026}"))),
            )
            .child(body)
            .into_any_element()
    }

    fn ext_node(&self, key: &Key, node: &Node, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Column { children } => div().flex().flex_col().gap_3().children(children.iter().map(|c| self.ext_node(key, c, p, cx))).into_any_element(),
            Node::Row { children } => div().flex().flex_wrap().items_end().gap_2().children(children.iter().map(|c| self.ext_node(key, c, p, cx))).into_any_element(),
            Node::Text { text, style } => {
                let t = div().child(text.clone());
                match style {
                    TextStyle::Body => t.text_sm(),
                    TextStyle::Title => t.text_sm().font_weight(FontWeight::SEMIBOLD),
                    TextStyle::Muted => t.text_xs().text_color(rgb(p.muted)),
                    TextStyle::Mono => t.text_xs().font_family("Menlo"),
                    TextStyle::Error => t.text_sm().text_color(rgb(p.danger)),
                }
                .into_any_element()
            }
            Node::Button { id, label, primary } => {
                let (k, bid) = (key.clone(), id.clone());
                button(p, gpui::SharedString::from(format!("x-{}-{id}", key.1)), label, *primary)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((bid.clone(), String::new())), cx)))
                    .into_any_element()
            }
            // The system's file dialog; the chosen path goes to the extension as the event value.
            Node::File { id, label } => {
                let (k, fid) = (key.clone(), id.clone());
                button(p, gpui::SharedString::from(format!("x-{}-{id}", key.1)), label, false)
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) });
                        let (k, fid) = (k.clone(), fid.clone());
                        cx.spawn(async move |this, cx| {
                            let Ok(Ok(Some(paths))) = picked.await else { return };
                            let Some(path) = paths.into_iter().next() else { return };
                            let _ = this.update(cx, |this, cx| this.extension_call(k, Some((fid, path.to_string_lossy().into_owned())), cx));
                        })
                        .detach();
                    }))
                    .into_any_element()
            }
            // Text fields and a button; sending gives the fields as a JSON object, and empties the secret ones.
            Node::Form { id, fields, submit } => {
                let inputs: Vec<(String, bool, Entity<TextInput>)> = fields
                    .iter()
                    .filter_map(|f| self.extensions.pages.inputs.get(&(key.clone(), id.clone(), f.name.clone())).map(|i| (f.name.clone(), f.secret, i.clone())))
                    .collect();
                let (k, fid, send) = (key.clone(), id.clone(), inputs.clone());
                let send_button = button(p, gpui::SharedString::from(format!("x-{}-{id}-send", key.1)), submit, true).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let mut values = serde_json::Map::new();
                    for (name, secret, input) in &send {
                        values.insert(name.clone(), input.read(cx).text().into());
                        if *secret {
                            input.update(cx, |i, _| i.clear());
                        }
                    }
                    this.extension_call(k.clone(), Some((fid.clone(), serde_json::Value::Object(values).to_string())), cx);
                }));
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap_2()
                    .children(fields.iter().zip(inputs).map(|(f, (_, _, input))| {
                        let shown = if f.placeholder.is_empty() { f.label.clone() } else { format!("{} ({})", f.label, f.placeholder) };
                        field(p, &shown, input.into_any_element()).w(px(280.))
                    }))
                    .child(send_button)
                    .into_any_element()
            }
            Node::Select { id, label, options, selected } => {
                let open = self.extensions.pages.open_select.as_ref() == Some(&(key.clone(), id.clone()));
                let (k1, k2, id1, id2, opts) = (key.clone(), key.clone(), id.clone(), id.clone(), options.clone());
                let list = floating_dropdown(
                    p,
                    &format!("x-{}-{id}", key.1),
                    selected.as_deref().unwrap_or("Choose\u{2026}"),
                    open,
                    options.clone(),
                    cx.listener(move |this: &mut Workspace, _: &(), _, cx| {
                        let pages = &mut this.extensions.pages;
                        let target = (k1.clone(), id1.clone());
                        pages.open_select = if pages.open_select.as_ref() == Some(&target) { None } else { Some(target) };
                        cx.notify();
                    })
                    .into_unit(),
                    cx.listener(move |this: &mut Workspace, ix: &usize, _, cx| {
                        this.extensions.pages.open_select = None;
                        if let Some(v) = opts.get(*ix) {
                            this.extension_call(k2.clone(), Some((id2.clone(), v.clone())), cx);
                        }
                    })
                    .into_arg(),
                );
                div()
                    .w(px(220.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(rgb(p.muted)).child(label.clone()))
                    .child(list)
                    .into_any_element()
            }
            Node::Table { id, columns, rows, selected } => self.table(key, id, columns, rows, selected.as_deref(), p, cx).into_any_element(),
            Node::Log { text } => div()
                .id(gpui::SharedString::from(format!("x-{}-log", key.1)))
                .max_h(px(420.))
                .overflow_y_scroll()
                .p_3()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.surface_dark))
                .font_family("Menlo")
                .text_xs()
                .children(text.lines().map(|l| div().child(l.to_owned())))
                .into_any_element(),
            Node::Empty { title, text } => div()
                .py_6()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                .child(div().max_w(px(460.)).text_center().text_sm().text_color(rgb(p.muted)).child(text.clone()))
                .into_any_element(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn table(
        &self,
        key: &Key,
        id: &str,
        columns: &[String],
        rows: &[portix_extension::ui::Row],
        selected: Option<&str>,
        p: &'static Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let cell = |i: usize| if i == 0 { div().flex_1().min_w(px(160.)) } else { div().w(px(if i == 1 { 150. } else { 96. })).flex_none() };
        let header = div()
            .flex()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(p.border))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(p.muted))
            .children(columns.iter().enumerate().map(|(i, c)| cell(i).child(c.clone())));
        let body = rows.iter().enumerate().map(|(ix, r)| {
            let on = selected == Some(r.id.as_str());
            let (k, tid, rid) = (key.clone(), id.to_owned(), r.id.clone());
            div()
                .id(gpui::SharedString::from(format!("x-{}-{id}-{ix}", key.1)))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py(px(6.))
                .text_sm()
                .cursor_pointer()
                .when(on, |d| d.bg(rgb(p.selected)))
                .when(!on, |d| d.hover(|h| h.bg(rgb(p.surface_dark))))
                .children(r.cells.iter().enumerate().map(|(i, text)| {
                    let c = cell(i).truncate();
                    match (i, r.status) {
                        (0, Some(s)) => c.flex().items_center().gap_2().child(div().size(px(8.)).flex_none().rounded_full().bg(rgb(status_color(p, s)))).child(div().truncate().child(text.clone())),
                        (1, Some(s)) if s != Status::Ok => c.text_color(rgb(status_color(p, s))).child(text.clone()),
                        _ => c.child(text.clone()),
                    }
                }))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.extension_call(k.clone(), Some((tid.clone(), rid.clone())), cx)))
        });
        div().flex().flex_col().rounded(px(6.)).border_1().border_color(rgb(p.border)).overflow_hidden().child(header).children(body)
    }
}

/// Ties an element's listener to Workspace callbacks the form widgets take.
trait IntoCallback {
    fn into_unit(self) -> impl Fn(&mut gpui::Window, &mut gpui::App) + 'static;
}

impl<F: Fn(&(), &mut gpui::Window, &mut gpui::App) + 'static> IntoCallback for F {
    fn into_unit(self) -> impl Fn(&mut gpui::Window, &mut gpui::App) + 'static {
        move |w, cx| self(&(), w, cx)
    }
}

trait IntoArg {
    fn into_arg(self) -> impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static;
}

impl<F: Fn(&usize, &mut gpui::Window, &mut gpui::App) + 'static> IntoArg for F {
    fn into_arg(self) -> impl Fn(usize, &mut gpui::Window, &mut gpui::App) + 'static {
        move |ix, w, cx| self(&ix, w, cx)
    }
}

/// The ui crate's limits shown here are Portix's, not the extension's.
#[cfg(test)]
mod tests {
    use super::*;
    use portix_ui as ui;

    #[test]
    fn colors_name_each_state() {
        let p = &ui::DARK;
        assert_eq!(status_color(p, Status::Error), p.danger);
        assert_ne!(status_color(p, Status::Ok), status_color(p, Status::Warning));
    }
}
