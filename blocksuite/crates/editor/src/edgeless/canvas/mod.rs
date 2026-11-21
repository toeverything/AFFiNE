//! Spatial Edgeless canvas state, layout caching, and world-space item preparation.

mod surface_block;

pub use surface_block::{
    EMBED_SYNCED_HEADER_HEIGHT, canvas_caption_shift, embed_synced_pre_fold_height,
};
pub(super) use surface_block::{PaintSurfaceBlock, SyncedDocCard, prepare_surface_block};

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    sync::{Arc, Weak},
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot};
use serde_json::Value as JsonValue;
use ui::{BorderStyle, Bounds, Hsla, Pixels, Point, SharedString, Size, point, px};

use crate::{
    block_flow::{
        BlockFlow, CaptionDraft, EDITOR_FONT_SIZE_DEFAULT, EditorFontStyle, EditorTypography,
        FlowLayout, ImageSlot, InlineLayout,
    },
    editor_session::{DocPoint, DocumentSelection},
    surface::{SurfaceLayout, WorldBounds},
    theme::{Palette, PlaygroundTheme},
};

use super::{EdgelessAuthoringState, EdgelessCamera, WorldRect, parse_xywh};

pub const EDGELESS_VIEWPORT_ID: &str = "edgeless.viewport";
/// Inner padding of an `affine:note` card on the Edgeless canvas (world px).
pub const NOTE_CARD_PADDING: f32 = 24.0;
pub(super) const NOTE_ORDER_BADGE_SIZE: f32 = 24.0;
pub(super) const NOTE_ORDER_BADGE_GAP: f32 = 6.0;
/// Minimum world width of an `affine:note` card on the Edgeless canvas (matching BlockSuite `0.27.5`).
pub const NOTE_MIN_WIDTH: f32 = 218.0;
/// Minimum world height of an `affine:note` card (BlockSuite `0.27.5` `NOTE_MIN_HEIGHT`). A Note that
/// the Note tool drags out taller than this is stored collapsed at the dragged height.
pub const NOTE_MIN_HEIGHT: f32 = 92.0;
/// World distance from the pointer to the left and top edges of a Note that the Note tool creates
/// (BlockSuite `0.27.5` `DEFAULT_NOTE_OFFSET_X` / `DEFAULT_NOTE_OFFSET_Y`, independent of the zoom).
pub const DEFAULT_NOTE_OFFSET_X: f32 = 30.0;
pub const DEFAULT_NOTE_OFFSET_Y: f32 = 40.0;
/// BlockSuite `0.27.5` `EDGELESS_TEXT_BLOCK_MIN_WIDTH` / `EDGELESS_TEXT_BLOCK_MIN_HEIGHT`.
/// Times the zoom, they give the world size of the box that a new `affine:edgeless-text`
/// starts with, centered on the pointer.
pub const EDGELESS_TEXT_BLOCK_MIN_WIDTH: f32 = 50.0;
pub const EDGELESS_TEXT_BLOCK_MIN_HEIGHT: f32 = 50.0;
/// World width and height that BlockSuite `0.27.5` measures into a new auto-width
/// `affine:edgeless-text` with one empty line (the `220px` container `min-width` and one line).
pub const EDGELESS_TEXT_AUTO_MIN_WIDTH: f32 = 220.0;
pub const EDGELESS_TEXT_LINE_HEIGHT: f32 = 26.0;
/// Default corner radius of an `affine:note` card (world px).
pub(super) const CARD_RADIUS: f32 = 8.0;
/// Corner radius of an `affine:frame` container (world px, matching BlockSuite).
pub(super) const FRAME_RADIUS: f32 = 2.0;
/// Screen-space Frame title pill height and vertical gap above the frame top edge (screen px).
pub(super) const FRAME_TITLE_HEIGHT: f32 = 22.0;
pub(super) const FRAME_TITLE_GAP: f32 = 4.0;
/// Screen-space zoom bar constants (concentric radii: outer 8 - pad 4 == inner 4).
pub(super) const ZOOM_BAR_MARGIN: f32 = 12.0;
pub(super) const ZOOM_BAR_PAD: f32 = 4.0;
pub(super) const ZOOM_BAR_RADIUS: f32 = 8.0;
pub(super) const ZOOM_BTN_RADIUS: f32 = 4.0;
pub(super) const ZOOM_BTN_HEIGHT: f32 = 28.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NoteLayoutKey {
    pub(super) doc_rev: u64,
    pub(super) width_bits: u32,
    pub(super) scale_bits: u32,
    pub(super) theme: PlaygroundTheme,
    pub(super) env_rev: u64,
    pub(super) preview_rev: (u64, u64),
    pub(super) preedit_nonce: u64,
    pub(super) is_rtl: bool,
    pub(super) form_factor: crate::block_flow::FormFactor,
    pub(super) utc_offset_minutes: i32,
    pub(super) font_cache_key: (u64, usize),
    pub(super) scale_factor_bits: u32,
}

impl NoteLayoutKey {
    pub(super) fn from_input(
        input: &EdgelessRenderInput<'_>,
        width: f32,
        scale: f32,
        window: &ui::Window,
    ) -> Self {
        Self {
            doc_rev: input.doc_rev,
            width_bits: width.to_bits(),
            scale_bits: scale.to_bits(),
            theme: input.theme,
            env_rev: input.env_rev,
            preview_rev: (
                input.preview_rev,
                input.doc_directory.map_or(0, |d| d.members_revision()),
            ),
            preedit_nonce: input.preedit_nonce,
            is_rtl: input.direction.is_rtl(),
            form_factor: input.form_factor,
            utc_offset_minutes: input.utc_offset_minutes,
            font_cache_key: window.text_system().font_cache_key(),
            scale_factor_bits: window.scale_factor().to_bits(),
        }
    }
}

pub(super) struct CachedNoteFlow {
    pub(super) flow: BlockFlow,
    pub(super) key: NoteLayoutKey,
    pub(super) layout: Rc<FlowLayout>,
    pub(super) order_badge: Option<(super::NoteOrderBadgeKey, Rc<InlineLayout>)>,
}

impl CachedNoteFlow {
    pub(super) fn empty(
        width: f32,
        theme: PlaygroundTheme,
        is_rtl: bool,
        form_factor: crate::block_flow::FormFactor,
        direction: ui::Direction,
    ) -> Self {
        Self {
            flow: BlockFlow::new(),
            key: NoteLayoutKey {
                doc_rev: u64::MAX,
                width_bits: 0,
                scale_bits: 0,
                theme,
                env_rev: 0,
                preview_rev: (0, 0),
                preedit_nonce: 0,
                is_rtl: !is_rtl,
                form_factor,
                utc_offset_minutes: 0,
                font_cache_key: (0, 0),
                scale_factor_bits: 0,
            },
            layout: Rc::new(FlowLayout {
                blocks: Vec::new(),
                width,
                height: 0.0,
                direction,
                stats: Default::default(),
                lookup: Default::default(),
            }),
            order_badge: None,
        }
    }
}

pub fn world_rect(b: Bounds<Pixels>) -> WorldRect {
    WorldRect::new(
        b.origin.x.into(),
        b.origin.y.into(),
        b.size.width.into(),
        b.size.height.into(),
    )
}
pub fn world_bounds(r: WorldRect, rotate: f32) -> WorldBounds {
    WorldBounds {
        xywh: [r.x.into(), r.y.into(), r.w.into(), r.h.into()],
        rotate: rotate.into(),
    }
}
pub fn rotated_bounds(r: WorldRect, degrees: f32) -> WorldRect {
    world_rect(world_bounds(r, degrees).aabb().ui())
}

/// Persistent Edgeless camera, interaction state, and cached per-Note/EdgelessText layouts.
#[derive(Default)]
pub struct EdgelessCanvasState {
    pub camera: EdgelessCamera,
    pub camera_initialized: bool,
    pub drag_pan_anchor: Option<Point<Pixels>>,
    pub authoring: EdgelessAuthoringState,
    /// Remote collaborators' Edgeless cursors and selections derived from room awareness.
    pub remote_peers: Vec<super::EdgelessRemotePeer>,
    pub(super) surfaces: Option<super::CachedSurfaces>,
    pub(super) frame_headers: HashMap<String, super::CachedFrameHeader>,
    pub(super) prepared_scene: Option<super::CachedSpatialScene>,
    pub(super) group_order: Option<super::CachedGroupOrder>,
    pub(super) note_flows: HashMap<String, CachedNoteFlow>,
    note_font_family: Option<SharedString>,
    pub(super) text_flows: HashMap<String, CachedNoteFlow>,
    pub(super) surface_block_flows: HashMap<String, CachedNoteFlow>,
    /// Caption being edited in place, laid out into the canvas block it belongs to.
    pub caption_draft: Option<CaptionDraft>,
    /// Live `(block_id, width, height)` of an image being resized inside an edited Note.
    pub image_resize_preview: Option<(String, f32, f32)>,
    /// Note id and host database view revision last given by [`Self::sync_note_database_state`].
    pub(super) note_database_rev: Option<(String, u64)>,
    /// Number of block bodies laid out during the most recent Edgeless frame.
    pub last_frame_relayouts: u64,
    /// Notes and synced-doc embeds that can carry a header, indexed per page snapshot.
    pub note_headers: NoteHeaderIndexCache,
    /// Temporary whitelist of element ids kept visible during offscreen image capture.
    pub capture_keep_ids: Option<BTreeSet<String>>,
    /// Mirrors JS `0.27.5` `enable_advanced_block_visibility` (default `false`), gating the
    /// Page reading-order badge on selected Page-visible Notes.
    pub enable_advanced_block_visibility: bool,
    /// One-shot proof token for an in-place committed single-Shape geometry patch.
    pub pending_surface_geom_patch: Option<super::PendingSurfaceGeomPatch>,
}

/// A root Note that can carry a header: its position in `root.children` and its id hash.
#[derive(Clone, Copy)]
pub struct NoteHeaderEntry {
    pub child_index: usize,
    pub id_hash: u64,
}

/// A surface `embed-synced-doc` block: the page it shows and its id hash.
pub struct EmbedHeaderEntry {
    pub target_page_id: String,
    pub id_hash: u64,
    pub folded: bool,
}

/// Header index of one page snapshot. `sync` rebuilds it only when the document epoch, the
/// page, the document revision, or the snapshot allocation changes. The held `Weak` keeps the
/// allocation alive, so a later snapshot can never reuse the address of the indexed one.
#[derive(Default)]
pub struct NoteHeaderIndexCache {
    source: Option<(u64, String, u64, Option<Weak<PageSnapshot>>)>,
    first_page_note: Option<usize>,
    notes: HashMap<String, NoteHeaderEntry>,
    surface_embeds: HashMap<String, EmbedHeaderEntry>,
}

impl NoteHeaderIndexCache {
    pub fn clear(&mut self) {
        self.source = None;
        self.first_page_note = None;
        self.notes.clear();
        self.surface_embeds.clear();
    }

    pub fn drop_snapshot_weak(&mut self) {
        if let Some((_, _, _, weak)) = &mut self.source {
            *weak = None;
        }
    }
    pub(super) fn advance_doc_rev_if_detached(&mut self, from_doc_rev: u64, to_doc_rev: u64) {
        if let Some((_, _, rev, None)) = &mut self.source
            && *rev == from_doc_rev
        {
            *rev = to_doc_rev;
        }
    }
    pub fn sync(&mut self, doc_epoch: u64, page_id: &str, doc_rev: u64, snap: &Arc<PageSnapshot>) {
        if let Some((epoch, page, rev, weak)) = &mut self.source
            && (*epoch, page.as_str(), *rev) == (doc_epoch, page_id, doc_rev)
            && weak
                .as_ref()
                .is_none_or(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(snap)))
        {
            if weak.is_none() {
                *weak = Some(Arc::downgrade(snap));
            }
            return;
        }
        self.first_page_note = None;
        self.notes.clear();
        self.surface_embeds.clear();
        for (child_index, node) in snap.root.iter().flat_map(|r| r.children.iter().enumerate()) {
            match &node.content {
                BlockContent::Note { .. } => {
                    if !node.is_edgeless_only() {
                        self.first_page_note.get_or_insert(child_index);
                    }
                    let entry = NoteHeaderEntry {
                        child_index,
                        id_hash: fnv1a_64(&node.id),
                    };
                    self.notes.insert(node.id.clone(), entry);
                }
                BlockContent::Surface { .. } => {
                    for child in &node.children {
                        if let BlockContent::EmbedSyncedDoc { page_id, .. } = &child.content {
                            let entry = EmbedHeaderEntry {
                                target_page_id: page_id.clone(),
                                id_hash: fnv1a_64(&child.id),
                                folded: embed_synced_pre_fold_height(child).is_some(),
                            };
                            self.surface_embeds.insert(child.id.clone(), entry);
                        }
                    }
                }
                _ => {}
            }
        }
        self.source = Some((
            doc_epoch,
            page_id.to_owned(),
            doc_rev,
            Some(Arc::downgrade(snap)),
        ));
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.surface_embeds.is_empty()
    }

    pub fn first_page_note(&self) -> Option<usize> {
        self.first_page_note
    }

    pub fn note(&self, id: &str) -> Option<NoteHeaderEntry> {
        self.notes.get(id).copied()
    }

    pub fn surface_embed(&self, id: &str) -> Option<&EmbedHeaderEntry> {
        self.surface_embeds.get(id)
    }
}

/// 64-bit FNV-1a hash, stable across runs and targets.
fn fnv1a_64(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

pub(super) fn is_spatial_surface_block(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::Image { .. }
            | BlockContent::Attachment { .. }
            | BlockContent::Bookmark { .. }
            | BlockContent::EmbedLinkedDoc { .. }
            | BlockContent::EmbedSyncedDoc { .. }
            | BlockContent::ExternalEmbed { .. }
    ) && node
        .props
        .get("prop:xywh")
        .and_then(JsonValue::as_str)
        .and_then(parse_xywh)
        .is_some()
}

/// Collect spatial blocks (`Frame`, Edgeless-visible `Note`, `EdgelessText`, and positioned
/// surface embed/image blocks) from `root.children` and any `BlockContent::Surface`'s children.
pub fn spatial_blocks(root: &BlockNode) -> Vec<&BlockNode> {
    let mut out = Vec::new();
    for child in &root.children {
        match &child.content {
            BlockContent::Surface { .. } => {
                for sub in &child.children {
                    if is_spatial_block(sub) {
                        out.push(sub);
                    }
                }
            }
            _ if is_spatial_block(child) => out.push(child),
            _ => {}
        }
    }
    out
}

fn is_spatial_block(node: &BlockNode) -> bool {
    match &node.content {
        BlockContent::Frame { .. } | BlockContent::EdgelessText { .. } => true,
        BlockContent::Note {
            display_mode,
            hidden: false,
            ..
        } => *display_mode != NoteDisplayMode::DocOnly,
        _ => is_spatial_surface_block(node),
    }
}

fn edgeless_prop<'a>(
    node: &'a BlockNode,
    flat_key: &str,
    nested: &[&str],
) -> Option<&'a JsonValue> {
    if let Some(v) = node.props.get(flat_key) {
        return Some(v);
    }
    let mut cur = node.props.get("prop:edgeless")?;
    for seg in nested {
        cur = cur.get(*seg)?;
    }
    Some(cur)
}

pub fn note_scale(node: &BlockNode) -> f32 {
    edgeless_prop(node, "prop:edgeless.scale", &["scale"])
        .and_then(JsonValue::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(0.1, 10.0)
}

pub fn note_collapse(node: &BlockNode) -> bool {
    edgeless_prop(node, "prop:edgeless.collapse", &["collapse"])
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

pub fn note_collapsed_height(node: &BlockNode) -> Option<f64> {
    edgeless_prop(node, "prop:edgeless.collapsedHeight", &["collapsedHeight"])
        .and_then(JsonValue::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub fn note_border_style(node: &BlockNode) -> Option<(BorderStyle, f32)> {
    let style = edgeless_prop(
        node,
        "prop:edgeless.style.borderStyle",
        &["style", "borderStyle"],
    )
    .and_then(JsonValue::as_str)
    .unwrap_or("none");
    let border_style = match style {
        "solid" => BorderStyle::Solid,
        "dash" | "dashed" => BorderStyle::Dashed,
        _ => return None,
    };
    let size = edgeless_prop(
        node,
        "prop:edgeless.style.borderSize",
        &["style", "borderSize"],
    )
    .and_then(JsonValue::as_f64)
    .map(|v| v as f32)
    .filter(|v| v.is_finite() && *v >= 0.0)
    .unwrap_or(4.0);
    if size <= 0.0 {
        None
    } else {
        Some((border_style, size))
    }
}

pub fn note_border_radius(node: &BlockNode) -> f32 {
    edgeless_prop(
        node,
        "prop:edgeless.style.borderRadius",
        &["style", "borderRadius"],
    )
    .and_then(JsonValue::as_f64)
    .map(|v| v as f32)
    .filter(|v| v.is_finite() && *v >= 0.0)
    .unwrap_or(CARD_RADIUS)
}

pub fn note_shadow_type(node: &BlockNode) -> &str {
    edgeless_prop(
        node,
        "prop:edgeless.style.shadowType",
        &["style", "shadowType"],
    )
    .and_then(JsonValue::as_str)
    .unwrap_or("--affine-note-shadow-box")
}

impl EdgelessCanvasState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_camera(&mut self, pan_x: f32, pan_y: f32, zoom: f32) {
        self.camera = EdgelessCamera::new(pan_x, pan_y, zoom);
        self.camera_initialized = true;
    }

    pub fn ensure_camera_initialized(
        &mut self,
        snapshot: &PageSnapshot,
        viewport_size: Size<Pixels>,
    ) {
        if !self.camera_initialized
            && f32::from(viewport_size.width) > 0.0
            && f32::from(viewport_size.height) > 0.0
        {
            let bounds = self.scene_world_bounds(snapshot);
            self.camera.fit_to_bounds(bounds, viewport_size, 48.0);
            self.camera_initialized = true;
        }
    }

    pub fn cached_block_layout(&self, block_id: &str, is_note: bool) -> Option<Rc<FlowLayout>> {
        if is_note {
            self.note_flows.get(block_id).map(|c| c.layout.clone())
        } else {
            self.text_flows.get(block_id).map(|c| c.layout.clone())
        }
    }

    /// Give the cached flow of Note `note_id` the host's database view state (active view,
    /// search, collapsed groups, authoring previews), so the canvas paints the view that the
    /// host's database hit targets describe. The Note lays out again only when that state
    /// changed.
    pub fn sync_note_database_state(
        &mut self,
        note_id: &str,
        state: &crate::database::DatabaseFlowState,
    ) {
        let rev = (note_id.to_string(), state.revision());
        if self.note_database_rev.as_ref() == Some(&rev) {
            return;
        }
        let Some(entry) = self.note_flows.get_mut(note_id) else {
            return;
        };
        entry.flow.database_state = state.clone();
        // No document has this revision, so the next frame lays the Note out again, and the
        // hit and selection geometry follows the new height.
        entry.key.doc_rev = u64::MAX;
        self.surfaces = None;
        self.prepared_scene = None;
        self.group_order = None;
        self.note_database_rev = Some(rev);
    }

    /// Cached flow of a canvas media block (`image`, bookmark, attachment, or embed card).
    pub fn cached_surface_block_layout(&self, block_id: &str) -> Option<Rc<FlowLayout>> {
        self.surface_block_flows
            .get(block_id)
            .map(|c| c.layout.clone())
    }

    pub fn set_zoom_centered(
        &mut self,
        zoom: f32,
        viewport_origin: Point<Pixels>,
        viewport_size: Size<Pixels>,
    ) {
        let center = point(
            px(f32::from(viewport_origin.x) + f32::from(viewport_size.width) * 0.5),
            px(f32::from(viewport_origin.y) + f32::from(viewport_size.height) * 0.5),
        );
        self.camera.zoom_at(zoom, center, viewport_origin);
        self.camera_initialized = true;
    }

    pub fn set_pan(&mut self, pan_x: f32, pan_y: f32) {
        self.camera.pan_x = pan_x;
        self.camera.pan_y = pan_y;
        self.camera_initialized = true;
    }

    /// Set the family of note content and invalidate its saved layout.
    pub fn set_note_font_family(&mut self, family: Option<SharedString>) -> bool {
        if self.note_font_family == family {
            return false;
        }
        self.note_font_family = family;
        for note in self.note_flows.values_mut() {
            note.key.doc_rev = u64::MAX;
        }
        self.surfaces = None;
        self.prepared_scene = None;
        self.group_order = None;
        true
    }

    pub fn note_typography(&self) -> Option<EditorTypography> {
        self.note_font_family.clone().map(|family| {
            EditorTypography::new(EditorFontStyle::Custom, EDITOR_FONT_SIZE_DEFAULT)
                .with_custom_family(Some(family))
        })
    }

    pub fn cached_note_layout(&self, id: &str) -> Option<Rc<FlowLayout>> {
        self.note_flows.get(id).map(|entry| entry.layout.clone())
    }

    pub fn cached_surface_layouts(&self) -> Option<Rc<[SurfaceLayout]>> {
        self.surfaces.as_ref().map(|s| s.layouts.clone())
    }

    pub fn cached_text_layout(&self, id: &str) -> Option<Rc<FlowLayout>> {
        self.text_flows.get(id).map(|entry| entry.layout.clone())
    }

    /// Compute the bounding box of all Edgeless-visible Frames, Notes, EdgelessTexts, and
    /// Surface elements (including auto-laid-out Mindmaps, even before the first paint pass).
    pub fn scene_world_bounds(&self, snapshot: &PageSnapshot) -> WorldRect {
        let mut union = WorldRect::default();
        let Some(root) = &snapshot.root else {
            return union;
        };
        let mut external = BTreeMap::new();
        for child in spatial_blocks(root) {
            match &child.content {
                BlockContent::Frame { xywh, .. } => {
                    if let Some(rect) = parse_xywh(xywh) {
                        external.insert(child.id.clone(), world_bounds(rect, 0.0));
                        let with_title = WorldRect::new(
                            rect.x,
                            rect.y - FRAME_TITLE_HEIGHT - FRAME_TITLE_GAP,
                            rect.w,
                            rect.h + FRAME_TITLE_HEIGHT + FRAME_TITLE_GAP,
                        );
                        union = union.union(with_title);
                    }
                }
                BlockContent::Note {
                    display_mode,
                    xywh,
                    hidden,
                    ..
                } if !hidden && *display_mode != NoteDisplayMode::DocOnly => {
                    let mut rect =
                        parse_xywh(xywh).unwrap_or(WorldRect::new(0.0, 0.0, 800.0, 95.0));
                    let scale = note_scale(child);
                    if !note_collapse(child)
                        && let Some(cached) = self.note_flows.get(&child.id)
                    {
                        rect.h = rect
                            .h
                            .max((cached.layout.height + 2.0 * NOTE_CARD_PADDING) * scale);
                    }
                    external.insert(child.id.clone(), world_bounds(rect, 0.0));
                    union = union.union(rect);
                }
                BlockContent::EdgelessText { xywh } => {
                    if let Some(mut rect) = parse_xywh(xywh) {
                        let scale = prop_f32(child, "prop:scale", 1.0).clamp(0.1, 10.0);
                        let rot = prop_f32(child, "prop:rotate", 0.0);
                        if let Some(cached) = self.text_flows.get(&child.id) {
                            rect.h = (cached.layout.height * scale).max(rect.h);
                        }
                        external.insert(child.id.clone(), world_bounds(rect, rot));
                        union = union.union(rotated_bounds(rect, rot));
                    }
                }
                _ if is_spatial_surface_block(child) => {
                    if let Some(rect) = child
                        .props
                        .get("prop:xywh")
                        .and_then(JsonValue::as_str)
                        .and_then(parse_xywh)
                    {
                        let rot = prop_f32(child, "prop:rotate", 0.0);
                        external.insert(child.id.clone(), world_bounds(rect, rot));
                        union = union.union(rotated_bounds(rect, rot));
                    }
                }
                _ => {}
            }
        }
        if let Some(surfaces) = &self.surfaces {
            for layout in surfaces.layouts.iter() {
                for (_, bounds) in layout.bounds() {
                    union = union.union(world_rect(bounds));
                }
            }
        } else {
            for node in &root.children {
                if let BlockContent::Surface { elements, .. } = &node.content {
                    let (bounds, collapsed_hidden) =
                        crate::surface::resolve_surface_scene_bounds(elements, &external);
                    for el in elements
                        .iter()
                        .filter(|el| !el.hidden && !collapsed_hidden.contains(&el.id))
                    {
                        if let Some(b) = bounds.get(&el.id) {
                            union = union.union(world_rect(b.aabb().ui()));
                        }
                    }
                }
            }
        }
        union
    }
}

/// Resolved frame card ready to paint on the GPU canvas.
pub(super) struct PaintFrame {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) title_hidden: bool,
    pub(super) index: String,
    pub(super) frame_children: Rc<[String]>,
    pub(super) rect: WorldRect,
    pub(super) title_inline: Rc<InlineLayout>,
    pub(super) title_pill_rect: WorldRect,
    pub(super) title_pill_screen_size: (f32, f32),
    pub(super) title_pill_bg: Hsla,
    pub(super) title_color: Hsla,
    pub(super) fill: Option<Hsla>,
    pub(super) locked: bool,
}

/// Resolved note card with its cached `FlowLayout`.
pub(super) struct PaintNote {
    pub(super) id: String,
    pub(super) index: String,
    pub(super) rect: WorldRect,
    pub(super) scale: f32,
    pub(super) border: Option<(BorderStyle, f32)>,
    /// The theme border color (`palette.border`) the border paints with.
    pub(super) border_color: Hsla,
    pub(super) border_radius: f32,
    pub(super) shadows: Vec<ui::BoxShadow>,
    pub(super) fill: Hsla,
    pub(super) layout: Rc<FlowLayout>,
    pub(super) locked: bool,
    /// Pre-laid-out 1-based Page reading-order badge, populated ONLY when this Page-visible Note
    /// is selected (matching BlockSuite `edgeless-auto-connect`). Zero work on unselected Notes.
    pub(super) page_order_badge: Option<Rc<InlineLayout>>,
}

/// Resolved edgeless-text block with its cached `FlowLayout` and rotation/scale.
pub(super) struct PaintEdgelessText {
    pub(super) world_aabb: WorldRect,
    pub(super) id: String,
    pub(super) index: String,
    pub(super) rect: WorldRect,
    pub(super) scale: f32,
    pub(super) rotate_deg: f32,
    pub(super) layout: Rc<FlowLayout>,
}

/// Resolve a BlockSuite `{ light, dark }` color map or string color token against `theme`.
pub fn resolve_edgeless_color(value: &JsonValue, theme: PlaygroundTheme) -> Option<Hsla> {
    let raw = match value {
        JsonValue::String(s) => s.as_str(),
        JsonValue::Object(map) => {
            let key = match theme {
                PlaygroundTheme::Light => "light",
                PlaygroundTheme::Dark => "dark",
            };
            map.get(key)
                .and_then(JsonValue::as_str)
                .or_else(|| map.get("normal").and_then(JsonValue::as_str))?
        }
        _ => return None,
    };
    if raw.eq_ignore_ascii_case("transparent") || raw.is_empty() {
        return Some(Hsla::transparent_black());
    }
    theme.css_color(raw)
}

pub fn prop_f32(node: &BlockNode, key: &str, default: f32) -> f32 {
    node.props
        .get(key)
        .and_then(JsonValue::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

pub fn prop_bool(node: &BlockNode, key: &str, default: bool) -> bool {
    node.props
        .get(key)
        .and_then(JsonValue::as_bool)
        .unwrap_or(default)
}

/// Extract the container-level `prop:color` override for an `affine:edgeless-text` node.
pub(super) fn edgeless_text_color_override(
    node: &BlockNode,
    theme: PlaygroundTheme,
) -> Option<Hsla> {
    node.props
        .get("prop:color")
        .and_then(|v| resolve_edgeless_color(v, theme))
        .filter(|c| !c.is_transparent())
}

/// Inputs needed to prepare and build one Edgeless canvas frame.
pub struct EdgelessRenderInput<'a> {
    pub snapshot: &'a PageSnapshot,
    pub doc_rev: u64,
    pub env_rev: u64,
    pub preview_rev: u64,
    pub preedit_nonce: u64,
    pub theme: PlaygroundTheme,
    pub palette: &'a Palette,
    pub page_titles: &'a BTreeMap<String, String>,
    pub images: &'a HashMap<String, ImageSlot>,
    pub pdf_previews: Option<&'a HashMap<String, crate::block_flow::PdfPreviewPage>>,
    pub audio_paints: Option<&'a HashMap<String, crate::block_flow::AudioPlaybackPaint>>,
    pub doc_directory: Option<&'a dyn crate::directory::WorkspaceDocDirectory>,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub direction: ui::Direction,
    /// Language of the editor texts. A change must also change `env_rev`.
    pub locale: ui_i18n::Locale,
    pub form_factor: crate::block_flow::FormFactor,
    pub utc_offset_minutes: i32,
    pub utc_offset_at: Option<&'a dyn Fn(i64) -> i32>,
    pub editing_selection: Option<(String, bool, DocumentSelection, DocPoint)>,
    pub local_collapsed: Option<&'a BTreeSet<String>>,
    pub default_code_line_numbers: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::{BlockNode, PageSnapshot};

    #[test]
    fn scene_world_bounds_uses_stored_note_rect_when_collapsed() {
        let note = BlockNode {
            id: "note".into(),
            flavour: "affine:note".into(),
            version: Some(1),
            props: BTreeMap::from([(
                "prop:edgeless".into(),
                serde_json::json!({"collapse": true, "collapsedHeight": 48.0, "scale": 1.5}),
            )]),
            content: BlockContent::Note {
                display_mode: NoteDisplayMode::Both,
                xywh: "[60,90,460,600]".into(),
                background: JsonValue::Null,
                hidden: false,
            },
            children: Vec::new(),
        };
        let snapshot = PageSnapshot {
            doc_id: "doc:board".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: BTreeMap::new(),
                content: BlockContent::Page {
                    title: blocksuite_playground_doc::read::RichText::default(),
                },
                children: vec![note],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let bounds = EdgelessCanvasState::new().scene_world_bounds(&snapshot);
        assert_eq!(bounds, WorldRect::new(60.0, 90.0, 460.0, 600.0));
    }

    #[test]
    fn surface_child_embed_and_image_blocks_are_spatial_and_bounded() {
        let mut embed_props = BTreeMap::new();
        embed_props.insert(
            "prop:xywh".into(),
            JsonValue::String("[120,240,360,200]".into()),
        );
        embed_props.insert("prop:index".into(), JsonValue::String("a1".into()));
        let embed_synced = BlockNode {
            id: "synced-1".into(),
            flavour: "affine:embed-synced-doc".into(),
            version: Some(1),
            props: embed_props,
            content: BlockContent::EmbedSyncedDoc {
                page_id: "doc:child".into(),
                caption: String::new(),
            },
            children: Vec::new(),
        };
        let mut img_props = BTreeMap::new();
        img_props.insert(
            "prop:xywh".into(),
            JsonValue::String("[520,100,240,160]".into()),
        );
        let img_block = BlockNode {
            id: "img-1".into(),
            flavour: "affine:image".into(),
            version: Some(1),
            props: img_props,
            content: BlockContent::Image {
                source_id: "synthetic-blob".into(),
                width: Some(240.0),
                height: Some(160.0),
                caption: String::new(),
                text_align: None,
            },
            children: Vec::new(),
        };
        let surface = BlockNode {
            id: "surface-1".into(),
            flavour: "affine:surface".into(),
            version: Some(5),
            props: BTreeMap::new(),
            content: BlockContent::Surface {
                element_count: 0,
                elements: Vec::new(),
            },
            children: vec![embed_synced, img_block],
        };
        let root = BlockNode {
            id: "page-1".into(),
            flavour: "affine:page".into(),
            version: Some(2),
            props: BTreeMap::new(),
            content: BlockContent::Page {
                title: blocksuite_playground_doc::read::RichText::default(),
            },
            children: vec![surface],
        };
        let found = spatial_blocks(&root);
        let ids: Vec<&str> = found.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["synced-1", "img-1"]);

        let snap = PageSnapshot {
            doc_id: "doc:board".into(),
            surface_ref_registration: Default::default(),
            root: Some(root),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let state = EdgelessCanvasState::new();
        let bounds = state.scene_world_bounds(&snap);
        assert_eq!(bounds.x, 120.0);
        assert_eq!(bounds.y, 100.0);
        assert_eq!(bounds.right(), 760.0);
        assert_eq!(bounds.bottom(), 440.0);
    }

    fn note_header_snapshot(
        notes: impl IntoIterator<Item = (String, NoteDisplayMode)>,
    ) -> Arc<PageSnapshot> {
        Arc::new(PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: BTreeMap::new(),
                content: BlockContent::Page {
                    title: blocksuite_playground_doc::read::RichText::default(),
                },
                children: notes
                    .into_iter()
                    .map(|(id, display_mode)| BlockNode {
                        id,
                        flavour: "affine:note".into(),
                        version: Some(1),
                        props: BTreeMap::new(),
                        content: BlockContent::Note {
                            display_mode,
                            xywh: "[0,0,100,100]".into(),
                            background: JsonValue::Null,
                            hidden: false,
                        },
                        children: Vec::new(),
                    })
                    .collect(),
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        })
    }

    #[test]
    fn note_header_index_matches_linear_page_note_lookup_after_display_mode_changes() {
        use NoteDisplayMode::{Both, DocOnly, EdgelessOnly};

        let mut cache = NoteHeaderIndexCache::default();
        for (rev, (early, late, expected)) in [
            (EdgelessOnly, EdgelessOnly, None),
            (EdgelessOnly, Both, Some(999)),
            (DocOnly, Both, Some(400)),
            (EdgelessOnly, Both, Some(999)),
            (EdgelessOnly, EdgelessOnly, None),
        ]
        .into_iter()
        .enumerate()
        {
            let snap = note_header_snapshot((0..1_000).map(|i| {
                let mode = match i {
                    400 => early,
                    999 => late,
                    _ => EdgelessOnly,
                };
                (i.to_string(), mode)
            }));
            let linear = snap.root.as_ref().and_then(|root| {
                root.children.iter().position(|node| {
                    matches!(node.content, BlockContent::Note { .. }) && !node.is_edgeless_only()
                })
            });
            assert_eq!(linear, expected);
            for _ in 0..2 {
                cache.sync(0, "p", rev as u64, &snap);
                assert_eq!(cache.first_page_note(), linear);
            }
        }
    }

    #[test]
    fn note_header_index_rebuilds_only_for_a_new_epoch_page_revision_or_snapshot() {
        let first = note_header_snapshot([("a".into(), NoteDisplayMode::Both)]);
        let other = note_header_snapshot([("b".into(), NoteDisplayMode::Both)]);
        // (epoch, page, revision, snapshot, indexed note, index kept)
        let steps: [(u64, &str, u64, &Arc<PageSnapshot>, &str, bool); 6] = [
            (0, "p", 1, &first, "a", false),
            (0, "p", 1, &first, "a", true),
            // Another allocation under the same epoch, page, and revision rebuilds it.
            (0, "p", 1, &other, "b", false),
            (1, "p", 1, &other, "b", false),
            (1, "q", 1, &other, "b", false),
            (1, "q", 2, &other, "b", false),
        ];
        let mut cache = NoteHeaderIndexCache::default();
        let marker = NoteHeaderEntry {
            child_index: usize::MAX,
            id_hash: 0,
        };
        for (step, (epoch, page, rev, snap, note, kept)) in steps.into_iter().enumerate() {
            cache.notes.insert("marker".into(), marker);
            cache.sync(epoch, page, rev, snap);
            assert_eq!(cache.note("marker").is_some(), kept, "step {step}");
            let entry = cache
                .note(note)
                .unwrap_or_else(|| panic!("step {step}: {note}"));
            assert_eq!(entry.child_index, 0, "step {step}");
            assert_eq!(entry.id_hash, fnv1a_64(note), "step {step}");
            assert!(cache.surface_embed(note).is_none(), "step {step}");
        }
        assert_eq!(fnv1a_64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64("a"), 0xaf63_dc4c_8601_ec8c);
    }
}
