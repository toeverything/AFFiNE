//! Desktop `FormatToolbar` action handlers (`BlockSelection` format reading, dual-field
//! `Text`+`Link` editing, `InlineEquation`, `CreateLinkedDoc`, `CreateTable`, and `More`).

mod actions;
mod convert;
mod linked_doc;
#[cfg(test)]
mod tests;

use blocksuite_playground_doc::{
    DocResult,
    read::{BlockContent, PageSnapshot, RichText, TextAlign as BlockAlign},
    schema::BlockSpec,
};
use ui::{Context, Window};
use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundView,
    block_flow::{FlowKind, FlowLayout, FlowRect},
    editor_session::{DocPoint, DocumentSelection},
};

use super::{
    BlockFormatCache, BlockMenuAction, EquationTarget, FormatCache, FormatMoreAction,
    LayoutCacheKey, LinkedDocSource, MarkState, OverlayEvent, SelectedBlockText, SelectionFormat,
    SelectionFormatKind, link_spans_in_range, marks_in_range, view_edits, view_link_popup,
};

pub(super) fn slice_utf16(text: &str, start: usize, end: usize) -> String {
    if start >= end || text.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let mut u16_pos = 0usize;
    let mut slice_start_byte: Option<usize> = None;
    let mut slice_end_byte = text.len();
    let mut trailing_replacement = false;

    for (byte_idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        let next_u16 = u16_pos + len;
        if next_u16 <= start {
            u16_pos = next_u16;
            continue;
        }
        if u16_pos >= end {
            if slice_start_byte.is_some() {
                slice_end_byte = byte_idx;
            }
            break;
        }
        if u16_pos < start {
            out.push('\u{FFFD}');
            if next_u16 >= end {
                return out;
            }
            slice_start_byte = Some(byte_idx + ch.len_utf8());
        } else if next_u16 > end {
            if slice_start_byte.is_some() {
                slice_end_byte = byte_idx;
            }
            trailing_replacement = true;
            break;
        } else if slice_start_byte.is_none() {
            slice_start_byte = Some(byte_idx);
        }
        u16_pos = next_u16;
    }
    if let Some(sb) = slice_start_byte
        && sb < slice_end_byte
    {
        out.push_str(&text[sb..slice_end_byte]);
    }
    if trailing_replacement {
        out.push('\u{FFFD}');
    }
    out
}

fn merge_shared_alignment(shared: &mut Option<Option<BlockAlign>>, own: BlockAlign) {
    *shared = Some(match *shared {
        None => Some(own),
        Some(all) => all.filter(|all| *all == own),
    });
}

fn editable_rich_text_from_snapshot<'a>(
    snapshot: &mut Option<&'a PageSnapshot>,
    id: &str,
) -> Option<&'a RichText> {
    let snap = (*snapshot)?;
    let Some(node) = snap.block(id) else {
        // Stop probing the snapshot after a miss so mismatched synthetic layouts never repeat
        // `PageSnapshot::block`'s linear fallback walk.
        *snapshot = None;
        return None;
    };
    if !snap.has_trimmed_text(id) {
        return None;
    }
    match &node.content {
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Page { title: text } => Some(text),
        _ => None,
    }
}

fn intersect_marks(marks: Option<MarkState>, slice: MarkState) -> MarkState {
    match marks {
        None => slice,
        Some(all) => MarkState {
            bold: all.bold && slice.bold,
            italic: all.italic && slice.italic,
            underline: all.underline && slice.underline,
            strike: all.strike && slice.strike,
            code: all.code && slice.code,
            link: all.link.filter(|l| Some(l) == slice.link.as_ref()),
            color: all.color.filter(|c| Some(c) == slice.color.as_ref()),
            background: all
                .background
                .filter(|bg| Some(bg) == slice.background.as_ref()),
        },
    }
}

impl PlaygroundView {
    /// What the formatting toolbar shows for the editor's selection: `None` unless the
    /// selection is non-empty, no composition is running, and it covers paragraph or list
    /// text only (or a whole-block `BlockSelection` covering paragraph/list blocks).
    /// Marks, alignment, and single-block selected text are cached per selection and revision.
    pub(crate) fn selection_format(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
    ) -> Option<SelectionFormat> {
        let Some(selection) = self.editor.selection.clone().filter(|s| !s.empty()) else {
            if self.editor.composing() {
                return None;
            }
            return self.block_selection_format(layout);
        };
        if self.editor.composing() {
            return None;
        }
        let fresh = self.overlays.format_cache.as_ref().is_some_and(|cache| {
            cache.key.matches(self.doc_rev, layout) && cache.selection == selection
        });
        if !fresh {
            let value = self
                .read_selection_format(&selection, layout)
                .map(|(marks, align)| {
                    let selected_text = self
                        .single_block_selected_text(&selection, layout)
                        .map(ui::SharedString::from);
                    // Only text without a uniform link opens the new-link field.
                    let page_text = marks
                        .link
                        .is_none()
                        .then(|| self.selected_page_text(&selection, layout))
                        .flatten();
                    (marks, align, selected_text, page_text)
                });
            self.overlays.format_cache = Some(FormatCache {
                key: LayoutCacheKey::new(self.doc_rev, layout),
                selection: selection.clone(),
                value,
            });
        }
        let (marks, align, selected_text, page_text) =
            self.overlays.format_cache.as_ref()?.value.clone()?;
        let single_block = selection.anchor.block_id == selection.focus.block_id;
        let current_turn_into_id = layout
            .block(&selection.anchor.block_id)
            .and_then(|b| turn_into_id_for_kind(b.body.kind));
        Some(SelectionFormat {
            kind: SelectionFormatKind::Text,
            anchor_world: self.text_selection_geometry(layout)?.bounds()?,
            marks,
            align,
            selected_text,
            link_spans: None,
            page_text,
            current_turn_into_id,
            can_create_table: !single_block
                && self.page_snapshot().is_some_and(|snapshot| {
                    self.can_convert_to_database(
                        snapshot,
                        &self.format_text_block_ids(snapshot, layout),
                    )
                }),
        })
    }

    pub(super) fn read_selection_format(
        &self,
        selection: &DocumentSelection,
        layout: &FlowLayout,
    ) -> Option<(MarkState, Option<BlockAlign>)> {
        let (start, end, a, b, _) = selection.ordered(layout)?;
        let page = self.page()?;
        let fallback_align = if layout.direction == ui::Direction::Rtl {
            BlockAlign::Right
        } else {
            BlockAlign::Left
        };
        let mut marks: Option<MarkState> = None;
        let mut marks_absorbed = false;
        let live_snapshot = page.read_page_snapshot_arc().ok();
        let mut snapshot = live_snapshot.as_deref().filter(|s| s.ensure_indexed());
        // Every paragraph and list block the selection touches is aligned, empty ones too.
        let mut shared_align: Option<Option<BlockAlign>> = None;
        for block in &layout.blocks[a..=b] {
            let id = block.block_id.as_str();
            let is_text_block =
                matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_));
            if is_text_block {
                let own = block
                    .body
                    .text
                    .as_ref()
                    .map_or(fallback_align, |t| t.layout.block_align());
                merge_shared_alignment(&mut shared_align, own);
            }
            let from = if id == start.block_id {
                start.offset()
            } else {
                0
            };
            let to = if id == end.block_id {
                end.offset()
            } else {
                block.body.plain.encode_utf16().count() as u64
            };
            if !block.editable() || to <= from {
                continue;
            }
            // The title and code carry no inline marks; skip non-text blocks in cross-block
            // selections so the desktop Format Bar stays mounted for the text blocks.
            if !is_text_block {
                if a == b {
                    return None;
                }
                continue;
            }
            if marks_absorbed {
                continue;
            }
            let owned;
            let text = if let Some(text) = editable_rich_text_from_snapshot(&mut snapshot, id) {
                text
            } else {
                owned = page.read_editable_rich_text(id).ok()?;
                &owned
            };
            let slice = marks_in_range(text, from as usize, to as usize);
            let next = intersect_marks(marks, slice);
            if next.is_all_cleared() {
                marks_absorbed = true;
            }
            marks = Some(next);
        }
        let marks = marks?;
        Some((marks, shared_align.flatten()))
    }

    /// Extract plain selected text for single-block selections so dual-field `LinkBar`
    /// pre-fills its `Text` input.
    pub(super) fn single_block_selected_text(
        &self,
        selection: &DocumentSelection,
        layout: &FlowLayout,
    ) -> Option<String> {
        if selection.anchor.block_id != selection.focus.block_id {
            return None;
        }
        let block = layout.block(&selection.anchor.block_id)?;
        let from = selection.anchor.offset().min(selection.focus.offset()) as usize;
        let to = selection.anchor.offset().max(selection.focus.offset()) as usize;
        if to <= from {
            return None;
        }
        Some(slice_utf16(&block.body.plain, from, to))
    }

    /// Read the live text and links of every block that a link over `selection` would cover:
    /// the paragraph, list and title text, as `format_selection` writes it. `None` when a
    /// block is missing or the selection ends past its live text.
    pub(super) fn selected_page_text(
        &self,
        selection: &DocumentSelection,
        layout: &FlowLayout,
    ) -> Option<Vec<SelectedBlockText>> {
        let (start, end, a, b, _) = selection.ordered(layout)?;
        let page = self.page()?;
        let live_snapshot = page.read_page_snapshot_arc().ok();
        let mut snapshot = live_snapshot.as_deref().filter(|s| s.ensure_indexed());
        let mut blocks = Vec::new();
        for block in &layout.blocks[a..=b] {
            if !matches!(
                block.body.kind,
                FlowKind::Paragraph(_) | FlowKind::List(_) | FlowKind::Title
            ) {
                continue;
            }
            let id = block.block_id.as_str();
            let owned;
            let text = if let Some(text) = editable_rich_text_from_snapshot(&mut snapshot, id) {
                text
            } else {
                owned = page.read_editable_rich_text(id).ok()?;
                &owned
            };
            let len = text.plain.encode_utf16().count();
            let from = if id == start.block_id {
                start.offset() as usize
            } else {
                0
            };
            let to = if id == end.block_id {
                end.offset() as usize
            } else {
                len
            };
            if to > len {
                return None;
            }
            if to <= from {
                continue;
            }
            let links = link_spans_in_range(text, from, to)
                .into_iter()
                .map(|(s, e, url)| (s - from, e - from, url))
                .collect();
            blocks.push(SelectedBlockText {
                block_id: id.to_string(),
                text: slice_utf16(&text.plain, from, to),
                links,
            });
        }
        Some(blocks)
    }

    /// Build a [`SelectionFormat`] for whole-block `BlockSelection` covering paragraph or list
    /// blocks so the desktop Format Bar mounts on `Esc` / block selection.
    pub(super) fn block_selection_format(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
    ) -> Option<SelectionFormat> {
        if self.editor.block_selection.is_empty() {
            return None;
        }
        let cache_hit = self.overlays.block_format_cache.as_ref().is_some_and(|c| {
            c.key.matches(self.doc_rev, layout)
                && c.selected_ids.as_slice() == self.editor.block_selection.as_slice()
        });
        if !cache_hit {
            let computed = self.compute_block_selection_format(layout);
            self.overlays.block_format_cache = Some(BlockFormatCache {
                key: LayoutCacheKey::new(self.doc_rev, layout),
                selected_ids: self.editor.block_selection.clone(),
                value: computed,
            });
        }
        let Some((anchor_world, marks, align)) =
            self.overlays.block_format_cache.as_ref()?.value.clone()
        else {
            // Blocks without a content-specific toolbar still have block-level actions.
            let anchor = self.editor.block_selection.iter().find_map(|id| {
                let block = layout.block(id)?;
                matches!(
                    block.body.kind,
                    FlowKind::Divider
                        | FlowKind::Latex
                        | FlowKind::Table
                        | FlowKind::Database
                        | FlowKind::Unknown
                )
                .then(|| block.rect())
            })?;
            return Some(SelectionFormat {
                kind: SelectionFormatKind::Blocks,
                anchor_world: anchor,
                marks: MarkState::default(),
                align: None,
                selected_text: None,
                link_spans: None,
                page_text: None,
                current_turn_into_id: None,
                can_create_table: false,
            });
        };
        let current_turn_into_id = self
            .editor
            .block_selection
            .first()
            .and_then(|id| layout.block(id))
            .and_then(|b| turn_into_id_for_kind(b.body.kind));
        Some(SelectionFormat {
            kind: SelectionFormatKind::TextBlocks,
            anchor_world,
            marks,
            align,
            selected_text: None,
            link_spans: None,
            page_text: None,
            current_turn_into_id,
            can_create_table: self.page_snapshot().is_some_and(|snapshot| {
                self.can_convert_to_database(snapshot, &self.editor.block_selection)
            }),
        })
    }
}

fn turn_into_id_for_kind(kind: FlowKind) -> Option<&'static str> {
    use blocksuite_playground_doc::schema::{ListType, ParagraphType};
    match kind {
        FlowKind::Paragraph(ParagraphType::Text) => Some("text"),
        FlowKind::Paragraph(ParagraphType::H1) => Some("h1"),
        FlowKind::Paragraph(ParagraphType::H2) => Some("h2"),
        FlowKind::Paragraph(ParagraphType::H3) => Some("h3"),
        FlowKind::Paragraph(ParagraphType::H4) => Some("h4"),
        FlowKind::Paragraph(ParagraphType::H5) => Some("h5"),
        FlowKind::Paragraph(ParagraphType::H6) => Some("h6"),
        FlowKind::Paragraph(ParagraphType::Quote) => Some("quote"),
        FlowKind::List(ListType::Bulleted) => Some("bulleted"),
        FlowKind::List(ListType::Numbered) => Some("numbered"),
        FlowKind::List(ListType::Todo) => Some("todo"),
        // `Turn into` offers no toggle list; like `textConversionConfigs.find(..) ?? [0]`,
        // the dropdown then marks `Text`.
        FlowKind::List(ListType::Toggle) => Some("text"),
        FlowKind::Code => Some("code"),
        FlowKind::Callout => Some("callout"),
        _ => None,
    }
}

impl PlaygroundView {
    fn compute_block_selection_format(
        &self,
        layout: &FlowLayout,
    ) -> Option<(FlowRect, MarkState, Option<BlockAlign>)> {
        let page = self.page()?;
        let selection = &self.editor.block_selection;
        if selection.is_empty() {
            return None;
        }
        let fallback_align = if layout.direction == ui::Direction::Rtl {
            BlockAlign::Right
        } else {
            BlockAlign::Left
        };
        let live_snapshot = page.read_page_snapshot_arc().ok();
        let mut snapshot = live_snapshot.as_deref().filter(|s| s.ensure_indexed());
        let mut bounds: Option<(f32, f32, f32, f32)> = None;
        let mut shared_align: Option<Option<BlockAlign>> = None;
        let mut marks: Option<MarkState> = None;
        let mut marks_absorbed = false;

        let mut visit_block = |block: &crate::block_flow::FlowBlock| {
            if !matches!(block.body.kind, FlowKind::Paragraph(_) | FlowKind::List(_)) {
                return;
            }
            let r = block.rect();
            bounds = Some(match bounds {
                None => (r.x, r.y, r.right(), r.bottom()),
                Some((l, t, rb, b)) => {
                    (l.min(r.x), t.min(r.y), rb.max(r.right()), b.max(r.bottom()))
                }
            });
            let own = block
                .body
                .text
                .as_ref()
                .map_or(fallback_align, |t| t.layout.block_align());
            merge_shared_alignment(&mut shared_align, own);

            if !marks_absorbed && !block.body.plain.is_empty() {
                let len = block.body.plain.encode_utf16().count();
                if len > 0 {
                    let owned;
                    let text = if let Some(text) =
                        editable_rich_text_from_snapshot(&mut snapshot, &block.block_id)
                    {
                        text
                    } else if let Ok(rich) = page.read_editable_rich_text(&block.block_id) {
                        owned = rich;
                        &owned
                    } else {
                        return;
                    };
                    let slice = marks_in_range(text, 0, len);
                    let next = intersect_marks(marks.take(), slice);
                    if next.is_all_cleared() {
                        marks_absorbed = true;
                    }
                    marks = Some(next);
                }
            }
        };

        if selection.len() == 1 {
            if let Some(block) = layout.block(&selection[0]) {
                visit_block(block);
            }
        } else if selection.len().saturating_mul(8) < layout.blocks.len() {
            let mut seen = std::collections::HashSet::with_capacity(selection.len());
            for id in selection {
                if !seen.insert(id.as_str()) {
                    continue;
                }
                if let Some(block) = layout.block(id) {
                    visit_block(block);
                }
            }
        } else {
            let mut selected: std::collections::HashSet<&str> =
                selection.iter().map(String::as_str).collect();
            for block in &layout.blocks {
                if !selected.remove(block.block_id.as_str()) {
                    continue;
                }
                visit_block(block);
                if selected.is_empty() {
                    break;
                }
            }
        }
        let (left, top, right, bottom) = bounds?;
        let anchor_world = FlowRect::new(left, top, right - left, bottom - top);
        Some((
            anchor_world,
            marks.unwrap_or_default(),
            shared_align.flatten(),
        ))
    }

    /// Takes the formatting toolbar away when the host gives keyboard focus to another view.
    /// A browser keeps one text selection per document, so a text range collapses to its focus
    /// point and a whole-block selection ends. The scroll position and the caret stay.
    pub fn release_selection_on_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_active_preedit(window, cx);
        let focus = (self.editor.selection.as_ref())
            .filter(|s| !s.empty())
            .map(|s| s.focus.clone());
        if focus.is_none() && self.editor.block_selection.is_empty() {
            return;
        }
        if let Some(focus) = focus {
            self.editor.selection = Some(DocumentSelection {
                anchor: focus.clone(),
                focus,
            });
            self.editor.goal_x = None;
        }
        self.clear_block_selection_fields();
        self.announce_selection(cx);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
    }
}

#[cfg(test)]
mod format_write_tests;
#[cfg(test)]
mod narrow_creation_tests;
#[cfg(test)]
mod offset_pane_tests;
#[cfg(test)]
mod selection_format_tests;
