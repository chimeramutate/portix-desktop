//! Drawing the Tunnels page and its dialogs.

use portix_ui::{Palette, gpui};
use gpui::{AnyElement, ClickEvent, Context, Entity, Focusable, FontWeight, div, prelude::*, px, rgb};

use super::{Row, Status};
use crate::features::ssh::connecting::{Place, Stage, spinner};
use crate::domain::tunnels::{KINDS, Kind, Rule, SERVICES, default_name, preferred_listen};
use crate::app::actions::{DialogCancel, DialogConfirm};
use crate::ui::dialogs;
use crate::ui::form_widgets::{button, danger_button, dropdown, field, icon_button, segmented, small_button};
use crate::ui::icons::Glyph;
use crate::ui::text_input::TextInput;
use crate::workspace::{Workspace, profile_for};

/// An input with a hint drawn over it while empty; the hint has no hitbox, so clicks reach the input.
fn hinted(p: &Palette, input: &Entity<TextInput>, hint: &str, cx: &gpui::App) -> gpui::Div {
    div().relative().flex().flex_col().child(input.clone()).when(input.read(cx).is_empty(), |d| {
        d.child(div().absolute().top_0().left_0().px_2().py(px(7.)).text_sm().text_color(rgb(p.muted)).child(hint.to_owned()))
    })
}

/// Opens or closes one of the form's dropdowns.
fn toggle(which: &'static str, cx: &mut Context<Workspace>) -> impl Fn(&(), &mut gpui::Window, &mut gpui::App) + 'static {
    cx.listener(move |this, _: &(), _, cx| {
        if let Some(f) = this.tunnels.form.as_mut() {
            f.picking = if f.picking == Some(which) { None } else { Some(which) };
        }
        cx.notify();
    })
}

impl Workspace {
    pub(crate) fn tunnels_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tunnels;
        let header = div()
            .flex()
            .items_center()
            .child(div().flex_1().text_xl().font_weight(FontWeight::SEMIBOLD).child("Tunnels"))
            .children(t.error.is_none().then(|| icon_button(p, "tunnel-new", Glyph::Add, "New tunnel", true).on_click(cx.listener(|this, _, window, cx| this.open_tunnel_form(None, window, cx)))));
        let rows: Vec<AnyElement> = t.rows.iter().enumerate().map(|(ix, r)| self.tunnel_row(ix, r, p, cx)).collect();
        let empty = (rows.is_empty() && t.error.is_none()).then(|| {
            div().py_8().text_sm().text_color(rgb(p.muted)).child(
                "No tunnels yet. A tunnel makes a port on a server reachable on this computer, such as a database at 127.0.0.1:5432. Add one with New tunnel.",
            )
        });
        div()
            .id("tunnels-page")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .children(t.error.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e)))
            .children(rows)
            .children(empty)
            .into_any_element()
    }

    fn tunnel_row(&self, ix: usize, row: &Row, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let r = &row.rule;
        let key = row.key;
        let server = profile_for(&r.profile_id, &self.profiles).map_or_else(|| "a deleted profile".to_owned(), |pr| pr.name.clone());
        // While running, the port it really got; else the one it will try first.
        let at = match &row.status {
            Status::Running { port, .. } => port.to_string(),
            // An automatic port may yet be swapped for a free one.
            _ if r.listen_port == 0 && r.kind.listens_here() => format!("{} (auto)", preferred_listen(r)),
            _ => preferred_listen(r).to_string(),
        };
        let route = match r.kind {
            Kind::Local => format!("Local \u{b7} 127.0.0.1:{at} \u{2192} {}:{} via {server}", r.host, r.service_port),
            Kind::Remote => format!("Remote \u{b7} {server} localhost:{at} \u{2192} {}:{} on this computer", r.host, r.service_port),
            Kind::Dynamic => format!("Dynamic \u{b7} SOCKS proxy at 127.0.0.1:{at} via {server}"),
        };
        // What a start is doing: a dialog may be waiting for an answer, or it may be queued.
        let starting = match self.connects.at(Place::Tunnel(key)).map(|c| c.stage) {
            Some(Stage::Credentials) => "Reading saved credentials\u{2026}",
            Some(Stage::Connecting) => "Connecting\u{2026}",
            Some(Stage::Waiting) => "Waiting for your answer\u{2026}",
            None => "Waiting for another connect to this server\u{2026}",
        };
        let (dot, label) = match &row.status {
            Status::Stopped => (p.muted, "Stopped".to_owned()),
            Status::Starting => (p.accent, starting.to_owned()),
            Status::Running { .. } => (p.green, "Running".to_owned()),
            Status::Failed(e) => (p.danger, e.clone()),
        };
        let idle = matches!(row.status, Status::Stopped | Status::Failed(_));
        let mut actions = div().flex_none().flex().gap_2();
        actions = match &row.status {
            Status::Running { port, .. } => {
                // A Remote tunnel opens on the server: there is nothing here to copy.
                let address = match r.kind {
                    Kind::Local => Some(format!("127.0.0.1:{port}")),
                    Kind::Dynamic => Some(format!("socks5://127.0.0.1:{port}")),
                    Kind::Remote => None,
                };
                actions
                    .children(address.map(|a| {
                        small_button(p, ("tunnel-copy", ix), "Copy address").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_tunnel_address(a.clone(), cx)))
                    }))
                    .child(small_button(p, ("tunnel-stop", ix), "Stop").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.stop_tunnel(key, cx))))
            }
            Status::Starting => actions.child(small_button(p, ("tunnel-cancel", ix), "Cancel").on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.cancel_tunnel(key, window, cx)))),
            _ => actions.child(button(p, ("tunnel-start", ix), "Start", true).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.start_tunnel(key, window, cx)))),
        };
        // Changed only while stopped, and never while tunnels.json cannot be read.
        if idle && self.tunnels.error.is_none() {
            let edit = r.clone();
            actions = actions
                .child(small_button(p, ("tunnel-edit", ix), "Edit").on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_tunnel_form(Some(edit.clone()), window, cx))))
                .child(small_button(p, ("tunnel-delete", ix), "Delete").on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.tunnels.confirm_delete = Some(key);
                    window.focus(&this.dialog_focus);
                    cx.notify();
                })));
        }
        div()
            .flex()
            .items_center()
            .gap_3()
            .p_3()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface_card))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(r.name.clone()))
                    .child(div().text_sm().text_color(rgb(p.muted)).truncate().child(route))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .child(if row.status == Status::Starting {
                                spinner("tunnel-spinner", 10., p.accent).into_any_element()
                            } else {
                                div().flex_none().size(px(7.)).rounded_full().bg(rgb(dot)).into_any_element()
                            })
                            .child(div().min_w_0().truncate().text_color(rgb(if matches!(row.status, Status::Failed(_)) { p.danger } else { p.muted })).child(label)),
                    ),
            )
            .child(actions)
            .into_any_element()
    }

    pub(crate) fn tunnels_dialog(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = &self.tunnels;
        let cancel = button(p, "tunnel-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| this.close_tunnel_dialog(cx)));
        let (overlay, confirm): (AnyElement, bool) = if let Some(f) = &t.form {
            let other = SERVICES.len();
            let profiles: Vec<(String, String)> = self.profiles.iter().filter(|pr| pr.storage.is_none()).map(|pr| (pr.id.clone(), pr.name.clone())).collect();
            let server_name = profiles.iter().find(|(id, _)| *id == f.profile_id).map(|(_, n)| n.clone());
            let current = server_name.clone().unwrap_or_else(|| if f.profile_id.is_empty() { "Choose a server".to_owned() } else { "Deleted profile".to_owned() });
            let ids: Vec<String> = profiles.iter().map(|(id, _)| id.clone()).collect();
            let pick_server = cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(f) = this.tunnels.form.as_mut() {
                    (f.profile_id, f.picking) = (ids[*ix].clone(), None);
                }
                cx.notify();
            });
            let server = if profiles.is_empty() {
                div().text_sm().text_color(rgb(p.muted)).child("No SSH profiles yet. Add the server on the Profiles page first.").into_any_element()
            } else {
                let t = toggle("server", cx);
                dropdown(p, "tunnel-server", &current, f.picking == Some("server"), profiles.into_iter().map(|(_, n)| n).collect(), move |w, cx| t(&(), w, cx), move |ix, w, cx| pick_server(&ix, w, cx))
                    .into_any_element()
            };
            let kind = KINDS[f.kind];
            let labels: Vec<&str> = KINDS.iter().map(|k| k.label()).collect();
            let pick_kind = cx.listener(|this, ix: &usize, _, cx| {
                if let Some(f) = this.tunnels.form.as_mut() {
                    (f.kind, f.picking) = (*ix, None);
                }
                cx.notify();
            });
            let kind_picker = segmented(p, "tunnel-kind", &labels, f.kind, move |ix, w, cx| pick_kind(&ix, w, cx));
            let services: Vec<String> = SERVICES.iter().map(|(n, port)| format!("{n} ({port})")).chain(["Other port\u{2026}".to_owned()]).collect();
            let pick_service = cx.listener(|this, ix: &usize, window, cx| {
                if let Some(f) = this.tunnels.form.as_mut() {
                    (f.service, f.picking) = (*ix, None);
                    if *ix == SERVICES.len() {
                        window.focus(&f.port.focus_handle(cx));
                    }
                }
                cx.notify();
            });
            let t = toggle("service", cx);
            let service = dropdown(p, "tunnel-service", &services[f.service], f.picking == Some("service"), services.clone(), move |w, cx| t(&(), w, cx), move |ix, w, cx| pick_service(&ix, w, cx));
            let typed_port = f.port.read(cx).text().trim().parse::<u16>().ok().filter(|p| *p > 0);
            let port = if kind == Kind::Dynamic { Some(0) } else { SERVICES.get(f.service).map(|(_, p)| *p).or(typed_port) };
            let auto_name = match (&server_name, port) {
                (Some(s), Some(port)) => default_name(s, kind, port),
                _ => String::new(),
            };
            let listen_hint = match port {
                Some(port) => {
                    let r = Rule { id: String::new(), name: String::new(), profile_id: String::new(), kind, listen_port: 0, host: String::new(), service_port: port };
                    if kind.listens_here() { format!("Automatic ({}, or a free one)", preferred_listen(&r)) } else { format!("Automatic ({})", preferred_listen(&r)) }
                }
                None => "Automatic".to_owned(),
            };
            let advanced_toggle = div()
                .id("tunnel-advanced")
                .flex()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .text_sm()
                .text_color(rgb(p.muted))
                .hover(|h| h.text_color(rgb(p.text)))
                .child(if f.advanced { "\u{25be} Advanced" } else { "\u{25b8} Advanced" })
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.tunnels.form.as_mut() {
                        f.advanced ^= true;
                    }
                    cx.notify();
                }));
            let note = |text: &'static str| div().text_xs().text_color(rgb(p.muted)).child(text).into_any_element();
            let mut body: Vec<AnyElement> = vec![
                field(p, "Type", kind_picker.into_any_element()).into_any_element(),
                note(kind.explain()),
                field(p, "Server", server).into_any_element(),
            ];
            if kind != Kind::Dynamic {
                let label = if kind == Kind::Local { "Service on the server" } else { "Service on this computer" };
                body.push(field(p, label, service.into_any_element()).into_any_element());
                if f.service == other {
                    body.push(field(p, "Port", hinted(p, &f.port, "8080", cx).into_any_element()).into_any_element());
                }
            }
            body.push(field(p, "Name", hinted(p, &f.name, &auto_name, cx).into_any_element()).into_any_element());
            body.push(advanced_toggle.into_any_element());
            if f.advanced {
                match kind {
                    Kind::Local => {
                        body.push(field(p, "Destination host", hinted(p, &f.host, "localhost (the server itself)", cx).into_any_element()).into_any_element());
                        body.push(field(p, "Local port", hinted(p, &f.listen, &listen_hint, cx).into_any_element()).into_any_element());
                        body.push(note("Change the host only to reach another machine through this server, such as db.internal behind a bastion."));
                    }
                    Kind::Remote => {
                        body.push(field(p, "Host on this computer's side", hinted(p, &f.host, "localhost (this computer)", cx).into_any_element()).into_any_element());
                        body.push(field(p, "Port on the server", hinted(p, &f.listen, &listen_hint, cx).into_any_element()).into_any_element());
                    }
                    Kind::Dynamic => body.push(field(p, "Local port", hinted(p, &f.listen, &listen_hint, cx).into_any_element()).into_any_element()),
                }
            }
            body.push(note(if kind.listens_here() {
                "Opens on 127.0.0.1 only: other computers on your network cannot use it."
            } else {
                "Opens on the server's localhost only: other machines cannot reach it."
            }));
            body.extend(f.error.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e).into_any_element()));
            let save = button(p, "tunnel-save", if f.busy { "Saving\u{2026}" } else { "Save" }, true).on_click(cx.listener(|this, _, _, cx| this.save_tunnel_form(cx)));
            let title = if f.editing.is_some() { "Edit tunnel" } else { "New tunnel" };
            (dialogs::overlay(p, title, body, [cancel, save]).into_any_element(), true)
        } else if let Some(key) = t.confirm_delete {
            let name = t.rows.iter().find(|r| r.key == key).map_or("this tunnel", |r| r.rule.name.as_str());
            let body = vec![div().text_sm().child("The tunnel is removed from the list.").into_any_element()];
            let yes = danger_button(p, "tunnel-delete-yes", "Delete").on_click(cx.listener(|this, _, _, cx| this.delete_tunnel(cx)));
            (dialogs::overlay(p, format!("Delete {name}?"), body, [cancel, yes]).into_any_element(), false)
        } else {
            return None;
        };
        Some(
            div()
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, _, cx| this.close_tunnel_dialog(cx)))
                .on_action(cx.listener(move |this, _: &DialogConfirm, _, cx| if confirm { this.save_tunnel_form(cx) } else { this.delete_tunnel(cx) }))
                .absolute()
                .inset_0()
                .child(overlay)
                .into_any_element(),
        )
    }
}
