//! Drawing the Vault page and its dialogs.

use portix_ui::{self as ui, Palette, gpui};
use gpui::{AnyElement, ClickEvent, Context, Entity, FontWeight, div, prelude::*, px, rgb};

use super::{FIELDS, KINDS, SECRETS, STORE, field_of, kind_ix};
use crate::app::actions::{DialogCancel, DialogConfirm};
use crate::domain::vault::Entry;
use crate::ui::dialogs;
use crate::ui::form_widgets::{button, danger_button, field, icon_button, segmented, small_button};
use crate::ui::icons::Glyph;
use crate::ui::text_input::TextInput;
use crate::workspace::Workspace;

/// An input with a hint drawn over it while empty; the hint has no hitbox, so clicks reach the input.
fn hinted(p: &Palette, input: &Entity<TextInput>, hint: &str, cx: &gpui::App) -> gpui::Div {
    div().relative().child(input.clone()).when(input.read(cx).is_empty(), |d| {
        d.child(div().absolute().top_0().left_0().px_2().py(px(7.)).text_sm().text_color(rgb(p.muted)).child(hint.to_owned()))
    })
}

impl Workspace {
    pub(crate) fn vault_view(&self, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let v = &self.vault;
        let query = v.search.as_ref().map(|s| s.read(cx).text().trim().to_lowercase()).unwrap_or_default();
        let shown: Vec<&Entry> = v
            .entries
            .iter()
            .filter(|e| query.is_empty() || [e.name.as_str(), field_of(&e.kind), KINDS[kind_ix(&e.kind)]].iter().any(|s| s.to_lowercase().contains(&query)))
            .collect();
        let header = div()
            .flex()
            .items_center()
            .child(div().flex_1().text_xl().font_weight(FontWeight::SEMIBOLD).child("Vault"))
            .children(v.error.is_none().then(|| icon_button(p, "vault-new", Glyph::Add, "New credential", true).on_click(cx.listener(|this, _, window, cx| this.open_vault_form(None, window, cx)))));
        let search = v.search.as_ref().map(|s| hinted(p, s, "Search credentials\u{2026}", cx).flex().flex_col());
        let rows: Vec<AnyElement> = shown.iter().enumerate().map(|(ix, e)| self.vault_row(ix, e, p, cx)).collect();
        let empty = rows.is_empty().then(|| {
            let text = if !v.entries.is_empty() {
                format!("Nothing matches \u{201c}{query}\u{201d}.")
            } else {
                format!("No credentials yet. Add one with New credential. Secrets are kept in {STORE}.")
            };
            div().py_8().text_sm().text_color(rgb(p.muted)).child(text)
        });
        div()
            .id("vault-page")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .children(v.error.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e)))
            .children(search)
            .children(rows)
            .children(empty)
            .into_any_element()
    }

    fn vault_row(&self, ix: usize, e: &Entry, p: &'static Palette, cx: &mut Context<Self>) -> AnyElement {
        let uses = self.vault_uses(&e.id);
        let (copy_id, edit, delete_id) = (e.id.clone(), e.clone(), e.id.clone());
        let badge = div().px_2().rounded(px(4.)).bg(rgb(p.surface_dark)).text_xs().text_color(rgb(p.muted)).child(KINDS[kind_ix(&e.kind)]);
        let detail = field_of(&e.kind);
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
                    .child(div().flex().items_center().gap_2().child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(e.name.clone())).child(badge))
                    .when(!detail.is_empty(), |d| d.child(div().text_sm().text_color(rgb(p.muted)).truncate().child(detail.to_owned())))
                    .when(uses > 0, |d| {
                        d.child(div().text_xs().text_color(rgb(p.muted)).child(format!("Used by {uses} profile{}", if uses == 1 { "" } else { "s" })))
                    }),
            )
            // A vault.json that could not be read is not changed from here.
            .when(self.vault.error.is_none(), |d| d.child(
                div()
                    .flex_none()
                    .flex()
                    .gap_2()
                    .child(small_button(p, ("vault-copy", ix), "Copy").tooltip(ui::tooltip("Copy the secret".into())).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_vault_secret(copy_id.clone(), cx))))
                    .child(small_button(p, ("vault-edit", ix), "Edit").on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.open_vault_form(Some(edit.clone()), window, cx))))
                    .child(small_button(p, ("vault-delete", ix), "Delete").on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.vault.confirm_delete = Some(delete_id.clone());
                        window.focus(&this.dialog_focus);
                        cx.notify();
                    }))),
            ))
            .into_any_element()
    }

    pub(crate) fn vault_dialog(&self, p: &'static Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let v = &self.vault;
        let cancel = button(p, "vault-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| this.close_vault_dialog(cx)));
        let (overlay, confirm): (AnyElement, bool) = if let Some(f) = &v.form {
            let k = f.kind;
            let pick = cx.listener(|this, ix: &usize, _, cx| this.set_vault_kind(*ix, cx));
            let kind_picker = f.editing.is_none().then(|| field(p, "Type", segmented(p, "vault-kind", &KINDS, k, move |ix, w, cx| pick(&ix, w, cx)).into_any_element()).into_any_element());
            let browse = (k == 1).then(|| small_button(p, "vault-browse", "Browse\u{2026}").h(px(32.)).on_click(cx.listener(|this, _, _, cx| this.browse_vault_key(cx))));
            let field_row = div().flex().gap_2().items_start().child(div().flex_1().min_w_0().flex().flex_col().child(f.field.clone())).children(browse);
            let hint = if f.editing.is_some() { "Unchanged" } else { "" };
            let body: Vec<AnyElement> = kind_picker
                .into_iter()
                .chain([
                    field(p, "Name", f.name.clone().into_any_element()).into_any_element(),
                    field(p, FIELDS[k], field_row.into_any_element()).into_any_element(),
                    field(p, SECRETS[k], hinted(p, &f.secret, hint, cx).into_any_element()).into_any_element(),
                    field(p, "Note", f.note.clone().into_any_element()).into_any_element(),
                ])
                .chain(f.error.clone().map(|e| div().text_sm().text_color(rgb(p.danger)).child(e).into_any_element()))
                .collect();
            let save = button(p, "vault-save", if f.busy { "Saving\u{2026}" } else { "Save" }, true).on_click(cx.listener(|this, _, _, cx| this.save_vault_form(cx)));
            let title = if f.editing.is_some() { "Edit credential" } else { "New credential" };
            (dialogs::overlay(p, title, body, [cancel, save]).into_any_element(), true)
        } else if let Some(id) = &v.confirm_delete {
            let name = v.entries.iter().find(|e| &e.id == id).map_or("this credential", |e| e.name.as_str());
            let uses = self.vault_uses(id);
            let text = if uses > 0 {
                format!("Used by {uses} profile{}; they will ask for credentials when they connect.", if uses == 1 { "" } else { "s" })
            } else {
                "Its saved secret is removed too.".to_owned()
            };
            let body = vec![div().text_sm().child(text).into_any_element()];
            let yes = danger_button(p, "vault-delete-yes", "Delete").on_click(cx.listener(|this, _, _, cx| this.delete_vault_entry(cx)));
            (dialogs::overlay(p, format!("Delete {name}?"), body, [cancel, yes]).into_any_element(), false)
        } else {
            return None;
        };
        Some(
            div()
                .key_context("Dialog")
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &DialogCancel, _, cx| this.close_vault_dialog(cx)))
                .on_action(cx.listener(move |this, _: &DialogConfirm, _, cx| {
                    if confirm {
                        this.save_vault_form(cx)
                    } else {
                        this.delete_vault_entry(cx)
                    }
                }))
                .absolute()
                .inset_0()
                .child(overlay)
                .into_any_element(),
        )
    }
}
