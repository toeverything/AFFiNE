//! `@` / `[[` linked-document picker (`overlay.linked_doc_menu`):
//! scrollable matched documents + `More` expansion, `Journal` dynamic date group
//! (`@today`/`@tomorrow`/`@yesterday`/`YYYY-MM-DD`), `New` group (`Page` + `Edgeless`)
//! with divider, active `@query` `.input-mask` highlight, long-title `…` ellipsis, and
//! `affine:table` cell anchoring.

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, MouseMoveEvent, ScrollEvent,
    SharedString, div, prelude::*, px,
};

use crate::{
    block_flow::{FlowRect, civil_from_days},
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

/// Maximum height of the scrollable `@` linked-document list before internal scrolling kicks in.
const LINKED_DOC_LIST_MAX_HEIGHT: f32 = 340.0;
const LINKED_DOC_HEADER_HEIGHT: f32 = 24.0;
const LINKED_DOC_DIVIDER_HEIGHT: f32 = 9.0;
const LINKED_DOC_MAX_TITLE_CHARS: usize = 26;

/// One dynamic Journal date entry in the `@` linked-doc menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedDocJournalItem {
    /// Display label (`"Today"`, `"Tomorrow"`, `"Yesterday"`, or `"Journal"`).
    pub label: String,
    /// Canonical ISO date title (`"YYYY-MM-DD"`).
    pub date_title: String,
}

/// Selectable row inside the `@` linked-document picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkedDocRowKind {
    Doc(usize),
    More,
    Journal(LinkedDocJournalItem),
    CreatePage,
    CreateEdgeless,
}

/// Active `@` linked-document menu state populated from [`crate::directory::WorkspaceDocDirectory`].
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedDocMenuState {
    pub block_id: String,
    /// When triggered inside an `affine:table` cell, holds `(row_id, column_id)`.
    pub table_cell: Option<(String, String)>,
    pub utf16_offset: usize,
    pub query: String,
    pub query_in_document: bool,
    pub selected: usize,
    pub scroll: f32,
    pub reveal_selected: bool,
    pub expanded: bool,
    /// Deterministic local calendar clock `(utc_epoch_ms, utc_offset_minutes)`.
    pub calendar_now: (i64, i32),
    pub results: crate::directory::DocQueryPage,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

impl LinkedDocMenuState {
    /// Ordered selectable rows: matched documents, optional `More`, dynamic `Journal` entries,
    /// and the `New` group (`CreatePage`, `CreateEdgeless`).
    pub fn rows(&self) -> Vec<LinkedDocRowKind> {
        let mut out = Vec::with_capacity(self.results.items.len() + 6);
        for i in 0..self.results.items.len() {
            out.push(LinkedDocRowKind::Doc(i));
        }
        if self.results.next_cursor.is_some() {
            out.push(LinkedDocRowKind::More);
        }
        for j in linked_doc_journal_entries(&self.query, self.calendar_now.0, self.calendar_now.1) {
            out.push(LinkedDocRowKind::Journal(j));
        }
        out.push(LinkedDocRowKind::CreatePage);
        out.push(LinkedDocRowKind::CreateEdgeless);
        out
    }

    /// Total selectable rows.
    pub fn row_count(&self) -> usize {
        self.rows().len()
    }
}

fn format_iso_date(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

fn parse_explicit_iso_date(raw: &str) -> Option<String> {
    let mut parts = raw.split('-');
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let d: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some()
        || !(1900..=2999).contains(&y)
        || !(1..=12).contains(&m)
        || d < 1
        || d > days_in_month(y, m)
    {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// Compute dynamic `Journal` date entries for `query` using the deterministic local calendar clock.
pub fn linked_doc_journal_entries(
    query: &str,
    utc_epoch_ms: i64,
    utc_offset_minutes: i32,
) -> Vec<LinkedDocJournalItem> {
    let local_ms = utc_epoch_ms.saturating_add(i64::from(utc_offset_minutes) * 60_000);
    let today_days = local_ms.div_euclid(1_000).div_euclid(86_400);
    let today_str = format_iso_date(today_days);
    let tomorrow_str = format_iso_date(today_days + 1);
    let yesterday_str = format_iso_date(today_days - 1);

    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return vec![LinkedDocJournalItem {
            label: "Today".to_string(),
            date_title: today_str,
        }];
    }
    let mut out = Vec::new();
    if let Some(iso) = parse_explicit_iso_date(&q) {
        let label = if iso == today_str {
            "Today"
        } else if iso == tomorrow_str {
            "Tomorrow"
        } else if iso == yesterday_str {
            "Yesterday"
        } else {
            "Journal"
        };
        out.push(LinkedDocJournalItem {
            label: label.to_string(),
            date_title: iso,
        });
        return out;
    }
    if "today".starts_with(&q) || "journal".starts_with(&q) || today_str.starts_with(&q) {
        out.push(LinkedDocJournalItem {
            label: "Today".to_string(),
            date_title: today_str,
        });
    }
    if "tomorrow".starts_with(&q) || "journal".starts_with(&q) || tomorrow_str.starts_with(&q) {
        out.push(LinkedDocJournalItem {
            label: "Tomorrow".to_string(),
            date_title: tomorrow_str,
        });
    }
    if "yesterday".starts_with(&q) || "journal".starts_with(&q) || yesterday_str.starts_with(&q) {
        out.push(LinkedDocJournalItem {
            label: "Yesterday".to_string(),
            date_title: yesterday_str,
        });
    }
    out
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> (String, bool) {
    let mut chars = text.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match chars.next() {
            Some(ch) => out.push(ch),
            None => return (out, false),
        }
    }
    if chars.next().is_some() {
        out.pop();
        out.push('\u{2026}');
        (out, true)
    } else {
        (out, false)
    }
}

enum VisualRow {
    Header(&'static str),
    Divider,
    Selectable {
        index: usize,
        kind: LinkedDocRowKind,
    },
}

fn build_visual_rows(rows: &[LinkedDocRowKind]) -> (Vec<(VisualRow, f32, f32)>, f32) {
    let mut out = Vec::with_capacity(rows.len() + 6);
    let mut y = 0.0_f32;
    let mut emitted_docs_header = false;
    let mut emitted_journal_header = false;
    let mut emitted_new_header = false;

    for (index, kind) in rows.iter().enumerate() {
        match kind {
            LinkedDocRowKind::Doc(_) | LinkedDocRowKind::More => {
                if !emitted_docs_header {
                    emitted_docs_header = true;
                    out.push((
                        VisualRow::Header("Link to doc"),
                        y,
                        LINKED_DOC_HEADER_HEIGHT,
                    ));
                    y += LINKED_DOC_HEADER_HEIGHT;
                }
            }
            LinkedDocRowKind::Journal(_) => {
                if !emitted_journal_header {
                    emitted_journal_header = true;
                    if y > 0.0 {
                        out.push((VisualRow::Divider, y, LINKED_DOC_DIVIDER_HEIGHT));
                        y += LINKED_DOC_DIVIDER_HEIGHT;
                    }
                    out.push((VisualRow::Header("Journal"), y, LINKED_DOC_HEADER_HEIGHT));
                    y += LINKED_DOC_HEADER_HEIGHT;
                }
            }
            LinkedDocRowKind::CreatePage | LinkedDocRowKind::CreateEdgeless => {
                if !emitted_new_header {
                    emitted_new_header = true;
                    if y > 0.0 {
                        out.push((VisualRow::Divider, y, LINKED_DOC_DIVIDER_HEIGHT));
                        y += LINKED_DOC_DIVIDER_HEIGHT;
                    }
                    out.push((VisualRow::Header("New"), y, LINKED_DOC_HEADER_HEIGHT));
                    y += LINKED_DOC_HEADER_HEIGHT;
                }
            }
        }
        out.push((
            VisualRow::Selectable {
                index,
                kind: kind.clone(),
            },
            y,
            SLASH_ITEM_HEIGHT,
        ));
        y += SLASH_ITEM_HEIGHT;
    }
    (out, y)
}

impl Overlays {
    fn linked_doc_anchor_world(
        &self,
        scene: &OverlayScene<'_>,
        menu: &LinkedDocMenuState,
    ) -> Option<FlowRect> {
        if let Some((row_id, col_id)) = &menu.table_cell {
            let block = scene.layout.block(&menu.block_id)?;
            let hit = block
                .body
                .table_cells
                .iter()
                .find(|c| c.row_id == *row_id && c.column_id == *col_id)?;
            let scroll_x = self.code_scroll_x(&menu.block_id);
            let (cx, line) = hit.text.caret(menu.utf16_offset);
            let lh = hit.text.line_height();
            return Some(FlowRect::new(
                block.x + hit.text_origin.0 - scroll_x + cx,
                block.y + hit.text_origin.1 + line as f32 * lh,
                1.5,
                lh,
            ));
        }
        caret_world_rect(scene.layout, &menu.block_id, menu.utf16_offset)
    }

    fn linked_doc_input_mask_elements(
        &self,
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
            let scroll_x = self.code_scroll_x(&menu.block_id);
            block
                .body
                .table_cells
                .iter()
                .find(|c| c.row_id == *row_id && c.column_id == *col_id)
                .map(|hit| {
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
                        "overlay.linked_doc_menu.input_mask",
                        Some("overlay.linked_doc_menu"),
                    )
                    .snapshot_text(format_args!("@{}", menu.query));
            }
            out.push(mask.into_any_element());
        }
        out
    }

    pub(super) fn render_linked_doc<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(menu_snapshot) = self.linked_doc.as_ref() else {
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
        let Some(anchor_world) = self
            .linked_doc_anchor_world(scene, menu_snapshot)
            .filter(|r| scene.anchor_visible(r))
        else {
            if let Some(m) = self.linked_doc.as_mut() {
                m.rect = None;
            }
            return out;
        };
        if interactive {
            out.extend(self.linked_doc_input_mask_elements(scene, menu_snapshot, palette));
        }

        let Some(menu) = self.linked_doc.as_mut() else {
            return out;
        };
        menu.rect = None;
        let anchor = scene.world_to_screen(&anchor_world);
        let viewport = scene.popover_viewport();

        let rows = menu.rows();
        let row_count = rows.len();
        menu.selected = menu.selected.min(row_count.saturating_sub(1));
        let selected = menu.selected;
        let (visual_rows, content_height) = build_visual_rows(&rows);

        let width = SLASH_MENU_WIDTH
            .min(viewport.w - 2.0 * POPOVER_EDGE_MARGIN)
            .max(0.0)
            .floor();
        let list_width = (width - 2.0 * SLASH_MENU_PADDING).max(0.0);
        let chrome = 2.0 * SLASH_MENU_PADDING;
        let desired = chrome + content_height.min(LINKED_DOC_LIST_MAX_HEIGHT);
        let room = |edge: f32| (edge - POPOVER_GAP - POPOVER_EDGE_MARGIN).floor();
        let room_below = room(viewport.bottom() - anchor.bottom());
        let room_above = room(anchor.y - viewport.y);
        let height = if desired <= room_below || desired <= room_above {
            desired
        } else {
            desired
                .min(room_below.max(room_above))
                .max(chrome + SLASH_ITEM_HEIGHT)
        };
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::BelowStart,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        menu.rect = Some(placed.rect);

        let list_height = (height - chrome).max(SLASH_ITEM_HEIGHT);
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

        let mut panel = place(placed.rect)
            .id("linked-doc-menu")
            .flex()
            .flex_col()
            .p(px(SLASH_MENU_PADDING))
            .rounded(px(SLASH_MENU_RADIUS))
            .bg(palette.panel)
            .shadow(
                palette
                    .theme
                    .shadows("--affine-overlay-panel-shadow")
                    .into(),
            )
            .opacity(progress)
            .snapshot("overlay.linked_doc_menu", Some("root.canvas"))
            .snapshot_focused(interactive)
            .snapshot_text(menu.query.as_str());
        if interactive {
            panel = panel
                .occlude()
                .on_scroll(emit(cx, move |event: &ScrollEvent| {
                    OverlayEvent::LinkedDocScroll(crate::scroll::wheel_delta(event, viewport.h).1)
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

        let title_width = (row_width - 16.0 - 20.0 - 8.0).max(0.0);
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
                VisualRow::Header(title) => {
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
                                format_args!(
                                    "overlay.linked_doc_menu.group.{}",
                                    title.to_lowercase().replace(' ', "_")
                                ),
                                Some("overlay.linked_doc_menu"),
                            )
                            .snapshot_text(title);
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
                    let mut row = div()
                        .id(SharedString::from(format!("linked-doc-row-{index}")))
                        .absolute()
                        .left(px(0.0))
                        .top(px(top))
                        .w(px(row_width))
                        .h(px(row_h))
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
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
                                OverlayEvent::LinkedDocSelect(index)
                            }));
                    }
                    match kind {
                        LinkedDocRowKind::Doc(document_index) => {
                            let matched = &menu.results.items[document_index];
                            let icon_name = match matched.doc.mode {
                                crate::directory::EditorDocMode::Page => "PageIcon",
                                crate::directory::EditorDocMode::Edgeless => "EdgelessIcon",
                            };
                            let raw_label = if matched.doc.title.is_empty() {
                                "Untitled".to_string()
                            } else {
                                matched.doc.title.clone()
                            };
                            let (display_label, truncated) =
                                truncate_with_ellipsis(&raw_label, LINKED_DOC_MAX_TITLE_CHARS);
                            if fully_visible {
                                row = row
                                    .snapshot(
                                        format_args!(
                                            "overlay.linked_doc_menu.item.{document_index}"
                                        ),
                                        Some("overlay.linked_doc_menu"),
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
                                        && let Ok(plain_seg) =
                                            String::from_utf16(&u16_units[cursor..s])
                                    {
                                        row_text =
                                            row_text.child(div().flex_none().child(plain_seg));
                                    }
                                    if e > s
                                        && let Ok(hl_seg) = String::from_utf16(&u16_units[s..e])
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
                                    && let Ok(tail) = String::from_utf16(&u16_units[cursor..])
                                {
                                    row_text = row_text.child(div().flex_none().child(tail));
                                }
                                row_text
                            };
                            list = list.child(
                                row.child(icon(icon_name, 16.0, palette.icon))
                                    .child(title_el),
                            );
                        }
                        LinkedDocRowKind::More => {
                            if fully_visible {
                                row = row
                                    .snapshot(
                                        "overlay.linked_doc_menu.more",
                                        Some("overlay.linked_doc_menu"),
                                    )
                                    .snapshot_focused(is_selected)
                                    .snapshot_text("More");
                            }
                            list = list.child(
                                row.child(icon("MoreHorizontalIcon", 16.0, palette.text_secondary))
                                    .child(
                                        div()
                                            .w(px(title_width))
                                            .text_color(palette.text_secondary)
                                            .child("More"),
                                    ),
                            );
                        }
                        LinkedDocRowKind::Journal(item) => {
                            let journal_index = journal_vis_idx;
                            journal_vis_idx += 1;
                            let text = format!("{} ({})", item.label, item.date_title);
                            if fully_visible {
                                row = row
                                    .snapshot(
                                        format_args!(
                                            "overlay.linked_doc_menu.journal.{journal_index}"
                                        ),
                                        Some("overlay.linked_doc_menu"),
                                    )
                                    .snapshot_focused(is_selected)
                                    .snapshot_text(text.as_str());
                            }
                            list = list.child(
                                row.child(icon("PageIcon", 16.0, palette.brand)).child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .justify_center()
                                        .child(
                                            div()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_size(px(TYPOGRAPHY.font_sm_px))
                                                .line_height(px(18.0))
                                                .text_color(palette.text_primary)
                                                .child(item.label),
                                        )
                                        .child(
                                            div()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_size(px(TYPOGRAPHY.font_xs_px))
                                                .line_height(px(15.0))
                                                .text_color(palette.text_secondary)
                                                .child(item.date_title),
                                        ),
                                ),
                            );
                        }
                        LinkedDocRowKind::CreatePage => {
                            let create_label = if trimmed_query.is_empty() {
                                "Create new page".to_string()
                            } else {
                                let (q, _) = truncate_with_ellipsis(&trimmed_query, 16);
                                format!("Create \"{q}\"")
                            };
                            if fully_visible {
                                row = row
                                    .snapshot(
                                        "overlay.linked_doc_menu.create",
                                        Some("overlay.linked_doc_menu"),
                                    )
                                    .snapshot_focused(is_selected)
                                    .snapshot_text(create_label.as_str());
                            }
                            list = list.child(
                                row.child(icon("PlusIcon", 16.0, palette.icon)).child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(create_label),
                                ),
                            );
                        }
                        LinkedDocRowKind::CreateEdgeless => {
                            let create_label = if trimmed_query.is_empty() {
                                "New edgeless doc".to_string()
                            } else {
                                let (q, _) = truncate_with_ellipsis(&trimmed_query, 12);
                                format!("New \"{q}\" edgeless")
                            };
                            if fully_visible {
                                row = row
                                    .snapshot(
                                        "overlay.linked_doc_menu.create_edgeless",
                                        Some("overlay.linked_doc_menu"),
                                    )
                                    .snapshot_focused(is_selected)
                                    .snapshot_text(create_label.as_str());
                            }
                            list = list.child(
                                row.child(icon("EdgelessIcon", 16.0, palette.icon)).child(
                                    div()
                                        .w(px(title_width))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(create_label),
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
}
