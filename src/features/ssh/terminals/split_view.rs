//! Terminals side by side, as in the Flutter app: drag a session from the
//! side panel, or a pane by its header, onto an edge of a pane to split it;
//! drag a divider to resize. Panes shown together form a workspace.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{
    AnyElement, Context, CursorStyle, DragMoveEvent, Focusable, MouseButton, MouseDownEvent, Render, SharedString, Window,
    div, prelude::*, px, relative, rgb,
};

use super::find_bar;
use crate::features::ssh::connecting::Place;
use super::typing::lock;
use crate::domain::ssh::split::{Axis, Side, Split};
use crate::workspace::Workspace;

const DIVIDER: f32 = 6.;

/// A session being dragged onto a pane edge.
#[derive(Clone)]
pub struct DraggedSession {
    pub id: String,
    pub name: String,
}

/// A divider being dragged: its workspace, the branch's path from the root, which divider.
#[derive(Clone)]
struct DraggedDivider {
    group: u64,
    path: Vec<usize>,
    divider: usize,
}

struct Preview(String);

impl Render for Preview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(window);
        div()
            .px_3()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(p.accent))
            .bg(rgb(p.surface))
            .text_sm()
            .text_color(rgb(p.text))
            .child(self.0.clone())
    }
}

/// A divider drag shows nothing but the divider moving.
struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Makes `el` drag session `s` onto pane edges.
pub fn drag_session(el: gpui::Stateful<gpui::Div>, s: DraggedSession) -> gpui::Stateful<gpui::Div> {
    el.on_drag(s, |s, _, _, cx| cx.new(|_| Preview(s.name.clone())))
}

impl Workspace {
    /// The Terminals view: the active session's workspace, or the session alone,
    /// with the status footer of the focused pane under it.
    pub(crate) fn terminals_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(active) = self.sessions.get(self.active_session) else { return div().into_any_element() };
        let body = match self.groups.of(&active.ssh_id) {
            Some(g) => self.node(g.id, &g.root, &mut Vec::new(), true, p, cx),
            None => self.pane(&active.ssh_id, false, p, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(body))
            .child(super::footer::footer(&self.footer, p, self.theme_button(p, cx)))
            .into_any_element()
    }

    fn node(&self, group: u64, node: &Split, path: &mut Vec<usize>, multi: bool, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let Split::Branch { axis, children, .. } = node else {
            let Split::Leaf(id) = node else { unreachable!() };
            return self.pane(id, multi, p, cx);
        };
        let row = *axis == Axis::Row;
        let weights = node.weights();
        let my_path = path.clone();
        let mut el = div()
            .id(SharedString::from(format!("split-{group}-{path:?}")))
            .relative()
            .size_full()
            // Moves this branch's divider to the mouse, as a share of the branch.
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedDivider>, _, cx| {
                let d = e.drag(cx).clone();
                if d.group != group || d.path != my_path {
                    return;
                }
                let (at, start, len) = if row {
                    (e.event.position.x, e.bounds.origin.x, e.bounds.size.width)
                } else {
                    (e.event.position.y, e.bounds.origin.y, e.bounds.size.height)
                };
                if f32::from(len) > 0. {
                    this.resize_split(group, &d.path, d.divider, f32::from(at - start) / f32::from(len), cx);
                }
            }));
        // Panes are placed by share, not by flex: a terminal's text would
        // otherwise hold its pane at the width it had.
        let total: f32 = weights.iter().sum();
        let mut start = 0.;
        for (i, child) in children.iter().enumerate() {
            let share = weights[i] / total;
            path.push(i);
            let inner = self.node(group, child, path, multi, p, cx);
            path.pop();
            let cell = div().absolute().child(inner);
            let cell = if row {
                cell.top_0().bottom_0().left(relative(start)).w(relative(share))
            } else {
                cell.left_0().right_0().top(relative(start)).h(relative(share))
            };
            // The divider straddles this pane's far edge.
            let cell = cell.when(i + 1 < children.len(), |c| {
                c.child(divider(DraggedDivider { group, path: path.clone(), divider: i }, row, p, cx))
            });
            el = el.child(cell);
            start += share;
        }
        el.into_any_element()
    }

    /// One session: a header to drag it by and take it out of the split (when
    /// split), its find bar and terminal, and drop strips while a session is dragged.
    fn pane(&self, id: &str, multi: bool, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some((ix, s)) = self.sessions.iter().enumerate().find(|(_, s)| s.ssh_id == id) else {
            return div().into_any_element();
        };
        let active = ix == self.active_session;
        let dropping = cx.has_active_drag() && !self.resizing;
        // Amber marks every pane that gets what is typed, a warning when they are different hosts.
        let together = multi && self.broadcast.is_some_and(|g| self.groups.get(g).is_some_and(|g| g.root.contains(id)));
        let header = multi.then(|| {
            let close_id = id.to_owned();
            let head = div()
                .id(SharedString::from(format!("pane-head-{id}")))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(2.))
                .bg(rgb(p.bg))
                .border_b_1()
                .border_color(rgb(p.border))
                .text_xs()
                .text_color(rgb(if active { p.text } else { p.muted }))
                .cursor(CursorStyle::OpenHand)
                .child(gpui::img(crate::ui::icons::glyph(crate::ui::icons::Glyph::DragIndicator, if active { p.text } else { p.muted })).size(px(14.)))
                .child(div().flex_1().min_w_0().truncate().child(s.name.clone()))
                .child(
                    div()
                        .id(SharedString::from(format!("pane-broadcast-{id}")))
                        .px_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(together, |d| d.bg(rgb(p.amber)).text_color(rgb(p.bg)))
                        .when(!together, |d| d.hover(|h| h.bg(rgb(p.surface_dark))))
                        .tooltip(ui::tooltip(if together { "Typing in every pane (\u{2318}B)" } else { "Type in every pane (\u{2318}B)" }.into()))
                        .child("All")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_broadcast(cx))),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("pane-unsplit-{id}")))
                        .px_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|h| h.bg(rgb(p.surface_dark)))
                        .tooltip(ui::tooltip("Take out of split".into()))
                        .child("\u{d7}")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| this.unsplit(&close_id, window, cx))),
                );
            drag_session(head, DraggedSession { id: id.to_owned(), name: s.name.clone() })
        });
        let hint = self.drop_hint.as_ref().filter(|(at, _)| dropping && at == id).map(|(_, side)| *side);
        let zones = if dropping { Some(drop_zone(id, hint, p, cx)) } else { None };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when(multi, |d| {
                d.m(px(2.)).rounded(px(6.)).overflow_hidden().border_1().border_color(rgb(if active { p.accent } else if together { p.amber } else { p.border }))
            })
            // Before the terminal takes the click, so the clicked pane becomes the active one.
            .capture_any_mouse_down(cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                if this.active_session != ix {
                    this.active_session = ix;
                    cx.notify();
                }
            }))
            .children(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    // Ended: the old screen goes, and the pane says what happened and the ways on;
                    // while a Reconnect runs, its progress instead.
                    .child(match (s.ended, s.reconnecting) {
                        (false, _) => find_bar::pane_body(s, p, cx),
                        (true, false) => ended_state(s, p, cx),
                        (true, true) => centered(p).children(self.reconnect_progress(Place::Terminal(s.tab), p, cx).map(|row| div().w(px(380.)).max_w_full().child(row))).into_any_element(),
                    }),
            )
            .children(zones)
            .into_any_element()
    }

    /// `dragged` dropped on `side` of `target`: split, and focus the dropped session.
    fn split_sessions(&mut self, target: &str, dragged: &str, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        if self.groups.split(target, dragged, side).is_none() {
            return;
        }
        self.sync_typing();
        if let Some(ix) = self.sessions.iter().position(|s| s.ssh_id == dragged) {
            self.active_session = ix;
            window.focus(&self.sessions[ix].view.focus_handle(cx));
        }
        cx.notify();
    }

    /// Cmd-B or "All": what is typed in one pane of the workspace goes to all of them.
    pub(crate) fn toggle_broadcast(&mut self, cx: &mut Context<Self>) {
        let Some(g) = self.sessions.get(self.active_session).and_then(|s| self.groups.of(&s.ssh_id)) else { return };
        self.broadcast = if self.broadcast == Some(g.id) { None } else { Some(g.id) };
        self.sync_typing();
        cx.notify();
    }

    /// Matches who types together to the broadcasting workspace as it is now.
    pub(crate) fn sync_typing(&mut self) {
        let ids = self.broadcast.and_then(|g| self.groups.get(g)).map(|g| g.root.ids().into_iter().map(String::from).collect());
        if ids.is_none() {
            self.broadcast = None;
        }
        lock(&self.typing).set_together(ids.unwrap_or_default());
    }

    fn resize_split(&mut self, group: u64, path: &[usize], divider: usize, fraction: f32, cx: &mut Context<Self>) {
        if let Some(g) = self.groups.list.iter_mut().find(|g| g.id == group) {
            g.root.resize(path, divider, fraction);
            cx.notify();
        }
    }

    /// Takes a pane out of its workspace; the session stays open on its own.
    fn unsplit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.groups.remove(id);
        self.sync_typing();
        if let Some(s) = self.sessions.get(self.active_session) {
            window.focus(&s.view.focus_handle(cx));
        }
        cx.notify();
    }
}

fn divider(d: DraggedDivider, row: bool, p: &'static Palette, cx: &mut Context<Workspace>) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("divider-{}-{:?}-{}", d.group, d.path, d.divider)))
        .absolute()
        .when(row, |el| el.top_0().bottom_0().right(px(-DIVIDER / 2.)).w(px(DIVIDER)).cursor(CursorStyle::ResizeLeftRight))
        .when(!row, |el| el.left_0().right_0().bottom(px(-DIVIDER / 2.)).h(px(DIVIDER)).cursor(CursorStyle::ResizeUpDown))
        .hover(|h| h.bg(rgb(p.border)))
        // Hides the drop strips while resizing; the root clears it on mouse up.
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, _| this.resizing = true))
        .on_drag(d, |_, _, _, cx| cx.new(|_| NoPreview))
}

/// The whole of pane `target` takes a dragged session: the edge nearest the
/// pointer is where it goes, and the half of the pane it would take is shown.
fn drop_zone(target: &str, hint: Option<Side>, p: &'static Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let (over, dropped) = (target.to_owned(), target.to_owned());
    let half = hint.map(|side| {
        let h = div().absolute().m(px(4.)).rounded(px(6.)).bg(ui::alpha(p.accent, 0.22)).border_2().border_color(rgb(p.accent));
        match side {
            Side::Left => h.left_0().top_0().bottom_0().w(relative(0.5)),
            Side::Right => h.right_0().top_0().bottom_0().w(relative(0.5)),
            Side::Top => h.top_0().left_0().right_0().h(relative(0.5)),
            Side::Bottom => h.bottom_0().left_0().right_0().h(relative(0.5)),
        }
    });
    div()
        .id(SharedString::from(format!("zone-{target}")))
        .absolute()
        .inset_0()
        .children(half)
        .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<DraggedSession>, _, cx| {
            let (b, at) = (e.bounds, e.event.position);
            let inside = b.contains(&at) && e.drag(cx).id != over;
            let want = inside.then(|| {
                let x = f32::from(at.x - b.origin.x) / f32::from(b.size.width).max(1.);
                let y = f32::from(at.y - b.origin.y) / f32::from(b.size.height).max(1.);
                (over.clone(), Side::nearest(x, y))
            });
            // Every pane hears the move: only the one under the pointer sets the hint, and
            // the one it leaves clears its own.
            if want.is_some() && this.drop_hint != want {
                this.drop_hint = want;
                cx.notify();
            } else if want.is_none() && this.drop_hint.as_ref().is_some_and(|(t, _)| *t == over) {
                this.drop_hint = None;
                cx.notify();
            }
        }))
        .on_drop(cx.listener(move |this, d: &DraggedSession, window, cx| {
            let side = this.drop_hint.take().filter(|(t, _)| *t == dropped).map(|(_, s)| s);
            if let Some(side) = side {
                this.split_sessions(&dropped, &d.id, side, window, cx);
            }
            cx.notify();
        }))
        .into_any_element()
}

/// Over the bottom of an ended session, where the terminal says "[process exited]":
/// what happened, and the two ways on. What it printed stays readable above.
/// The whole pane, its content in the middle.
fn centered(p: &Palette) -> gpui::Div {
    div().size_full().flex().flex_col().items_center().justify_center().px_6().bg(rgb(p.bg)).text_color(rgb(p.text))
}

/// An ended session's pane: what happened, then Close or Reconnect. A failed
/// Reconnect says why here, where it was asked for.
fn ended_state(s: &crate::workspace::TermSession, p: &'static Palette, cx: &mut Context<Workspace>) -> AnyElement {
    let (tab, ssh_id) = (s.tab, s.ssh_id.clone());
    let why = s.reconnect_error.as_deref().map(crate::domain::ssh::connect::explain);
    let (title, lead, hint, action) = match &why {
        Some(w) => ("Couldn't reconnect", w.reason.to_owned(), w.hint.to_owned(), "Try again"),
        None => ("Disconnected", format!("The session to {} ended.", s.name), "Reconnect to open it again, or close the tab.".to_owned(), "Reconnect"),
    };
    centered(p)
        .child(
            div()
                .max_w(px(360.))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().size(px(8.)).rounded_full().bg(rgb(p.danger)))
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title)),
                )
                .child(div().mt_3().text_sm().child(lead))
                .child(div().mt_1().text_sm().text_color(rgb(p.muted)).child(hint))
                .child(
                    div()
                        .mt_5()
                        .flex()
                        .gap_2()
                        .child(crate::ui::form_widgets::button(p, ("ended-close", tab as usize), "Close", false).on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(ix) = this.sessions.iter().position(|s| s.ssh_id == ssh_id) {
                                this.close_session(ix, window, cx);
                            }
                        })))
                        .child(
                            crate::ui::form_widgets::button(p, ("ended-reconnect", tab as usize), action, true)
                                .on_click(cx.listener(move |this, _, window, cx| this.reconnect_session(tab, window, cx))),
                        ),
                ),
        )
        .into_any_element()
}
