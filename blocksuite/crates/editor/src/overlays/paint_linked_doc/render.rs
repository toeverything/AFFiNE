use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    directory::{DocLinkIcon, EditorDocMode},
    i18n::{self, Key},
    scroll::wheel_delta,
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    LINKED_DOC_ITEM_HEIGHT, LINKED_DOC_LIST_MAX_HEIGHT, LINKED_DOC_MAX_DISPLAY,
    LINKED_DOC_MAX_TITLE_CHARS, LINKED_DOC_MENU_PADDING, LINKED_DOC_MENU_WIDTH,
    LINKED_DOC_TOUCH_ITEM_HEIGHT, LinkedDocMenuState, LinkedDocRowKind, OverlayEvent, OverlayHost,
    OverlayScene, Overlays, POPOVER_EDGE_MARGIN, POPOVER_GAP, Placement, SLASH_MENU_RADIUS,
    SLASH_SCROLL_GUTTER, VisualRow, build_visual_rows, emit, icon, linked_doc_anchor, place,
    place_popover, placed_overlay_panel, truncate_with_ellipsis,
};

fn linked_doc_input_mask_elements(
    overlays: &Overlays,
    scene: &OverlayScene<'_>,
    menu: &LinkedDocMenuState,
    palette: &Palette,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if !menu.query_in_document {
        return out;
    }
    let Some(block) = scene.layout.block(&menu.block_id) else {
        return out;
    };
    let start = menu.utf16_offset;
    let end = start + 1 + menu.query.encode_utf16().count();
    let spans_and_origin = if let Some((row_id, col_id)) = &menu.table_cell {
        let scroll_x = overlays.code_scroll_x(&menu.block_id);
        block.body.table_cells.find(row_id, col_id).map(|hit| {
            (
                hit.text.selection_spans(start, end),
                block.x + hit.text_origin.0 - scroll_x,
                block.y + hit.text_origin.1,
                hit.text.line_height(),
            )
        })
    } else {
        block.body.text.as_ref().map(|text| {
            (
                text.layout.selection_spans(start, end),
                block.x + text.x,
                block.y + text.y,
                text.layout.line_height(),
            )
        })
    };
    let Some((spans, ox, oy, lh)) = spans_and_origin else {
        return out;
    };
    let viewport = scene.popover_viewport();
    let mut first = true;
    for (line, a, b) in spans {
        let world = FlowRect::new(
            ox + a - 2.0,
            oy + line as f32 * lh,
            (b - a).max(8.0) + 4.0,
            lh,
        );
        let screen = scene.world_to_screen(&world);
        if screen.bottom() < viewport.y || screen.y > viewport.bottom() {
            continue;
        }
        let mut mask = place(screen)
            .rounded(px(4.0))
            .bg(palette.text_primary.opacity(0.10));
        if std::mem::take(&mut first) {
            mask = mask
                .snapshot(
                    ui::snap_id!("overlay.linked_doc_menu.input_mask"),
                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                )
                .snapshot_text(format_args!("@{}", menu.query));
        }
        out.push(mask.into_any_element());
    }
    out
}

pub(super) fn render_linked_doc<V: OverlayHost>(
    overlays: &mut Overlays,
    scene: &OverlayScene<'_>,
    palette: &Palette,
    now_ms: f64,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    let Some(menu_snapshot) = overlays.linked_doc.as_ref() else {
        return out;
    };
    let progress = menu_snapshot.presence.progress(now_ms);
    if menu_snapshot.presence.closing && progress <= 0.0 {
        return out;
    }
    let interactive = !menu_snapshot.presence.closing;
    let progress = if interactive {
        progress.max(0.01)
    } else {
        progress
    };
    let Some(anchor) = linked_doc_anchor(
        overlays,
        scene,
        &menu_snapshot.block_id,
        menu_snapshot.table_cell.as_ref(),
        menu_snapshot.utf16_offset,
    ) else {
        if let Some(m) = overlays.linked_doc.as_mut() {
            m.rect = None;
        }
        return out;
    };
    if interactive {
        out.extend(linked_doc_input_mask_elements(
            overlays,
            scene,
            menu_snapshot,
            palette,
        ));
    }

    let is_touch = scene.is_touch || scene.form_factor.is_touch_form_factor();
    let Some(menu) = overlays.linked_doc.as_mut() else {
        return out;
    };
    menu.is_touch = is_touch;
    menu.rect = None;
    let viewport = scene.popover_viewport();
    let locale = scene.locale;

    let rows = menu.rows();
    let row_count = rows.len();
    menu.selected = menu.selected.min(row_count.saturating_sub(1));
    let selected = menu.selected;
    let (visual_rows, content_height) = build_visual_rows(&rows, &menu.query, locale, is_touch);
    let min_item_h = if is_touch {
        LINKED_DOC_TOUCH_ITEM_HEIGHT
    } else {
        LINKED_DOC_ITEM_HEIGHT
    };

    let width = LINKED_DOC_MENU_WIDTH
        .min(viewport.w - 2.0 * POPOVER_EDGE_MARGIN)
        .max(0.0)
        .floor();
    let list_width = (width - 2.0 * LINKED_DOC_MENU_PADDING).max(0.0);
    let chrome = 2.0 * LINKED_DOC_MENU_PADDING;
    let desired = chrome + content_height.min(LINKED_DOC_LIST_MAX_HEIGHT);
    let room = |edge: f32| (edge - POPOVER_GAP - POPOVER_EDGE_MARGIN).floor();
    let room_below = room(viewport.bottom() - anchor.bottom());
    let room_above = room(anchor.y - viewport.y);
    let height = if desired <= room_below || desired <= room_above {
        desired
    } else {
        desired
            .min(room_below.max(room_above))
            .max(chrome + min_item_h)
    };
    let placed = place_popover(
        anchor,
        (width, height),
        viewport,
        Placement::BelowStart,
        scene.direction,
        POPOVER_GAP,
        POPOVER_EDGE_MARGIN,
    );
    menu.rect = Some(placed.rect);

    let list_height = (height - chrome).max(min_item_h);
    let max_scroll = (content_height - list_height).max(0.0);
    if std::mem::take(&mut menu.reveal_selected)
        && let Some((_, sel_y, sel_h)) = visual_rows.iter().find(
            |(r, _, _)| matches!(r, VisualRow::Selectable { index, .. } if *index == selected),
        )
    {
        if selected == 0 {
            menu.scroll = 0.0;
        } else if *sel_y < menu.scroll {
            menu.scroll = *sel_y;
        } else if sel_y + sel_h > menu.scroll + list_height {
            menu.scroll = sel_y + sel_h - list_height;
        }
    }
    menu.scroll = menu.scroll.clamp(0.0, max_scroll);
    let scroll = menu.scroll;
    let row_width = if max_scroll > 0.0 {
        (list_width - SLASH_SCROLL_GUTTER).max(0.0)
    } else {
        list_width
    };

    let mut panel = placed_overlay_panel(
        "linked-doc-menu",
        placed.rect,
        SLASH_MENU_RADIUS,
        LINKED_DOC_MENU_PADDING,
        palette,
    )
    .opacity(progress)
    .snapshot(
        ui::snap_id!("overlay.linked_doc_menu"),
        Some(ui::snap_id!("root.canvas")),
    )
    .snapshot_focused(interactive)
    .snapshot_text(menu.query.as_str());
    if interactive {
        panel = panel
            .occlude()
            .on_scroll(emit(cx, move |event: &ScrollEvent| {
                OverlayEvent::LinkedDocScroll(wheel_delta(event, viewport.h).1)
            }))
            .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                OverlayEvent::CloseLinkedDocMenu
            }));
    }

    let mut list = div()
        .relative()
        .flex_none()
        .w(px(list_width))
        .h(px(list_height))
        .overflow_hidden();

    let title_width = (row_width - 16.0 - 20.0 - 12.0).max(0.0);
    let trimmed_query = menu.query.trim().to_string();
    let mut journal_vis_idx = 0usize;

    for (vrow, y, row_h) in visual_rows {
        let top = y - scroll;
        if top + row_h <= 0.0 || top >= list_height {
            if matches!(
                vrow,
                VisualRow::Selectable {
                    kind: LinkedDocRowKind::Journal(_),
                    ..
                }
            ) {
                journal_vis_idx += 1;
            }
            continue;
        }
        let fully_visible = top >= 0.0 && top + row_h <= list_height;
        match vrow {
            VisualRow::Header(group_id, title) => {
                let mut hdr = div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(top))
                    .w(px(row_width))
                    .h(px(row_h))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary);
                if fully_visible {
                    hdr = hdr
                        .snapshot(
                            ui::snap_id!("overlay.linked_doc_menu.group.{group_id}"),
                            Some(ui::snap_id!("overlay.linked_doc_menu")),
                        )
                        .snapshot_text(title.as_str());
                }
                list = list.child(hdr.child(title));
            }
            VisualRow::Divider => {
                list = list.child(
                    div()
                        .absolute()
                        .left(px(8.0))
                        .top(px(top + 4.0))
                        .w(px((row_width - 16.0).max(0.0)))
                        .h(px(1.0))
                        .bg(palette.border),
                );
            }
            VisualRow::Selectable { index, kind } => {
                let is_selected = index == selected;
                let identity = menu.row_identity(&kind);
                let mut row = div()
                    .id(SharedString::from(format!("linked-doc-row-{identity}")))
                    .absolute()
                    .left(px(0.0))
                    .top(px(top))
                    .w(px(row_width))
                    .h(px(row_h))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .text_size(px(TYPOGRAPHY.font_sm_px))
                    .text_color(palette.text_primary);
                if is_selected {
                    row = row.bg(palette.hover);
                }
                if interactive {
                    row = row
                        .cursor_pointer()
                        .on_mouse_move(emit(cx, move |_: &MouseMoveEvent| {
                            OverlayEvent::LinkedDocHover(index)
                        }))
                        .on_click(emit(cx, move |_: &ClickEvent| {
                            OverlayEvent::LinkedDocClick(identity.clone())
                        }));
                }
                match kind {
                    LinkedDocRowKind::Doc(document_index) => {
                        let Some(matched) = menu.results.items.get(document_index) else {
                            continue;
                        };
                        let icon_name = match matched.doc.mode {
                            EditorDocMode::Page => "PageIcon",
                            EditorDocMode::Edgeless => "EdgelessIcon",
                        };
                        let raw_label = if matched.doc.title.is_empty() {
                            Key::EditorCommonUntitled.t(locale).to_string()
                        } else {
                            matched.doc.title.clone()
                        };
                        let (display_label, truncated) =
                            truncate_with_ellipsis(&raw_label, LINKED_DOC_MAX_TITLE_CHARS);
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.item.{document_index}"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(display_label.as_str());
                        }
                        let title_el = if matched.title_highlights.is_empty()
                            || matched.doc.title.is_empty()
                            || truncated
                        {
                            div()
                                .w(px(title_width))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(display_label)
                        } else {
                            let mut row_text = div()
                                .w(px(title_width))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .flex()
                                .items_center();
                            let u16_units: Vec<u16> = raw_label.encode_utf16().collect();
                            let mut cursor = 0usize;
                            for span in &matched.title_highlights {
                                let s = span.start.min(u16_units.len());
                                let e = span.end.min(u16_units.len());
                                if s > cursor
                                    && let Some(plain_slice) = u16_units.get(cursor..s)
                                    && let Ok(plain_seg) = String::from_utf16(plain_slice)
                                {
                                    row_text = row_text.child(div().flex_none().child(plain_seg));
                                }
                                if e > s
                                    && let Some(hl_slice) = u16_units.get(s..e)
                                    && let Ok(hl_seg) = String::from_utf16(hl_slice)
                                {
                                    row_text = row_text.child(
                                        div()
                                            .flex_none()
                                            .px(px(1.0))
                                            .rounded(px(2.0))
                                            .bg(palette.brand.opacity(0.18))
                                            .text_color(palette.brand)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(hl_seg),
                                    );
                                }
                                cursor = cursor.max(e);
                            }
                            if cursor < u16_units.len()
                                && let Some(tail_slice) = u16_units.get(cursor..)
                                && let Ok(tail) = String::from_utf16(tail_slice)
                            {
                                row_text = row_text.child(div().flex_none().child(tail));
                            }
                            row_text
                        };
                        list = list.child(
                            row.child(icon(icon_name, 20.0, palette.icon))
                                .child(title_el),
                        );
                    }
                    LinkedDocRowKind::More => {
                        let more_label = match menu.more_docs_remaining_count() {
                            Some(remaining) => {
                                i18n::editor_linked_doc_menu_more_docs_hint(locale, remaining)
                            }
                            None => i18n::editor_linked_doc_menu_more_docs_hint_capped(
                                locale,
                                &super::LINKED_DOC_MORE_COUNT_CAP,
                            ),
                        };
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.more"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(more_label.as_str());
                        }
                        list = list.child(
                            row.child(icon("MoreHorizontalIcon", 20.0, palette.text_secondary))
                                .child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_color(palette.text_secondary)
                                        .child(more_label),
                                ),
                        );
                    }
                    LinkedDocRowKind::Member(member_index) => {
                        let Some(member) = menu.members.get(member_index) else {
                            continue;
                        };
                        let raw_label = if member.name.trim().is_empty() {
                            Key::EditorMentionUnknown.t(locale).to_string()
                        } else {
                            member.name.clone()
                        };
                        let (display_label, truncated) =
                            truncate_with_ellipsis(&raw_label, LINKED_DOC_MAX_TITLE_CHARS);
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!(
                                        "overlay.linked_doc_menu.item.member.{member_index}"
                                    ),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(display_label.as_str());
                        }
                        let match_span = (!trimmed_query.is_empty() && !truncated)
                            .then(|| {
                                crate::directory::match_exact_substring_utf16(
                                    &raw_label,
                                    &trimmed_query,
                                )
                                .and_then(|(_, spans)| spans.into_iter().next())
                            })
                            .flatten();
                        let name_el = if let Some(span) = match_span {
                            let emphasis = palette
                                .theme
                                .css_var("--affine-v2-text-emphasis")
                                .unwrap_or(palette.brand);
                            let u16_units: Vec<u16> = raw_label.encode_utf16().collect();
                            let s = span.start.min(u16_units.len());
                            let e = span.end.min(u16_units.len());
                            let mut row_text = div()
                                .w(px(title_width))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .flex()
                                .items_center();
                            if s > 0
                                && let Some(head) = u16_units.get(..s)
                                && let Ok(seg) = String::from_utf16(head)
                            {
                                row_text = row_text.child(div().flex_none().child(seg));
                            }
                            if e > s
                                && let Some(hl) = u16_units.get(s..e)
                                && let Ok(seg) = String::from_utf16(hl)
                            {
                                row_text = row_text.child(
                                    div()
                                        .flex_none()
                                        .text_color(emphasis)
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(seg),
                                );
                            }
                            if e < u16_units.len()
                                && let Some(tail) = u16_units.get(e..)
                                && let Ok(seg) = String::from_utf16(tail)
                            {
                                row_text = row_text.child(div().flex_none().child(seg));
                            }
                            row_text
                        } else {
                            div()
                                .w(px(title_width))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(display_label)
                        };
                        list = list.child(
                            row.child(icon("MemberIcon", 20.0, palette.icon))
                                .child(name_el),
                        );
                    }
                    LinkedDocRowKind::InviteMembers => {
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.item.invite_members"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text("Invite...");
                        }
                        list = list.child(
                            row.child(icon("AccountIcon", 20.0, palette.icon))
                                .child(div().child("Invite...")),
                        );
                    }
                    LinkedDocRowKind::MoreMembers => {
                        let more_label = if menu.members_has_more
                            || menu.members.len() == LINKED_DOC_MAX_DISPLAY
                        {
                            i18n::Key::EditorCommonMore.t(locale).to_string()
                        } else {
                            match menu.more_members_remaining_count() {
                                Some(remaining) => i18n::editor_linked_doc_menu_more_members_hint(
                                    locale, remaining,
                                ),
                                None => i18n::editor_linked_doc_menu_more_members_hint_capped(
                                    locale,
                                    &super::LINKED_DOC_MORE_COUNT_CAP,
                                ),
                            }
                        };
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.item.more_members"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(more_label.as_str());
                        }
                        list = list.child(
                            row.child(icon("MoreHorizontalIcon", 20.0, palette.text_secondary))
                                .child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_color(palette.text_secondary)
                                        .child(more_label),
                                ),
                        );
                    }
                    LinkedDocRowKind::Journal(item) => {
                        let journal_index = journal_vis_idx;
                        journal_vis_idx += 1;
                        let display_text = item.display_text(locale);
                        let date_text = item.formatted_date(locale);
                        let icon_name = DocLinkIcon::Journal(item.relative).def().name;
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.journal.{journal_index}"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(display_text.as_str());
                        }
                        let text_el = if let Some(alias) = item.label {
                            let prefix = i18n::editor_linked_doc_menu_journal_alias(
                                locale,
                                &alias.t(locale),
                            );
                            div()
                                .w(px(title_width))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(palette.text_primary)
                                        .child(prefix),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(palette.text_secondary)
                                        .child(date_text),
                                )
                        } else {
                            div()
                                .w(px(title_width))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_color(palette.text_primary)
                                .child(date_text)
                        };
                        list = list.child(
                            row.child(icon(icon_name, 20.0, palette.icon))
                                .child(text_el),
                        );
                    }
                    LinkedDocRowKind::DatePicker => {
                        let label = Key::EditorLinkedDocMenuDatePicker.t(locale);
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.date_picker"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(label);
                        }
                        list = list.child(
                            row.child(icon(ui_tokens::icons::DATE_TIME.name, 20.0, palette.icon))
                                .child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(label),
                                ),
                        );
                    }
                    LinkedDocRowKind::CreatePage => {
                        let name = if trimmed_query.is_empty() {
                            Key::EditorCommonUntitled.t(locale).to_string()
                        } else {
                            truncate_with_ellipsis(&trimmed_query, 16).0
                        };
                        let create_label = i18n::editor_linked_doc_menu_create_page(locale, &name);
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.create"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(create_label.as_str());
                        }
                        list = list.child(
                            row.child(icon(
                                ui_tokens::icons::NEW_XXX_PAGE.name,
                                20.0,
                                palette.icon,
                            ))
                            .child(
                                div()
                                    .w(px(title_width))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(create_label),
                            ),
                        );
                    }
                    LinkedDocRowKind::CreateEdgeless => {
                        let name = if trimmed_query.is_empty() {
                            Key::EditorCommonUntitled.t(locale).to_string()
                        } else {
                            truncate_with_ellipsis(&trimmed_query, 12).0
                        };
                        let create_label =
                            i18n::editor_linked_doc_menu_create_edgeless(locale, &name);
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.create_edgeless"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(create_label.as_str());
                        }
                        list = list.child(
                            row.child(icon(
                                ui_tokens::icons::NEW_XXX_EDGELESS.name,
                                20.0,
                                palette.icon,
                            ))
                            .child(
                                div()
                                    .w(px(title_width))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(create_label),
                            ),
                        );
                    }
                    LinkedDocRowKind::Import => {
                        let label = Key::EditorLinkedDocMenuImport.t(locale);
                        if fully_visible {
                            row = row
                                .snapshot(
                                    ui::snap_id!("overlay.linked_doc_menu.import"),
                                    Some(ui::snap_id!("overlay.linked_doc_menu")),
                                )
                                .snapshot_focused(is_selected)
                                .snapshot_text(label);
                        }
                        list = list.child(
                            row.child(icon(ui_tokens::icons::IMPORT.name, 20.0, palette.icon))
                                .child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(label),
                                ),
                        );
                    }
                }
            }
        }
    }

    if max_scroll > 0.0 {
        let thumb_height = (list_height * list_height / content_height)
            .max(24.0)
            .round();
        let thumb_top = ((list_height - thumb_height) * scroll / max_scroll).round();
        list = list.child(
            div()
                .absolute()
                .left(px(list_width - 4.0))
                .top(px(thumb_top))
                .w(px(3.0))
                .h(px(thumb_height))
                .rounded(px(1.5))
                .bg(palette.text_secondary.opacity(0.35)),
        );
    }

    out.push(panel.child(list).into_any_element());
    out
}
