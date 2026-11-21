//! What the desktop link hover of one view keeps between pointer moves and frames: the
//! transition that waits for its delay and the targets read from the text.

use std::{
    cell::Cell,
    ops::Range,
    rc::{Rc, Weak},
};

use blocksuite_editor::{i18n::Key, overlays::LinkPopupState};
use blocksuite_playground_doc::{read::RichText, session::split_delta};
use ui::{HitboxId, Pixels, Point, point, px};
use y_octo::{Any, TextDeltaOp, TextInsert};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowBlock, FlowLayout, FlowTextLayout},
    directory::EditorDocId,
    editor_session::{DocPoint, RangeBlocks},
    rich_text::{DecorationKind, TextBiIndex},
};

use super::{LinkPopupTarget, matching_link_subranges, reference_object_at};

/// Desktop hover transition of the link popup that waits for its delay.
pub(super) enum LinkHoverTransition {
    /// The pointer rests on a link or reference: open the popup at the line segment under the
    /// pointer after the enter delay.
    Enter(LinkPopupTarget, Option<usize>),
    /// The pointer left the link and the popup: close the popup after the leave delay.
    Leave,
}

/// The desktop link hover state of one view. The view drops it with itself, so two views
/// never share a target.
#[derive(Default)]
pub(crate) struct LinkHoverPending {
    pub(super) transition: Option<LinkHoverTransition>,
    pub(super) pointer: Option<Point<Pixels>>,
    pub(super) hitbox: Rc<Cell<Option<HitboxId>>>,
    /// The last target found under the pointer from the start of its decoration.
    pub(super) hover: Option<(LinkReadKey, LinkPopupTarget)>,
    /// The block, optional table cell `(row_id, column_id)`, and UTF-16 range under the pointer.
    pub(super) underline: Option<(String, Option<(String, String)>, Range<u64>)>,
    /// The last open popup target that the text confirmed.
    confirmed: Option<(LinkReadKey, LinkPopupTarget)>,
    confirmed_page_title: Option<String>,
    painted_preedit: Option<PaintedPreedit>,
}

#[derive(Clone)]
pub(super) struct PopupPreedit {
    start: DocPoint,
    end: DocPoint,
    text: String,
}

impl PopupPreedit {
    /// The block and the range in the document of a range in the text painted with this
    /// composition. `None` when the range touches the composed text.
    pub(super) fn document_range(
        &self,
        block_id: &str,
        range: Range<usize>,
    ) -> Option<(String, Range<usize>)> {
        let start = self.start.offset() as usize;
        if block_id != self.start.block_id || range.end <= start {
            return Some((block_id.to_owned(), range));
        }
        let composed_end = start + self.text.encode_utf16().count();
        let moved = |at: usize| Some(self.end.offset() as usize + at.checked_sub(composed_end)?);
        Some((
            self.end.block_id.clone(),
            moved(range.start)?..moved(range.end)?,
        ))
    }
}

struct PaintedPreedit {
    doc_rev: u64,
    doc_epoch: u64,
    page_rev: u64,
    nonce: u64,
    layout: Weak<FlowLayout>,
    composition: PopupPreedit,
}

/// The text a link popup target was read from: one page of one loaded document at one
/// revision, read against one set of page titles and one read-only state.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct LinkReadKey {
    page_id: String,
    doc_epoch: u64,
    doc_rev: u64,
    page_rev: u64,
    env_rev: u64,
    readonly: bool,
    composed: bool,
    painted_preedit_rev: Option<u64>,
}

/// The target of `slot` when it was read at `key`.
pub(super) fn kept<'a>(
    slot: &'a Option<(LinkReadKey, LinkPopupTarget)>,
    key: Option<&LinkReadKey>,
) -> Option<&'a LinkPopupTarget> {
    slot.as_ref()
        .filter(|(at, _)| Some(at) == key)
        .map(|(_, target)| target)
}

/// Whether `target` is what the text gives for a decoration of `kind` that starts at
/// `deco_start`: the link run that holds the start, or the reference that starts there.
pub(super) fn target_names_decoration(
    target: &LinkPopupTarget,
    block_id: &str,
    kind: &DecorationKind,
    deco_start: usize,
) -> bool {
    target.block_id() == block_id
        && match (target, kind) {
            (
                LinkPopupTarget::Link {
                    start_utf16,
                    end_utf16,
                    url,
                    ..
                },
                DecorationKind::Link(u),
            ) => url == u && (*start_utf16..*end_utf16).contains(&deco_start),
            (
                LinkPopupTarget::Reference {
                    utf16_offset,
                    page_id,
                    ..
                },
                DecorationKind::ReferenceChip(r),
            ) => *page_id == r.page_id && *utf16_offset == deco_start,
            _ => false,
        }
}

pub(super) fn reference_override(reference: &y_octo::AHashMap<String, Any>) -> String {
    match reference.get("title") {
        Some(Any::String(title)) => title.clone(),
        _ => match reference.get("params") {
            Some(Any::Object(params)) => match params.get("title") {
                Some(Any::String(title)) => title.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        },
    }
}

impl PlaygroundView {
    pub(super) fn record_popup_preedit(&mut self) {
        if self.mode == PlaygroundMode::Page
            && self.editor.composing()
            && !self.layout_has_active_preedit()
        {
            return;
        }
        let Some(layout) = self.flow_layout().filter(|_| self.editor.composing()) else {
            if let Some(state) = self.link_hover_pending.as_mut() {
                state.painted_preedit = None;
            }
            return;
        };
        let nonce = self.editor.preedit_nonce();
        if self
            .cached_popup_preedit()
            .is_some_and(|old| old.doc_rev == self.doc_rev && old.nonce == nonce)
        {
            return;
        }
        let (Some(composition), Some(page)) = (self.popup_preedit(), self.page()) else {
            return;
        };
        let painted = PaintedPreedit {
            doc_rev: self.doc_rev,
            doc_epoch: self.doc_epoch,
            page_rev: page.revision(),
            nonce,
            layout: Rc::downgrade(&layout),
            composition,
        };
        self.link_hover_state().painted_preedit = Some(painted);
    }

    fn cached_popup_preedit(&self) -> Option<&PaintedPreedit> {
        let painted = self.link_hover_pending.as_ref()?.painted_preedit.as_ref()?;
        if painted.doc_epoch != self.doc_epoch || painted.page_rev != self.page()?.revision() {
            return None;
        }
        let layout = self.flow_layout()?;
        (painted.layout.as_ptr() == Rc::as_ptr(&layout)).then_some(painted)
    }

    fn layout_has_active_preedit(&self) -> bool {
        self.editor.preedit.is_some()
            && match self.mode {
                // Each mark advances `doc_rev`. A layout of the current revision that shows
                // a preedit shows the current composition.
                PlaygroundMode::Page => {
                    self.layout
                        .as_ref()
                        .is_some_and(|(key, _)| key.doc_rev == self.doc_rev)
                        && self.shown_preedit != crate::editor_session::ShownPreedit::None
                }
                PlaygroundMode::Edgeless => self.cached_popup_preedit().is_some_and(|painted| {
                    painted.doc_rev == self.doc_rev && painted.nonce == self.editor.preedit_nonce()
                }),
            }
    }

    // Resolve the same relative selection and direction as the body IME.
    fn popup_preedit(&self) -> Option<PopupPreedit> {
        let pre = self.editor.preedit.as_ref()?;
        let selection = self
            .page()?
            .resolve_selection_snapshot(&pre.replacement)
            .ok()??;
        let (start, end) = if pre.backward {
            (selection.focus, selection.anchor)
        } else {
            (selection.anchor, selection.focus)
        };
        Some(PopupPreedit {
            start: DocPoint::new(start.0, start.1),
            end: DocPoint::new(end.0, end.1),
            text: pre.text.clone(),
        })
    }

    /// The composition that the last frame painted, which the offsets of a hover target count.
    pub(super) fn painted_composition(&self) -> Option<PopupPreedit> {
        if self.layout_has_active_preedit() {
            return self.popup_preedit();
        }
        Some(self.cached_popup_preedit()?.composition.clone())
    }

    pub(super) fn popup_layout_text(&self, block_id: &str) -> Option<RichText> {
        self.composed_block_rich_text(block_id, self.painted_composition().as_ref())
    }

    fn composed_block_rich_text(
        &self,
        block_id: &str,
        composition: Option<&PopupPreedit>,
    ) -> Option<RichText> {
        let page = self.page()?;
        if let Some(PopupPreedit { start, end, text }) = composition {
            if block_id == start.block_id {
                let left = page.read_editable_rich_text(&start.block_id).ok()?;
                let right = if end.block_id == start.block_id {
                    None
                } else {
                    Some(page.read_editable_rich_text(&end.block_id).ok()?)
                };
                let right = right.as_ref().unwrap_or(&left);
                let (mut delta, _) = split_delta(&left.delta, start.offset()).ok()?;
                let (_, suffix) = split_delta(&right.delta, end.offset()).ok()?;
                let a = TextBiIndex::new(&left.plain).utf16_to_utf8_clamped(start.offset());
                let b = TextBiIndex::new(&right.plain).utf16_to_utf8_clamped(end.offset());
                let plain = format!("{}{}{}", &left.plain[..a], text, &right.plain[b..]);
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(text.clone()),
                    format: None,
                });
                delta.extend(suffix);
                return Some(RichText { delta, plain });
            }
            if block_id == end.block_id {
                return None;
            }
        }
        page.read_editable_rich_text(block_id).ok()
    }

    /// The block and the range of a document range in the text painted with `composition`,
    /// without the ends that the composition replaces. `None` when it replaces all of the range.
    fn painted_range(
        &self,
        composition: &PopupPreedit,
        block_id: String,
        range: Range<usize>,
    ) -> Option<(String, Range<usize>)> {
        let PopupPreedit { start, end, text } = composition;
        let (in_start, in_end) = (block_id == start.block_id, block_id == end.block_id);
        if in_start || in_end {
            let (start_offset, end_offset) = (start.offset() as usize, end.offset() as usize);
            let composed_end = start_offset + text.encode_utf16().count();
            let from = if in_start && range.start < start_offset {
                range.start
            } else {
                composed_end + range.start.saturating_sub(end_offset)
            };
            let to = if in_end && range.end > end_offset {
                composed_end + range.end - end_offset
            } else {
                range.end.min(start_offset)
            };
            return (from < to).then(|| (start.block_id.clone(), from..to));
        }
        let replaced = start.block_id != end.block_id
            && RangeBlocks::between_in_scope(
                self.page_snapshot()?,
                &self.active_content_scope(),
                &start.block_id,
                &end.block_id,
            )?
            .intermediate
            .contains(&block_id);
        (!replaced).then_some((block_id, range))
    }

    pub(crate) fn map_target_for_preedit_commit(
        &self,
        mut target: LinkPopupTarget,
    ) -> Option<LinkPopupTarget> {
        if self.layout_has_active_preedit() {
            return Some(target);
        }
        let current = self.popup_preedit();
        let prior = self.cached_popup_preedit();
        if current.is_none() && prior.is_none() {
            return Some(target);
        }
        let (block_id, range) = (target.block_id(), target.utf16_range());
        // An earlier IME update may still be on screen. First recover its document offsets.
        let (block_id, range) = match prior {
            Some(prior) => prior.composition.document_range(block_id, range)?,
            None => (block_id.to_owned(), range),
        };
        let (block_id, range) = match &current {
            Some(composition) => self.painted_range(composition, block_id, range)?,
            None => (block_id, range),
        };
        target.move_to(block_id, range);
        self.validate_popup_target(
            &target,
            &self.composed_block_rich_text(target.block_id(), current.as_ref())?,
        )
    }

    pub(super) fn reference_popup_target(
        &self,
        text: &RichText,
        block_id: &str,
        offset: usize,
        page_id: &str,
    ) -> Option<LinkPopupTarget> {
        let ref_obj = reference_object_at(text, offset, page_id)?;
        let title = self.resolve_ref_title(page_id, &reference_override(&ref_obj));
        let (can_convert, can_embed) = self.reference_conversion_flags(block_id, page_id, &ref_obj);
        Some(LinkPopupTarget::Reference {
            block_id: block_id.to_owned(),
            utf16_offset: offset,
            page_id: page_id.to_owned(),
            title,
            can_convert,
            can_embed,
        })
    }

    pub(super) fn link_popup_readonly(&self) -> bool {
        self.page_readonly || (self.mode == PlaygroundMode::Edgeless && self.edgeless_readonly)
    }

    pub(super) fn link_read_key(&self) -> Option<LinkReadKey> {
        let page = self.page()?;
        Some(LinkReadKey {
            page_id: self.page_id.clone()?,
            doc_epoch: self.doc_epoch,
            doc_rev: self.doc_rev,
            page_rev: page.revision(),
            env_rev: self.env_rev,
            readonly: self.link_popup_readonly(),
            composed: self.layout_has_active_preedit(),
            painted_preedit_rev: self.cached_popup_preedit().map(|painted| painted.doc_rev),
        })
    }

    pub(super) fn link_hover_state(&mut self) -> &mut LinkHoverPending {
        self.link_hover_pending.get_or_insert_default()
    }

    fn reference_page_title(&self, page_id: &str) -> Option<String> {
        let preview = self
            .doc_directory()
            .doc_preview(&EditorDocId::from(page_id));
        if let Some(preview) = preview {
            return (!preview.title.is_empty()).then_some(preview.title);
        }
        self.page_titles
            .get(page_id)
            .filter(|t| !t.is_empty())
            .cloned()
    }

    pub(crate) fn resolve_ref_title(&self, page_id: &str, fallback: &str) -> String {
        self.reference_page_title(page_id).unwrap_or_else(|| {
            if fallback.is_empty() {
                Key::EditorCommonUntitled.t(self.locale)
            } else {
                fallback
            }
            .to_owned()
        })
    }

    /// Move the open popup with its anchor when the text or a title changes, or close it when
    /// its target is gone.
    pub(super) fn confirm_link_popup(&mut self, now_ms: f64) {
        let Some(popup) = self.overlays.link_popup() else {
            return;
        };
        let target = &popup.target;
        // The host can update its shared directory without editing this document.
        let page_title = match target {
            LinkPopupTarget::Reference { page_id, .. } => self.reference_page_title(page_id),
            _ => None,
        };
        let key = self.link_read_key();
        let confirmed = self.link_hover_pending.as_ref().is_some_and(|state| {
            state.confirmed_page_title == page_title
                && kept(&state.confirmed, key.as_ref()) == Some(target)
        });
        if confirmed {
            return;
        }
        let Some(current) = self.current_link_popup_target(popup) else {
            self.overlays.close_link_popup(now_ms);
            return;
        };
        let refresh_hover = self
            .link_hover_pending
            .as_ref()
            .and_then(|state| state.hover.as_ref())
            .is_some_and(|(_, hover)| hover == target);
        if let Some(popup) = self.overlays.link_popup_mut() {
            let (old, new) = (popup.target.utf16_range(), current.utf16_range());
            popup.anchor_utf16 = popup
                .anchor_utf16
                .map(|at| new.start + at.saturating_sub(old.start));
            popup.target = current.clone();
        }
        if let Some(key) = key {
            let state = self.link_hover_state();
            if refresh_hover {
                state.hover = Some((key.clone(), current.clone()));
            }
            state.confirmed = Some((key, current));
            state.confirmed_page_title = page_title;
        }
    }

    /// The target of `popup` at its place in the painted text.
    fn current_link_popup_target(&self, popup: &LinkPopupState) -> Option<LinkPopupTarget> {
        let found = self.find_inline(popup.anchor.as_ref()?)?;
        let range = found.range();
        let mut target = match &popup.target {
            LinkPopupTarget::Reference { page_id, .. } => {
                self.reference_popup_target(&found.text, &found.block_id, range.start, page_id)?
            }
            link => link.clone(),
        };
        let (block_id, range) = match self.painted_composition() {
            Some(composition) => self.painted_range(&composition, found.block_id, range)?,
            None => (found.block_id, range),
        };
        target.move_to(block_id, range);
        Some(target)
    }

    fn validate_popup_target(
        &self,
        target: &LinkPopupTarget,
        text: &RichText,
    ) -> Option<LinkPopupTarget> {
        match target {
            LinkPopupTarget::Link {
                start_utf16,
                end_utf16,
                url,
                ..
            } => (matching_link_subranges(text, *start_utf16, *end_utf16, url)
                == [(*start_utf16, *end_utf16)])
            .then(|| target.clone()),
            LinkPopupTarget::Reference {
                block_id,
                utf16_offset,
                page_id,
                ..
            } => self.reference_popup_target(text, block_id, *utf16_offset, page_id),
        }
    }

    pub(super) fn mention_hover_in_block(
        &self,
        block: &FlowBlock,
        wx: f32,
        wy: f32,
    ) -> Option<(String, Option<(String, String)>, Range<u64>)> {
        if let Some(text) = block.body.text.as_ref()
            && let FlowTextLayout::Rich(rich) = &text.layout
        {
            let pt = point(px(wx - block.x - text.x), px(wy - block.y - text.y));
            return rich
                .inline_decorations()
                .iter()
                .find(|d| {
                    matches!(d.kind, DecorationKind::MentionChip(..)) && d.bounds.contains(&pt)
                })
                .map(|d| (block.block_id.clone(), None, d.source_utf16.clone()));
        }
        if !block.body.table_cells.is_empty() {
            let local_x = wx - block.x + self.overlays.code_scroll_x(&block.block_id);
            let local_y = wy - block.y;
            let cells = &block.body.table_cells;
            let pad = 1.0_f32.max(2.0 * f32::EPSILON * local_y.abs());
            if let Some(cell) = cells[cells.in_band(local_y - pad, local_y + pad)]
                .iter()
                .find(|c| c.rect.contains(local_x, local_y))
                && let FlowTextLayout::Rich(rich) = &cell.text
            {
                let pt = point(
                    px(local_x - cell.text_origin.0),
                    px(local_y - cell.text_origin.1),
                );
                return rich
                    .inline_decorations()
                    .iter()
                    .find(|d| {
                        matches!(d.kind, DecorationKind::MentionChip(..)) && d.bounds.contains(&pt)
                    })
                    .map(|d| {
                        (
                            block.block_id.clone(),
                            Some((cell.row_id.clone(), cell.column_id.clone())),
                            d.source_utf16.clone(),
                        )
                    });
            }
        }
        None
    }
}
