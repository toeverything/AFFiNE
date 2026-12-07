//! Curated emoji/icon picker popover for the Page Header (`db$explorerIcon`).

use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px,
    svg,
};
use ui_tokens::icons;

use super::{PageHeaderOverlay, PageHeaderOverlayKind, emoji_font};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{ExplorerIconData, matching_explorer_emoji},
    workbench::DesktopShellView,
};

const PICKER_WIDTH: f32 = 300.0;
const PICKER_HEIGHT: f32 = 316.0;
const GRID_COLUMNS: usize = 8;

pub(super) fn render(
    shell: &DesktopShellView,
    overlay: &PageHeaderOverlay,
    query: &str,
    (vp_w, vp_h): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let current = shell.state.store.doc_icon(&overlay.doc_id);
    let current_emoji = current.as_ref().and_then(ExplorerIconData::emoji_str);
    let has_icon = current.is_some();

    let left = overlay
        .anchor_x
        .clamp(8.0, (vp_w - PICKER_WIDTH - 8.0).max(8.0));
    let top = overlay
        .anchor_y
        .clamp(8.0, (vp_h - PICKER_HEIGHT - 8.0).max(8.0));

    let matches: Vec<(usize, &'static str)> = matching_explorer_emoji(query).collect();

    let search_bar = div()
        .id("desktop.page_header.icon_picker.search")
        .snapshot(
            "desktop.page_header.icon_picker.search",
            Some("desktop.page_header.icon_picker"),
        )
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_canvas)
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .child(
            svg()
                .data(icons::SEARCH.svg.as_bytes())
                .size(px(14.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if query.is_empty() {
                    palette.text_muted
                } else {
                    palette.text_primary
                })
                .child(if query.is_empty() {
                    "Search emoji…".to_owned()
                } else {
                    query.to_owned()
                }),
        );

    let emoji_cell_font = emoji_font();
    let mut grid = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .flex_1()
        .overflow_hidden();
    if matches.is_empty() {
        grid = grid.child(
            div()
                .py(px(28.0))
                .flex()
                .justify_center()
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .child("No matching icons"),
        );
    } else {
        for row_chunk in matches.chunks(GRID_COLUMNS).take(6) {
            let mut row = div().flex().items_center().gap(px(2.0));
            for &(idx, emoji) in row_chunk {
                let selected = current_emoji == Some(emoji);
                let doc_id = overlay.doc_id.clone();
                let pane_id = overlay.pane_id;
                let tab_id = overlay.tab_id;
                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "desktop.page_header.icon_picker.emoji.{idx}"
                        )))
                        .snapshot(
                            ui::snap_id!("desktop.page_header.icon_picker.emoji.{idx}"),
                            Some("desktop.page_header.icon_picker"),
                        )
                        .size(px(32.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .font(emoji_cell_font.clone())
                        .text_size(px(18.0))
                        .bg(if selected {
                            palette.bg_active
                        } else {
                            ui::transparent_black()
                        })
                        .hover(move |s| s.bg(palette.bg_hover))
                        .child(emoji)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !this.is_pane_readonly(pane_id, tab_id, &doc_id)
                                && this.can_edit_doc(&doc_id)
                                && this
                                    .state
                                    .store
                                    .set_doc_icon(&doc_id, Some(&ExplorerIconData::emoji(emoji)))
                            {
                                this.flush_persistence();
                            }
                            this.close_page_header_overlay(window, cx);
                        })),
                );
            }
            grid = grid.child(row);
        }
    }

    let remove_doc_id = overlay.doc_id.clone();
    let remove_pane_id = overlay.pane_id;
    let remove_tab_id = overlay.tab_id;
    let footer = div()
        .pt(px(6.0))
        .border_t(px(0.5))
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child("Emoji"),
        )
        .child(
            div()
                .id("desktop.page_header.icon_picker.remove")
                .snapshot(
                    "desktop.page_header.icon_picker.remove",
                    Some("desktop.page_header.icon_picker"),
                )
                .snapshot_text("Remove icon")
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if has_icon {
                    palette.danger
                } else {
                    palette.text_muted
                })
                .when(!has_icon, |el| el.opacity(0.45))
                .when(has_icon, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(palette.bg_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !this.is_pane_readonly(remove_pane_id, remove_tab_id, &remove_doc_id)
                                && this.can_edit_doc(&remove_doc_id)
                                && this.state.store.set_doc_icon(&remove_doc_id, None)
                            {
                                this.flush_persistence();
                            }
                            this.close_page_header_overlay(window, cx);
                        }))
                })
                .child("Remove icon"),
        );

    let card = div()
        .id("desktop.page_header.icon_picker")
        .snapshot(
            "desktop.page_header.icon_picker",
            Some("desktop.shell.root"),
        )
        .track_focus(&shell.page_header_focus)
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(PICKER_WIDTH))
        .h(px(PICKER_HEIGHT))
        .p(px(10.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .occlude()
        .on_key_down(cx.listener(handle_icon_picker_key))
        .child(search_bar)
        .child(grid)
        .child(footer);

    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("desktop.page_header.icon_picker.dismiss")
                .absolute()
                .inset_0()
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_page_header_overlay(window, cx);
                })),
        )
        .child(card)
        .into_any_element()
}

fn handle_icon_picker_key(
    shell: &mut DesktopShellView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let key = event.keystroke.key.as_str();
    if key == "escape" {
        shell.close_page_header_overlay(window, cx);
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if key == "enter" {
        let pick = shell.page_header_overlay.as_ref().and_then(|overlay| {
            let PageHeaderOverlayKind::IconPicker { query } = &overlay.kind else {
                return None;
            };
            matching_explorer_emoji(query).next().map(|(_, emoji)| {
                (
                    overlay.pane_id,
                    overlay.tab_id,
                    overlay.doc_id.clone(),
                    emoji,
                )
            })
        });
        if let Some((pane_id, tab_id, doc_id, emoji)) = pick {
            if !shell.is_pane_readonly(pane_id, tab_id, &doc_id)
                && shell.can_edit_doc(&doc_id)
                && shell
                    .state
                    .store
                    .set_doc_icon(&doc_id, Some(&ExplorerIconData::emoji(emoji)))
            {
                shell.flush_persistence();
            }
            shell.close_page_header_overlay(window, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
        return;
    }
    if key == "backspace" {
        if let Some(overlay) = &mut shell.page_header_overlay
            && let PageHeaderOverlayKind::IconPicker { query } = &mut overlay.kind
        {
            query.pop();
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
        return;
    }
    if !event.keystroke.modifiers.control
        && !event.keystroke.modifiers.platform
        && !event.keystroke.modifiers.alt
        && let Some(ch) = event.keystroke.key_char.as_deref()
        && !ch.chars().any(char::is_control)
    {
        if let Some(overlay) = &mut shell.page_header_overlay
            && let PageHeaderOverlayKind::IconPicker { query } = &mut overlay.kind
        {
            query.push_str(ch);
            cx.notify();
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}
