//! The Profiles view's menus: a card's "⋯" (or right-click) with Edit,
//! Duplicate and Delete, as in the Flutter gallery, and the top bar's with
//! Import and Export, and New profile's with what to add. Delete opens the
//! profile in the panel and asks there.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, Context, MouseDownEvent, Pixels, Point, Window, anchored, deferred, div, img, prelude::*, px, rgb};

use super::panel::{Target, Type};
use crate::app::actions::{DialogCancel, DialogConfirm, Down, Up};
use crate::ui::icons::{Glyph, glyph};
use crate::workspace::Workspace;

/// What a menu is about: one profile, or the whole list.
#[derive(Clone, PartialEq, Debug)]
pub enum MenuFor {
    Card(String),
    Profiles,
    /// New profile: an SSH server or a storage connection.
    New,
}

pub struct CardMenu {
    pub target: MenuFor,
    pub at: Point<Pixels>,
    pub highlight: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Edit,
    Duplicate,
    Delete,
    Import,
    Export,
    New(Type),
}

type Row = (Item, Glyph, &'static str, &'static str);

const CARD: [Row; 3] = [
    (Item::Edit, Glyph::Edit, "Edit", if cfg!(target_os = "macos") { "\u{2318}E" } else { "Ctrl+E" }),
    (Item::Duplicate, Glyph::Copy, "Duplicate", ""),
    (Item::Delete, Glyph::Delete, "Delete", ""),
];

const PROFILES: [Row; 2] = [
    (Item::Import, Glyph::Download, "Import profiles\u{2026}", ""),
    (Item::Export, Glyph::Upload, "Export profiles\u{2026}", ""),
];

const NEW: [Row; 3] = [
    (Item::New(Type::Ssh), Glyph::Dns, "SSH server", if cfg!(target_os = "macos") { "\u{2318}N" } else { "Ctrl+N" }),
    (Item::New(Type::S3), Glyph::Cloud, "S3 storage", ""),
    (Item::New(Type::WebDav), Glyph::Folder, "WebDAV", ""),
];

fn items(target: &MenuFor) -> &'static [Row] {
    match target {
        MenuFor::Card(_) => &CARD,
        MenuFor::Profiles => &PROFILES,
        MenuFor::New => &NEW,
    }
}

impl Workspace {
    pub(crate) fn open_card_menu(&mut self, target: MenuFor, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.card_menu = Some(CardMenu { target, at, highlight: 0 });
        window.focus(&self.menu_focus);
        // The grid tracks focus too; it must not take it back on this mouse down.
        window.prevent_default();
        cx.notify();
    }

    fn close_card_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.card_menu.take().is_some() {
            window.focus(&self.grid_focus);
            cx.notify();
        }
    }

    fn run_card_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.card_menu.take() else { return };
        window.focus(&self.grid_focus);
        cx.notify();
        let id = match &m.target {
            MenuFor::Card(id) => id.clone(),
            MenuFor::Profiles | MenuFor::New => String::new(),
        };
        match items(&m.target).get(ix).map(|i| i.0) {
            Some(Item::Edit) => self.request_target(Target::Edit(id), window, cx),
            Some(Item::Duplicate) => self.request_target(Target::Copy(id), window, cx),
            Some(Item::Delete) => self.request_delete(id, window, cx),
            Some(Item::Import) => self.open_io(super::profile_io::IoDialog::Import, window, cx),
            Some(Item::Export) => self.open_io(super::profile_io::IoDialog::Export, window, cx),
            Some(Item::New(kind)) => self.request_target(Target::New(kind), window, cx),
            None => {}
        }
    }

    fn card_menu_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(m) = &mut self.card_menu {
            m.highlight = (m.highlight as isize + delta).rem_euclid(items(&m.target).len() as isize) as usize;
            cx.notify();
        }
    }

    pub(crate) fn card_menu_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let m = self.card_menu.as_ref()?;
        let list = items(&m.target);
        let rows = list.iter().enumerate().map(|(ix, &(item, icon, label, keys))| {
            let danger = item == Item::Delete;
            let color = if danger { p.danger } else { p.text };
            div()
                .id(("card-menu-item", ix))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(28.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(rgb(color))
                .when(ix == m.highlight, |d| d.bg(rgb(p.selected)))
                .hover(|h| h.bg(rgb(p.selected_soft)))
                .child(img(glyph(icon, if danger { p.danger } else { p.muted })).size(px(16.)).flex_none())
                .child(div().flex_1().child(label))
                .child(div().text_xs().text_color(rgb(p.muted)).child(keys))
                .on_click(cx.listener(move |this, _, window, cx| this.run_card_item(ix, window, cx)))
        });
        let mut rows: Vec<AnyElement> = rows.map(|r| r.into_any_element()).collect();
        // Delete sits apart from the safe actions.
        if let Some(ix) = list.iter().position(|r| r.0 == Item::Delete) {
            rows.insert(ix, div().my_1().h(px(1.)).bg(rgb(p.border)).into_any_element());
        }
        let menu = div()
            .id("card-menu")
            .key_context("FileMenu")
            .track_focus(&self.menu_focus)
            .on_action(cx.listener(|this, _: &DialogCancel, window, cx| this.close_card_menu(window, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.card_menu_step(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.card_menu_step(1, cx)))
            .on_action(cx.listener(|this, _: &DialogConfirm, window, cx| {
                let ix = this.card_menu.as_ref().map_or(0, |m| m.highlight);
                this.run_card_item(ix, window, cx)
            }))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_card_menu(window, cx)))
            .occlude()
            .w(px(200.))
            .p_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.border))
            .bg(rgb(p.surface))
            .text_sm()
            // Floats over the cards, so it needs an edge to read as on top.
            .shadow_md()
            .children(rows);
        Some(deferred(anchored().position(m.at).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(1).into_any_element())
    }
}

/// The "⋯" button on a card.
pub fn more_button(p: &'static Palette, ix: usize) -> gpui::Stateful<gpui::Div> {
    let card = p.surface_card;
    div()
        .id(("card-more", ix))
        .tab_index(0)
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .cursor_pointer()
        .hover(move |h| h.bg(rgb(card)))
        .focus(|f| f.border_1().border_color(rgb(p.accent)))
        .tooltip(ui::tooltip("More actions".into()))
        .child(img(glyph(Glyph::More, p.muted)).size(px(18.)))
}
