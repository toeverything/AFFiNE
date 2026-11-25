//! Same-day journal conflict sheets, after `0.27.5` `journal-conflicts.tsx`: the list of every
//! untrashed journal of the date with a `Duplicated` tag (a tap opens it, the edit button opens
//! its operations), and the `Remove journal mark` / `Move to trash` operations of one journal.
//! `Move to trash` asks for confirmation first (`ConfirmTrashDoc`).

use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::icons;

use crate::state::MobileAppState;

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe, row_dir,
    sheet_actions::{RowTone, action_row},
};

const REMOVE_MARK_ICON: icons::IconDef = icons::CALENDAR_XMARK;

pub(super) fn render_journal_conflicts_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let mut list = div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (idx, doc) in state.listed_journal_conflicts().into_iter().enumerate() {
        let row_id = format!("mobile.sheet.journal_conflict.doc.{}", doc.id);
        let edit_id = format!("mobile.sheet.journal_conflict.edit.{}", doc.id);
        let tag = div()
            .flex_shrink(0.0)
            .px(px(8.0))
            .rounded(px(4.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.danger_soft)
            .text_size(px(12.0))
            .line_height(px(20.0))
            .text_color(palette.danger)
            .child(Key::MobileShellJournalDuplicated.t(locale));
        let mut edit = div()
            .id(edit_id.clone())
            .snapshot(
                ui::snap_id!("{edit_id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w(px(44.0))
            .h(px(44.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(a11y_bounds_probe(edit_id, a11y_bounds.clone()))
            .child(
                svg()
                    .data(icons::EDIT.svg.as_bytes())
                    .w(px(20.0))
                    .h(px(20.0))
                    .text_color(palette.text_secondary),
            );
        let mut row = row_dir(dir)
            .id(row_id.clone())
            .snapshot(
                ui::snap_id!("{row_id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .h(px(48.0))
            .flex_shrink(0.0)
            .ps(px(14.0), dir)
            .pe(px(4.0), dir)
            .gap(px(10.0))
            .child(a11y_bounds_probe(row_id, a11y_bounds.clone()))
            .child(
                svg()
                    .data(icons::TODAY.svg.as_bytes())
                    .w(px(20.0))
                    .h(px(20.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            )
            .child(
                row_dir(dir)
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(14.0))
                            .text_color(palette.text_primary)
                            .align_start_for(dir)
                            .child(doc.display_title(locale)),
                    )
                    .child(tag),
            );
        if accepts_input {
            let open_id = doc.id.clone();
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.close_sheet(t);
                this.state.open_document(&open_id, t);
                cx.notify();
            }));
            let ops_id = doc.id.clone();
            edit = edit.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let t = this.now_ms(cx);
                this.state.open_journal_conflict_ops(&ops_id, t);
                cx.notify();
            }));
        }
        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        list = list.child(
            row.children(
                state
                    .can_write_doc(state.active_workspace_id(), &doc.id)
                    .then_some(edit),
            ),
        );
    }
    list.into_any_element()
}

pub(super) fn render_journal_conflict_ops_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let ws_id = state.active_workspace_id().to_string();
    let doc_id = state
        .journal_conflict_target()
        .unwrap_or_default()
        .to_string();
    let mut list = div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    for (id, icon, label, danger) in [
        (
            "mobile.sheet.journal_conflict.remove_mark",
            REMOVE_MARK_ICON,
            Key::MobileShellJournalRemoveMark.t(locale),
            false,
        ),
        (
            "mobile.sheet.journal_conflict.trash",
            icons::DELETE,
            Key::MobileShellMoveToTrash.t(locale),
            true,
        ),
    ] {
        let tone = if danger {
            RowTone::Danger
        } else {
            RowTone::Plain
        };
        let mut row = action_row(id, icon, label, tone, palette, dir, a11y_bounds);
        if danger {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            let (ws_id, doc_id) = (ws_id.clone(), doc_id.clone());
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if !this.state.can_write_doc(&ws_id, &doc_id) {
                    return;
                }
                if danger {
                    this.state.request_trash_doc_scoped(
                        &ws_id,
                        &doc_id,
                        Some("mobile.sheet.journal_conflict.trash"),
                        t,
                    );
                } else {
                    this.state.close_sheet(t);
                    this.remove_journal_date_action(&ws_id, &doc_id, t);
                }
                cx.notify();
            }));
        }
        list = list.child(row);
    }
    list.into_any_element()
}

#[cfg(test)]
mod tests {
    use ui_tokens::icons;

    use super::REMOVE_MARK_ICON;

    #[test]
    fn journal_conflict_remove_mark_uses_calendar_xmark_icon() {
        assert_eq!(REMOVE_MARK_ICON, icons::CALENDAR_XMARK);
    }
}
