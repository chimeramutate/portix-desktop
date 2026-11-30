//! The Files view: a tab per SFTP session, each with a local and a remote pane.

use std::path::Path;
use std::time::SystemTime;

use portix_ssh::api::sftp;
use portix_ssh::domain::errors::PortixError;
use portix_ui::{self as ui, Icon, Palette, gpui};
use gpui::{ClickEvent, Context, Entity, MouseButton, MouseDownEvent, Window, div, prelude::*, px, rgb};

use crate::connect::runtime;
use crate::files::{self, Entry};
use crate::form_widgets::button;
use crate::profiles::Profile;
use crate::ssh_flow::{ConnectKind, disconnect_sftp, sftp_error};
use crate::text_input::TextInput;
use crate::{FilesTab, PathGo, View, Workspace, profile_for};

pub struct Pane {
    pub dir: String,
    pub entries: Vec<Entry>,
    /// Paths of the selected rows.
    pub selected: Vec<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub path_input: Entity<TextInput>,
    /// Bumped per request; only the newest listing is kept.
    pub seq: u64,
}

impl Pane {
    fn new(cx: &mut Context<Workspace>) -> Self {
        let path_input = cx.new(|cx| TextInput::new(false, cx));
        Pane { dir: String::new(), entries: Vec::new(), selected: Vec::new(), loading: false, error: None, path_input, seq: 0 }
    }
}

/// A plain click selects only `entry`; an additive (cmd) click toggles it. `..` is never selected.
pub fn select(selected: &mut Vec<String>, entry: &Entry, additive: bool) {
    if entry.name == ".." {
        return;
    }
    if !additive {
        selected.clear();
        selected.push(entry.path.clone());
    } else if let Some(i) = selected.iter().position(|p| *p == entry.path) {
        selected.remove(i);
    } else {
        selected.push(entry.path.clone());
    }
}

/// Keep a listing only if it answers the pane's newest request and, on
/// remote, came from the tab's current session.
fn accept(pane_seq: u64, seq: u64, remote: bool, tab_sftp: &str, req_sftp: &str) -> bool {
    pane_seq == seq && (!remote || tab_sftp == req_sftp)
}

/// A typed local path with a leading `~` expanded to `home`.
fn expand_home(typed: &str, home: &Path) -> std::path::PathBuf {
    match typed.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => typed.into(),
    }
}

/// (absolute dir, entries) or (message, connection lost).
type Listing = Result<(String, Vec<Entry>), (String, bool)>;

impl Workspace {
    /// Adds a Files tab for a new SFTP session, or swaps the session of the tab being reconnected.
    pub(crate) fn open_files(&mut self, target: &Profile, sftp_id: String, kind: ConnectKind, window: &mut Window, cx: &mut Context<Self>) {
        let start = if target.default_path.is_empty() { "~".to_string() } else { target.default_path.clone() };
        if let ConnectKind::Sftp { reconnect: Some(tab_id) } = kind {
            let Some(tab) = self.files.iter_mut().find(|t| t.id == tab_id) else { return disconnect_sftp(sftp_id) };
            let old = std::mem::replace(&mut tab.sftp_id, sftp_id);
            tab.lost = false;
            let dir = if tab.remote.dir.is_empty() { start } else { tab.remote.dir.clone() };
            self.queue.fail_session(&old, "Connection lost");
            disconnect_sftp(old);
            return self.load_pane(tab_id, true, dir, window, cx);
        }
        let id = self.next_files_id;
        self.next_files_id += 1;
        let (local, remote) = (Pane::new(cx), Pane::new(cx));
        self.files.push(FilesTab {
            id,
            name: target.name.clone(),
            profile_id: target.id.clone(),
            sftp_id,
            local,
            remote,
            focused_remote: false,
            lost: false,
        });
        self.active_files = self.files.len() - 1;
        self.view = View::Files;
        let home = std::env::home_dir().unwrap_or_default().to_string_lossy().into_owned();
        self.load_pane(id, false, home, window, cx);
        self.load_pane(id, true, start, window, cx);
    }

    /// Lists `dir` off the gpui thread. Remote paths go through `sftp_resolve`, so `~` works.
    pub(crate) fn load_pane(&mut self, tab: u64, remote: bool, dir: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let sftp_id = t.sftp_id.clone();
        let pane = if remote { &mut t.remote } else { &mut t.local };
        pane.seq += 1;
        let seq = pane.seq;
        pane.loading = true;
        pane.error = None;
        cx.notify();
        let task = if remote {
            let id = sftp_id.clone();
            runtime().spawn(async move {
                let listed = async {
                    let path = sftp::sftp_resolve(id.clone(), dir).await?;
                    let list = sftp::sftp_list(id.clone(), path.clone()).await?;
                    anyhow::Ok((path, list.into_iter().map(Entry::from).collect()))
                }
                .await;
                match listed {
                    Ok(v) => Ok(v),
                    Err(e) => {
                        let e = sftp_error(e);
                        let lost = matches!(e, PortixError::SessionNotFound(_)) || !sftp::sftp_is_alive(id).await;
                        Err((e.to_string(), lost))
                    }
                }
            })
        } else {
            runtime().spawn_blocking(move || {
                let home = std::env::home_dir().unwrap_or_default();
                std::fs::canonicalize(expand_home(&dir, &home))
                    .and_then(|path| Ok((path.to_string_lossy().into_owned(), files::list_local(&path)?)))
                    .map_err(|e| (e.to_string(), false))
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await.unwrap_or_else(|e| Err((e.to_string(), false)));
            let _ = this.update(cx, |this, cx| this.loaded(tab, remote, seq, &sftp_id, result, cx));
        })
        .detach();
    }

    fn loaded(&mut self, tab: u64, remote: bool, seq: u64, sftp_id: &str, result: Listing, cx: &mut Context<Self>) {
        // A closed tab, a superseded request, or the session a reconnect replaced.
        let Some(t) = self.files.iter_mut().find(|t| t.id == tab) else { return };
        let pane_seq = if remote { t.remote.seq } else { t.local.seq };
        if !accept(pane_seq, seq, remote, &t.sftp_id, sftp_id) {
            return;
        }
        let pane = if remote { &mut t.remote } else { &mut t.local };
        pane.loading = false;
        let lost = match result {
            Ok((dir, mut list)) => {
                files::sort_entries(&mut list);
                pane.entries = files::with_parent(list, &dir, remote);
                pane.selected.clear();
                pane.path_input.update(cx, |i, cx| {
                    i.set_text(&dir);
                    cx.notify();
                });
                pane.dir = dir;
                false
            }
            Err((msg, lost)) => {
                pane.error = Some(msg);
                lost
            }
        };
        t.lost |= lost;
        cx.notify();
    }

    /// Cancels the tab's transfers and disconnects its session.
    pub(crate) fn close_files_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        // A fast double click on × fires twice for one tab.
        if ix >= self.files.len() {
            return;
        }
        let tab = self.files.remove(ix);
        self.queue.cancel_tab(tab.id);
        disconnect_sftp(tab.sftp_id);
        if self.files.is_empty() {
            return self.show_profiles(window, cx);
        }
        if ix < self.active_files {
            self.active_files -= 1;
        }
        self.active_files = self.active_files.min(self.files.len() - 1);
        cx.notify();
    }

    fn reconnect_files(&mut self, tab: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.files.iter().find(|t| t.id == tab) else { return };
        match profile_for(&t.profile_id, &self.profiles).cloned() {
            Some(profile) => self.connect_profile_as(profile, ConnectKind::Sftp { reconnect: Some(tab) }, window, cx),
            None => {
                self.open_error = Some(("Cannot reconnect".into(), "The profile no longer exists.".into()));
                cx.notify();
            }
        }
    }

    fn pane_mut(&mut self, tab: u64, remote: bool) -> Option<&mut Pane> {
        let t = self.files.iter_mut().find(|t| t.id == tab)?;
        Some(if remote { &mut t.remote } else { &mut t.local })
    }

    pub(crate) fn files_view(&self, tab: &FilesTab, p: &'static Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.tab_strip(p, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(pane_view(tab, false, p, now, cx))
                    .child(div().w(px(1.)).bg(rgb(p.border)))
                    .child(pane_view(tab, true, p, now, cx)),
            )
            .into_any_element()
    }

    fn tab_strip(&self, p: &'static Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_none().gap_1().px_2().pt_2().border_b_1().border_color(rgb(p.border)).children(
            self.files.iter().enumerate().map(|(ix, t)| {
                let active = ix == self.active_files;
                div()
                    .id(("files-tab", ix))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded_t(px(6.))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(rgb(if active { p.text } else { p.muted }))
                    .when(active, |d| d.bg(rgb(p.selected)))
                    .hover(|h| h.bg(rgb(p.selected_soft)))
                    .child(t.name.clone())
                    .child(
                        div()
                            .id(("files-close", ix))
                            .tab_index(0)
                            .px_1()
                            .rounded(px(4.))
                            .hover(|h| h.bg(rgb(p.surface_dark)))
                            .child("\u{d7}")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_files_tab(ix, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if ix < this.files.len() {
                            this.active_files = ix;
                            cx.notify();
                        }
                    }))
            }),
        )
    }
}

fn pane_view(tab: &FilesTab, remote: bool, p: &'static Palette, now: i64, cx: &mut Context<Workspace>) -> impl IntoElement {
    let id = tab.id;
    let pane = if remote { &tab.remote } else { &tab.local };
    let focused = tab.focused_remote == remote;
    let side = if remote { "remote" } else { "local" };
    let dir = pane.dir.clone();
    let parent = if dir.is_empty() {
        String::new()
    } else if remote {
        files::parent_remote(&dir)
    } else {
        Path::new(&dir).parent().map_or_else(|| dir.clone(), |p| p.to_string_lossy().into_owned())
    };
    let input = pane.path_input.clone();
    let header = div()
        .key_context("PathBar")
        .on_action(cx.listener(move |this, _: &PathGo, window, cx| {
            let typed = input.read(cx).text();
            if !typed.trim().is_empty() {
                this.load_pane(id, remote, typed.trim().to_string(), window, cx);
            }
        }))
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .p_2()
        .child(
            div()
                .w(px(56.))
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(rgb(if focused { p.text } else { p.muted }))
                .child(if remote { "Remote" } else { "Local" }),
        )
        .child(div().flex_1().min_w_0().child(pane.path_input.clone()))
        .child(button(p, (side, 0usize), "\u{2191}", false).tooltip(ui::tooltip("Up".into())).on_click(cx.listener(
            move |this, _, window, cx| {
                // Nothing listed yet, so no parent to go to.
                if !parent.is_empty() {
                    this.load_pane(id, remote, parent.clone(), window, cx);
                }
            },
        )))
        .child(button(p, (side, 1usize), "\u{27f3}", false).tooltip(ui::tooltip("Reload".into())).on_click(cx.listener(
            move |this, _, window, cx| {
                let dir = this.pane_mut(id, remote).map(|p| p.dir.clone()).unwrap_or_default();
                if !dir.is_empty() {
                    this.load_pane(id, remote, dir, window, cx);
                }
            },
        )));

    let cols = |name: gpui::AnyElement, size: String, modified: String, perm: Option<String>| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .child(div().flex_1().min_w_0().child(name))
            .child(div().w(px(72.)).flex_none().text_right().child(size))
            .child(div().w(px(110.)).flex_none().child(modified))
            .when_some(perm, |d, perm| d.child(div().w(px(84.)).flex_none().child(perm)))
    };
    let column_heads = cols(
        div().child("Name").into_any_element(),
        "Size".into(),
        "Modified".into(),
        remote.then(|| "Permissions".to_string()),
    )
    .py_1()
    .text_xs()
    .text_color(rgb(p.muted))
    .border_b_1()
    .border_color(rgb(p.border));

    let body = if remote && tab.lost {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .pt_8()
            .child(div().text_sm().child("Connection lost"))
            .child(button(p, ("reconnect", id as usize), "Reconnect", true).on_click(cx.listener(
                move |this, _, window, cx| this.reconnect_files(id, window, cx),
            )))
            .into_any_element()
    } else {
        // ponytail: every row is an element; switch to uniform_list if huge folders get slow.
        div()
            .id((side, 2usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_sm()
            .when(pane.loading, |d| d.child(div().px_2().py_1().text_color(rgb(p.muted)).child("Loading\u{2026}")))
            .children(pane.error.clone().map(|e| div().px_2().py_1().text_color(rgb(p.danger)).child(e)))
            .children(pane.entries.iter().enumerate().map(|(ix, e)| {
                let selected = pane.selected.contains(&e.path);
                let icon = if e.is_dir {
                    Icon::Folder.render(14., rgb(p.muted)).into_any_element()
                } else {
                    div().w(px(14.)).into_any_element()
                };
                let name = div().flex().items_center().gap_2().child(icon).child(div().truncate().child(e.name.clone()));
                let entry = e.clone();
                cols(
                    name.into_any_element(),
                    files::size_label(e),
                    files::date_label(e.modified, now),
                    remote.then(|| e.mode.map(files::perm_text).unwrap_or_default()),
                )
                .id((if remote { "remote-row" } else { "local-row" }, ix))
                .py(px(3.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(p.selected)))
                .when(!selected, |d| d.hover(|h| h.bg(rgb(p.selected_soft))))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 && entry.is_dir {
                        return this.load_pane(id, remote, entry.path.clone(), window, cx);
                    }
                    if let Some(pane) = this.pane_mut(id, remote) {
                        select(&mut pane.selected, &entry, event.modifiers().platform);
                        cx.notify();
                    }
                }))
            }))
            .into_any_element()
    };

    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                if let Some(t) = this.files.iter_mut().find(|t| t.id == id)
                    && t.focused_remote != remote
                {
                    t.focused_remote = remote;
                    cx.notify();
                }
            }),
        )
        .child(header)
        .child(column_heads)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str) -> Entry {
        Entry { name: name.into(), path: format!("/d/{name}"), is_dir: false, size: 0, modified: 0, mode: None }
    }

    #[test]
    fn select_click_and_cmd_click() {
        let mut s = Vec::new();
        select(&mut s, &e("a"), false);
        assert_eq!(s, ["/d/a"]);
        select(&mut s, &e("b"), true);
        assert_eq!(s, ["/d/a", "/d/b"]);
        select(&mut s, &e("a"), true);
        assert_eq!(s, ["/d/b"]);
        select(&mut s, &e("c"), false);
        assert_eq!(s, ["/d/c"]);
    }

    #[test]
    fn accept_keeps_only_newest_current_session() {
        assert!(accept(3, 3, true, "s", "s"));
        assert!(!accept(3, 2, true, "s", "s"));
        assert!(!accept(3, 2, false, "s", "s"));
        assert!(!accept(3, 3, true, "new", "old"));
        assert!(accept(3, 3, false, "new", "old"));
    }

    #[test]
    fn expand_home_only_leading_tilde() {
        let h = Path::new("/home/u");
        assert_eq!(expand_home("~", h), Path::new("/home/u"));
        assert_eq!(expand_home("~/a/b", h), Path::new("/home/u/a/b"));
        assert_eq!(expand_home("~x", h), Path::new("~x"));
        assert_eq!(expand_home("/tmp/~", h), Path::new("/tmp/~"));
    }

    #[test]
    fn select_ignores_parent_row() {
        let mut s = vec!["/d/a".to_string()];
        let up = Entry { name: "..".into(), path: "/".into(), is_dir: true, size: 0, modified: 0, mode: None };
        select(&mut s, &up, false);
        select(&mut s, &up, true);
        assert_eq!(s, ["/d/a"]);
    }
}
