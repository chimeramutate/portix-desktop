//! The Tunnels page: saved port forwards (Local, Remote, Dynamic), started
//! and stopped by hand. Each one opens its own SSH connection through the usual connect flow,
//! so host keys and passwords work as they do for a terminal.

mod view;

use std::path::PathBuf;
use std::time::Duration;

use portix_ui::gpui;
use gpui::{AppContext, ClipboardItem, Context, Entity, Focusable, Window};

use crate::domain::tunnels::{KINDS, Kind, Rule, SERVICES, default_name, parse_port, preferred_listen, service_of, validate};
use crate::features::ssh::connecting::Place;
use crate::features::ssh::session::ConnectKind;
use crate::infra::runtime::runtime;
use crate::infra::ssh::backend::{self, ssh};
use crate::infra::tunnels;
use crate::ui::text_input::TextInput;
use crate::workspace::{View, Workspace, profile_for};

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Stopped,
    Starting,
    /// `id` is the running forward's, `port` where it listens (on the server for Remote).
    Running { id: String, port: u16 },
    Failed(String),
}

pub struct Row {
    pub rule: Rule,
    /// Stable for this run; `ConnectKind::Tunnel` carries it.
    key: u64,
    status: Status,
}

/// The New or Edit dialog. Most tunnels need only a kind, a server and a
/// service; the host and the port it opens on sit under Advanced.
pub struct Form {
    editing: Option<Rule>,
    /// An index into `KINDS`.
    kind: usize,
    name: Entity<TextInput>,
    /// Where it opens. Empty: automatic.
    listen: Entity<TextInput>,
    /// Where the service is. Empty: localhost.
    host: Entity<TextInput>,
    /// The port typed for "Other port".
    port: Entity<TextInput>,
    profile_id: String,
    /// An index into `SERVICES`; `SERVICES.len()` is "Other port".
    service: usize,
    /// The open dropdown: "server" or "service".
    picking: Option<&'static str>,
    advanced: bool,
    error: Option<String>,
    busy: bool,
}

#[derive(Default)]
pub struct Tunnels {
    rows: Vec<Row>,
    /// Why tunnels.json could not be read; nothing is written while set.
    error: Option<String>,
    next_key: u64,
    form: Option<Form>,
    confirm_delete: Option<u64>,
    /// A loop is checking that running tunnels are still up.
    watching: bool,
}

fn home() -> PathBuf {
    backend::home().unwrap_or_default()
}

impl Tunnels {
    fn row(&mut self, key: u64) -> Option<&mut Row> {
        self.rows.iter_mut().find(|r| r.key == key)
    }

    /// Takes the file's rules, keeping the state of rows already shown.
    fn set_rules(&mut self, rules: Vec<Rule>) {
        let mut old = std::mem::take(&mut self.rows);
        for rule in rules {
            let row = match old.iter().position(|r| r.rule.id == rule.id) {
                Some(i) => Row { rule, ..old.swap_remove(i) },
                None => {
                    self.next_key += 1;
                    Row { rule, key: self.next_key, status: Status::Stopped }
                }
            };
            self.rows.push(row);
        }
        // A rule gone from the file but still running is stopped, not orphaned.
        for r in old {
            if let Status::Running { id, .. } = r.status {
                ssh::stop_local_forward(id);
            }
        }
    }
}

impl Workspace {
    pub(crate) fn show_tunnels(&mut self, cx: &mut Context<Self>) {
        self.view = View::Tunnels;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let read = runtime().spawn_blocking(|| tunnels::load(&home())).await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok(rules) => {
                        this.tunnels.set_rules(rules);
                        this.tunnels.error = None;
                    }
                    Err(e) => this.tunnels.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// (kind, port to open, service host, service port) of a tunnel row. An
    /// automatic port on this computer that is busy becomes 0, so the system
    /// picks a free one; on the server it is tried as is.
    pub(crate) fn tunnel_destination(&self, key: u64) -> Option<(Kind, u16, String, u16)> {
        let r = &self.tunnels.rows.iter().find(|r| r.key == key)?.rule;
        let mut listen = preferred_listen(r);
        // ponytail: probe then bind is racy; a port taken in between fails with the busy message.
        if r.listen_port == 0 && r.kind.listens_here() && std::net::TcpListener::bind(("127.0.0.1", listen)).is_err() {
            listen = 0;
        }
        Some((r.kind, listen, r.host.trim().to_owned(), r.service_port))
    }

    fn start_tunnel(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.tunnels.rows.iter().find(|r| r.key == key) else { return };
        let Some(profile) = profile_for(&row.rule.profile_id, &self.profiles).cloned() else {
            self.tunnel_ended(key, Some("Its server profile was deleted. Edit the tunnel to pick another.".into()));
            return cx.notify();
        };
        if let Some(r) = self.tunnels.row(key) {
            r.status = Status::Starting;
        }
        self.connect_profile_as(profile, ConnectKind::Tunnel { rule: key }, window, cx);
    }

    /// The connect flow opened the forward for `kind`'s row.
    pub(crate) fn tunnel_started(&mut self, kind: ConnectKind, f: ssh::ForwardInfo, cx: &mut Context<Self>) {
        let ConnectKind::Tunnel { rule } = kind else { return };
        let port = if f.reverse { f.remote_port } else { f.local_port };
        let Some(r) = self.tunnels.row(rule).filter(|r| r.status == Status::Starting) else {
            // Deleted or stopped while connecting.
            return ssh::stop_local_forward(f.id);
        };
        r.status = Status::Running { id: f.id, port };
        let msg = match r.rule.kind {
            Kind::Local => format!("Listening on 127.0.0.1:{port}."),
            Kind::Remote => format!("The server listens on its localhost:{port}."),
            Kind::Dynamic => format!("SOCKS proxy on 127.0.0.1:{port}."),
        };
        self.toast("Tunnel running".into(), msg, None, cx);
        self.watch_tunnels(cx);
    }

    /// A start that failed or was cancelled, or a tunnel that dropped.
    pub(crate) fn tunnel_ended(&mut self, key: u64, why: Option<String>) {
        if let Some(r) = self.tunnels.row(key) {
            r.status = why.map_or(Status::Stopped, Status::Failed);
        }
    }

    /// Whether a row is still waiting for its connect (a queued one starts only then).
    pub(crate) fn tunnel_starting(&self, key: u64) -> bool {
        self.tunnels.rows.iter().any(|r| r.key == key && r.status == Status::Starting)
    }

    /// Stops a start in progress, or one queued behind another connect to the same server.
    fn cancel_tunnel(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let place = Place::Tunnel(key);
        match self.connects.at(place).map(|c| c.keys.clone()) {
            Some(keys) => self.cancel_connect(keys, window, cx),
            None => self.cancel_queued(place, cx),
        }
    }

    fn stop_tunnel(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(r) = self.tunnels.row(key) {
            if let Status::Running { id, .. } = &r.status {
                ssh::stop_local_forward(id.clone());
            }
            r.status = Status::Stopped;
        }
        cx.notify();
    }

    /// Marks tunnels whose SSH connection dropped, every few seconds while any runs.
    fn watch_tunnels(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.tunnels.watching, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let live: Vec<String> = ssh::list_local_forwards().into_iter().map(|f| f.id).collect();
                let more = this.update(cx, |this, cx| {
                    let mut changed = false;
                    for r in &mut this.tunnels.rows {
                        if matches!(&r.status, Status::Running { id, .. } if !live.contains(id)) {
                            r.status = Status::Failed("The SSH connection dropped.".into());
                            changed = true;
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                    let any = this.tunnels.rows.iter().any(|r| matches!(r.status, Status::Running { .. }));
                    this.tunnels.watching = any;
                    any
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// "127.0.0.1:5432", or "socks5://127.0.0.1:1080" for a proxy.
    fn copy_tunnel_address(&mut self, address: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
        self.toast("Copied".into(), format!("{address} is on the clipboard."), None, cx);
    }

    pub(crate) fn open_tunnel_form(&mut self, editing: Option<Rule>, window: &mut Window, cx: &mut Context<Self>) {
        let text = |s: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut i = TextInput::new(false, cx);
                i.set_text(&s);
                i
            })
        };
        let e = editing.as_ref();
        let service = e.map_or(0, |r| service_of(r.service_port).unwrap_or(SERVICES.len()));
        let listen = e.map_or(0, |r| r.listen_port);
        let host = e.map_or_else(String::new, |r| if r.host == "localhost" { String::new() } else { r.host.clone() });
        let typed = e.filter(|r| service == SERVICES.len() && r.service_port != 0).map_or_else(String::new, |r| r.service_port.to_string());
        let form = Form {
            kind: e.map_or(0, |r| KINDS.iter().position(|k| *k == r.kind).unwrap_or(0)),
            name: text(e.map_or_else(String::new, |r| r.name.clone()), cx),
            listen: text(if listen == 0 { String::new() } else { listen.to_string() }, cx),
            advanced: listen != 0 || !host.is_empty(),
            host: text(host, cx),
            port: text(typed, cx),
            // The only server, when there is one, is already chosen.
            profile_id: e.map_or_else(
                || {
                    let mut ssh = self.profiles.iter().filter(|p| p.storage.is_none());
                    match (ssh.next(), ssh.next()) {
                        (Some(only), None) => only.id.clone(),
                        _ => String::new(),
                    }
                },
                |r| r.profile_id.clone(),
            ),
            service,
            picking: None,
            editing,
            error: None,
            busy: false,
        };
        for i in [&form.name, &form.listen, &form.host, &form.port] {
            cx.observe(i, |_, _, cx| cx.notify()).detach();
        }
        window.focus(&form.name.focus_handle(cx));
        self.tunnels.form = Some(form);
        cx.notify();
    }

    pub(crate) fn save_tunnel_form(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.tunnels.form.as_mut().filter(|f| !f.busy) else { return };
        if let Some(e) = &self.tunnels.error {
            f.error = Some(e.clone());
            return cx.notify();
        }
        let read = |i: &Entity<TextInput>| i.read(cx).text().trim().to_owned();
        let server = profile_for(&f.profile_id, &self.profiles).map_or_else(String::new, |p| p.name.clone());
        let kind = KINDS[f.kind];
        let rule = (|| {
            let service_port = match (kind, SERVICES.get(f.service)) {
                (Kind::Dynamic, _) => 0,
                (_, Some((_, port))) => *port,
                (_, None) => parse_port(&read(&f.port), "Port")?,
            };
            let listen = read(&f.listen);
            let what = if kind.listens_here() { "Local port" } else { "Port on the server" };
            let listen_port = if listen.is_empty() { 0 } else { parse_port(&listen, what)? };
            let host = read(&f.host);
            let name = read(&f.name);
            Ok::<_, String>(Rule {
                id: f.editing.as_ref().map_or_else(tunnels::new_id, |r| r.id.clone()),
                name: if name.is_empty() && !server.is_empty() { default_name(&server, kind, service_port) } else { name },
                profile_id: f.profile_id.clone(),
                kind,
                listen_port,
                host: if host.is_empty() || kind == Kind::Dynamic { "localhost".into() } else { host },
                service_port,
            })
        })();
        let rules: Vec<Rule> = self.tunnels.rows.iter().map(|r| r.rule.clone()).collect();
        let rule = match rule.and_then(|r| validate(&r, &rules).map(|_| r)) {
            Ok(r) => r,
            Err(e) => {
                f.error = Some(e);
                return cx.notify();
            }
        };
        (f.busy, f.error) = (true, None);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = runtime()
                .spawn_blocking(move || {
                    // On top of the file as it is now; a damaged one is never overwritten.
                    let mut list = tunnels::load(&home())?;
                    match list.iter_mut().find(|r| r.id == rule.id) {
                        Some(slot) => *slot = rule,
                        None => list.push(rule),
                    }
                    tunnels::save(&home(), &list).map(|_| list)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(list) => {
                        this.tunnels.set_rules(list);
                        this.tunnels.form = None;
                    }
                    Err(e) => {
                        if let Some(f) = this.tunnels.form.as_mut() {
                            (f.busy, f.error) = (false, Some(e));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn delete_tunnel(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.tunnels.confirm_delete.take() else { return };
        cx.notify();
        let Some(id) = self.tunnels.rows.iter().find(|r| r.key == key).map(|r| r.rule.id.clone()) else { return };
        if self.tunnels.error.is_some() {
            return;
        }
        self.stop_tunnel(key, cx);
        cx.spawn(async move |this, cx| {
            let result = runtime()
                .spawn_blocking(move || {
                    let mut list = tunnels::load(&home())?;
                    list.retain(|r| r.id != id);
                    tunnels::save(&home(), &list).map(|_| list)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(list) => this.tunnels.set_rules(list),
                    Err(e) => this.open_error = Some(("Could not delete the tunnel".into(), e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn close_tunnel_dialog(&mut self, cx: &mut Context<Self>) {
        if self.tunnels.form.as_ref().is_some_and(|f| f.busy) {
            return;
        }
        self.tunnels.form = None;
        self.tunnels.confirm_delete = None;
        cx.notify();
    }
}
