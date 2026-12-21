//! PlaygroundView glue for the non-focus-stealing `link-popup` / `reference-popup` capsule:
//! desktop 500ms hover + caret tracking, mobile edit-mode single-tap capsule (no accidental jumps),
//! and `Open` / `Edit` / `Alias` / `Copy` / `Card` / `Embed` / `Unlink` actions.

mod actions;
mod memo;

#[cfg(test)]
mod active_note_tests;
#[cfg(test)]
mod desktop_hover_tests;

use blocksuite_editor::clipboard::sanitize::sanitize_url;
use ui::{Bounds, Context, Window, point, px};
use y_octo::{Any, TextDeltaOp, TextInsert};

use crate::{
    FormFactor, PlaygroundMode, PlaygroundView,
    block_flow::{FlowBlock, FlowLayout, FlowTextLayout},
    rich_text::DecorationKind,
};

use super::{
    CONTEXT_TOAST_MS, LINK_HOVER_DELAY_MS, LinkPopupAction, LinkPopupTarget, MarkState,
    OverlayEvent, ReferenceOpenMode, SelectionFormat, SelectionFormatKind, bounding_rect,
    card_embed_kind_for_url, embed_view_kind_for_url, find_parent, open_doc_request_from_reference,
};

pub(crate) use memo::LinkHoverPending;
use memo::{LinkHoverTransition, kept, target_names_decoration};

thread_local! {
    static LINK_HIT_TEXT_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn sanitize_external_url(raw: &str) -> Option<String> {
    let clean = sanitize_url(raw)?;
    if clean.starts_with('#') {
        return None;
    }
    Some(clean)
}

/// Find the contiguous UTF-16 range `[start, end)` and URL of an inline `link` mark at `offset`.
fn link_range_at(
    rich: &blocksuite_playground_doc::read::RichText,
    offset: usize,
) -> Option<(usize, usize, String)> {
    let mut pos = 0usize;
    let mut active_url: Option<String> = None;
    let mut run_start = 0usize;
    let mut run_end = 0usize;
    let mut found: Option<(usize, usize, String)> = None;

    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        let op_url = format.as_ref().and_then(|attrs| match attrs.get("link") {
            Some(Any::String(u)) if !u.is_empty() => Some(u.clone()),
            _ => None,
        });
        if op_url == active_url && active_url.is_some() {
            run_end = pos + len;
        } else {
            if let Some(url) = active_url.take()
                && offset >= run_start
                && offset < run_end
            {
                found = Some((run_start, run_end, url));
                break;
            }
            if let Some(url) = op_url {
                active_url = Some(url);
                run_start = pos;
                run_end = pos + len;
            }
        }
        pos += len;
    }
    if found.is_none()
        && let Some(url) = active_url
        && offset >= run_start
        && offset < run_end
    {
        found = Some((run_start, run_end, url));
    }
    found
}

/// Collect all live UTF-16 sub-ranges inside `[clamp_start, clamp_end)` whose `link`
/// attribute equals `expected_url`.
pub(super) fn matching_link_subranges(
    rich: &blocksuite_playground_doc::read::RichText,
    clamp_start: usize,
    clamp_end: usize,
    expected_url: &str,
) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        let next = pos + len;
        let matches_url = format.as_ref().is_some_and(
            |attrs| matches!(attrs.get("link"), Some(Any::String(u)) if u == expected_url),
        );
        if matches_url {
            let s = pos.max(clamp_start);
            let e = next.min(clamp_end);
            if s < e {
                if let Some(last) = out.last_mut()
                    && last.1 == s
                {
                    last.1 = e;
                } else {
                    out.push((s, e));
                }
            }
        }
        pos = next;
    }
    out
}

/// Find an inline `LinkedPage` reference chip at UTF-16 `offset` (or immediately before caret).
pub(super) fn reference_at(
    rich: &blocksuite_playground_doc::read::RichText,
    offset: usize,
) -> Option<(usize, String)> {
    let mut pos = 0usize;
    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        if let Some(Any::Object(obj)) = format.as_ref().and_then(|a| a.get("reference"))
            && matches!(obj.get("type"), Some(Any::String(t)) if t == "LinkedPage")
            && let Some(Any::String(pid)) = obj.get("pageId")
            && !pid.is_empty()
            && offset >= pos
            && offset < pos + len
        {
            return Some((pos, pid.clone()));
        }
        pos += len;
    }
    None
}

/// Read and clone the live `reference` `Any::Object` at exact `utf16_offset` if its `pageId` matches.
pub(super) fn reference_object_at(
    rich: &blocksuite_playground_doc::read::RichText,
    utf16_offset: usize,
    expected_page_id: &str,
) -> Option<y_octo::AHashMap<String, Any>> {
    let mut pos = 0usize;
    for op in &rich.delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(_) => 1,
        };
        if pos == utf16_offset
            && len == 1
            && let Some(Any::Object(obj)) = format.as_ref().and_then(|a| a.get("reference"))
            && matches!(obj.get("type"), Some(Any::String(t)) if t == "LinkedPage")
            && matches!(obj.get("pageId"), Some(Any::String(pid)) if pid == expected_page_id)
        {
            return Some((**obj).clone());
        }
        pos += len;
    }
    None
}

fn has_block_or_element_params(ref_obj: &y_octo::AHashMap<String, Any>) -> bool {
    let Some(Any::Object(params)) = ref_obj.get("params") else {
        return false;
    };
    let non_empty = |key: &str| match params.get(key) {
        Some(Any::Array(a)) => !a.is_empty(),
        Some(Any::String(s)) => !s.is_empty(),
        _ => false,
    };
    non_empty("blockIds") || non_empty("elementIds")
}

/// Whether `target_id` or one of its ancestors is a table or a database, and whether it or one
/// of its ancestors is an edgeless text or a synced doc, in one walk of the tree.
fn reference_container_flags(
    node: &blocksuite_playground_doc::read::BlockNode,
    target_id: &str,
) -> (bool, bool) {
    fn walk(
        cur: &blocksuite_playground_doc::read::BlockNode,
        target_id: &str,
        (in_table, in_edgeless): (bool, bool),
    ) -> Option<(bool, bool)> {
        let flavour = cur.flavour.as_str();
        let flags = (
            in_table || matches!(flavour, "affine:table" | "affine:database"),
            in_edgeless || matches!(flavour, "affine:edgeless-text" | "affine:embed-synced-doc"),
        );
        if cur.id == target_id {
            return Some(flags);
        }
        cur.children
            .iter()
            .find_map(|child| walk(child, target_id, flags))
    }
    walk(node, target_id, (false, false)).unwrap_or((false, false))
}

impl PlaygroundView {
    /// Show a scheduler-timed transient context toast (2.2s), reusing the single `context_toast`.
    pub fn show_timed_context_toast(&mut self, message: &str, cx: &mut Context<Self>) {
        let generation = self.overlays.show_context_toast(message);
        self.context_toast_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(CONTEXT_TOAST_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.overlays.context_toast_expired(generation) {
                    cx.notify();
                }
            });
        }));
    }

    /// How many times the calling thread read the CRDT text of a block to resolve the link
    /// or the reference under a pointer. Text without one under the pointer adds nothing.
    pub fn link_hit_text_reads() -> u64 {
        LINK_HIT_TEXT_READS.with(std::cell::Cell::get)
    }

    /// Read the text in the coordinate space of the hit layout.
    fn link_hit_text(&self, block_id: &str) -> Option<blocksuite_playground_doc::read::RichText> {
        LINK_HIT_TEXT_READS.with(|reads| reads.set(reads.get() + 1));
        self.popup_layout_text(block_id)
    }

    /// The link or the reference under world `(wx, wy)` in `block`, with the line segment of
    /// its decoration under the pointer. A decoration that names `known` gives it again
    /// without a read of the text. The flag tells whether a new read found a target that names
    /// its decoration, which a later hover may reuse.
    pub(crate) fn link_or_ref_in_block(
        &self,
        block: &FlowBlock,
        wx: f32,
        wy: f32,
        known: Option<&LinkPopupTarget>,
    ) -> Option<(LinkPopupTarget, Option<usize>, bool)> {
        let text = block.body.text.as_ref()?;
        let FlowTextLayout::Rich(rich) = &text.layout else {
            return None;
        };
        let lx = wx - block.x - text.x;
        let ly = wy - block.y - text.y;
        let pt = point(px(lx), px(ly));

        for deco in rich.inline_decorations() {
            if !deco.bounds.contains(&pt) {
                continue;
            }
            let deco_start = deco.source_utf16.start as usize;
            let names = |target: &LinkPopupTarget| {
                target_names_decoration(target, &block.block_id, &deco.kind, deco_start)
            };
            if let Some(target) = known.filter(|target| names(target)) {
                return Some((target.clone(), Some(deco_start), false));
            }
            let target = match &deco.kind {
                DecorationKind::ReferenceChip(r) if !r.page_id.is_empty() => {
                    let doc_text = self.link_hit_text(&block.block_id)?;
                    self.reference_popup_target(&doc_text, &block.block_id, deco_start, &r.page_id)?
                }
                DecorationKind::Link(url) if !url.is_empty() => {
                    let doc_text = self.link_hit_text(&block.block_id)?;
                    let match_link =
                        |o: usize| link_range_at(&doc_text, o).filter(|(_, _, u)| u == url);
                    let (start, end, resolved_url) = match_link(deco_start).or_else(|| {
                        let hit = block.hit_text(wx, wy)?;
                        let o = hit.utf16_offset as usize;
                        match_link(o).or_else(|| o.checked_sub(1).and_then(match_link))
                    })?;
                    LinkPopupTarget::Link {
                        block_id: block.block_id.clone(),
                        start_utf16: start,
                        end_utf16: end,
                        url: resolved_url,
                    }
                }
                _ => continue,
            };
            // A target found from the point under the pointer, because the layout and the text
            // disagree at the start of the decoration, does not name the decoration and is not kept.
            let keep = names(&target);
            return Some((target, Some(deco_start), keep));
        }
        None
    }

    pub(super) fn reference_conversion_flags(
        &self,
        block_id: &str,
        page_id: &str,
        doc_text: &blocksuite_playground_doc::read::RichText,
        utf16_offset: usize,
    ) -> (bool, bool) {
        let (in_table_or_db, in_edgeless_or_synced) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .map_or((false, false), |r| reference_container_flags(r, block_id));
        let can_convert = !in_table_or_db;
        let links_to_node = reference_object_at(doc_text, utf16_offset, page_id)
            .is_some_and(|obj| has_block_or_element_params(&obj));
        let can_embed = can_convert
            && Some(page_id) != self.page_id.as_deref()
            && !in_edgeless_or_synced
            && !links_to_node;
        (can_convert, can_embed)
    }

    pub(super) fn editable_prop_for_block(&self, block_id: &str) -> &'static str {
        if self
            .snapshot
            .as_ref()
            .and_then(|s| s.root.as_ref())
            .is_some_and(|r| r.id == block_id)
        {
            "prop:title"
        } else {
            "prop:text"
        }
    }

    pub(super) fn standalone_link_selection_format(
        &self,
        layout: &FlowLayout,
    ) -> Option<super::SelectionFormat> {
        let block_id = self.overlays.standalone_link_block_id()?;
        let selection = self.editor.selection.as_ref()?;
        if selection.empty()
            || self.editor.composing()
            || selection.anchor.block_id != block_id
            || selection.focus.block_id != block_id
        {
            return None;
        }
        let anchor_world = super::bounding_rect(&self.selection_rects(layout))?;
        let from = selection.anchor.offset().min(selection.focus.offset()) as usize;
        let to = selection.anchor.offset().max(selection.focus.offset()) as usize;
        let marks = self
            .page()
            .and_then(|p| p.read_editable_text(block_id).ok())
            .map(|(text, _)| super::marks_in_range(&text, from, to))
            .unwrap_or_default();
        Some(super::SelectionFormat {
            kind: SelectionFormatKind::Text,
            anchor_world,
            marks,
            align: None,
            selected_text: None,
            link_spans: None,
            page_text: None,
            current_turn_into_id: None,
            can_create_table: false,
        })
    }

    /// Hit-test an inline link or `@reference` chip at screen `(x, y)` for the lightweight capsule.
    pub(crate) fn hit_link_popup_target_at(
        &self,
        x: f32,
        y: f32,
        window: &Window,
    ) -> Option<(LinkPopupTarget, Option<usize>)> {
        let (Some((target, anchor_utf16, _)), _) = self.hover_target_at(x, y, window, None) else {
            return None;
        };
        Some((self.map_target_for_preedit_commit(target)?, anchor_utf16))
    }

    /// Hit-test active Page or Active Note target layout and world `(wx, wy)` at window `(x, y)`.
    fn with_overlay_world_at<R>(
        &self,
        x: f32,
        y: f32,
        window: &Window,
        f: impl FnOnce(&FlowLayout, f32, f32) -> Option<R>,
    ) -> Option<R> {
        let (origin, canvas_size) = self.canvas_rect(window);
        let position = point(px(x), px(y));
        if !Bounds::new(origin, canvas_size).contains(&position) {
            return None;
        }
        let target = self.active_overlay_target_with_bounds()?;
        let (wx, wy) = if let Some(transform) = target.transform {
            self.active_link_note_id()?;
            let (wx, wy) = transform.screen_to_local(x, y);
            if !target.content_bounds?.contains(wx, wy) {
                return None;
            }
            (wx, wy)
        } else {
            let geom = self.current_page_geometry(f32::from(canvas_size.width));
            self.window_to_page_world(position, geom.column_x)
        };
        f(&target.layout, wx, wy)
    }

    pub(super) fn embed_linked_doc_block_id_at(
        &self,
        x: f32,
        y: f32,
        window: &Window,
    ) -> Option<String> {
        self.with_overlay_world_at(x, y, window, |layout, wx, wy| {
            layout
                .blocks
                .iter()
                .find(|b| {
                    b.body.kind == crate::block_flow::FlowKind::EmbedLinkedDoc
                        && b.rect().contains(wx, wy)
                })
                .map(|b| b.block_id.clone())
        })
    }

    fn hover_target_at(
        &self,
        x: f32,
        y: f32,
        window: &Window,
        known: Option<&LinkPopupTarget>,
    ) -> (
        Option<(LinkPopupTarget, Option<usize>, bool)>,
        Option<(String, Option<(String, String)>, std::ops::Range<u64>)>,
    ) {
        self.with_overlay_world_at(x, y, window, |layout, wx, wy| {
            let mut mention = None;
            for block in FlowLayout::blocks_intersecting_y(layout, wy, wy) {
                if !block.rect().contains(wx, wy) {
                    continue;
                }
                if let Some(hit) = self.link_or_ref_in_block(block, wx, wy, known) {
                    return Some((Some(hit), None));
                }
                if mention.is_none() {
                    mention = self.mention_hover_in_block(block, wx, wy);
                }
            }
            mention.map(|m| (None, Some(m)))
        })
        .unwrap_or((None, None))
    }

    fn active_link_note_id(&self) -> Option<&str> {
        let (id, is_note) = self.edgeless.authoring.editing_spatial_block()?;
        is_note.then_some(id)
    }

    /// Sync desktop hover-triggered link/reference popup on pointer move (non-focus-stealing).
    pub(crate) fn sync_link_popup_for_hover(
        &mut self,
        x: f32,
        y: f32,
        pressed: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.form_factor != FormFactor::Desktop {
            return;
        }
        if self.mode == PlaygroundMode::Edgeless && self.active_link_note_id().is_none() {
            let cleared_active = self.edgeless.authoring.active_note_hover.take().is_some();
            if self
                .link_hover_pending
                .take()
                .is_some_and(|s| s.underline.is_some())
                || cleared_active
            {
                cx.notify();
            }
            self.link_hover_timer = None;
            return;
        }
        let key = self.link_read_key();
        let known = self
            .link_hover_pending
            .as_ref()
            .and_then(|state| kept(&state.hover, key.as_ref()));
        // An open text field covers the page as the mask of BlockSuite's `LinkPopup` does.
        let (hit, mention_hover) = if self.overlays.active_text_field().is_none() {
            self.hover_target_at(x, y, window, known)
        } else {
            (None, None)
        };
        self.underline_link(hit.as_ref().map(|(target, ..)| target), mention_hover, cx);
        if pressed {
            return;
        }
        if self.overlays.slash_menu().is_some()
            || self.overlays.linked_doc_menu().is_some()
            || self.overlays.linked_doc_date_picker().is_some()
            || self.overlays.format_toolbar_open()
            || self.overlays.context_menu().is_some()
            || self.overlays.active_text_field().is_some()
        {
            return;
        }
        self.link_hover_state().pointer =
            (window.mouse_position() == point(px(x), px(y))).then_some(window.mouse_position());
        let now_ms = self.now_ms(cx);
        if self.overlays.has_live_or_closing_link_popup(now_ms)
            && let Some((snapshot, layout, transform)) = self.active_overlay_target()
        {
            let scene = self.overlay_scene_with_transform(
                &snapshot,
                &layout,
                window.layout_direction(),
                None,
                transform,
                &self.flow.local_collapsed,
            );
            let (lx, ly) = self.window_to_canvas_local(point(px(x), px(y)));
            let ly = ly + self.topbar_height();
            if self
                .overlays
                .retain_or_reopen_link_popup_on_hover(&scene, lx, ly, now_ms)
            {
                self.link_hover_state().transition = None;
                self.link_hover_timer = None;
                cx.notify();
                return;
            }
        }
        if let Some((target, _, true)) = &hit
            && let Some(key) = key
        {
            self.link_hover_state().hover = Some((key, target.clone()));
        }
        let next = match hit {
            Some((target, ..))
                if self
                    .overlays
                    .link_popup()
                    .is_some_and(|p| p.target == target) =>
            {
                None
            }
            Some((target, anchor_utf16, _)) => {
                Some(LinkHoverTransition::Enter(target, anchor_utf16))
            }
            None if self.overlays.link_popup().is_some_and(|p| p.from_hover) => {
                Some(LinkHoverTransition::Leave)
            }
            None => None,
        };
        // The same transition keeps its timer. A wrapped link moves its anchor to the line
        // segment under the pointer.
        match (&mut self.link_hover_state().transition, &next) {
            (
                Some(LinkHoverTransition::Enter(a, anchor)),
                Some(LinkHoverTransition::Enter(b, next_anchor)),
            ) if a == b => {
                *anchor = *next_anchor;
                return;
            }
            (Some(LinkHoverTransition::Leave), Some(LinkHoverTransition::Leave)) => return,
            _ => {}
        }
        let delay_ms = match &next {
            Some(LinkHoverTransition::Enter(..)) => LINK_HOVER_DELAY_MS,
            Some(LinkHoverTransition::Leave) => super::HOVER_LEAVE_DELAY_MS,
            None => {
                if self.link_hover_state().transition.take().is_some() {
                    self.link_hover_timer = None;
                    cx.notify();
                }
                return;
            }
        };
        let was_watching = self.has_desktop_link_hover_watch();
        self.link_hover_state().transition = next;
        self.schedule_link_hover(delay_ms, cx);
        if !was_watching {
            self.link_hover_state().hitbox.set(None);
            cx.notify();
        }
    }

    /// Underline the Page link under the pointer, as BlockSuite underlines
    /// `affine-link a:hover`, or highlight a hovered inline `@mention` chip.
    fn underline_link(
        &mut self,
        target: Option<&LinkPopupTarget>,
        mention_hover: Option<(String, Option<(String, String)>, std::ops::Range<u64>)>,
        cx: &mut Context<Self>,
    ) {
        let underline = match target {
            Some(LinkPopupTarget::Link {
                block_id,
                start_utf16,
                end_utf16,
                ..
            }) if self.mode == PlaygroundMode::Page => Some((
                block_id.clone(),
                None,
                *start_utf16 as u64..*end_utf16 as u64,
            )),
            _ => mention_hover,
        };
        let active_note_hover = if self.mode == PlaygroundMode::Edgeless
            && self.overlays.active_text_field().is_none()
            && let Some(note_id) = self.active_link_note_id()
        {
            underline.as_ref().map(|(block_id, cell, range)| {
                (
                    note_id.to_owned(),
                    block_id.clone(),
                    cell.clone(),
                    range.clone(),
                )
            })
        } else {
            None
        };
        let current = self
            .link_hover_pending
            .as_ref()
            .and_then(|state| state.underline.as_ref());
        let active_changed = self.edgeless.authoring.active_note_hover != active_note_hover;
        if current != underline.as_ref() || active_changed {
            let was_watching = self.has_desktop_link_hover_watch();
            self.link_hover_state().underline = underline;
            self.edgeless.authoring.active_note_hover = active_note_hover;
            if !was_watching && self.has_desktop_link_hover_watch() {
                self.link_hover_state().hitbox.set(None);
            }
            cx.notify();
        }
    }

    /// Put hovered link/mention range into the paint state.
    pub(crate) fn paint_link_underline(&self, paint: &mut crate::block_flow::PagePaint) {
        if self.overlays.active_text_field().is_some() {
            return;
        }
        if let Some((block_id, table_cell, range)) = self
            .link_hover_pending
            .as_ref()
            .and_then(|state| state.underline.clone())
        {
            let entry = paint.blocks.entry(block_id).or_default();
            if let Some((row_id, col_id)) = table_cell {
                entry.hovered_table_cell = Some((row_id, col_id, range));
            } else {
                entry.hovered_link = Some(range);
            }
        }
    }

    /// Revalidate the open popup before it is painted.
    pub(crate) fn sync_hover_link_popup(&mut self, now_ms: f64) {
        if self.mode == PlaygroundMode::Edgeless && self.active_link_note_id().is_none() {
            self.link_hover_pending = None;
            self.edgeless.authoring.active_note_hover = None;
            self.link_hover_timer = None;
            self.overlays.close_link_popup(now_ms);
            return;
        }
        self.record_popup_preedit();
        self.confirm_link_popup(now_ms);
    }

    /// Sync the caret popup when a collapsed caret lands on a link or chip.
    pub(crate) fn sync_link_popup_for_caret(&mut self, layout: &FlowLayout, now_ms: f64) {
        if self.mode != PlaygroundMode::Page {
            return;
        }
        self.record_popup_preedit();
        self.confirm_link_popup(now_ms);
        let page_rev = self.page().map_or(0, |p| p.revision());
        let Some(sel) = self.editor.selection.as_ref().filter(|s| s.empty()) else {
            self.last_link_popup_caret = None;
            if self.overlays.link_popup().is_some_and(|p| !p.from_hover) {
                self.overlays.close_link_popup(now_ms);
            }
            return;
        };
        let caret_key = (sel.focus.clone(), page_rev);
        if self.last_link_popup_caret.as_ref() == Some(&caret_key) {
            return;
        }
        self.last_link_popup_caret = Some(caret_key);
        let block_id = &sel.focus.block_id;
        let offset = sel.focus.offset() as usize;
        let Some(block) = layout.block(block_id) else {
            return;
        };
        let may_have_links_or_refs = block.body.text.as_ref().is_some_and(|t| match &t.layout {
            FlowTextLayout::Rich(r) => !r.inline_decorations().is_empty(),
            FlowTextLayout::Plain(_) => true,
        });
        if !may_have_links_or_refs {
            if self.overlays.link_popup().is_some_and(|p| !p.from_hover) {
                self.overlays.close_link_popup(now_ms);
            }
            return;
        }
        let Some(page) = self.page() else {
            return;
        };
        let Ok((doc_text, _)) = page.read_editable_text(block_id) else {
            return;
        };
        if block.caret_rect(sel.focus.caret).is_none() {
            return;
        }
        let auto_open = !self.is_touch_host();
        if let Some((ref_off, page_id)) = reference_at(&doc_text, offset).or_else(|| {
            offset
                .checked_sub(1)
                .and_then(|o| reference_at(&doc_text, o))
        }) {
            if auto_open {
                let title = self.resolve_ref_title(
                    &page_id,
                    &memo::reference_override(&doc_text, ref_off, &page_id),
                );
                let (can_convert, can_embed) =
                    self.reference_conversion_flags(block_id, &page_id, &doc_text, ref_off);
                self.overlays.open_link_popup(
                    LinkPopupTarget::Reference {
                        block_id: block_id.clone(),
                        utf16_offset: ref_off,
                        page_id,
                        title,
                        can_convert,
                        can_embed,
                    },
                    Some(ref_off),
                    false,
                    now_ms,
                );
            }
        } else if let Some((start, end, url)) = link_range_at(&doc_text, offset) {
            if auto_open {
                self.overlays.open_link_popup(
                    LinkPopupTarget::Link {
                        block_id: block_id.clone(),
                        start_utf16: start,
                        end_utf16: end,
                        url,
                    },
                    Some(offset),
                    false,
                    now_ms,
                );
            }
        } else if self.overlays.link_popup().is_some_and(|p| !p.from_hover) {
            self.overlays.close_link_popup(now_ms);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use y_octo::{Any, TextAttributes};

    use crate::{
        FormFactor, HOME_PAGE_ID, PlaygroundTheme, PlaygroundView, TOPBAR_HEIGHT,
        block_flow::FlowRect,
        editor_session::DocPoint,
        overlays::{
            HOVER_LEAVE_DELAY_MS, LINK_HOVER_DELAY_MS, LinkPopupAction, LinkPopupTarget,
            OVERLAY_MOTION_MS, OverlayEvent,
        },
        room_client::DocState,
    };

    use super::super::tests::{Session, open};
    use super::{LinkHoverTransition, matching_link_subranges};

    const URL: &str = "https://same.example/";
    const WRAPPED: &str = "https://wrapped.example/";

    fn paragraph(page: &mut PageDocSession, id: &str, text: &str, clock: u64) {
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        };
        page.add_block(id, spec, Some("n"), None, clock).unwrap();
    }

    fn mark(page: &mut PageDocSession, id: &str, (at, len): (u64, u64), key: &str, value: Any) {
        let attrs = TextAttributes::from([(key.to_string(), value)]);
        page.format_text(id, "prop:text", at, len, attrs, 9)
            .unwrap();
    }

    /// `p-two`: two links to one URL. `p-emoji`: a link after a surrogate pair. `p-wrap`: one
    /// link over several lines. `p-ref`: a reference to the page `target`.
    pub(super) fn link_document() -> (DocState, u64) {
        let mut state = DocState::new("link-hover-reuse", 94).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        state.workspace.create_page("target", "Target", 2).unwrap();
        let wrapped = "word ".repeat(60);
        let wrapped_len = wrapped.len() as u64;
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            let root = BlockSpec::Page {
                title: "Page".into(),
            };
            page.add_block("page-root", root, None, None, 3).unwrap();
            let note = BlockSpec::Note {
                xywh: Some("[0,0,800,600]".into()),
            };
            page.add_block("n", note, Some("page-root"), None, 4)
                .unwrap();
            paragraph(page, "p-two", "A link1 and link2 end", 5);
            paragraph(page, "p-emoji", "\u{1F600} emoji link", 6);
            paragraph(page, "p-wrap", &wrapped, 7);
            paragraph(page, "p-ref", "See  here", 8);
            for (id, range, url) in [
                ("p-two", (2, 5), URL),
                ("p-two", (12, 5), URL),
                ("p-emoji", (9, 4), URL),
                ("p-wrap", (0, wrapped_len), WRAPPED),
            ] {
                mark(page, id, range, "link", Any::String(url.into()));
            }
            let mut reference = y_octo::AHashMap::default();
            reference.insert("type".to_string(), Any::String("LinkedPage".into()));
            reference.insert("pageId".to_string(), Any::String("target".into()));
            mark(
                page,
                "p-ref",
                (4, 1),
                "reference",
                Any::Object(Box::new(reference)),
            );
        }
        (state, wrapped_len)
    }

    #[test]
    fn hovering_a_page_link_underlines_it_on_desktop_only() {
        let underline = |session: &Session| {
            session.view(|v, _| {
                let mut paint = crate::block_flow::PagePaint::default();
                v.paint_link_underline(&mut paint);
                paint
                    .blocks
                    .get("p-two")
                    .and_then(|block| block.hovered_link.clone())
            })
        };
        for (form_factor, underlined) in
            [(FormFactor::Desktop, Some(2..7)), (FormFactor::Phone, None)]
        {
            let (session, _) = open_links();
            session.view(|v, _| v.form_factor = form_factor);
            let (x, y) = screen_point(&session, "p-two", 4);
            session.pointer(x, y, false);
            assert_eq!(underline(&session), underlined, "{form_factor:?}");
            // The underline goes with the pointer, before the popup delay ends.
            let (x, y) = screen_point(&session, "p-two", 9);
            session.pointer(x, y, false);
            assert_eq!(underline(&session), None, "{form_factor:?}");
        }
    }

    pub(super) fn open_links() -> (Session, u64) {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let (state, wrapped_len) = link_document();
        session.view(|v, cx| v.set_document(state, cx));
        let _ = session.settle();
        (session, wrapped_len)
    }

    /// The caret box of `offset` in `block`, in world coordinates.
    fn caret_world(session: &Session, block: &str, offset: u64) -> FlowRect {
        session.view(|v, _| {
            v.flow_layout()
                .unwrap()
                .block(block)
                .unwrap()
                .caret_rect(DocPoint::new(block, offset).caret)
                .unwrap()
        })
    }

    pub(super) fn screen_point(session: &Session, block: &str, offset: u64) -> (f32, f32) {
        let caret = caret_world(session, block, offset);
        let column_x = session.view(|v, _| v.current_page_geometry(1280.0).column_x);
        (
            column_x + caret.x + 2.0,
            TOPBAR_HEIGHT + caret.y + caret.h * 0.5,
        )
    }

    fn advance(session: &Session, ms: f64) {
        session
            .platform
            .advance_clock(Duration::from_millis(ms as u64));
        session.platform.run_until_parked();
    }

    /// Move the pointer over `offset` in `block`. Gives the target and the anchor that wait to
    /// open, and how many times the move read the text.
    fn hover(
        session: &Session,
        block: &str,
        offset: u64,
    ) -> (Option<(LinkPopupTarget, FlowRect)>, u64) {
        let (x, y) = screen_point(session, block, offset);
        let before = PlaygroundView::link_hit_text_reads();
        session.pointer(x, y, false);
        let reads = PlaygroundView::link_hit_text_reads() - before;
        let pending = session.view(|v, _| {
            let layout = v.flow_layout()?;
            match v.link_hover_pending.as_ref()?.transition.as_ref()? {
                LinkHoverTransition::Enter(target, anchor_utf16) => {
                    let anchor = crate::overlays::live_link_popup_anchor_world(
                        &layout,
                        target,
                        *anchor_utf16,
                    )?;
                    Some((target.clone(), anchor))
                }
                LinkHoverTransition::Leave => None,
            }
        });
        (pending, reads)
    }

    fn link(block: &str, start_utf16: usize, end_utf16: usize, url: &str) -> LinkPopupTarget {
        LinkPopupTarget::Link {
            block_id: block.into(),
            start_utf16,
            end_utf16,
            url: url.into(),
        }
    }

    fn reference(title: &str) -> LinkPopupTarget {
        LinkPopupTarget::Reference {
            block_id: "p-ref".into(),
            utf16_offset: 4,
            page_id: "target".into(),
            title: title.into(),
            can_convert: true,
            can_embed: true,
        }
    }

    #[test]
    fn hover_reuses_link_and_reference_targets_until_text_or_titles_change() {
        let (session, wrapped_len) = open_links();
        let wrapped = link("p-wrap", 0, wrapped_len as usize, WRAPPED);
        let append_text = |v: &mut PlaygroundView| {
            let page = v.state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            page.insert_text("p-ref", "prop:text", 9, "!", 20).unwrap();
            v.refresh_document();
        };
        let rename_target = |v: &mut PlaygroundView| {
            v.state
                .workspace
                .set_page_title("target", "Renamed")
                .unwrap();
            v.refresh_document();
        };
        type Edit<'a> = Option<&'a dyn Fn(&mut PlaygroundView)>;
        let rows: [(&str, Edit, &str, u64, u64, LinkPopupTarget); 11] = [
            ("first hover", None, "p-two", 3, 1, link("p-two", 2, 7, URL)),
            ("same link", None, "p-two", 5, 0, link("p-two", 2, 7, URL)),
            (
                "second link, same URL",
                None,
                "p-two",
                14,
                1,
                link("p-two", 12, 17, URL),
            ),
            (
                "link after an emoji",
                None,
                "p-emoji",
                10,
                1,
                link("p-emoji", 9, 13, URL),
            ),
            (
                "first line of a wrapped link",
                None,
                "p-wrap",
                2,
                1,
                wrapped.clone(),
            ),
            (
                "last line of the same link",
                None,
                "p-wrap",
                wrapped_len - 3,
                0,
                wrapped,
            ),
            ("reference", None, "p-ref", 4, 1, reference("Target")),
            ("same reference", None, "p-ref", 4, 0, reference("Target")),
            (
                "after a text edit",
                Some(&append_text),
                "p-ref",
                4,
                1,
                reference("Target"),
            ),
            (
                "after a target rename",
                Some(&rename_target),
                "p-ref",
                4,
                1,
                reference("Renamed"),
            ),
            (
                "same reference again",
                None,
                "p-ref",
                4,
                0,
                reference("Renamed"),
            ),
        ];
        for (name, edit, block, offset, reads, expected) in rows {
            if let Some(edit) = edit {
                session.view(|v, _| edit(v));
                session.frame();
            }
            let (pending, read) = hover(&session, block, offset);
            assert_eq!(pending.map(|(t, _)| t), Some(expected), "{name}: target");
            assert_eq!(read, reads, "{name}: text reads");
        }
    }

    /// Pages `m` and `z` hold the same paragraph `p` with a link to `URL` over `0..m_len` and
    /// `0..z_len`. Both pages take the same edits, so their revisions match.
    fn same_shape_pages(name: &str, m_len: u64, z_len: u64) -> DocState {
        let mut state = DocState::new(name, 95).unwrap();
        for (id, len) in [("m", m_len), ("z", z_len)] {
            state.workspace.create_page(id, "Same", 1).unwrap();
            let page = state.workspace.page_mut(id).unwrap();
            let root = BlockSpec::Page {
                title: "Same".into(),
            };
            page.add_block("page-root", root, None, None, 2).unwrap();
            let note = BlockSpec::Note { xywh: None };
            page.add_block("n", note, Some("page-root"), None, 3)
                .unwrap();
            paragraph(page, "p", "abcdefghij", 4);
            mark(page, "p", (0, len), "link", Any::String(URL.into()));
        }
        state
    }

    #[test]
    fn hover_targets_stay_in_their_page_document_and_view() {
        let shown = |session: &Session, state: Option<DocState>, page: &str| {
            session.view(|v, cx| {
                if let Some(state) = state {
                    v.set_document(state, cx);
                }
                v.set_active_page_id(page, cx);
            });
            session.frame();
        };
        let first = open(1280, 800, PlaygroundTheme::Light);
        let second = open(1280, 800, PlaygroundTheme::Light);
        let revisions =
            |state: &DocState| ["m", "z"].map(|id| state.workspace.page(id).unwrap().revision());
        let state = same_shape_pages("link-memo-a", 9, 3);
        let [m_rev, z_rev] = revisions(&state);
        assert_eq!(m_rev, z_rev, "both pages are at the same revision");
        shown(&first, Some(state), "z");
        type Step<'a> = (
            &'a str,
            &'a Session,
            Option<(Option<DocState>, &'a str)>,
            usize,
            u64,
        );
        let run = |steps: Vec<Step>| {
            for (name, session, switch, end, reads) in steps {
                if let Some((state, page)) = switch {
                    if state.is_none() {
                        session.view(|v, _| {
                            v.state.workspace.ensure_page("a").unwrap();
                            v.refresh_document();
                        });
                    }
                    shown(session, state, page);
                }
                let (pending, read) = hover(session, "p", 1);
                assert_eq!(
                    pending.map(|(t, _)| t),
                    Some(link("p", 0, end, URL)),
                    "{name}: target"
                );
                assert_eq!(read, reads, "{name}: text reads");
            }
        };
        run(vec![
            ("page z", &first, None, 3, 1),
            ("page z again", &first, None, 3, 0),
            ("page m after a new page", &first, Some((None, "m")), 9, 1),
        ]);
        advance(&first, LINK_HOVER_DELAY_MS + 10.0);
        first.overlay(OverlayEvent::LinkPopupAction(LinkPopupAction::Unlink));
        let left = first.view(|v, _| {
            let (text, _) = v.page().unwrap().read_editable_text("p").unwrap();
            matching_link_subranges(&text, 0, 10, URL)
        });
        assert_eq!(left, [], "unlink removes the whole link of page m");
        run(vec![
            (
                "page m of another document",
                &first,
                Some((Some(same_shape_pages("link-memo-b", 6, 3)), "m")),
                6,
                1,
            ),
            (
                "another view",
                &second,
                Some((Some(same_shape_pages("link-memo-a", 4, 3)), "m")),
                4,
                1,
            ),
            ("first view again", &first, None, 6, 0),
        ]);
    }

    #[test]
    fn open_reference_popup_takes_the_new_title_of_its_page() {
        let (session, _) = open_links();
        hover(&session, "p-ref", 4);
        advance(&session, LINK_HOVER_DELAY_MS + 10.0);
        let popup_target =
            || session.view(|v, _| v.overlays.link_popup().map(|p| p.target.clone()));
        assert_eq!(popup_target(), Some(reference("Target")));
        session.view(|v, _| {
            v.state
                .workspace
                .set_page_title("target", "Renamed")
                .unwrap();
            v.refresh_document();
        });
        session.frame();
        assert_eq!(popup_target(), Some(reference("Renamed")));
    }

    #[test]
    fn wrapped_link_popup_opens_at_the_line_under_the_pointer() {
        let (session, wrapped_len) = open_links();
        let first_line = caret_world(&session, "p-wrap", 2);
        let second_line = (3..wrapped_len)
            .find(|&o| caret_world(&session, "p-wrap", o).y > first_line.y)
            .unwrap();
        let line_y = caret_world(&session, "p-wrap", second_line + 1);
        let (first, _) = hover(&session, "p-wrap", 2);
        let first_anchor = first.unwrap().1;
        advance(&session, 200.0);
        let (second, _) = hover(&session, "p-wrap", second_line + 1);
        let anchor = second.unwrap().1;
        assert!(
            anchor.y > first_anchor.y,
            "the pending anchor follows the pointer"
        );
        // The timer of the first move still runs: the popup opens one delay after it.
        advance(&session, LINK_HOVER_DELAY_MS - 190.0);
        let opened = session.view(|v, _| {
            let layout = v.flow_layout()?;
            let p = v.overlays.link_popup()?;
            crate::overlays::live_link_popup_anchor_world(&layout, &p.target, p.anchor_utf16)
        });
        assert_eq!(opened, Some(anchor));
        let mid = line_y.y + line_y.h * 0.5;
        assert!((anchor.y..anchor.y + anchor.h).contains(&mid));
    }

    #[test]
    fn hover_popup_returns_from_its_bridge_until_its_fade_ends() {
        let (session, _) = open_links();
        let (hx, hy) = screen_point(&session, "p-emoji", 10);
        let advance = |ms: f64| advance(&session, ms);
        let popup_open = || session.view(|v, _| v.overlays.link_popup().is_some());
        session.pointer(hx, hy, false);
        advance(LINK_HOVER_DELAY_MS + 10.0);
        assert!(popup_open(), "the hover popup opens after the enter delay");
        for (away_ms, open) in [
            (HOVER_LEAVE_DELAY_MS - 1.0, true),
            (HOVER_LEAVE_DELAY_MS + OVERLAY_MOTION_MS * 0.5, true),
            (HOVER_LEAVE_DELAY_MS + OVERLAY_MOTION_MS + 50.0, false),
        ] {
            session.pointer(1200.0, 700.0, false);
            advance(away_ms);
            session.pointer(hx, hy, false);
            assert_eq!(popup_open(), open, "back on the link after {away_ms} ms");
            session.frame();
        }
    }
}
