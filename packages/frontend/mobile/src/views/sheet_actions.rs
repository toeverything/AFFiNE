//! Action-oriented mobile modal sheet bodies (`DocActions`, `ConfirmDeleteDoc`, and
//! `ConfirmTrashDoc`).

use affine_i18n::Key;
use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_i18n::Locale;
use ui_kit::LogicalStyled;
use ui_tokens::{IconDef, icons};

use crate::state::{DocAction, DocMode, MobileAppState, MobileSheet, VIEW_MODE_SWITCH};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, a11y_bounds_probe,
    a11y_bounds_probe_border, row_dir,
};

pub(super) fn render_doc_actions_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let ws_id = state.active_workspace_id().to_string();
    let doc_id = state.page_doc_id().unwrap_or_default().to_string();
    let view_mode = state.page_view_mode(&doc_id);

    let touch_h = px(44.0);
    let mut switch = row_dir(dir).relative().w_full().h(touch_h).child(
        div()
            .absolute()
            .top(px(6.0))
            .w_full()
            .h(px(32.0))
            .rounded(px(8.0))
            .bg(palette.bg_pill),
    );
    for (mode, label, id) in VIEW_MODE_SWITCH {
        let selected = mode == view_mode;
        let mut pill = div()
            .w_full()
            .h(px(28.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(if selected {
                palette.text_primary
            } else {
                palette.text_subtle
            })
            .child(label.t(locale));
        if selected {
            pill = pill.bg(palette.bg_surface);
        }
        let mut segment = div()
            .id(id)
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .flex_1()
            .h(touch_h)
            .px(px(2.0))
            .flex()
            .items_center()
            .child(a11y_bounds_probe(id, a11y_bounds.clone()))
            .child(pill);
        if accepts_input {
            let doc_id = doc_id.clone();
            segment = segment.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.state.set_page_view_mode(&doc_id, mode, t);
                cx.notify();
            }));
        }
        switch = switch.child(segment);
    }

    let mut actions_box = div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();
    let actions = state.doc_actions(&doc_id);
    let action_count = actions.len();
    let mut group_start = true;
    for (idx, action) in actions.into_iter().enumerate() {
        let id = action.a11y_id();
        let icon = match action {
            DocAction::JournalActivity => icons::HISTORY,
            DocAction::DefaultMode(DocMode::Edgeless) => icons::EDGELESS,
            DocAction::DefaultMode(DocMode::Page) => icons::PAGE,
            DocAction::Favorite { favorited: true } => icons::FAVORITED,
            DocAction::Favorite { favorited: false } => icons::FAVORITE,
            DocAction::ViewInfo => icons::INFORMATION,
            DocAction::Toc => icons::TOC,
            DocAction::Share => icons::SHARE_IOS,
            DocAction::History => icons::HISTORY,
            DocAction::Comments => icons::COMMENT,
            DocAction::Export => icons::EXPORT,
            DocAction::JournalConflicts => icons::TODAY,
            DocAction::Trash => icons::DELETE,
            DocAction::Contributed { icon, .. } => icon,
        };
        let enabled = state.doc_action_enabled(&doc_id, action);
        let tone = if !enabled {
            RowTone::Disabled
        } else if action.danger() {
            RowTone::Danger
        } else if matches!(action, DocAction::Favorite { favorited: true }) {
            // `IsFavoriteIcon`: the filled star takes the primary color.
            RowTone::Active
        } else {
            RowTone::Plain
        };
        let mut row = action_row(
            id,
            icon,
            action.label(locale),
            tone,
            palette,
            dir,
            a11y_bounds,
        );
        if matches!(
            action,
            DocAction::JournalActivity | DocAction::ViewInfo | DocAction::JournalConflicts
        ) {
            row = row.child(
                svg()
                    .data(icons::ARROW_RIGHT_SMALL.svg.as_bytes())
                    .mirror_in_rtl(true)
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            );
        }
        if !group_start {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input && enabled {
            let (ws_id, doc_id) = (ws_id.clone(), doc_id.clone());
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                if !this.state.doc_actions(&doc_id).contains(&action) {
                    return;
                }
                match action {
                    DocAction::DefaultMode(mode) => {
                        this.state.close_sheet(t);
                        this.set_doc_primary_mode_action(&ws_id, &doc_id, mode, t);
                    }
                    DocAction::Favorite { .. } => {
                        if this.toggle_favorite_action(&ws_id, &doc_id, t) {
                            this.state.show_favorite_toast_for(&ws_id, &doc_id, t);
                        }
                        this.state.close_sheet(t);
                    }
                    DocAction::ViewInfo => this.state.open_sheet_from(
                        MobileSheet::DocInfo,
                        Some("mobile.page.more_btn"),
                        t,
                    ),
                    DocAction::Toc => this.state.open_sheet_from(
                        MobileSheet::Toc,
                        Some("mobile.page.more_btn"),
                        t,
                    ),
                    DocAction::Share => this.open_share_action(&doc_id, cx),
                    DocAction::History => this.open_history_action(&doc_id, cx),
                    DocAction::Comments => {
                        this.open_comments_action(&doc_id, Some("mobile.page.more_btn"), cx);
                    }
                    DocAction::Export => this.state.open_sheet_from(
                        MobileSheet::Export,
                        Some("mobile.page.more_btn"),
                        t,
                    ),
                    DocAction::JournalConflicts => this.state.open_sheet_from(
                        MobileSheet::JournalConflicts,
                        Some("mobile.page.more_btn"),
                        t,
                    ),
                    DocAction::JournalActivity => {
                        this.state.open_journal_activity(t);
                    }
                    DocAction::Trash => {
                        this.state.request_trash_doc_scoped(
                            &ws_id,
                            &doc_id,
                            Some("mobile.page.more_btn"),
                            t,
                        );
                    }
                    DocAction::Contributed { id, .. } => {
                        this.run_context_action(id, &doc_id, cx);
                    }
                }
                cx.notify();
            }));
        }
        actions_box = actions_box.child(row);
        let needs_separator = idx + 1 < action_count
            && matches!(
                action,
                DocAction::JournalActivity | DocAction::Favorite { .. }
            );
        if needs_separator {
            actions_box = actions_box.child(
                div()
                    .w_full()
                    .h(px(8.0))
                    .bg(palette.bg_pill)
                    .border_t(px(1.0))
                    .border_b(px(1.0))
                    .border_color(palette.border),
            );
            group_start = true;
        } else {
            group_start = false;
        }
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(div().w_full().px(px(10.0)).child(switch))
        .child(actions_box)
        .into_any_element()
}

/// The colors of a sheet menu row.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowTone {
    Plain,
    /// The start icon takes the accent color, as a filled favorite star does.
    Active,
    Danger,
    Disabled,
}

/// A 48 px sheet menu row with a 20 px start icon, as `MobileMenuItem` lays out `prefixIcon`.
pub(super) fn action_row(
    id: impl Into<String>,
    icon: IconDef,
    label: impl Into<ui::SharedString>,
    tone: RowTone,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
) -> ui::Stateful<ui::Div> {
    let id: String = id.into();
    let (fg, icon_fg) = match tone {
        RowTone::Plain => (palette.text_primary, palette.text_secondary),
        RowTone::Active => (palette.text_primary, palette.accent),
        RowTone::Danger => (palette.danger, palette.danger),
        RowTone::Disabled => (palette.text_secondary.opacity(0.5), palette.icon_tertiary),
    };
    row_dir(dir)
        .id(id.clone())
        .snapshot(
            ui::snap_id!("{id}"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .h(px(48.0))
        .flex_shrink(0.0)
        .ps(px(14.0), dir)
        .pe(px(14.0), dir)
        .gap(px(10.0))
        .child(a11y_bounds_probe(id, a11y_bounds.clone()))
        .child(
            svg()
                .data(icon.svg.as_bytes())
                .w(px(20.0))
                .h(px(20.0))
                .flex_shrink(0.0)
                .text_color(icon_fg),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .text_color(fg)
                .align_start_for(dir)
                .child(label.into()),
        )
}

/// Body of `ConfirmDeleteDoc` (`trash == false`: delete a trashed document permanently) and
/// `ConfirmTrashDoc` (`trash == true`: move a document to trash).
#[allow(clippy::too_many_arguments)]
pub(super) fn render_confirm_delete_content(
    state: &MobileAppState,
    trash: bool,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let (ws_id, doc_id) = state
        .pending_delete_target
        .clone()
        .unwrap_or_else(|| (state.active_workspace_id().to_string(), String::new()));
    let doc_title = state
        .doc_by_id(&doc_id)
        .map(|d| d.display_title(state.locale()))
        .unwrap_or_else(|| doc_id.clone());
    let scoped = crate::encode_scoped_doc_target(&ws_id, &doc_id);
    let kind = if trash { "trash" } else { "delete" };
    let cancel_id = format!("app.sheet.{kind}_cancel.{scoped}");
    let confirm_id = format!("app.sheet.{kind}_confirm.{scoped}");

    let cancel_probe_id = cancel_id.clone();
    let confirm_probe_id = confirm_id.clone();

    let mut cancel_btn = div()
        .id(cancel_id.clone())
        .snapshot(
            ui::snap_id!("{cancel_id}"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .flex_1()
        .h(px(44.0))
        .min_w(px(44.0))
        .rounded(px(10.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(palette.text_primary)
        .child(a11y_bounds_probe_border(
            cancel_probe_id,
            a11y_bounds.clone(),
            1.0,
        ))
        .child(Key::MobileShellCancelLabel.t(locale));
    if accepts_input {
        cancel_btn = cancel_btn.on_click(cx.listener(|this, _, _, cx| {
            let t = this.now_ms(cx);
            this.state.close_sheet(t);
            cx.notify();
        }));
    }

    let mut confirm_btn = div()
        .id(confirm_id.clone())
        .snapshot(
            ui::snap_id!("{confirm_id}"),
            Some(ui::snap_id!("mobile.sheet.panel")),
        )
        .relative()
        .flex_1()
        .h(px(44.0))
        .min_w(px(44.0))
        .rounded(px(10.0))
        .bg(palette.danger)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.0))
        .text_color(ui::white())
        .child(a11y_bounds_probe(confirm_probe_id, a11y_bounds.clone()))
        .child(if trash {
            Key::MobileShellConfirmTrashAction.t(locale)
        } else {
            Key::MobileShellDeletePermanentlyLabel.t(locale)
        });
    if accepts_input {
        confirm_btn = confirm_btn.on_click(cx.listener(move |this, _, _, cx| {
            let t = this.now_ms(cx);
            if !this.state.can_write_doc(&ws_id, &doc_id) {
                return;
            }
            if trash {
                this.move_doc_to_trash_action(&ws_id, &doc_id, t);
            } else {
                this.delete_doc_permanently_action(&ws_id, &doc_id, t);
            }
            cx.notify();
        }));
    }
    let body = if trash {
        affine_i18n::mobile_shell_confirm_trash_body(locale, &doc_title)
    } else {
        Key::MobileShellConfirmDeleteBody.t(locale).to_string()
    };
    let mut message = div()
        .w_full()
        .p(px(14.0))
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(6.0));
    if !trash {
        message = message.child(
            div()
                .relative()
                .w_full()
                .text_size(px(15.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .align_start_for(dir)
                .child(a11y_bounds_probe(
                    format!("app.sheet.delete_title.{scoped}"),
                    a11y_bounds.clone(),
                ))
                .child(doc_title),
        );
    }
    message = message.child(
        div()
            .relative()
            .w_full()
            .text_size(px(13.0))
            .text_color(palette.text_secondary)
            .align_start_for(dir)
            .child(a11y_bounds_probe(
                format!("app.sheet.{kind}_body.{scoped}"),
                a11y_bounds.clone(),
            ))
            .child(body),
    );

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(message)
        .child(
            row_dir(dir)
                .w_full()
                .gap(px(10.0))
                .child(cancel_btn)
                .child(confirm_btn),
        )
        .into_any_element()
}
