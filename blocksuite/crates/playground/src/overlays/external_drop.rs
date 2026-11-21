//! Drags that cross the edge of the view: a workspace document that the host drags in, and a
//! block drag that leaves the view.
//!
//! The view keeps no state for a document that the host drags in. The host asks for the drop
//! under the pointer on each move, draws the indicator, and asks again at the release. The Page
//! flow, an Edgeless Note, or the Edgeless canvas then take the document as one card in one
//! undo step. A block drag whose pointer leaves the view ends here, and the host gets the
//! document of the first top-level linked or synced card of the drag.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    DocError,
    fractional_index::{generate_key_between, validate_order_key},
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::BlockSpec,
};
use ui::{Bounds, Context, Keystroke, Pixels, Point, Window, point, px, size};
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{CHILD_INDENT, FlowKind, FlowLayout, FlowRect},
    edgeless::{NOTE_CARD_PADDING, SpatialItemKind},
};

use super::{OverlayEvent, can_hold_children, covering_collapsed_headings_for_slot};

/// The gap below the last block of a Note that takes a drop at the end of the Note.
const END_GAP: f32 = 5.0;
/// The thickness of the drop line in a flow.
const LINE_HEIGHT: f32 = 2.0;

/// Where a document that the host drags lands.
#[derive(Clone, Debug, PartialEq)]
pub enum ExternalDropPlace {
    /// A card in `parent_id` before its child `index`.
    Flow { parent_id: String, index: usize },
    /// A card on the canvas with its top-left corner at the world point `(x, y)`.
    Canvas { x: f32, y: f32 },
}

/// The drop of a dragged document under the pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalDocDrop {
    pub place: ExternalDropPlace,
    note_fallback: Option<(String, f32, f32)>,
    /// The drop line of a flow, or the frame of the card on the canvas, in window coordinates.
    pub indicator: Bounds<Pixels>,
    /// The visible canvas of the view in window coordinates. The indicator clips to it.
    pub viewport: Bounds<Pixels>,
}

/// A linked or synced card: the block and the document that it shows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocCard {
    pub block_id: String,
    pub doc: String,
}

/// A block drag that left the canvas or reached a host drop target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockDragExit {
    /// The first top-level `affine:embed-linked-doc` or `affine:embed-synced-doc` of the drag,
    /// in document order.
    pub card: Option<DocCard>,
    /// The editor can continue this drag if the host gives back the pointer.
    pub suspended: bool,
}

/// One insertion gap of a flow.
#[derive(Debug)]
struct Gap {
    y: f32,
    parent_id: String,
    index: usize,
    depth: usize,
}

/// The insertion gaps of one layout of one snapshot, sorted by `y`. A pointer move finds its
/// gap with a binary search. Only a new snapshot or a new layout builds the gaps again.
pub(crate) struct DropGapIndex {
    snapshot: Arc<PageSnapshot>,
    layout: Rc<FlowLayout>,
    gaps: Vec<Gap>,
}

impl DropGapIndex {
    fn build(snapshot: Arc<PageSnapshot>, layout: Rc<FlowLayout>, notes: &[&BlockNode]) -> Self {
        let rects: HashMap<&str, FlowRect> = layout
            .blocks
            .iter()
            .filter(|block| block.body.kind != FlowKind::Title)
            .map(|block| (block.block_id.as_str(), block.rect()))
            .collect();
        let mut gaps = Vec::new();
        for note in notes {
            let mut bottom = None;
            collect_gaps(note, 0, &rects, &mut bottom, &mut gaps);
            if let Some(bottom) = bottom {
                gaps.push(Gap {
                    y: bottom + END_GAP,
                    parent_id: note.id.clone(),
                    index: note.children.len(),
                    depth: 0,
                });
            }
        }
        gaps.sort_by(|a, b| a.y.total_cmp(&b.y));
        Self {
            snapshot,
            layout,
            gaps,
        }
    }

    fn nearest(&self, y: f32) -> Option<&Gap> {
        let after = self.gaps.partition_point(|gap| gap.y < y);
        [after.checked_sub(1), Some(after)]
            .into_iter()
            .flatten()
            .filter_map(|i| self.gaps.get(i))
            .min_by(|a, b| (a.y - y).abs().total_cmp(&(b.y - y).abs()))
    }
}

/// Add a gap before each laid-out block of `parent` that may hold a card, in document order.
fn collect_gaps(
    parent: &BlockNode,
    depth: usize,
    rects: &HashMap<&str, FlowRect>,
    bottom: &mut Option<f32>,
    gaps: &mut Vec<Gap>,
) {
    let takes_card = depth == 0
        || (can_hold_children(parent) && !matches!(parent.content, BlockContent::Callout { .. }));
    for (index, child) in parent.children.iter().enumerate() {
        let Some(rect) = rects.get(child.id.as_str()) else {
            continue;
        };
        if takes_card {
            gaps.push(Gap {
                y: bottom.map_or(rect.y, |above| (above + rect.y) * 0.5),
                parent_id: parent.id.clone(),
                index,
                depth,
            });
        }
        *bottom = Some(rect.bottom());
        collect_gaps(child, depth + 1, rects, bottom, gaps);
    }
}

/// The last index of the drop gaps, kept across pointer moves.
#[derive(Default)]
pub(crate) struct DropGapCache(Option<DropGapIndex>);

impl DropGapCache {
    pub(crate) fn clear(&mut self) {
        self.0 = None;
    }

    fn index(
        &mut self,
        snapshot: &Arc<PageSnapshot>,
        layout: &Rc<FlowLayout>,
        note: Option<&str>,
    ) -> &DropGapIndex {
        let index = match self.0.take() {
            Some(index)
                if Arc::ptr_eq(&index.snapshot, snapshot) && Rc::ptr_eq(&index.layout, layout) =>
            {
                index
            }
            _ => DropGapIndex::build(
                snapshot.clone(),
                layout.clone(),
                &flow_notes(snapshot, note),
            ),
        };
        self.0.insert(index)
    }
}

/// The Note `note` of an Edgeless view, or every Note that Page mode shows.
fn flow_notes<'a>(snapshot: &'a PageSnapshot, note: Option<&str>) -> Vec<&'a BlockNode> {
    let notes = snapshot.root.iter().flat_map(|root| root.children.iter());
    match note {
        Some(id) => notes.filter(|node| node.id == id).collect(),
        None => notes.filter(|node| node.is_page_visible_note()).collect(),
    }
}

/// The flow gap under `local_y` of `layout`, and the drop line in the local coordinates of the
/// layout as `(x, y, width)`.
fn flow_gap(
    cache: &mut DropGapCache,
    snapshot: &Arc<PageSnapshot>,
    layout: &Rc<FlowLayout>,
    note: Option<&str>,
    local_y: f32,
) -> Option<(ExternalDropPlace, (f32, f32, f32))> {
    let gap = cache.index(snapshot, layout, note).nearest(local_y)?;
    let indent = gap.depth as f32 * CHILD_INDENT;
    let x = match layout.direction {
        ui::Direction::Ltr => indent,
        ui::Direction::Rtl => 0.0,
    };
    Some((
        ExternalDropPlace::Flow {
            parent_id: gap.parent_id.clone(),
            index: gap.index,
        },
        (x, gap.y, (layout.width - indent).max(0.0)),
    ))
}

impl PlaygroundView {
    /// The drop of document `doc_id` that a host drags to the window point `position`, or
    /// `None` when the point is outside the canvas of the view, the view is read-only, or the
    /// view shows `doc_id` itself, so that no document holds a card of itself.
    pub fn external_doc_drop(
        &mut self,
        doc_id: &str,
        position: Point<Pixels>,
    ) -> Option<ExternalDocDrop> {
        if doc_id.is_empty() || self.page_id.as_deref() == Some(doc_id) {
            return None;
        }
        self.external_media_drop(position, self.doc_canvas_view().card(doc_id).1, false)
    }

    /// Resolve a drop against the last painted editor viewport. Save the canvas fallback
    /// only when the host releases the pointer and starts to read the files.
    pub fn external_media_drop(
        &mut self,
        position: Point<Pixels>,
        canvas_card_size: (f32, f32),
        freeze_note_fallback: bool,
    ) -> Option<ExternalDocDrop> {
        let (origin, canvas) = self.canvas_rect_cached();
        let viewport = Bounds::new(origin, canvas);
        if !viewport.contains(&position) || !self.accepts_external_media() {
            return None;
        }
        let snapshot = self.snapshot.clone()?;
        let mut note_fallback = None;
        let (place, indicator) = match self.mode {
            PlaygroundMode::Page => {
                let layout = self.layout.as_ref()?.1.clone();
                let column_x = self.current_page_geometry(self.window_size.0).column_x;
                let (_, world_y) = self.window_to_page_world(position, column_x);
                let (place, (x, y, width)) = flow_gap(
                    &mut self.external_drop_gaps,
                    &snapshot,
                    &layout,
                    None,
                    world_y,
                )?;
                let line = Bounds::new(
                    point(
                        origin.x + px(column_x + x),
                        origin.y + px(y - self.scroll_y - LINE_HEIGHT / 2.0),
                    ),
                    size(px(width), px(LINE_HEIGHT)),
                );
                (place, line)
            }
            PlaygroundMode::Edgeless => {
                let camera = self.edgeless.camera;
                let world = camera.screen_to_world(position, origin);
                let (wx, wy) = (f32::from(world.x), f32::from(world.y));
                let note = self
                    .edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .rev()
                    .find(|item| {
                        item.kind == SpatialItemKind::Note
                            && (item.rect.x..=item.rect.right()).contains(&wx)
                            && (item.rect.y..=item.rect.bottom()).contains(&wy)
                    });
                // A locked note takes no card: the card goes on the canvas above it. The lock
                // can come after the last paint, so the snapshot decides too.
                let note_flow = note
                    .filter(|item| !item.locked && !self.is_note_locked(&item.id))
                    .and_then(|item| {
                        let layout = self.edgeless.cached_block_layout(&item.id, true)?;
                        Some((item.clone(), layout))
                    });
                match note_flow {
                    Some((item, layout)) => {
                        if freeze_note_fallback {
                            note_fallback = Some((item.id.clone(), wx, wy));
                        }
                        let local_y = (wy - item.rect.y) / item.scale - NOTE_CARD_PADDING;
                        let (place, (x, y, width)) = flow_gap(
                            &mut self.external_drop_gaps,
                            &snapshot,
                            &layout,
                            Some(&item.id),
                            local_y,
                        )?;
                        let at = |local: f32| local + NOTE_CARD_PADDING;
                        let start = camera.world_to_screen(
                            point(
                                px(item.rect.x + at(x) * item.scale),
                                px(item.rect.y + at(y) * item.scale),
                            ),
                            origin,
                        );
                        let line = Bounds::new(
                            point(start.x, start.y - px(LINE_HEIGHT / 2.0)),
                            size(px(width * item.scale * camera.zoom), px(LINE_HEIGHT)),
                        );
                        (place, line)
                    }
                    None => {
                        let (w, h) = canvas_card_size;
                        let frame =
                            Bounds::new(position, size(px(w * camera.zoom), px(h * camera.zoom)));
                        (ExternalDropPlace::Canvas { x: wx, y: wy }, frame)
                    }
                }
            }
        };
        Some(ExternalDocDrop {
            place,
            note_fallback,
            indicator,
            viewport,
        })
    }

    /// Drop document `doc_id` at the window point `position` as one undo step. Returns whether
    /// the document changed.
    pub fn drop_external_doc(
        &mut self,
        doc_id: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drop) = self.external_doc_drop(doc_id, position) else {
            return false;
        };
        let card = self.fresh_block_id();
        let now = self.now_ms(cx) as u64;
        match drop.place {
            ExternalDropPlace::Flow { .. } => {
                // `DNDAPIExtension.fromEntity` writes a `vertical` linked card into a note.
                let spec = BlockSpec::EmbedLinkedDoc {
                    page_id: doc_id.to_owned(),
                    style: "vertical".into(),
                    caption: String::new(),
                };
                self.write_external_blocks(drop.place, vec![(card, spec)], Vec::new(), window, cx)
            }
            ExternalDropPlace::Canvas { x, y } => {
                self.drop_on_canvas(doc_id, card, (x, y), now, cx)
            }
        }
    }

    fn external_file_spec(name: &str, mime: &str, bytes: &[u8]) -> Option<(BlockSpec, String)> {
        if bytes.is_empty() || bytes.len() > 64 * 1024 * 1024 {
            return None;
        }
        use crate::block_flow::{ImageHeaderProbe, probe_image_header_status};
        use image::ImageFormat::{Bmp, Gif, Jpeg, Png, WebP};

        let image = matches!(
            image::guess_format(bytes),
            Ok(Png | Jpeg | WebP | Gif | Bmp)
        );
        let source_id = super::sha256_base64url(bytes);
        let spec = if image {
            if bytes.len() > 32 * 1024 * 1024 {
                return None;
            }
            let (w, h) = match probe_image_header_status(bytes) {
                ImageHeaderProbe::Header(header) => crate::image_cache::imported_image_size(header),
                ImageHeaderProbe::OverBudget(_) => (0.0, 0.0),
                ImageHeaderProbe::Invalid => return None,
            };
            BlockSpec::SizedImage {
                source_id: source_id.clone(),
                caption: String::new(),
                width: w,
                height: h,
                xywh: None,
                size: bytes.len() as i64,
            }
        } else {
            attachment_spec(bytes, name, mime, source_id.clone())
        };
        Some((spec, source_id))
    }

    fn accepts_external_media(&self) -> bool {
        self.overlays.image_lightbox().is_none()
            && !self.pdf_viewer.is_open()
            && match self.mode {
                PlaygroundMode::Page => !self.page_readonly,
                PlaygroundMode::Edgeless => !self.is_edgeless_write_readonly(),
            }
    }

    /// Insert the accepted files and URLs at the resolved drop point as one undo step.
    pub fn drop_external_media(
        &mut self,
        target: ExternalDocDrop,
        files: Vec<(String, String, Vec<u8>)>,
        urls: Vec<String>,
        mut rejected: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.accepts_external_media() {
            return false;
        }
        let place = match target.note_fallback {
            Some((note, x, y)) if self.is_note_locked(&note) => ExternalDropPlace::Canvas { x, y },
            _ => target.place,
        };
        let mut blocks = Vec::new();
        let mut blobs = Vec::new();
        for (name, mime, bytes) in files {
            if let Some((spec, id)) = Self::external_file_spec(&name, &mime, &bytes) {
                blocks.push((self.fresh_block_id(), spec));
                blobs.push((id, bytes));
            } else {
                rejected += 1;
            }
        }
        for url in urls {
            let Some(url) = crate::clipboard::sanitize::sanitize_url(&url) else {
                continue;
            };
            let Some(rest) = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
            else {
                continue;
            };
            if rest.split(['/', '?', '#']).next().is_none_or(str::is_empty)
                || url.chars().any(char::is_whitespace)
            {
                continue;
            }
            let spec = BlockSpec::Bookmark {
                url,
                title: None,
                description: None,
            };
            blocks.push((self.fresh_block_id(), spec));
        }
        let written =
            !blocks.is_empty() && self.write_external_blocks(place, blocks, blobs, window, cx);
        if rejected != 0 {
            self.show_timed_context_toast(Key::EditorExternalDropRejected.t(self.locale), cx);
        }
        written
    }

    fn write_external_blocks(
        &mut self,
        place: ExternalDropPlace,
        blocks: Vec<(String, BlockSpec)>,
        blobs: Vec<(String, Vec<u8>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(snapshot) = self.snapshot.clone() else {
            return false;
        };
        let flow = match &place {
            ExternalDropPlace::Flow { parent_id, index } => {
                let Some(parent) = snapshot.block(parent_id) else {
                    return false;
                };
                let index = (*index).min(parent.children.len());
                let headings =
                    covering_collapsed_headings_for_slot(&parent.children, index, None, |_| false);
                Some((parent_id.as_str(), index, headings))
            }
            ExternalDropPlace::Canvas { .. } => None,
        };
        let top = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .map(|item| item.index.as_str())
            .filter(|index| validate_order_key(index).is_ok())
            .max()
            .map(str::to_owned);
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let Ok(page) = self.page_mut() else {
            return false;
        };
        let _ = page.stop_capturing();
        let edit = |page: &mut blocksuite_playground_doc::session::PageDocSession| {
            if let Some((parent, index, headings)) = &flow {
                for heading in headings {
                    page.set_block_prop(
                        heading,
                        "prop:collapsed",
                        SessionValue::Any(Any::False),
                        now,
                    )?;
                }
                for (offset, (card, spec)) in blocks.iter().enumerate() {
                    page.add_block(
                        card,
                        spec.clone(),
                        Some(parent),
                        Some((index + offset) as u64),
                        now,
                    )?;
                }
            } else if let ExternalDropPlace::Canvas { x, y } = place {
                let surface = page.ensure_surface_block(now)?;
                let mut top = top.clone();
                let mut y = f64::from(y);
                for (card, spec) in &blocks {
                    let (w, h) = match spec {
                        // The canvas lays out media in a column at least 60 px wide. A
                        // narrower frame clips a small centered image out of that column.
                        BlockSpec::SizedImage { width, height, .. } => {
                            if *width <= 0.0 || *height <= 0.0 {
                                (480.0, 270.0)
                            } else {
                                (width.max(60.0), *height)
                            }
                        }
                        BlockSpec::Bookmark { .. } => (752.0, 116.0),
                        BlockSpec::Attachment { embed: true, .. } => (320.0, 420.0),
                        _ => (320.0, 72.0),
                    };
                    let index = generate_key_between(top.as_deref(), None)
                        .map_err(DocError::InvalidState)?;
                    page.add_block(card, spec.clone(), Some(&surface), None, now)?;
                    page.set_block_xywh(card, [f64::from(x), y, w, h], now)?;
                    page.set_block_index(card, &index, now)?;
                    top = Some(index);
                    y += h + 16.0;
                }
            }
            Ok(())
        };
        let Ok(Some(commit)) = page.structural_edit(now, edit) else {
            return false;
        };
        if let Some(before) = before {
            let _ = page.set_undo_selection_snapshot(before);
        }
        let _ = page.stop_capturing();
        for (source_id, bytes) in blobs {
            let bytes = std::sync::Arc::new(bytes);
            self.state.blobs.insert(source_id.clone(), bytes.clone());
            self.queue_blob_upload(source_id, bytes, cx);
        }
        match self.mode {
            PlaygroundMode::Page => self.did_edit(Some(commit), None, window, cx),
            PlaygroundMode::Edgeless => self.did_edgeless_doc_commit(commit, cx),
        }
        true
    }

    fn drop_on_canvas(
        &mut self,
        doc_id: &str,
        card: String,
        (x, y): (f32, f32),
        now: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        let (spec, (w, h)) = self.doc_canvas_view().card(doc_id);
        let top = self
            .edgeless
            .authoring
            .painted_items
            .iter()
            .map(|item| item.index.as_str())
            .filter(|index| validate_order_key(index).is_ok())
            .max();
        let Ok(index) = generate_key_between(top, None) else {
            return false;
        };
        let xywh = [x.into(), y.into(), w.into(), h.into()];
        let Ok(page) = self.page_mut() else {
            return false;
        };
        let edit = |page: &mut blocksuite_playground_doc::session::PageDocSession| {
            let surface = page.ensure_surface_block(now)?;
            page.add_block(&card, spec.clone(), Some(&surface), None, now)?;
            page.set_block_xywh(&card, xywh, now)?;
            page.set_block_index(&card, &index, now).map(drop)
        };
        let Ok(Some(commit)) = page.structural_edit(now, edit) else {
            return false;
        };
        self.did_edgeless_doc_commit(commit, cx);
        self.edgeless_set_selection([card], cx);
        true
    }

    /// Whether block `block_id` of this view is a linked or synced card of document `doc`.
    pub fn shows_doc_card(&self, block_id: &str, doc: &str) -> bool {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.block(block_id))
            .and_then(card_doc)
            .is_some_and(|shown| shown == doc)
    }

    /// How the block drag at `position` leaves the editor. An accepted host target suspends
    /// the editor drop. Outside the canvas with no such target, the editor ends its drag.
    /// A press on the drag handle must pass the drag threshold before either can happen.
    pub fn escape_block_drag(
        &mut self,
        position: Point<Pixels>,
        claim_card: Option<&dyn Fn(&DocCard) -> bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<BlockDragExit> {
        let block_id = self.overlays.dragged_block()?;
        let (origin, canvas) = self.canvas_rect(window);
        let inside = Bounds::new(origin, canvas).contains(&position);
        if inside && claim_card.is_none() {
            return None;
        }
        let card = self
            .resolve_multi_drag_ids(block_id)
            .iter()
            .filter_map(|id| self.snapshot.as_ref()?.block(id))
            .find_map(|node| {
                card_doc(node).map(|doc| DocCard {
                    block_id: node.id.clone(),
                    doc: doc.to_owned(),
                })
            });
        let suspended = claim_card
            .zip(card.as_ref())
            .is_some_and(|(claim, card)| claim(card));
        if inside && !suspended {
            return None;
        }
        if self.overlays.edge_scroll_pointer().is_none() {
            // The first move after a press on the drag handle can leave the view at once. The
            // overlays apply the drag threshold to it as to a move inside the view.
            let event = self.block_drag_pointer_move(position);
            let target = self.active_overlay_target();
            let local_collapsed = self.flow.local_collapsed.clone();
            let scene = target.as_ref().map(|(snapshot, layout, transform)| {
                self.overlay_scene_with_transform(
                    snapshot,
                    layout,
                    window.layout_direction(),
                    None,
                    *transform,
                    &local_collapsed,
                )
            });
            let now = self.now_ms(cx);
            let _ = self.overlays.handle(event, scene.as_ref(), now);
            self.overlays.edge_scroll_pointer()?;
        }
        if suspended {
            self.overlays.suspend_block_drop();
            cx.notify();
        } else {
            self.cancel_block_drag(cx);
        }
        Some(BlockDragExit { card, suspended })
    }

    /// Update the editor drop slot when the host gives back the pointer on release.
    pub fn resume_block_drag(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_overlay(self.block_drag_pointer_move(position), window, cx);
    }

    fn block_drag_pointer_move(&self, position: Point<Pixels>) -> OverlayEvent {
        let (x, y) = self.window_to_canvas_local(position);
        OverlayEvent::PointerMoved {
            x,
            y: y + self.topbar_height(),
            pressed: true,
        }
    }

    /// End the editor drag when the host consumes or cancels the gesture.
    pub fn cancel_block_drag(&mut self, cx: &mut Context<Self>) {
        if self.overlays.dragged_block().is_none() {
            return;
        }
        let escape = Keystroke {
            key: "escape".into(),
            ..Default::default()
        };
        let now = self.now_ms(cx);
        self.overlays.key_down(&escape, false, now);
        self.overlays.hide_hover();
        cx.notify();
    }
}

/// The document that a linked or synced card shows.
pub(super) fn attachment_spec(
    bytes: &[u8],
    name: &str,
    mime_type: &str,
    source_id: String,
) -> BlockSpec {
    let trimmed_name = name.trim();
    let trimmed_mime = mime_type.trim();
    let is_pdf = bytes.len() >= 5
        && bytes.starts_with(b"%PDF-")
        && (trimmed_mime.eq_ignore_ascii_case("application/pdf")
            || trimmed_name.to_ascii_lowercase().ends_with(".pdf"));
    let resolved_name = if trimmed_name.is_empty() {
        if is_pdf {
            "document.pdf".to_string()
        } else {
            "attachment".to_string()
        }
    } else {
        trimmed_name.to_string()
    };
    let resolved_mime = if is_pdf {
        "application/pdf".to_string()
    } else if trimmed_mime.is_empty() {
        "application/octet-stream".to_string()
    } else {
        trimmed_mime.to_string()
    };
    BlockSpec::Attachment {
        name: resolved_name,
        size: bytes.len() as i64,
        mime_type: resolved_mime,
        source_id,
        embed: is_pdf,
        caption: String::new(),
    }
}

fn card_doc(node: &BlockNode) -> Option<&str> {
    match &node.content {
        BlockContent::EmbedLinkedDoc { page_id, .. }
        | BlockContent::EmbedSyncedDoc { page_id, .. }
            if !page_id.is_empty() =>
        {
            Some(page_id)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use blocksuite_playground_doc::{
        read::{BlockContent, BlockNode},
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{Context, Pixels, Point, Window, point, px};
    use y_octo::{Any, SessionValue};

    use super::{ExternalDocDrop, ExternalDropPlace};
    use crate::{
        PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
        block_flow::{FlowLayout, page_geometry},
        edgeless::{EdgelessCamera, SpatialItemKind, parse_xywh},
        overlays::{
            OverlayEvent,
            tests::{Session, element, open, open_with_options},
        },
    };

    const NOW: u64 = 5_000_000;

    fn update<R>(
        session: &Session,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
    ) -> R {
        session
            .app
            .update(|cx| session.window.update(cx, f).expect("update view"))
    }

    fn drop_at(session: &Session, doc: &str, at: Point<Pixels>) -> Option<ExternalDocDrop> {
        session.view(|view, _| view.external_doc_drop(doc, at))
    }

    fn write_at(session: &Session, doc: &str, at: Point<Pixels>) -> bool {
        let written = update(session, |view, window, cx| {
            view.drop_external_doc(doc, at, window, cx)
        });
        session.frame();
        written
    }

    fn block(session: &Session, id: &str) -> Option<BlockNode> {
        session.view(|view, _| view.page_snapshot()?.block(id).cloned())
    }

    fn children(session: &Session, parent: &str) -> Vec<String> {
        block(session, parent).map_or_else(Vec::new, |node| {
            node.children.into_iter().map(|child| child.id).collect()
        })
    }

    fn add_blocks(session: &Session, blocks: Vec<(&str, BlockSpec, &str, u64)>) {
        session.view(|view, cx| {
            let page = view.page_mut().expect("page");
            for (id, spec, parent, index) in blocks {
                page.add_block(id, spec, Some(parent), Some(index), NOW)
                    .expect("add block");
            }
            view.refresh_document();
            view.doc_rev += 1;
            cx.notify();
        });
        session.frame();
    }

    fn linked(doc: &str) -> BlockSpec {
        BlockSpec::EmbedLinkedDoc {
            page_id: doc.into(),
            style: "horizontal".into(),
            caption: String::new(),
        }
    }

    fn to_edgeless(session: &Session, camera: Option<EdgelessCamera>) {
        session.view(|view, cx| view.set_mode_immediate(PlaygroundMode::Edgeless, cx));
        session.frame();
        if let Some(camera) = camera {
            session.view(|view, cx| {
                view.edgeless.camera = camera;
                view.edgeless.camera_initialized = true;
                cx.notify();
            });
        }
        session.frame();
    }

    #[test]
    fn page_drop_takes_the_nearest_gap_and_writes_one_undoable_card() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let frame = session.frame();
        let quote = element(&frame, "page.block.showcase-quote").bounds;
        let index = children(&session, "showcase-note")
            .iter()
            .position(|id| id == "showcase-quote")
            .expect("quote");
        let at = point(px(quote.x + 40.0), px(quote.y + 2.0));
        let drop = drop_at(&session, "doc:target", at).expect("page drop");
        assert_eq!(
            drop.place,
            ExternalDropPlace::Flow {
                parent_id: "showcase-note".into(),
                index,
            }
        );
        let line = drop.indicator;
        assert_eq!(f32::from(line.size.height), 2.0);
        assert_eq!(f32::from(line.origin.x), page_geometry(1280.0).column_x);
        assert!(f32::from(line.bottom()) <= quote.y + 1.0);
        assert!(f32::from(line.origin.y) >= quote.y - 30.0);
        assert!(drop.viewport.contains(&at));
        // The title bar is outside the canvas of the view.
        assert_eq!(
            drop_at(&session, "doc:target", point(px(400.0), px(4.0))),
            None
        );
        assert_eq!(drop_at(&session, "", at), None);

        let rev = session.view(|view, _| view.doc_rev());
        assert!(write_at(&session, "doc:target", at));
        let card = &children(&session, "showcase-note")[index];
        match block(&session, card).map(|node| node.content) {
            Some(BlockContent::EmbedLinkedDoc { page_id, style, .. }) => {
                assert_eq!(
                    (page_id.as_str(), style.as_str()),
                    ("doc:target", "vertical")
                );
            }
            other => panic!("no linked card: {other:?}"),
        }
        assert_eq!(
            children(&session, "showcase-note")[index + 1],
            "showcase-quote"
        );
        assert_eq!(session.view(|view, _| view.doc_rev()), rev + 1);
        session.undo();
        assert_eq!(children(&session, "showcase-note")[index], "showcase-quote");
        assert!(block(&session, card).is_none());
    }

    #[test]
    fn external_drop_inserts_files_and_urls_with_image_size_and_one_undo() {
        let png = crate::showcase::showcase_gradient_png();
        let session = open(1280, 800, PlaygroundTheme::Light);
        let quote = element(&session.frame(), "page.block.showcase-quote").bounds;
        let position = point(px(quote.x + 40.0), px(quote.y + 2.0));
        let before = children(&session, "showcase-note");
        let index = before
            .iter()
            .position(|id| id == "showcase-quote")
            .expect("quote");
        update(&session, |view, window, cx| {
            let target = view
                .external_media_drop(position, (320.0, 180.0), true)
                .expect("drop point");
            assert!(view.drop_external_media(
                target,
                vec![
                    ("paper.pdf".into(), String::new(), b"%PDF-sample".to_vec()),
                    ("notes.txt".into(), "text/plain".into(), b"Notes".to_vec()),
                    ("photo.png".into(), "image/png".into(), png.clone()),
                    ("empty.txt".into(), String::new(), Vec::new()),
                ],
                vec!["https://example.com/".into(), "file:///tmp/notes".into()],
                0,
                window,
                cx,
            ));
            let source = super::super::sha256_base64url(b"Notes");
            assert_eq!(
                view.state.blobs.get(&source).map(|bytes| bytes.as_slice()),
                Some(&b"Notes"[..])
            );
        });
        let after = children(&session, "showcase-note");
        assert_eq!(after.len(), before.len() + 4);
        assert_eq!(&after[..index], &before[..index]);
        assert_eq!(&after[index + 4..], &before[index..]);
        let image = block(&session, &after[index + 2]).expect("dropped image");
        assert_eq!(image.props["prop:size"].as_u64(), Some(png.len() as u64));
        let flavours = after[index..index + 4]
            .iter()
            .map(|id| block(&session, id).expect("dropped block").flavour)
            .collect::<Vec<_>>();
        assert_eq!(
            flavours,
            [
                "affine:attachment",
                "affine:attachment",
                "affine:image",
                "affine:bookmark",
            ]
        );
        session.undo();
        assert_eq!(children(&session, "showcase-note"), before);
    }

    #[test]
    fn page_and_canvas_drop_admit_images_past_the_probe_budget_and_reject_truncation() {
        let bytes = crate::image_cache::tests::over_budget_png();
        let source = crate::overlays::sha256_base64url(&bytes);
        let truncated = b"\x89PNG\r\n\x1a\n";
        assert!(
            PlaygroundView::external_file_spec("truncated.png", "image/png", truncated).is_none()
        );
        for canvas in [false, true] {
            let session = open(1280, 800, PlaygroundTheme::Light);
            let frame = session.frame();
            let quote = element(&frame, "page.block.showcase-quote").bounds;
            let position = point(px(quote.x + 40.0), px(quote.y + 2.0));
            if canvas {
                to_edgeless(&session, None);
            }
            update(&session, |view, window, cx| {
                let mut target = view
                    .external_media_drop(position, (320.0, 180.0), true)
                    .expect("drop point");
                if canvas {
                    target.place = ExternalDropPlace::Canvas { x: 80.0, y: 100.0 };
                    target.note_fallback = None;
                }
                assert!(view.drop_external_media(
                    target,
                    vec![("photo.png".into(), "image/png".into(), bytes.clone())],
                    vec![],
                    0,
                    window,
                    cx,
                ));
                let snapshot = view.page().unwrap().read_page_snapshot().unwrap();
                let image = snapshot.root.iter().flat_map(BlockNode::walk).find(|block| {
                    matches!(&block.content, BlockContent::Image { source_id, .. } if source_id == &source)
                }).expect("dropped image");
                assert!(matches!(
                    image.content,
                    BlockContent::Image {
                        width: None,
                        height: None,
                        ..
                    }
                ));
                assert_eq!(view.state.blobs[&source].as_slice(), bytes);
                if canvas {
                    let frame = parse_xywh(image.props["prop:xywh"].as_str().unwrap()).unwrap();
                    assert_eq!((frame.w, frame.h), (480.0, 270.0));
                }
            });
        }
    }

    #[test]
    fn external_drop_accepts_unsupported_images_as_attachments() {
        for (name, mime, bytes) in [
            (
                "diagram.svg",
                "image/svg+xml",
                &b"<svg xmlns='http://www.w3.org/2000/svg'/>"[..],
            ),
            ("photo.tiff", "image/tiff", &b"II*\0\x08\0\0\0"[..]),
            ("photo.heic", "image/heic", &b"\0\0\0\x18ftypheic"[..]),
        ] {
            let (spec, _) = PlaygroundView::external_file_spec(name, mime, bytes)
                .expect("unsupported image is an attachment");
            assert!(matches!(
                spec,
                BlockSpec::Attachment { name: actual, mime_type, embed: false, .. }
                    if actual == name && mime_type == mime
            ));
        }
        let mut large_png = vec![0; 32 * 1024 * 1024 + 1];
        large_png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        assert!(PlaygroundView::external_file_spec("image.png", "image/png", &large_png).is_none());
    }

    #[test]
    fn page_drop_survives_a_removed_anchor_and_refuses_read_only_views() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let quote = element(&session.frame(), "page.block.showcase-quote").bounds;
        let at = point(px(quote.x + 40.0), px(quote.y + 2.0));
        assert!(drop_at(&session, "doc:target", at).is_some());
        // A peer removes the anchor block while the pointer rests on it.
        session.view(|view, cx| {
            let page = view.page_mut().expect("page");
            page.delete_blocks_and_elements_with_connectors(&["showcase-quote"], &[], NOW)
                .expect("delete quote");
            view.refresh_document();
            view.doc_rev += 1;
            cx.notify();
        });
        assert!(write_at(&session, "doc:target", at));
        assert!(block(&session, "showcase-quote").is_none());

        for options in [
            PlaygroundOptions {
                page_readonly: true,
                ..PlaygroundOptions::default()
            },
            PlaygroundOptions {
                mode: PlaygroundMode::Edgeless,
                edgeless_readonly: true,
                ..PlaygroundOptions::default()
            },
        ] {
            let session = open_with_options(1280, 800, options);
            session.frame();
            let rev = session.view(|view, _| view.doc_rev());
            let at = point(px(640.0), px(400.0));
            assert_eq!(drop_at(&session, "doc:target", at), None);
            assert!(!write_at(&session, "doc:target", at));
            assert_eq!(session.view(|view, _| view.doc_rev()), rev);
        }
    }

    /// A Page of the showcase with `count` more paragraphs at its start.
    fn bulk_page(count: usize) -> Session {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let blocks: Vec<String> = (0..count).map(|i| format!("bulk-{i}")).collect();
        add_blocks(
            &session,
            blocks
                .iter()
                .enumerate()
                .map(|(i, id)| {
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Paragraph {i}"),
                    };
                    (id.as_str(), spec, "showcase-note", i as u64)
                })
                .collect(),
        );
        session
    }

    /// The gap index, the layout, and the document revision of the view.
    type Identity = (Option<(usize, usize)>, Option<Rc<FlowLayout>>, u64);

    fn identity(session: &Session) -> Identity {
        session.view(|view, _| {
            let gaps = view
                .external_drop_gaps
                .0
                .as_ref()
                .map(|index| (index.gaps.as_ptr() as usize, index.gaps.len()));
            let layout = view.layout.as_ref().map(|(_, layout)| layout.clone());
            (gaps, layout, view.doc_rev())
        })
    }

    /// Hover `frames` pointer positions down the page. Returns the time of each hover in ms.
    fn hover_frames(session: &Session, frames: usize) -> Vec<f64> {
        (0..frames)
            .map(|step| {
                let at = point(px(500.0), px(120.0 + (step % 600) as f32));
                let start = ui::clock_now();
                assert!(drop_at(session, "doc:target", at).is_some());
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect()
    }

    /// Assert that hovers built no gap index, no layout, and no document revision.
    fn assert_still(session: &Session, before: &Identity) {
        session.frame();
        let after = identity(session);
        assert_eq!(after.0, before.0);
        let same_layout = match (&after.1, &before.1) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        assert!(same_layout);
        assert_eq!(after.2, before.2);
    }

    #[test]
    fn page_hover_reuses_one_gap_index_without_layout_or_writes() {
        let session = bulk_page(1_000);
        hover_frames(&session, 1);
        let before = identity(&session);
        let gap_count = before.0.expect("gap index").1;
        assert!(gap_count > 1_000, "{gap_count} gaps");
        hover_frames(&session, 600);
        assert_still(&session, &before);
    }

    /// Release timing: `cargo test --release -p playground --lib page_hover_hot_frame_timing
    /// -- --ignored --nocapture`.
    #[test]
    #[ignore = "release timing"]
    fn page_hover_hot_frame_timing() {
        for count in [1_000, 10_000] {
            let session = bulk_page(count);
            hover_frames(&session, 1);
            let before = identity(&session);
            let mut samples: Vec<f64> = (0..5).flat_map(|_| hover_frames(&session, 600)).collect();
            assert_still(&session, &before);
            samples.sort_by(f64::total_cmp);
            let at = |q: f64| samples[((samples.len() - 1) as f64 * q).round() as usize];
            println!(
                "external_drop_hover blocks={count} frames={} p50_ms={:.4} p95_ms={:.4} max_ms={:.4} relayouts=0 writes=0",
                samples.len(),
                at(0.5),
                at(0.95),
                at(1.0)
            );
        }
    }

    #[test]
    fn canvas_drop_maps_the_pointer_through_the_camera_within_one_pixel() {
        for zoom in [0.5, 1.0, 2.0] {
            let session = open(1280, 800, PlaygroundTheme::Light);
            to_edgeless(
                &session,
                Some(EdgelessCamera::new(-9_000.5, -7_000.25, zoom)),
            );
            let at = point(px(300.5), px(400.25));
            let drop = drop_at(&session, "doc:target", at).expect("canvas drop");
            assert!(
                matches!(drop.place, ExternalDropPlace::Canvas { .. }),
                "{drop:?}"
            );
            assert_eq!(
                (
                    f32::from(drop.indicator.size.width),
                    f32::from(drop.indicator.size.height)
                ),
                (800.0 * zoom, 455.0 * zoom)
            );
            assert!(write_at(&session, "doc:target", at));
            let surface = session.view(|view, _| {
                view.page_snapshot()?
                    .root
                    .as_ref()?
                    .walk()
                    .find(|node| matches!(node.content, BlockContent::Surface { .. }))
                    .cloned()
            });
            let card = surface
                .into_iter()
                .flat_map(|surface| surface.children)
                .find(|node| {
                    matches!(&node.content, BlockContent::EmbedSyncedDoc { page_id, .. } if page_id == "doc:target")
                })
                .expect("synced canvas card");
            let rect = card
                .props
                .get("prop:xywh")
                .and_then(|value| value.as_str())
                .and_then(parse_xywh)
                .expect("xywh");
            assert_eq!((rect.w, rect.h), (800.0, 455.0));
            let (origin, camera) =
                session.view(|view, _| (view.canvas_rect_cached().0, view.edgeless.camera));
            let screen = camera.world_to_screen(point(px(rect.x), px(rect.y)), origin);
            let error = (f32::from(screen.x - at.x)).hypot(f32::from(screen.y - at.y));
            assert!(error <= 1.0, "zoom {zoom}: error {error}");
            session.undo();
            assert!(block(&session, &card.id).is_none());
        }
    }

    #[test]
    fn a_view_takes_no_card_of_its_own_document() {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            let session = open(1280, 800, PlaygroundTheme::Light);
            if mode == PlaygroundMode::Edgeless {
                to_edgeless(&session, None);
            }
            let own = session.view(|view, _| view.page_id.clone().expect("page"));
            let rev = session.view(|view, _| view.doc_rev());
            let at = point(px(640.0), px(400.0));
            assert!(drop_at(&session, "doc:target", at).is_some(), "{mode:?}");
            assert_eq!(drop_at(&session, &own, at), None, "{mode:?}");
            assert!(!write_at(&session, &own, at), "{mode:?}");
            assert_eq!(session.view(|view, _| view.doc_rev()), rev, "{mode:?}");
        }
    }

    #[test]
    fn a_note_takes_the_card_in_its_flow_unless_it_is_locked_now_or_at_the_last_paint() {
        // (locked, painted): a lock that no frame painted yet still keeps the note as it was.
        for (locked, painted) in [(false, false), (true, true), (true, false)] {
            let session = open(1280, 800, PlaygroundTheme::Light);
            to_edgeless(&session, None);
            let note_item = |session: &Session| {
                session.view(|view, _| {
                    view.edgeless
                        .authoring
                        .painted_items
                        .iter()
                        .find(|item| item.kind == SpatialItemKind::Note)
                        .cloned()
                        .expect("painted note")
                })
            };
            let note = note_item(&session).id;
            if locked {
                session.view(|view, cx| {
                    let page = view.page_mut().expect("page");
                    page.set_block_prop(
                        &note,
                        "prop:lockedBySelf",
                        SessionValue::Any(Any::True),
                        NOW,
                    )
                    .expect("lock note");
                    view.refresh_document();
                    view.doc_rev += 1;
                    cx.notify();
                });
                if painted {
                    session.frame();
                }
                assert_eq!(note_item(&session).locked, painted);
            }
            let at = session.view(|view, _| {
                let (cx, cy) = note_item_rect_center(view, &note);
                let origin = view.canvas_rect_cached().0;
                view.edgeless
                    .camera
                    .world_to_screen(point(px(cx), px(cy)), origin)
            });
            let blocks = |session: &Session| {
                block(session, &note).map(|n| n.walk().map(|b| b.id.clone()).collect::<Vec<_>>())
            };
            let before = blocks(&session);
            let drop = drop_at(&session, "doc:target", at).expect("note drop");
            assert!(write_at(&session, "doc:target", at));
            match drop.place {
                ExternalDropPlace::Flow { parent_id, index } => {
                    assert!(!locked);
                    assert!(before.as_ref().is_some_and(|ids| ids.contains(&parent_id)));
                    let card = children(&session, &parent_id)[index].clone();
                    assert!(matches!(
                        block(&session, &card).map(|node| node.content),
                        Some(BlockContent::EmbedLinkedDoc { .. })
                    ));
                }
                ExternalDropPlace::Canvas { .. } => {
                    assert!(locked);
                    assert_eq!(blocks(&session), before, "the locked note stays as it was");
                    let synced = session.view(|view, _| {
                        view.page_snapshot().is_some_and(|snapshot| {
                            snapshot.root.iter().flat_map(|root| root.walk()).any(|node| {
                                matches!(&node.content, BlockContent::EmbedSyncedDoc { page_id, .. } if page_id == "doc:target")
                            })
                        })
                    });
                    assert!(synced, "painted {painted}");
                }
            }
        }
    }

    #[test]
    fn external_drop_uses_the_frozen_canvas_point_if_the_note_locks_during_the_read() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        to_edgeless(&session, None);
        update(&session, |view, window, cx| {
            let note = view
                .edgeless
                .authoring
                .painted_items
                .iter()
                .find(|item| item.kind == SpatialItemKind::Note)
                .expect("painted note")
                .id
                .clone();
            let world = note_item_rect_center(view, &note);
            let origin = view.canvas_rect_cached().0;
            let at = view
                .edgeless
                .camera
                .world_to_screen(point(px(world.0), px(world.1)), origin);
            let target = view
                .external_media_drop(at, (320.0, 180.0), true)
                .expect("drop point");
            assert!(matches!(target.place, ExternalDropPlace::Flow { .. }));
            let (_, x, y) = target.note_fallback.as_ref().expect("fallback point");
            let expected = (*x, *y);
            view.page_mut()
                .expect("page")
                .set_block_prop(
                    &note,
                    "prop:lockedBySelf",
                    SessionValue::Any(Any::True),
                    NOW,
                )
                .expect("lock note");
            view.refresh_document();
            assert!(view.drop_external_media(
                target,
                vec![],
                vec!["https://example.com/frozen-note".into()],
                0,
                window,
                cx,
            ));
            let root = view
                .page_snapshot()
                .and_then(|snapshot| snapshot.root.as_ref())
                .expect("root");
            let surface = root
                .children
                .iter()
                .find(|node| matches!(node.content, BlockContent::Surface { .. }))
                .expect("surface");
            let bookmark = surface
                .children
                .iter()
                .find(|node| matches!(&node.content, BlockContent::Bookmark { url, .. } if url == "https://example.com/frozen-note"))
                .expect("canvas bookmark");
            let frame = parse_xywh(bookmark.props["prop:xywh"].as_str().expect("frame"))
                .expect("coordinates");
            let expected = blocksuite_playground_doc::session::PageDocSession::format_xywh([
                f64::from(expected.0),
                f64::from(expected.1),
                f64::from(frame.w),
                f64::from(frame.h),
            ]);
            assert_eq!(frame, parse_xywh(&expected).expect("wire coordinates"));
        });
    }

    fn note_item_rect_center(view: &PlaygroundView, note: &str) -> (f32, f32) {
        view.edgeless
            .authoring
            .painted_items
            .iter()
            .find(|item| item.id == note)
            .map(|item| item.rect.center())
            .expect("painted note")
    }

    #[test]
    fn a_first_move_outside_the_view_past_the_threshold_ends_the_drag_and_a_click_selects() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        let quote = element(&session.frame(), "page.block.showcase-quote").bounds;
        let anchor = (quote.x + 40.0, quote.y + 12.0);
        let press = || {
            session.overlay(OverlayEvent::DragHandlePress {
                block_id: "showcase-quote".into(),
                anchor,
            });
        };
        // The press goes straight to the title bar: the first move leaves the view.
        press();
        let outside = point(px(640.0), px(4.0));
        let exit = update(&session, |view, window, cx| {
            view.escape_block_drag(outside, None, window, cx)
        });
        assert_eq!(
            exit,
            Some(super::BlockDragExit {
                card: None,
                suspended: false
            })
        );
        assert!(session.view(|view, _| view.overlays().dragged_block().is_none()));
        // A press that stays inside the threshold is a click: it selects the block.
        press();
        let near = point(px(anchor.0 + 1.0), px(anchor.1 + 1.0));
        let exit = update(&session, |view, window, cx| {
            view.escape_block_drag(near, None, window, cx)
        });
        assert_eq!(exit, None);
        session.release(anchor.0 + 1.0, anchor.1 + 1.0);
        assert_eq!(
            session.view(|view, _| view.editor.block_selection.clone()),
            vec!["showcase-quote".to_string()]
        );
    }

    #[test]
    fn a_block_drag_that_leaves_the_view_names_its_first_top_level_card_that_the_view_shows() {
        let session = open(1280, 800, PlaygroundTheme::Light);
        add_blocks(
            &session,
            vec![
                ("card-a", linked("doc:a"), "showcase-note", 0),
                (
                    "card-b",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "doc:b".into(),
                        caption: String::new(),
                    },
                    "showcase-note",
                    1,
                ),
                (
                    "holder",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Holder".into(),
                    },
                    "showcase-note",
                    2,
                ),
                ("card-c", linked("doc:c"), "holder", 0),
            ],
        );
        let inside = (640.0, 400.0);
        let outside = point(px(640.0), px(4.0));
        for (selection, handle, doc) in [
            (
                vec!["card-b", "showcase-quote"],
                "showcase-quote",
                Some(("card-b", "doc:b")),
            ),
            (
                vec!["card-a", "card-b"],
                "card-b",
                Some(("card-a", "doc:a")),
            ),
            (vec!["holder"], "holder", None),
        ] {
            let rev = session.view(|view, _| view.doc_rev());
            session.view(|view, _| {
                view.editor.block_selection = selection.iter().map(|id| id.to_string()).collect();
            });
            session.overlay(OverlayEvent::DragStart(handle.into()));
            session.pointer(inside.0, inside.1, true);
            let still_inside = point(px(inside.0), px(inside.1));
            assert_eq!(
                update(&session, |view, window, cx| view.escape_block_drag(
                    still_inside,
                    None,
                    window,
                    cx
                )),
                None
            );
            let exit = update(&session, |view, window, cx| {
                view.escape_block_drag(outside, None, window, cx)
            });
            assert_eq!(
                exit.map(|exit| exit.card),
                Some(doc.map(|(block_id, doc)| super::DocCard {
                    block_id: block_id.into(),
                    doc: doc.into(),
                })),
                "{selection:?}"
            );
            assert!(session.view(|view, _| view.overlays().dragged_block().is_none()));
            // The drag does not come back inside the view, and the release writes nothing.
            session.pointer(inside.0, inside.1, true);
            assert!(session.view(|view, _| view.overlays().tree_drop_target().is_none()));
            session.release(inside.0, inside.1);
            assert_eq!(session.view(|view, _| view.doc_rev()), rev);
            assert!(
                !session
                    .frame()
                    .elements
                    .contains_key("overlay.drop_indicator")
            );
        }
        assert_eq!(
            update(&session, |view, window, cx| view
                .escape_block_drag(outside, None, window, cx)),
            None
        );
        for (block_id, doc, shown) in [
            ("card-a", "doc:a", true),
            ("card-b", "doc:b", true),
            ("card-a", "doc:b", false),
            ("holder", "doc:c", false),
            ("gone", "doc:a", false),
        ] {
            let actual = session.view(|view, _| view.shows_doc_card(block_id, doc));
            assert_eq!(actual, shown, "{block_id} {doc}");
        }
    }
}
