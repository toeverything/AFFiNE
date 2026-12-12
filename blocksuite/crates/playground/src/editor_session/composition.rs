use std::{borrow::Cow, ops::Range};

use blocksuite_editor::i18n::{Key, Locale};
use blocksuite_playground_doc::{
    DocError, DocResult,
    read::{BlockNode, RichText},
    session::split_delta,
};
use ui::{AnyElement, div};
use y_octo::{Any, TextDeltaOp, TextInsert};

use super::*;
use crate::PlaygroundMode;
use crate::block_flow::{FlowBlock, FlowRect, PAGE_SURFACE_ID, PageViewport, ScrolledCode};
use crate::rich_text::TextBiIndex;
use crate::theme::Palette;

/// Half-period of the editing text caret blink in milliseconds (`500ms` on / `500ms` off).
pub const CARET_BLINK_HALF_PERIOD_MS: f64 = 500.0;

fn empty_block_placeholder(
    kind: blocksuite_playground_doc::schema::ParagraphType,
    locale: Locale,
) -> Option<&'static str> {
    use blocksuite_playground_doc::schema::ParagraphType;
    let key = match kind {
        ParagraphType::Text => Key::EditorBlockPlaceholderText,
        ParagraphType::H1 => Key::EditorBlockPlaceholderHeading1,
        ParagraphType::H2 => Key::EditorBlockPlaceholderHeading2,
        ParagraphType::H3 => Key::EditorBlockPlaceholderHeading3,
        ParagraphType::H4 => Key::EditorBlockPlaceholderHeading4,
        ParagraphType::H5 => Key::EditorBlockPlaceholderHeading5,
        ParagraphType::H6 => Key::EditorBlockPlaceholderHeading6,
        ParagraphType::Quote => return None,
    };
    Some(key.t(locale))
}

impl PlaygroundView {
    /// Closed-form scheduler-clock caret opacity (`1.0` for `0..500ms`, `0.0` for `500..1000ms`),
    /// failing open to solid `1.0` whenever no periodic blink timer is active.
    pub fn caret_blink_alpha(&self, now_ms: f64) -> f32 {
        if self.caret_blink_task.is_none() {
            return 1.0;
        }
        let elapsed = (now_ms - self.caret_active_since_ms).max(0.0);
        if (elapsed % (2.0 * CARET_BLINK_HALF_PERIOD_MS)) < CARET_BLINK_HALF_PERIOD_MS {
            1.0
        } else {
            0.0
        }
    }

    /// Whether a visible collapsed caret is currently mounted in the page body or a table cell
    /// (and not superseded by the link bar or an Edgeless label editor).
    fn has_blinking_collapsed_caret(&self) -> bool {
        if self.mode != PlaygroundMode::Page
            || self.overlays.active_text_field().is_some()
            || self.edgeless.authoring.label_editor().is_some()
        {
            return false;
        }
        if let Some(cell) = self.table_cell.as_ref() {
            return cell.input.selection.is_empty();
        }
        if let Some(ed) = self.caption_editor.as_ref() {
            return ed.input.selection.is_empty();
        }
        if let Some(db) = self.database_input.as_ref() {
            return db.anchored.input.selection.is_empty();
        }
        self.editor.selection.as_ref().is_some_and(|s| s.empty())
    }

    /// Reset the caret blink phase so the caret is solid for the next `500ms` and schedule
    /// scheduler-clock redraws on each `500ms` phase boundary while a collapsed caret remains active.
    pub(crate) fn reset_caret_blink(&mut self, cx: &mut Context<Self>) {
        self.caret_active_since_ms = self.now_ms(cx);
        if !self.has_blinking_collapsed_caret() {
            self.caret_blink_task = None;
            return;
        }
        self.caret_blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(
                        CARET_BLINK_HALF_PERIOD_MS as u64,
                    ))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let active = this.has_blinking_collapsed_caret();
                        if active {
                            cx.notify();
                        } else {
                            this.caret_blink_task = None;
                        }
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub(super) fn composition_selection(&self) -> Option<DocumentSelection> {
        let r = self
            .page()?
            .resolve_selection_snapshot(&self.editor.preedit.as_ref()?.replacement)
            .ok()??;
        Some(DocumentSelection {
            anchor: DocPoint::new(r.anchor.0, r.anchor.1),
            focus: DocPoint::new(r.focus.0, r.focus.1),
        })
    }
    pub(crate) fn composition_endpoints(&self) -> Option<(DocPoint, DocPoint)> {
        let sel = self.composition_selection()?;
        Some(if self.editor.preedit.as_ref()?.backward {
            (sel.focus, sel.anchor)
        } else {
            (sel.anchor, sel.focus)
        })
    }
    pub(super) fn composed_range(&self) -> Option<(String, Range<u64>)> {
        let (start, end) = self.composition_endpoints()?;
        let to = if start.block_id == end.block_id {
            end.offset()
        } else {
            self.block_text(&start.block_id)?.encode_utf16().count() as u64
        };
        Some((start.block_id.clone(), start.offset()..to))
    }
    pub(crate) fn display_text(&self) -> Option<Cow<'_, str>> {
        if let Some((start, end)) = self.composition_endpoints() {
            let left = self.block_text(&start.block_id)?;
            let right = self.block_text(&end.block_id)?;
            let a = TextBiIndex::new(left).utf16_to_utf8_clamped(start.offset());
            let b = TextBiIndex::new(right).utf16_to_utf8_clamped(end.offset());
            return Some(Cow::Owned(format!(
                "{}{}{}",
                &left[..a],
                self.editor.preedit.as_ref()?.text,
                &right[b..]
            )));
        }
        self.block_text(&self.editor.selection.as_ref()?.focus.block_id)
            .map(Cow::Borrowed)
    }
    pub(crate) fn preedit_snapshot(&self) -> Option<PageSnapshot> {
        if self.inline_preedit_needs_snapshot()
            && let Some(snapshot) = self.page_snapshot()
        {
            let mut snapshot = clone_inline_preedit_snapshot(snapshot);
            if self.apply_table_cell_preedit_to_snapshot(&mut snapshot)
                || self.apply_database_cell_preedit_to_snapshot(&mut snapshot)
            {
                return Some(snapshot);
            }
        }
        let pre = self.editor.preedit.as_ref()?;
        let (start, end) = self.composition_endpoints()?;
        let mut snapshot = self.page_snapshot()?.clone();
        let plain = self.display_text()?.into_owned();
        let rich = |p: &DocPoint| {
            self.page()?
                .read_editable_text(&p.block_id)
                .ok()
                .map(|(r, _)| r)
        };
        let (mut delta, _) = split_delta(&rich(&start)?.delta, start.offset()).ok()?;
        let (_, right) = split_delta(&rich(&end)?.delta, end.offset()).ok()?;
        delta.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(pre.text.clone()),
            format: None,
        });
        delta.extend(right);
        if start.block_id != end.block_id {
            let scope = self.active_content_scope();
            let blocks =
                RangeBlocks::between_in_scope(&snapshot, &scope, &start.block_id, &end.block_id)?;
            let leaf_parent = if blocksuite_playground_doc::schema::is_leaf_flavour(
                &snapshot.block(&start.block_id)?.flavour,
            ) {
                Some(parent_of(&snapshot, &start.block_id)?.0.id.clone())
            } else {
                None
            };
            let root = snapshot.root.as_mut()?;
            let children: Vec<_> = blocks
                .survivors
                .iter()
                .filter_map(|id| root.walk().find(|node| node.id == *id).cloned())
                .collect();
            fn prune(node: &mut BlockNode, hidden: &[String], end: &str) {
                node.children.retain_mut(|child| {
                    if child.id == end || hidden.contains(&child.id) {
                        return false;
                    }
                    prune(child, hidden, end);
                    true
                });
            }
            prune(root, &blocks.intermediate, &end.block_id);
            if root.id == start.block_id {
                if let Some(note) = root.children.iter_mut().find(|n| n.is_page_visible_note()) {
                    note.children.splice(0..0, children);
                }
            } else if let Some(parent_id) = leaf_parent {
                let parent = node_mut(root, &parent_id)?;
                let slot = parent
                    .children
                    .iter()
                    .position(|child| child.id == start.block_id)?
                    + 1;
                parent.children.splice(slot..slot, children);
            } else {
                node_mut(root, &start.block_id)?.children.extend(children);
            }
        }
        match &mut node_mut(snapshot.root.as_mut()?, &start.block_id)?.content {
            BlockContent::Code { text, .. } => *text = plain,
            BlockContent::Page { title: rich }
            | BlockContent::Paragraph { text: rich, .. }
            | BlockContent::List { text: rich, .. } => *rich = RichText { delta, plain },
            _ => return None,
        }
        Some(snapshot)
    }
    pub(crate) fn clear_composition(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(sel) = self.composition_selection() {
            self.editor.selection = Some(sel);
        }
        if self.editor.preedit.take().is_some() {
            self.preedit_snapshot_cache.borrow_mut().take();
            self.dirty_text = None;
            self.doc_rev += 1;
            self.ensure_layout(
                self.current_page_geometry(f32::from(w.viewport_size().width))
                    .column_width,
                w,
            );
            self.announce_selection(cx);
            w.notify_text_input_changed(&self.editor_focus);
            cx.notify();
        }
    }
    pub(crate) fn visual_focus(&self) -> Option<DocPoint> {
        if let Some((id, r)) = self.composed_range() {
            return Some(DocPoint::new(
                id,
                r.start + self.editor.preedit.as_ref()?.selected.end as u64,
            ));
        }
        Some(self.editor.selection.as_ref()?.focus.clone())
    }
    pub(super) fn world_spans(block: &FlowBlock, r: Range<u64>) -> Vec<FlowRect> {
        overlays::block_text_spans(block, r.start, Some(r.end), None)
    }
    /// Selected glyph runs and the paragraph breaks between them for an arbitrary `sel`.
    pub(crate) fn selection_rects_for(
        sel: &DocumentSelection,
        layout: &FlowLayout,
    ) -> Vec<FlowRect> {
        overlays::text_selection_rects(sel, layout, overlays::TextSelectionStyle::PAGE)
    }

    /// Release what the caches hold for a text selection or a block selection that ended.
    /// This runs at the start of every frame. Thus the release depends neither on the code
    /// that changed the selection nor on the consumers that read it in that frame.
    pub(crate) fn release_ended_selection_caches(&mut self) {
        let selection = &self.editor.selection;
        if selection.as_ref().is_none_or(DocumentSelection::empty) {
            self.overlays.text_selection_rects_cache = None;
            self.overlays.format_cache = None;
        }
        if self.editor.block_selection.is_empty() {
            self.overlays.block_selection_rects_cache = None;
            self.overlays.block_format_cache = None;
        }
    }

    /// World-space geometry of the editor's non-empty text selection, computed again only
    /// when the selection, the document revision or the layout changed.
    pub(crate) fn text_selection_geometry(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
    ) -> Option<&overlays::TextSelectionRectsCache> {
        let selection = self.editor.selection.as_ref().filter(|sel| !sel.empty())?;
        let fresh = self
            .overlays
            .text_selection_rects_cache
            .as_ref()
            .is_some_and(|cache| cache.matches(self.doc_rev, layout, selection));
        if !fresh {
            self.overlays.text_selection_rects_cache =
                Some(overlays::TextSelectionRectsCache::new(
                    overlays::LayoutCacheKey::new(self.doc_rev, layout),
                    selection.clone(),
                    Self::selection_rects_for(selection, layout),
                ));
        }
        self.overlays.text_selection_rects_cache.as_ref()
    }

    /// Selected glyph runs and the paragraph breaks between them, in page coordinates.
    pub fn selection_rects(&self, layout: &FlowLayout) -> Vec<FlowRect> {
        let Some(sel) = &self.editor.selection else {
            return Vec::new();
        };
        Self::selection_rects_for(sel, layout)
    }

    /// Selection highlight rectangles for `sel` after horizontal code-block scroll clipping.
    pub(crate) fn painted_selection_rects_for(
        &self,
        sel: &DocumentSelection,
        layout: &FlowLayout,
    ) -> Vec<FlowRect> {
        let scrolled = self.overlays.scrolled_code(layout);
        Self::selection_rects_for(sel, layout)
            .into_iter()
            .filter_map(|r| match ScrolledCode::containing(&scrolled, &r) {
                Some(code) => code.span(r),
                None => Some(r),
            })
            .collect()
    }

    /// Selection highlight rectangles in page coordinates after horizontal code-block
    /// scroll translation and clipping, for hit-testing and the touch selection handles.
    /// Selection painting reads `text_selection_geometry` instead.
    pub(crate) fn painted_selection_rects(&self, layout: &FlowLayout) -> Vec<FlowRect> {
        let Some(sel) = &self.editor.selection else {
            return Vec::new();
        };
        self.painted_selection_rects_for(sel, layout)
    }

    pub(crate) fn local_selection_elements(
        &mut self,
        layout: &std::rc::Rc<FlowLayout>,
        v: PageViewport,
        palette: &Palette,
        caret_alpha: f32,
    ) -> Vec<AnyElement> {
        let mut el = Vec::new();
        self.block_selection_elements(layout, v, palette, &mut el);
        el.extend(self.host_highlight_element(layout, v, palette));
        let scrolled = self.overlays.scrolled_code(layout);
        let mut first_box = true;
        let mut draw = |mut r: FlowRect, color: ui::Hsla, caret: bool| {
            // Inside a sideways-scrolled code block the text sits left of its layout, and
            // what scrolled out of the code area is not painted.
            if let Some(code) = ScrolledCode::containing(&scrolled, &r) {
                let shown = if caret { code.caret(r) } else { code.span(r) };
                let Some(shown) = shown else {
                    return;
                };
                r = shown;
            }
            if r.bottom() < v.scroll_y || r.y > v.scroll_y + v.height {
                return;
            }
            let mut d = div()
                .absolute()
                .left(px(v.column_x + r.x))
                .top(px(r.y - v.scroll_y))
                .w(px(r.w.max(1.0)))
                .h(px(r.h))
                .bg(color);
            if r.y >= v.scroll_y && r.bottom() <= v.scroll_y + v.height {
                if caret {
                    d = d.snapshot("page.local_caret", Some(PAGE_SURFACE_ID));
                } else if std::mem::take(&mut first_box) {
                    d = d.snapshot("page.selection", Some(PAGE_SURFACE_ID));
                }
            }
            el.push(d.into_any_element());
        };
        if let Some((id, r)) = self.composed_range()
            && let Some(pre) = &self.editor.preedit
            && let Some(block) = layout.block(&id)
        {
            let total_end = r.start + pre.text.encode_utf16().count() as u64;
            for mut rect in Self::world_spans(block, r.start..total_end) {
                rect.y += rect.h - 1.0;
                rect.h = 1.0;
                draw(rect, palette.text_secondary, false);
            }
            if !pre.selected.is_empty() {
                let sel_start = r.start + pre.selected.start as u64;
                let sel_end = (r.start + pre.selected.end as u64).min(total_end);
                for rect in Self::world_spans(block, sel_start..sel_end) {
                    draw(rect, palette.brand.opacity(0.18), false);
                    let mut thick = rect;
                    thick.y += thick.h - 2.0;
                    thick.h = 2.0;
                    draw(thick, palette.brand, false);
                }
            }
        } else if !self.native_suppresses_gpu_caret_and_selection
            && let Some(geometry) = self.text_selection_geometry(layout)
        {
            // Only the line boxes inside the viewport reach the code-scroll clipping.
            for r in geometry.visible(v.scroll_y, v.scroll_y + v.height) {
                draw(r, palette.brand.opacity(0.22), false);
            }
        }
        // While an overlay text field (link bar or equation editor) or in-place table cell
        // takes keys, its caret is the only one shown. When native mobile selection handles
        // own a non-collapsed range selection (or UIKit owns the cursor on iOS), suppress GPU caret.
        let suppress_caret = self.native_suppresses_gpu_caret_and_selection
            || (self.native_selection_ui
                && self
                    .editor
                    .selection
                    .as_ref()
                    .is_some_and(|sel| !sel.empty()));
        if !suppress_caret
            && self.overlays.active_text_field().is_none()
            && self.table_cell.is_none()
            && self.caption_editor.is_none()
            && let Some(p) = self.visual_focus()
            && let Some(rect) = layout
                .block(&p.block_id)
                .and_then(|b| b.caret_rect(p.caret))
        {
            draw(rect, palette.text_primary.opacity(caret_alpha), true);
        }
        // Focused empty paragraph or Heading 1-6 placeholder (suppressed while composing
        // or unfocused so non-focused renders and style-oracle baselines stay unchanged).
        if self.editor.preedit.is_none()
            && self.overlays.active_text_field().is_none()
            && self.table_cell.is_none()
            && let Some(sel) = &self.editor.selection
            && sel.empty()
            && let Some(block) = layout.block(&sel.focus.block_id)
            && block.body.plain.is_empty()
            && let Some(text) = &block.body.text
            && let block_flow::FlowKind::Paragraph(kind) = block.body.kind
            && let Some(hint) = empty_block_placeholder(kind, self.locale)
        {
            let rect = FlowRect::new(
                block.x + text.x,
                block.y + text.y,
                (block.body.width - text.x).max(0.0),
                text.layout.line_height(),
            );
            if rect.bottom() >= v.scroll_y && rect.y <= v.scroll_y + v.height {
                let spec = self.editor_typography.paragraph_spec(kind);
                let mut hint_el = div()
                    .absolute()
                    .left(px(v.column_x + rect.x))
                    .top(px(rect.y - v.scroll_y))
                    .w(px(rect.w))
                    .h(px(rect.h))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(self.editor_font_style().family())
                    .text_size(px(spec.font_size))
                    .line_height(px(rect.h))
                    .font_weight(ui::FontWeight(spec.font_weight))
                    .text_color(palette.placeholder)
                    .child(hint);
                if rect.y >= v.scroll_y && rect.bottom() <= v.scroll_y + v.height {
                    hint_el = hint_el
                        .snapshot("page.block_placeholder", Some(PAGE_SURFACE_ID))
                        .snapshot_text(hint);
                }
                el.push(hint_el.into_any_element());
            }
        }
        el.extend(self.table_cell_selection_elements(layout, v, palette, caret_alpha));
        el.extend(self.caption_selection_elements(layout, v, palette, caret_alpha));
        el
    }
    pub(super) fn replacement_selection(
        &self,
        range: Option<Range<usize>>,
    ) -> Option<DocumentSelection> {
        let sel = self.editor.selection.as_ref()?;
        if let Some(selection) = self.composition_selection() {
            return Some(selection);
        }
        Some(if let Some(r) = range {
            if sel.anchor.block_id != sel.focus.block_id
                && r.is_empty()
                && r.start as u64 == sel.focus.offset()
            {
                return Some(sel.clone());
            }
            DocumentSelection {
                anchor: DocPoint::new(&sel.focus.block_id, r.start as u64),
                focus: DocPoint::new(&sel.focus.block_id, r.end as u64),
            }
        } else {
            sel.clone()
        })
    }
    pub(crate) fn replace_selection(
        &mut self,
        sel: DocumentSelection,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult {
        if self.mode == PlaygroundMode::Page
            && self.page_slots.replaces_title()
            && self
                .snapshot
                .as_ref()
                .and_then(|snap| snap.root.as_ref())
                .is_some_and(|root| sel.anchor.block_id == root.id || sel.focus.block_id == root.id)
        {
            return Ok(());
        }
        self.ensure_layout(
            self.current_page_geometry(f32::from(w.viewport_size().width))
                .column_width,
            w,
        );
        if self.apply_markdown(&sel, text, w, cx)? {
            return Ok(());
        }
        let now = self.now_ms(cx) as u64;
        let layout = self
            .flow_layout()
            .ok_or_else(|| DocError::InvalidState("missing layout".into()))?;
        if self.try_wrap_selection(&sel, text, &layout, w, cx)? {
            return Ok(());
        }
        if sel.ordered(&layout).is_none()
            && sel.anchor.block_id == sel.focus.block_id
            && let Some(row_plain) = self
                .page_snapshot()
                .and_then(|s| s.block(&sel.focus.block_id))
                .and_then(text_content)
        {
            let id = sel.focus.block_id.clone();
            let bi = TextBiIndex::new(row_plain);
            let start_off = bi.utf8_to_utf16(
                bi.utf16_to_utf8_clamped(sel.anchor.offset().min(sel.focus.offset())),
            );
            let end_off = bi.utf8_to_utf16(
                bi.utf16_to_utf8_clamped(sel.anchor.offset().max(sel.focus.offset())),
            );
            let group = self
                .editor
                .last_typing
                .is_some_and(|t| now.saturating_sub(t) < 500)
                && sel.empty();
            let page = self.page_mut()?;
            if !group {
                page.stop_capturing()?;
            }
            let mut delta = Vec::new();
            if start_off > 0 {
                delta.push(TextDeltaOp::Retain {
                    retain: start_off,
                    format: None,
                });
            }
            if end_off > start_off {
                delta.push(TextDeltaOp::Delete {
                    delete: end_off - start_off,
                });
            }
            if !text.is_empty() {
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(text.into()),
                    format: None,
                });
            }
            let commit = page.apply_text_delta(&id, "prop:text", &delta, now)?;
            self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
                &id,
                start_off + text.encode_utf16().count() as u64,
            )));
            self.clear_block_selection_fields();
            self.editor.last_typing = Some(now);
            self.editor.preedit = None;
            // Sub-flow blocks (such as `affine:database` row blocks) do not own a standalone
            // top-level `FlowBlock`, so pass `None` to rebuild the parent container block layout.
            self.did_edit(commit, None, w, cx);
            return Ok(());
        }
        let (start, end, a, b, _) = sel
            .ordered(&layout)
            .ok_or_else(|| DocError::InvalidState("selection is no longer visible".into()))?;
        let id = start.block_id.clone();
        let cross = a != b;
        let key = if matches!(layout.blocks[a].body.kind, block_flow::FlowKind::Title) {
            "prop:title"
        } else {
            "prop:text"
        };
        if key == "prop:title" {
            let current = layout.blocks[a].body.plain.as_str();
            let start_byte = TextBiIndex::new(current).utf16_to_utf8_clamped(start.offset());
            let tail = if cross {
                let end_text = layout.blocks[b].body.plain.as_str();
                let end_byte = TextBiIndex::new(end_text).utf16_to_utf8_clamped(end.offset());
                &end_text[end_byte..]
            } else {
                let end_byte = TextBiIndex::new(current).utf16_to_utf8_clamped(end.offset());
                &current[end_byte..]
            };
            let next_title = format!("{}{}{}", &current[..start_byte], text, tail);
            if !self.preflight_title_change(&next_title) {
                self.editor.preedit = None;
                return Ok(());
            }
        }
        let mut marks = self.insertion_marks(start)?;
        for (key, value) in &self.editor.pending_marks {
            if let Some(v) = value {
                marks.insert(key.clone(), v.clone());
            } else {
                marks.remove(key);
            }
        }
        let is_rich_block = matches!(
            layout.blocks[a].body.kind,
            block_flow::FlowKind::Paragraph(_) | block_flow::FlowKind::List(_)
        );
        let outside_code = marks.get("code") != Some(&Any::True);
        // A `/` typed at a caret in paragraph or list text, outside inline code, opens
        // the slash menu at that character. Batch insertions (such as browser `insertText`
        // or IME commits of `"/table"`) also trigger when `/` sits at block start or right
        // after whitespace and is followed by a valid slash query.
        let slash = if sel.empty() && is_rich_block && outside_code {
            Self::typed_slash_trigger_offset(
                layout.blocks[a].body.plain.as_str(),
                start.offset(),
                text,
            )
            .map(|(offset, batch_query)| (id.clone(), offset, batch_query))
        } else {
            None
        };

        // Double-bracket `[[` or `【【` trigger converts to `@` and opens the linked-doc menu.
        let double_bracket_convert: Option<(u64, u64)> =
            if sel.empty() && is_rich_block && outside_code {
                if text == "[[" || text == "【【" {
                    Some((start.offset(), 0))
                } else if text == "[" || text == "【" {
                    let plain = layout.blocks[a].body.plain.as_str();
                    let before_byte = TextBiIndex::new(plain).utf16_to_utf8_clamped(start.offset());
                    let expected = if text == "[" { '[' } else { '【' };
                    plain[..before_byte]
                        .chars()
                        .next_back()
                        .filter(|&ch| ch == expected)
                        .map(|ch| {
                            let u16_len = ch.len_utf16() as u64;
                            (start.offset().saturating_sub(u16_len), u16_len)
                        })
                } else {
                    None
                }
            } else {
                None
            };

        let (insert_text, effective_start, extra_delete, linked_doc) =
            if let Some((at_offset, prev_del)) = double_bracket_convert {
                ("@", at_offset, prev_del, Some((id.clone(), at_offset)))
            } else {
                // An `@` typed anywhere in paragraph or list text, outside inline code,
                // opens the linked-document menu at that character.
                let at_trigger = (text == "@" && sel.empty() && is_rich_block && outside_code)
                    .then(|| (id.clone(), start.offset()));
                (text, start.offset(), 0, at_trigger)
            };

        let group = self
            .editor
            .last_typing
            .is_some_and(|t| now.saturating_sub(t) < 500)
            && sel.empty()
            && !cross
            && extra_delete == 0;
        let scope = self.active_content_scope();
        let blocks = RangeBlocks::between_in_scope(
            self.page_snapshot()
                .ok_or_else(|| DocError::InvalidState("missing page".into()))?,
            &scope,
            &id,
            &end.block_id,
        )
        .ok_or_else(|| DocError::InvalidState("selection outside page content".into()))?;
        let text_frame = self
            .edgeless
            .authoring
            .editing_spatial_block()
            .filter(|(_, note)| !note && insert_text.is_empty() && !sel.empty())
            .and_then(|(id, _)| self.page_snapshot()?.block(id));
        let capture_time = text_frame.and_then(|frame| self.page()?.text_deletion_time(frame));
        let frame_id = text_frame.filter(|_| cross).map(|frame| frame.id.clone());
        let edit_time = capture_time.unwrap_or(now);
        let group = group || capture_time.is_some();
        let page = self.page_mut()?;
        let snapshot = sel.snapshot(page)?;
        if !group {
            page.stop_capturing()?;
        }
        let mut delta = Vec::new();
        if effective_start > 0 {
            delta.push(TextDeltaOp::Retain {
                retain: effective_start,
                format: None,
            });
        }
        if extra_delete > 0 {
            delta.push(TextDeltaOp::Delete {
                delete: extra_delete,
            });
        } else if !cross && end.offset() > start.offset() {
            delta.push(TextDeltaOp::Delete {
                delete: end.offset() - start.offset(),
            });
        }
        if !insert_text.is_empty() {
            delta.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(insert_text.into()),
                format: (!marks.is_empty()).then_some(marks),
            });
        }
        let commit = if let Some(frame) = frame_id {
            page.delete_spatial_text_range(
                &frame,
                (&id, start.offset()),
                (&end.block_id, end.offset()),
                &blocks.intermediate,
                &blocks.survivors,
                edit_time,
            )?
        } else if cross {
            page.structural_edit(now, |page| {
                page.delete_cross_block_range(
                    (&id, start.offset()),
                    (&end.block_id, end.offset()),
                    &blocks.intermediate,
                    &blocks.survivors,
                    now,
                )?;
                if !insert_text.is_empty() {
                    page.apply_text_delta(&id, key, &delta, now)?;
                }
                Ok(())
            })?
        } else {
            page.apply_text_delta(&id, key, &delta, edit_time)?
        };
        if commit.is_some() && !group {
            page.set_undo_selection_snapshot(snapshot)?;
        }
        self.editor.selection = Some(DocumentSelection::caret(DocPoint::new(
            &id,
            effective_start + insert_text.encode_utf16().count() as u64,
        )));
        self.clear_block_selection_fields();
        self.editor.last_typing = (!cross).then_some(now);
        self.editor.preedit = None;
        self.did_edit(commit, (!cross).then_some(&id), w, cx);
        if let Some((block_id, offset, require_match)) = slash {
            self.open_typed_slash_menu(block_id, offset, require_match, cx);
        }
        if let Some((block_id, offset)) = linked_doc {
            self.open_typed_linked_doc_menu(block_id, offset, cx);
        }
        Ok(())
    }
}

fn clone_inline_preedit_snapshot(snapshot: &PageSnapshot) -> PageSnapshot {
    #[cfg(test)]
    tests::INLINE_SNAPSHOT_CLONES.with(|count| count.set(count.get() + 1));
    snapshot.clone()
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        time::Duration,
    };

    use blocksuite_editor::database::{ActiveCellEditor, ColumnMenuState};
    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseCellValue, PageSnapshot},
        schema::{
            BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            ListType, ParagraphType,
        },
    };
    use serde_json::json;
    use ui::{
        AppContext as _, Application, Bounds, EntityInputHandler as _, HeadlessPlatform,
        WindowBounds, WindowHandle, WindowOptions, point, px, size,
    };
    use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert};

    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundOptions, PlaygroundView,
        block_flow::{FlowLayout, FlowRect},
        editor_session::{DocPoint, DocumentSelection, text_content},
        overlays::{self, InlineTargetEnd, TextSelectionStyle},
        theme::register_bundled_fonts,
    };

    thread_local! {
        pub(super) static INLINE_SNAPSHOT_CLONES: Cell<usize> = const { Cell::new(0) };
    }

    /// Line boxes from the full UTF-16 length of every block that is not the last selected
    /// one, with the Page rules (`mark_empty`) or the Edgeless rules (2 px minimum width).
    fn measured_selection_rects(
        sel: &DocumentSelection,
        layout: &FlowLayout,
        mark_empty: bool,
    ) -> Vec<FlowRect> {
        let mut out = Vec::new();
        if sel.empty() {
            return out;
        }
        let Some((start, end, a, b, _)) = sel.ordered(layout) else {
            return out;
        };
        for block in &layout.blocks[a..=b] {
            let from = if start.block_id == block.block_id {
                start.offset()
            } else {
                0
            };
            let to = if end.block_id == block.block_id {
                end.offset()
            } else {
                block.body.plain.encode_utf16().count() as u64
            };
            let mut runs = Vec::new();
            if let Some(t) = &block.body.text {
                for (line, x0, x1) in t.layout.selection_spans(from as usize, to as usize) {
                    let width = if mark_empty {
                        x1 - x0
                    } else {
                        (x1 - x0).max(2.0)
                    };
                    runs.push(FlowRect::new(
                        block.x + t.x + x0,
                        block.y + t.y + line as f32 * t.layout.line_height(),
                        width,
                        t.layout.line_height(),
                    ));
                }
            }
            if mark_empty
                && runs.is_empty()
                && a != b
                && block.editable()
                && block.body.plain.is_empty()
            {
                out.push(FlowRect::new(block.x, block.y, 1.0, block.body.height));
            }
            out.extend(runs);
        }
        out
    }

    fn bits(rects: &[FlowRect]) -> Vec<[u32; 4]> {
        rects
            .iter()
            .map(|r| [r.x.to_bits(), r.y.to_bits(), r.w.to_bits(), r.h.to_bits()])
            .collect()
    }

    /// A page with the text shapes that selection geometry tells apart: empty blocks, soft
    /// wraps, bidirectional and astral text, an embed that the plain text leaves out,
    /// right-to-left code, nested lists, and code with blank and trailing lines, also folded.
    fn selection_doc() -> DocState {
        let mut doc = DocState::new("selection-geometry", 47).expect("doc");
        doc.workspace
            .create_page(HOME_PAGE_ID, "Selection geometry", 0)
            .expect("page");
        let page = doc.workspace.page_mut(HOME_PAGE_ID).expect("page");
        let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
            page.add_block(id, spec, parent, None, 0).expect("block");
        };
        let paragraph = |text: &str| BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        };
        let list = |text: &str| BlockSpec::List {
            list_type: ListType::Bulleted,
            text: text.into(),
            checked: false,
            order: None,
        };
        let code = |text: &str| BlockSpec::Code {
            text: text.into(),
            language: Some("rust".into()),
            caption: String::new(),
        };
        add(
            "root",
            BlockSpec::Page {
                title: "Selection geometry".into(),
            },
            None,
        );
        add("note", BlockSpec::Note { xywh: None }, Some("root"));
        add("empty-0", paragraph(""), Some("note"));
        add("plain", paragraph("alpha beta gamma"), Some("note"));
        add(
            "wrap",
            paragraph(&"wrap this line ".repeat(24)),
            Some("note"),
        );
        add(
            "bidi",
            paragraph("abc שלום עולם def مرحبا 😀 中文"),
            Some("note"),
        );
        add("embed", paragraph("ABC"), Some("note"));
        add("code-rtl", code("אבגד"), Some("note"));
        add("code-blank", code("fn a() {}\n\n    b();\n"), Some("note"));
        add("empty-1", paragraph(""), Some("note"));
        add("item", list("parent item"), Some("note"));
        add("item-child", list("child item"), Some("item"));
        add("item-empty", list(""), Some("item"));
        add("code-fold", code(&"let x = 1;\n\n".repeat(9)), Some("note"));
        add("divider", BlockSpec::Divider, Some("note"));
        add("tail", paragraph("tail"), Some("note"));
        page.set_block_prop(
            "code-fold",
            "prop:collapsed",
            SessionValue::Any(Any::True),
            0,
        )
        .expect("fold");
        let embed = [
            TextDeltaOp::Retain {
                retain: 1,
                format: None,
            },
            TextDeltaOp::Insert {
                insert: TextInsert::Embed(vec![Any::True]),
                format: None,
            },
        ];
        page.apply_text_delta("embed", "prop:text", &embed, 0)
            .expect("embed");
        doc
    }

    /// A headless window of `width` x `height` px that shows a view with `options`.
    fn open_view(
        options: PlaygroundOptions,
        width: u32,
        height: u32,
    ) -> (
        ui::ApplicationHandle,
        WindowHandle<PlaygroundView>,
        ui::HeadlessWindow,
    ) {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let handle: Rc<RefCell<Option<WindowHandle<PlaygroundView>>>> = Rc::default();
        let handle_out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_bundled_fonts(cx).expect("fonts");
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|cx| PlaygroundView::with_options(options, cx)),
                )
                .expect("open window");
            *handle_out.borrow_mut() = Some(window);
        });
        let window = handle.borrow_mut().take().expect("window");
        let headless = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        (app, window, headless)
    }

    fn preedit_doc(paragraphs: u64) -> DocState {
        let mut doc = DocState::new("preedit", 43).expect("document");
        doc.workspace
            .create_page(HOME_PAGE_ID, "Preedit", 1)
            .expect("page");
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        let mut add = |id, spec, parent| {
            page.add_block(id, spec, parent, None, 1).expect("block");
        };
        add(
            "root",
            BlockSpec::Page {
                title: "Preedit".into(),
            },
            None,
        );
        add("note", BlockSpec::Note { xywh: None }, Some("root"));
        let paragraph = |text: &str| BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        };
        for index in 0..paragraphs {
            page.add_block(
                &format!("p{index}"),
                paragraph("Body text"),
                Some("note"),
                None,
                index + 2,
            )
            .expect("paragraph");
        }
        let columns = ["number", "link", "select", "rich-text"].map(|kind| DatabaseColumnSpec {
            id: kind.into(),
            column_type: kind.into(),
            name: kind.into(),
            data: json!({}),
        });
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: columns.into(),
                views: vec![DatabaseViewSpec {
                    id: "view".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({}),
                }],
                cells: [(
                    "row".into(),
                    [(
                        "rich-text".into(),
                        DatabaseCellSpec::RichText("Cell text".into()),
                    )]
                    .into(),
                )]
                .into(),
            }),
            Some("note"),
            None,
            paragraphs + 2,
        )
        .expect("database");
        page.add_block(
            "row",
            paragraph("Row title"),
            Some("db"),
            None,
            paragraphs + 3,
        )
        .expect("database row");
        page.add_block(
            "table",
            BlockSpec::Table {
                rows: vec![vec!["Table text".into()]],
            },
            Some("note"),
            None,
            paragraphs + 4,
        )
        .expect("table");
        page.stop_capturing().expect("end document setup");
        doc
    }

    fn database_cell(column: &str, text: &str) -> ActiveCellEditor {
        ActiveCellEditor {
            row_id: "row".into(),
            column_id: column.into(),
            col_type: column.into(),
            draft: text.into(),
            error: None,
            select_filter: String::new(),
            calendar_day_index: None,
        }
    }

    #[test]
    fn non_rich_database_preedit_reuses_snapshot_for_120_updates() {
        let (app, window, _) = open_view(PlaygroundOptions::default(), 960, 640);
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    view.set_document(preedit_doc(1_000), cx);
                    let base = view.shared_page_snapshot().expect("base snapshot");
                    assert_eq!(base.block_count(), 1_005);
                    let mut copies = 0;
                    let mut elapsed = Duration::ZERO;
                    for (field, initial, marks) in [
                        ("title", "Tasks", ["任务", "任务表"]),
                        ("column", "number", ["数量", "总数量"]),
                        ("number", "", ["12", "123"]),
                        (
                            "link",
                            "",
                            ["https://example.com", "https://example.com/task"],
                        ),
                        ("select", "", ["开", "开始"]),
                    ] {
                        view.update_database_authoring(
                            "db",
                            |auth| match field {
                                "title" => auth.title_editing = true,
                                "column" => {
                                    auth.column_menu = Some(ColumnMenuState {
                                        column_id: "number".into(),
                                        rename_draft: initial.into(),
                                        type_submenu_open: false,
                                    });
                                }
                                _ => auth.active_cell = Some(database_cell(field, initial)),
                            },
                            cx,
                        );
                        for update in 0..24 {
                            let text = marks[update % marks.len()];
                            view.replace_and_mark_text_in_range(
                                Some(0..initial.len()),
                                text,
                                None,
                                w,
                                cx,
                            );
                            assert!(view.has_inline_preedit(), "{field}");
                            let input = &view
                                .database_input
                                .as_ref()
                                .expect("database input")
                                .anchored
                                .input;
                            assert_eq!(input.display_text(), text, "{field}");
                            let before = INLINE_SNAPSHOT_CLONES.with(Cell::get);
                            let start = ui::clock_now();
                            let shown = view
                                .preedit_snapshot_rc()
                                .unwrap_or_else(|| Rc::clone(&base));
                            elapsed += ui::clock_now().duration_since(start);
                            copies += INLINE_SNAPSHOT_CLONES.with(Cell::get) - before;
                            assert!(Rc::ptr_eq(&base, &shown), "{field}");
                            assert!(Rc::ptr_eq(
                                &base,
                                &view.shared_page_snapshot().expect("base snapshot")
                            ));
                        }
                        assert!(view.finish_inline_targets(
                            InlineTargetEnd::DiscardPreedit,
                            Some(w),
                            Some(cx),
                        ));
                        assert!(!view.has_inline_preedit());
                    }
                    eprintln!(
                        "120 updates: {copies} snapshot copies, {:.6} ms",
                        elapsed.as_secs_f64() * 1_000.0
                    );
                    assert_eq!(copies, 0);
                })
                .expect("check database preedit");
        });
    }

    #[test]
    fn preedit_snapshot_overlays_rich_database_and_table_cells_and_body_text() {
        let (app, window, headless) = open_view(PlaygroundOptions::default(), 960, 640);
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| view.set_document(preedit_doc(1), cx))
                .expect("set document");
        });
        headless.request_frame();
        app.update(|cx| {
            window
                .update(cx, |view, w, cx| {
                    const MARK: &str = "字";
                    let cell_text = |snapshot: &PageSnapshot| {
                        let BlockContent::Database(db) =
                            &snapshot.block("db").expect("database").content
                        else {
                            panic!("expected a database");
                        };
                        let Some(DatabaseCellValue::RichText(cell)) = db.cell("row", "rich-text")
                        else {
                            panic!("expected a rich-text cell");
                        };
                        cell.plain.clone()
                    };
                    for (end, stored) in [
                        (InlineTargetEnd::DiscardPreedit, "Cell text"),
                        (InlineTargetEnd::CommitPreedit, "Cell 字"),
                    ] {
                        view.update_database_authoring(
                            "db",
                            |auth| auth.active_cell = Some(database_cell("rich-text", "Cell text")),
                            cx,
                        );
                        view.replace_and_mark_text_in_range(Some(5..9), MARK, None, w, cx);
                        let base = view.shared_page_snapshot().expect("base snapshot");
                        let shown = view.preedit_snapshot_rc().expect("rich-text preedit");
                        assert!(!Rc::ptr_eq(&base, &shown));
                        assert_eq!(cell_text(&base), "Cell text");
                        assert_eq!(cell_text(&shown), "Cell 字");
                        assert!(view.finish_inline_targets(end, Some(w), Some(cx)));
                        assert!(view.preedit_snapshot_rc().is_none());
                        assert_eq!(cell_text(view.page_snapshot().expect("snapshot")), stored);
                    }
                    view.history(false, w, cx).expect("undo database edit");
                    assert_eq!(
                        cell_text(view.page_snapshot().expect("snapshot")),
                        "Cell text"
                    );
                    view.history(true, w, cx).expect("redo database edit");
                    assert_eq!(
                        cell_text(view.page_snapshot().expect("snapshot")),
                        "Cell 字"
                    );

                    let table = |snapshot: &PageSnapshot| {
                        let BlockContent::Table(table) =
                            &snapshot.block("table").expect("table").content
                        else {
                            panic!("expected a table");
                        };
                        table
                            .cells
                            .iter()
                            .next()
                            .map(|(key, cell)| (key.clone(), cell.text.plain.clone()))
                            .expect("table cell")
                    };
                    let ((row, column), _) = table(view.page_snapshot().expect("snapshot"));
                    view.focus_table_cell("table".into(), row, column, None, w, cx);
                    view.replace_and_mark_text_in_range(Some(6..10), MARK, None, w, cx);
                    let shown = view.preedit_snapshot_rc().expect("table preedit");
                    assert_eq!(table(&shown).1, "Table 字");
                    assert_eq!(
                        table(view.page_snapshot().expect("snapshot")).1,
                        "Table text"
                    );
                    assert!(view.finish_inline_targets(
                        InlineTargetEnd::DiscardPreedit,
                        Some(w),
                        Some(cx)
                    ));

                    view.select_document_range(
                        DocumentSelection::caret(DocPoint::new("p0", 5)),
                        w,
                        cx,
                    );
                    view.replace_and_mark_text_in_range(Some(5..9), MARK, None, w, cx);
                    let shown = view.preedit_snapshot_rc().expect("body preedit");
                    assert_eq!(
                        text_content(shown.block("p0").expect("paragraph")),
                        Some("Body 字")
                    );
                    assert_eq!(view.block_text("p0"), Some("Body text"));
                    view.clear_composition(w, cx);
                    assert!(view.preedit_snapshot_rc().is_none());
                    assert_eq!(view.block_text("p0"), Some("Body text"));
                })
                .expect("check rich cell, table cell, and body preedit");
        });
    }

    /// Run `f` on the showcase page, then on `selection_doc`.
    fn with_view(mut f: impl FnMut(&ui::ApplicationHandle, &WindowHandle<PlaygroundView>)) {
        let (app, window, headless) = open_view(PlaygroundOptions::default(), 960, 640);
        headless.request_frame();
        f(&app, &window);
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| view.set_document(selection_doc(), cx))
                .expect("set document");
        });
        headless.request_frame();
        f(&app, &window);
    }

    #[test]
    fn text_selection_rects_match_measured_page_and_edgeless_boxes_bit_for_bit() {
        // The two shapes where the measured boxes differ from a plausible shortcut: a layout
        // with more source units than the plain text, and a box with a negative width.
        let mut embeds = 0;
        let mut negative_widths = 0;
        with_view(|app, window| {
            app.update(|cx| {
                window
                    .update(cx, |view, _, _| {
                        let layout = view.flow_layout().expect("layout");
                        if let Some(text) = layout.block("embed").and_then(|b| b.body.text.as_ref())
                        {
                            assert_eq!(text.plain_utf16_len, 3);
                            assert_ne!(
                                text.layout.selection_spans(0, 3),
                                text.layout.selection_spans(0, 4),
                                "the embed is a laid-out unit that the plain text leaves out"
                            );
                            embeds += 1;
                        }
                        let points: Vec<Vec<DocPoint>> = layout
                            .blocks
                            .iter()
                            .map(|block| {
                                let len = block.body.plain.encode_utf16().count() as u64;
                                let mut offsets =
                                    vec![0, 1, 2, len / 2, len.saturating_sub(1), len];
                                offsets.retain(|offset| *offset <= len);
                                offsets.sort_unstable();
                                offsets.dedup();
                                offsets
                                    .into_iter()
                                    .map(|offset| DocPoint::new(&block.block_id, offset))
                                    .collect()
                            })
                            .collect();
                        let mut compared = 0;
                        for (index, starts) in points.iter().enumerate() {
                            // Ends in the same block, the next three, and the last one.
                            let ends = points[index..]
                                .iter()
                                .take(4)
                                .chain(points.last())
                                .flatten();
                            for (anchor, focus) in starts
                                .iter()
                                .flat_map(|a| ends.clone().map(move |f| (a, f)))
                            {
                                let sel = DocumentSelection {
                                    anchor: anchor.clone(),
                                    focus: focus.clone(),
                                };
                                let cases = [
                                    (TextSelectionStyle::PAGE, true),
                                    (TextSelectionStyle::EDGELESS, false),
                                ];
                                for (style, mark_empty) in cases {
                                    let rects =
                                        overlays::text_selection_rects(&sel, &layout, style);
                                    assert_eq!(
                                        bits(&rects),
                                        bits(&measured_selection_rects(&sel, &layout, mark_empty)),
                                        "{anchor:?}..{focus:?} with {style:?}"
                                    );
                                    if mark_empty {
                                        negative_widths +=
                                            rects.iter().filter(|rect| rect.w < 0.0).count();
                                    }
                                }
                                compared += 1;
                            }
                        }
                        assert!(compared > 200, "compared {compared} selections");
                    })
                    .expect("compare");
            });
        });
        assert_eq!(embeds, 1, "the page with the embed paragraph was compared");
        assert!(
            negative_widths > 0,
            "no Page box of right-to-left code kept a negative width"
        );
    }

    #[test]
    fn text_selection_geometry_serves_the_toolbar_anchor_from_its_cache_and_follows_its_key() {
        let mut showcase = true;
        with_view(|app, window| {
            if std::mem::take(&mut showcase) {
                return;
            }
            app.update(|cx| {
                window
                    .update(cx, |view, w, cx| {
                        let work = || overlays::selection_geometry_work().text_span_blocks;
                        let layout = view.flow_layout().expect("layout");
                        let range = |from: u64| DocumentSelection {
                            anchor: DocPoint::new("plain", from),
                            focus: DocPoint::new("bidi", 5),
                        };
                        view.select_document_range(range(2), w, cx);
                        let expected = PlaygroundView::selection_rects_for(&range(2), &layout);
                        assert!(expected.len() > 3);

                        // One pass over the three selected blocks fills the cache. The
                        // toolbar anchor then reads the cache.
                        let before = work();
                        let geometry = view.text_selection_geometry(&layout).expect("geometry");
                        assert_eq!(geometry.bounds(), overlays::bounding_rect(&expected));
                        let visible: Vec<FlowRect> = geometry.visible(f32::MIN, f32::MAX).collect();
                        assert_eq!(bits(&visible), bits(&expected));
                        assert_eq!(work(), before + 3);
                        for _ in 0..3 {
                            let format = view.selection_format(&layout).expect("format");
                            assert_eq!(
                                Some(format.anchor_world),
                                overlays::bounding_rect(&expected)
                            );
                            assert!(view.text_selection_geometry(&layout).is_some());
                        }
                        assert_eq!(work(), before + 3);

                        // Each part of the key starts one new pass: the selection (with its
                        // affinity), the document revision, and the layout instance.
                        view.select_document_range(range(3), w, cx);
                        assert!(view.text_selection_geometry(&layout).is_some());
                        assert_eq!(work(), before + 6);
                        let mut upstream = range(3);
                        upstream.focus.caret.affinity = crate::rich_text::WrapAffinity::Upstream;
                        view.editor.selection = Some(upstream.clone());
                        assert!(view.text_selection_geometry(&layout).is_some());
                        assert_eq!(work(), before + 9);
                        view.doc_rev += 1;
                        assert!(view.text_selection_geometry(&layout).is_some());
                        assert_eq!(work(), before + 12);
                        let relaid = Rc::new(FlowLayout {
                            blocks: layout
                                .blocks
                                .iter()
                                .map(|block| crate::block_flow::FlowBlock {
                                    block_id: block.block_id.clone(),
                                    is_title_block: block.is_title_block,
                                    x: block.x + 7.0,
                                    y: block.y,
                                    has_gutter_chevron: block.has_gutter_chevron,
                                    body: Rc::clone(&block.body),
                                })
                                .collect(),
                            width: layout.width,
                            height: layout.height,
                            direction: layout.direction,
                            stats: Default::default(),
                        });
                        let moved = view.text_selection_geometry(&relaid).expect("moved");
                        let moved: Vec<FlowRect> = moved.visible(f32::MIN, f32::MAX).collect();
                        assert_eq!(work(), before + 15);
                        assert_eq!(
                            bits(&moved),
                            bits(&PlaygroundView::selection_rects_for(&upstream, &relaid))
                        );

                        // A caret has no geometry. A reset drops the cache.
                        view.editor.selection =
                            Some(DocumentSelection::caret(DocPoint::new("plain", 1)));
                        assert!(view.text_selection_geometry(&layout).is_none());
                        view.editor.selection = Some(range(2));
                        assert!(view.text_selection_geometry(&layout).is_some());
                        view.overlays.reset();
                        assert!(view.overlays.text_selection_rects_cache.is_none());
                    })
                    .expect("verify");
            });
        });
    }

    #[test]
    fn selection_caches_are_released_on_the_frame_after_their_selection_ends() {
        type Change = fn(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>);
        // What a frame holds: text rectangles, text format, block rectangles, block format.
        const TEXT: [bool; 4] = [true, true, false, false];
        const BLOCKS: [bool; 4] = [false, false, true, true];
        const NOTHING: [bool; 4] = [false; 4];

        // The host draws the caret and the selection, as on iOS. Thus no painting code
        // reads the text selection geometry.
        let mut options = PlaygroundOptions::for_form_factor(crate::FormFactor::Phone);
        options.native_selection_ui = true;
        options.native_suppresses_gpu_caret_and_selection = true;
        let (app, window, headless) = open_view(options, 390, 844);
        app.update(|cx| {
            window
                .update(cx, |view, _, cx| view.set_document(selection_doc(), cx))
                .expect("set document");
        });
        headless.request_frame();
        let held_after = |change: Change| {
            app.update(|cx| window.update(cx, change).expect("change"));
            headless.request_frame();
            app.update(|cx| {
                window
                    .update(cx, |view, _, _| {
                        [
                            view.overlays.text_selection_rects_cache.is_some(),
                            view.overlays.format_cache.is_some(),
                            view.overlays.block_selection_rects_cache.is_some(),
                            view.overlays.block_format_cache.is_some(),
                        ]
                    })
                    .expect("caches")
            })
        };

        let select_text: Change = |view, w, cx| {
            let range = DocumentSelection {
                anchor: DocPoint::new("plain", 0),
                focus: DocPoint::new("wrap", 25),
            };
            view.select_document_range(range, w, cx);
        };
        let steps: [(&str, Change, [bool; 4]); 8] = [
            ("text range", select_text, TEXT),
            (
                "caret",
                |view, w, cx| {
                    let caret = DocumentSelection::caret(DocPoint::new("plain", 1));
                    view.select_document_range(caret, w, cx);
                },
                NOTHING,
            ),
            ("text range", select_text, TEXT),
            (
                "cleared body selection",
                |view, w, cx| view.clear_body_selection(w, cx),
                NOTHING,
            ),
            ("text range", select_text, TEXT),
            (
                "selection field without a value",
                |view, _, cx| {
                    view.editor.selection = None;
                    cx.notify();
                },
                NOTHING,
            ),
            (
                "block selection",
                |view, w, cx| {
                    view.set_block_selection(vec!["plain".into(), "wrap".into()], false, w, cx);
                },
                BLOCKS,
            ),
            (
                "empty block selection",
                |view, w, cx| view.set_block_selection(Vec::new(), false, w, cx),
                NOTHING,
            ),
        ];
        for (step, change, held) in steps {
            assert_eq!(held_after(change), held, "the frame after: {step}");
        }
    }
}
