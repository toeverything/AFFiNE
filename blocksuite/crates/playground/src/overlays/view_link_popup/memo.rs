//! What the desktop link hover of one view keeps between pointer moves and frames: the
//! transition that waits for its delay and the targets read from the text.

use std::{
    cell::Cell,
    ops::Range,
    rc::{Rc, Weak},
};

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{read::RichText, session::split_delta};
use ui::{
    AnyElement, Context, DispatchPhase, HitboxBehavior, HitboxId, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, Pixels, Point, point, prelude::*, px,
};
use y_octo::{Any, TextDeltaOp, TextInsert};

use crate::{
    FormFactor, PlaygroundMode, PlaygroundView,
    block_flow::{FlowBlock, FlowLayout, FlowTextLayout},
    directory::EditorDocId,
    editor_session::{DocPoint, RangeBlocks},
    rich_text::{DecorationKind, TextBiIndex},
};

use super::{LinkPopupTarget, matching_link_subranges, reference_at, reference_object_at};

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
    /// The last open hover popup target that the text confirmed.
    confirmed: Option<(LinkReadKey, LinkPopupTarget)>,
    confirmed_page_title: Option<String>,
    painted_preedit: Option<PaintedPreedit>,
}

struct PopupPreedit<T> {
    start: DocPoint,
    end: DocPoint,
    text: T,
}

struct PaintedPreedit {
    doc_rev: u64,
    doc_epoch: u64,
    page_rev: u64,
    nonce: u64,
    layout: Weak<FlowLayout>,
    composition: PopupPreedit<String>,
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

pub(super) fn reference_override(rich: &RichText, offset: usize, page_id: &str) -> String {
    let Some(reference) = reference_object_at(rich, offset, page_id) else {
        return String::new();
    };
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
        let Some(composition) = self.popup_preedit() else {
            return;
        };
        let Some(page) = self.page() else {
            return;
        };
        let painted = PaintedPreedit {
            doc_rev: self.doc_rev,
            doc_epoch: self.doc_epoch,
            page_rev: page.revision(),
            nonce,
            layout: Rc::downgrade(&layout),
            composition: PopupPreedit {
                start: composition.start,
                end: composition.end,
                text: composition.text.to_owned(),
            },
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
    fn popup_preedit(&self) -> Option<PopupPreedit<&str>> {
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
            text: &pre.text,
        })
    }

    pub(super) fn popup_layout_text(&self, block_id: &str) -> Option<RichText> {
        if self.layout_has_active_preedit() {
            return self.composed_block_rich_text(block_id, self.popup_preedit().as_ref());
        }
        self.composed_block_rich_text(
            block_id,
            self.cached_popup_preedit()
                .map(|painted| &painted.composition),
        )
    }

    fn composed_block_rich_text(
        &self,
        block_id: &str,
        composition: Option<&PopupPreedit<impl AsRef<str>>>,
    ) -> Option<RichText> {
        let page = self.page()?;
        if let Some(PopupPreedit { start, end, text }) = composition {
            if block_id == start.block_id {
                let text = text.as_ref();
                let left = page.read_editable_text(&start.block_id).ok()?.0;
                let right = if end.block_id == start.block_id {
                    None
                } else {
                    Some(page.read_editable_text(&end.block_id).ok()?.0)
                };
                let right = right.as_ref().unwrap_or(&left);
                let (mut delta, _) = split_delta(&left.delta, start.offset()).ok()?;
                let (_, suffix) = split_delta(&right.delta, end.offset()).ok()?;
                let a = TextBiIndex::new(&left.plain).utf16_to_utf8_clamped(start.offset());
                let b = TextBiIndex::new(&right.plain).utf16_to_utf8_clamped(end.offset());
                let plain = format!("{}{}{}", &left.plain[..a], text, &right.plain[b..]);
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(text.to_owned()),
                    format: None,
                });
                delta.extend(suffix);
                return Some(RichText { delta, plain });
            }
            if block_id == end.block_id {
                return None;
            }
        }
        Some(page.read_editable_text(block_id).ok()?.0)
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
        let (block_id, from, to) = match &mut target {
            LinkPopupTarget::Reference {
                block_id,
                utf16_offset,
                ..
            } => (block_id, utf16_offset, None),
            LinkPopupTarget::Link {
                block_id,
                start_utf16,
                end_utf16,
                ..
            } => (block_id, start_utf16, Some(end_utf16)),
        };
        let mut range = *from..to.as_deref().copied().unwrap_or(*from + 1);
        // An earlier IME update may still be on screen. First recover its document offsets.
        if let Some(prior) = prior
            && *block_id == prior.composition.start.block_id
        {
            let PopupPreedit { start, end, text } = &prior.composition;
            let start_offset = start.offset() as usize;
            let insert_end = start_offset + text.encode_utf16().count();
            if range.start >= insert_end {
                let end_offset = end.offset() as usize;
                range =
                    end_offset + (range.start - insert_end)..end_offset + (range.end - insert_end);
                block_id.clone_from(&end.block_id);
            } else if range.end > start_offset {
                return None;
            }
        }
        if let Some(PopupPreedit { start, end, text }) = current.as_ref() {
            let start_offset = start.offset() as usize;
            let end_offset = end.offset() as usize;
            if *block_id == end.block_id && range.start >= end_offset {
                let insert_end = start_offset + text.encode_utf16().count();
                range =
                    insert_end + (range.start - end_offset)..insert_end + (range.end - end_offset);
                block_id.clone_from(&start.block_id);
            } else if (*block_id == start.block_id && range.end > start_offset)
                || (*block_id != start.block_id && *block_id == end.block_id)
                || (start.block_id != end.block_id
                    && RangeBlocks::between_in_scope(
                        self.page_snapshot()?,
                        &self.active_content_scope(),
                        &start.block_id,
                        &end.block_id,
                    )?
                    .intermediate
                    .contains(block_id))
            {
                return None;
            }
        }
        *from = range.start;
        if let Some(to) = to {
            *to = range.end;
        }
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
        let (at, id) = reference_at(text, offset)?;
        if at != offset || id != page_id {
            return None;
        }
        let title = self.resolve_ref_title(page_id, &reference_override(text, offset, page_id));
        let (can_convert, can_embed) =
            self.reference_conversion_flags(block_id, page_id, text, offset);
        Some(LinkPopupTarget::Reference {
            block_id: block_id.to_owned(),
            utf16_offset: offset,
            page_id: id,
            title,
            can_convert,
            can_embed,
        })
    }

    pub(super) fn link_read_key(&self) -> Option<LinkReadKey> {
        let page = self.page()?;
        Some(LinkReadKey {
            page_id: self.page_id.clone()?,
            doc_epoch: self.doc_epoch,
            doc_rev: self.doc_rev,
            page_rev: page.revision(),
            env_rev: self.env_rev,
            readonly: self.page_readonly,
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

    pub(in crate::overlays) fn has_desktop_link_hover_watch(&self) -> bool {
        self.form_factor == FormFactor::Desktop
            && (self
                .overlays
                .link_popup()
                .is_some_and(|popup| popup.from_hover)
                || self
                    .link_hover_pending
                    .as_ref()
                    .is_some_and(|state| state.transition.is_some() || state.underline.is_some())
                || self.edgeless.authoring.active_note_hover.is_some())
    }

    pub(crate) fn dismiss_desktop_link_hover(&mut self, cx: &mut Context<Self>) {
        let underlined = self
            .link_hover_pending
            .as_mut()
            .and_then(|state| state.underline.take())
            .is_some();
        let active_hover_cleared = self.edgeless.authoring.active_note_hover.take().is_some();
        let pending = self
            .link_hover_pending
            .as_mut()
            .and_then(|state| state.transition.take())
            .is_some();
        if pending {
            self.link_hover_timer = None;
        }
        let closed = self
            .overlays
            .link_popup()
            .is_some_and(|popup| popup.from_hover)
            && self.overlays.close_link_popup(self.now_ms(cx));
        if underlined || active_hover_cleared || pending || closed {
            cx.notify();
        }
    }

    pub(in crate::overlays) fn desktop_link_hover_watch(&self, cx: &Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let (pointer, watch_hitbox) = self
            .link_hover_pending
            .as_ref()
            .map_or((None, None), |state| {
                (state.pointer, Some(state.hitbox.clone()))
            });
        let reference_press = cx.listener(|this, event: &MouseDownEvent, window, cx| {
            let (x, y) = this.window_to_canvas_local(event.position);
            let y = y + this.topbar_height();
            let over_popup = this.overlays.link_popup().is_some_and(|popup| {
                [popup.rect, popup.submenu_rect]
                    .into_iter()
                    .flatten()
                    .any(|r| r.contains(x, y))
            });
            if !over_popup
                && matches!(
                    this.hit_link_popup_target_at(
                        event.position.x.into(),
                        event.position.y.into(),
                        window
                    ),
                    Some((LinkPopupTarget::Reference { .. }, _))
                )
            {
                this.dismiss_desktop_link_hover(cx);
            }
        });
        ui::canvas(
            move |bounds, window, _| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                if let Some(watch_hitbox) = watch_hitbox {
                    watch_hitbox.set(Some(hitbox.id));
                }
                hitbox
            },
            move |_, hitbox, window, cx| {
                // A modal can cover the editor while the mouse stays in place.
                let hovered = hitbox.is_hovered(window);
                if !hovered && pointer == Some(window.mouse_position()) {
                    let deferred_view = view.clone();
                    cx.defer(move |cx| {
                        let _ = deferred_view
                            .update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    });
                }
                let move_hit = hitbox.id;
                let move_view = view.clone();
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && !move_hit.is_hovered(window) {
                        let _ =
                            move_view.update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    }
                });
                let down_view = view.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    if !hitbox.is_hovered(window) {
                        let _ =
                            down_view.update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    } else if event.button == MouseButton::Left
                        && event.click_count == 1
                        && !event.modifiers.alt
                    {
                        reference_press(event, window, cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = view.update(cx, |this, cx| this.dismiss_desktop_link_hover(cx));
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element()
    }

    pub(super) fn schedule_link_hover(&mut self, delay_ms: f64, cx: &mut Context<Self>) {
        let mode = self.mode;
        let note_id = self.active_link_note_id().map(str::to_owned);
        // Replacing the task cancels the previous transition.
        self.link_hover_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(delay_ms as u64))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let state = this.link_hover_state();
                let transition = state.transition.take();
                let pointer = state.pointer;
                let hitbox = state.hitbox.get();
                cx.notify();
                if this.mode != mode || this.active_link_note_id() != note_id.as_deref() {
                    return;
                }
                let now_ms = this.now_ms(cx);
                match transition {
                    Some(LinkHoverTransition::Enter(target, anchor)) => {
                        let mouse = window.mouse_position();
                        if pointer.is_some_and(|p| {
                            p != mouse || hitbox.is_some_and(|id| !id.is_hovered(window))
                        }) {
                            return;
                        }
                        let (target, anchor) = if pointer.is_some() || note_id.is_some() {
                            // Scroll and camera moves can move the target under a stationary pointer.
                            let key = this.link_read_key();
                            let known = this
                                .link_hover_pending
                                .as_ref()
                                .and_then(|state| kept(&state.hover, key.as_ref()));
                            let (Some((current, anchor, _)), _) =
                                this.hover_target_at(mouse.x.into(), mouse.y.into(), window, known)
                            else {
                                return;
                            };
                            if current != target {
                                return;
                            }
                            (current, anchor)
                        } else {
                            (target, anchor)
                        };
                        this.overlays.open_link_popup(target, anchor, true, now_ms);
                    }
                    Some(LinkHoverTransition::Leave)
                        if this.overlays.link_popup().is_some_and(|p| p.from_hover) =>
                    {
                        this.overlays.close_link_popup(now_ms);
                    }
                    _ => {}
                }
            });
        }));
    }

    /// Revalidate the open reference or hover target when its source text or title changes.
    pub(super) fn confirm_link_popup(&mut self, now_ms: f64) {
        let Some(popup) = self.overlays.link_popup().filter(|popup| {
            popup.from_hover || matches!(popup.target, LinkPopupTarget::Reference { .. })
        }) else {
            return;
        };
        let target = &popup.target;
        let anchor_utf16 = popup.anchor_utf16;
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
        let Some(current) = self.current_link_popup_target(target, popup.from_hover) else {
            self.overlays.close_link_popup(now_ms);
            return;
        };
        let refresh_hover = self
            .link_hover_pending
            .as_ref()
            .and_then(|state| state.hover.as_ref())
            .is_some_and(|(_, hover)| hover == target);
        if current != *target {
            self.overlays
                .open_link_popup(current.clone(), anchor_utf16, popup.from_hover, now_ms);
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

    fn current_link_popup_target(
        &self,
        target: &LinkPopupTarget,
        from_hover: bool,
    ) -> Option<LinkPopupTarget> {
        let Some(page) = self.page() else {
            return (!from_hover).then(|| target.clone());
        };
        let text = if from_hover {
            self.popup_layout_text(target.block_id())?
        } else {
            page.read_editable_text(target.block_id()).ok()?.0
        };
        self.validate_popup_target(target, &text)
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
