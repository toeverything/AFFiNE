//! Edgeless selection state, reverse paint-order world hit-testing, and polyline AABB caching.

mod authoring;

use std::{
    cell::{OnceCell, Ref, RefCell},
    collections::{BTreeSet, HashMap},
    ops::Range,
    rc::{Rc, Weak},
};

use blocksuite_playground_doc::read::ShapeType;
use ui::{CursorStyle, Pixels, Point, point, px};

use super::{
    DragItemInitial, EdgelessCamera, EdgelessCanvasState, EdgelessGesture, EdgelessInlineEdit,
    EdgelessLabelEditor, EdgelessProps, EdgelessTool, ElementSubMenu, LinkPicker, LiveGeomOverride,
    NOTE_MIN_WIDTH, QuickConnectHoverState, ResizeMode, ShapePreset, SurfaceCardRegistry,
    WorldRect, constrain_shift_drag, distance_to_polyline, edgeless_handle_cursor,
    hit_test_auto_complete_arrow, point_in_rotated_rect, resized_rect_constrained,
    resolve_card_resize, rotate_point_around, rotated_bounds, snap_connector_port_on_items,
};

use super::mindmap_controls::MindmapNodeControls;

type PolylineAabbSlots = Box<[OnceCell<Option<[f32; 4]>>]>;
type PolylineAabbCache = (Weak<[SpatialItemInfo]>, PolylineAabbSlots);

/// Interactive handle on the current Edgeless selection box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleKind {
    NW,
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    Rotate,
    DragHandle,
    ConnectorStart,
    ConnectorEnd,
}

impl HandleKind {
    pub const RESIZE_HANDLES: [Self; 8] = [
        Self::NW,
        Self::N,
        Self::NE,
        Self::E,
        Self::SE,
        Self::S,
        Self::SW,
        Self::W,
    ];

    pub fn snapshot_id(self) -> &'static str {
        match self {
            Self::NW => "edgeless.handle.nw",
            Self::N => "edgeless.handle.n",
            Self::NE => "edgeless.handle.ne",
            Self::E => "edgeless.handle.e",
            Self::SE => "edgeless.handle.se",
            Self::S => "edgeless.handle.s",
            Self::SW => "edgeless.handle.sw",
            Self::W => "edgeless.handle.w",
            Self::Rotate => "edgeless.handle.rotate",
            Self::DragHandle => "edgeless.drag_handle",
            Self::ConnectorStart => "edgeless.handle.connector_start",
            Self::ConnectorEnd => "edgeless.handle.connector_end",
        }
    }
}

/// Spatial item classification for hit-testing, handles, and mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpatialItemKind {
    Note,
    Frame,
    EdgelessText,
    SurfaceBlock,
    SurfaceCard,
    Shape,
    Connector,
    Brush,
    Highlighter,
    SurfaceText,
    Group,
}

/// Snapshot-derived world-space descriptor for one painted Edgeless item in paint order.
#[derive(Clone, Debug)]
pub struct SpatialItemInfo {
    pub id: String,
    pub kind: SpatialItemKind,
    pub shape_type: Option<blocksuite_playground_doc::read::ShapeType>,
    pub surface_id: Option<String>,
    pub rect: WorldRect,
    pub rotate_deg: f32,
    pub index: String,
    pub scale: f32,
    pub stroke_width: f32,
    pub polyline: Vec<(f32, f32)>,
    pub frame_children: Vec<String>,
    pub group_children: Vec<String>,
    pub parent_group_id: Option<String>,
    pub title_pill_rect: Option<WorldRect>,
    pub locked: bool,
    pub in_mindmap: bool,
    pub is_mindmap_container: bool,
}

impl SpatialItemInfo {
    /// Whether `(world_x, world_y)` falls inside this item's Frame title pill.
    pub fn title_pill_contains(&self, world_x: f32, world_y: f32) -> bool {
        self.kind == SpatialItemKind::Frame
            && self.title_pill_rect.is_some_and(|pill| {
                world_x >= pill.x
                    && world_x <= pill.right()
                    && world_y >= pill.y
                    && world_y <= pill.bottom()
            })
    }
}

/// Sorted per-frame lookup of mindmap node controls.
#[derive(Default)]
pub(super) struct MindmapBranches(Vec<(String, MindmapNodeControls)>);

impl MindmapBranches {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn push(&mut self, id: String, value: MindmapNodeControls) {
        self.0.push((id, value));
    }

    pub(super) fn sort_unstable(&mut self) {
        blocksuite_playground_doc::wasm_sort::sort_unstable_by(&mut self.0, |a, b| a.0.cmp(&b.0));
        self.0.dedup_by(|a, b| a.0 == b.0);
    }

    pub(super) fn get(&self, id: &str) -> Option<&MindmapNodeControls> {
        self.0
            .binary_search_by(|(k, _)| k.as_str().cmp(id))
            .ok()
            .map(|idx| &self.0[idx].1)
    }

    #[cfg(test)]
    pub(crate) fn contains_key(&self, id: &str) -> bool {
        self.get(id).is_some()
    }
}

/// Interactive authoring state owned by `EdgelessCanvasState`.
pub struct EdgelessAuthoringState {
    pub element_panel_anchor: Option<(EdgelessCamera, BTreeSet<String>)>,
    pub tool: EdgelessTool,
    /// Default properties of new elements: this session's recent ones over the settings.
    pub props: EdgelessProps,
    pub shape_picker_open: bool,
    pub open_sub_menu: Option<ElementSubMenu>,
    pub custom_color_hex: String,
    pub custom_color_editing: bool,
    pub hovered_note_slice: Option<(String, usize)>,
    /// The note whose slicer `K` or `-` turned on. Any other selection turns it off.
    pub note_slicer: Option<String>,
    pub link_picker: Option<LinkPicker>,
    pub(super) image_ids: BTreeSet<String>,
    pub(super) rotatable_card_ids: BTreeSet<String>,
    pub(crate) surface_cards: Rc<super::SurfaceCardRegistry>,
    pub(crate) surface_cards_readonly: bool,
    pub hovered_item: Option<String>,
    /// Display positions of stationary siblings in an auto-laid-out tree during a drag.
    pub stationary_mindmap_nodes: Vec<(String, String, WorldRect, Option<serde_json::Value>)>,
    pub(super) mindmap_branches: MindmapBranches,
    pub auto_complete_panel: Option<super::AutoCompletePanel>,
    pub quick_connect_hover: Option<QuickConnectHoverState>,
    pub toolbar_hitboxes: Vec<crate::block_flow::FlowRect>,
    pub last_frame_now_ms: f64,
    pub selection: BTreeSet<String>,
    pub gesture: Option<EdgelessGesture>,
    /// Pinned region-selection outline retained while a host anchored panel is open.
    pub pinned_region: Option<super::PinnedEdgelessRegion>,
    pub inline_edit: Option<EdgelessInlineEdit>,
    /// Hover target inside an Active Note: `(note_id, block_id, optional (row_id, column_id), utf16_range)`.
    pub active_note_hover: Option<(
        String,
        String,
        Option<(String, String)>,
        std::ops::Range<u64>,
    )>,
    pub space_pan: bool,
    pub hover_cursor: Option<CursorStyle>,
    pub next_id_seq: u64,
    /// Items in exact paint order from the most recent rendered frame.
    pub painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) painted_index_owner: Option<Weak<[SpatialItemInfo]>>,
    /// Cache of world vertex bounds. A hit test fills each slot on first use.
    pub(super) polyline_aabbs: RefCell<Option<PolylineAabbCache>>,
}

/// Return `[min_x, min_y, max_x, max_y]` over world vertices, or `None` if empty or non-finite.
fn polyline_aabb(pts: &[(f32, f32)]) -> Option<[f32; 4]> {
    let &(first_x, first_y) = pts.first()?;
    if !first_x.is_finite() || !first_y.is_finite() {
        return None;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first_x, first_y, first_x, first_y);
    for &(x, y) in &pts[1..] {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    Some([min_x, min_y, max_x, max_y])
}

impl EdgelessCanvasState {
    /// Include the extra background around the Page note during editing.
    pub fn hit_test_layers(&self, slots: Range<usize>, x: f32, y: f32) -> Option<&SpatialItemInfo> {
        self.hit_test_layer_slot(slots, x, y)
            .map(|slot| &self.authoring.painted_items[slot])
    }

    /// Return the index of the foremost paint slot under the point.
    pub fn hit_test_layer_slot(&self, slots: Range<usize>, x: f32, y: f32) -> Option<usize> {
        self.authoring.hit_test_world_with_headers(
            slots,
            x,
            y,
            self.camera.zoom,
            Some(&self.note_headers),
            HitQuery::Press,
        )
    }

    /// Whether a Frame title pill (`z-index: 1`) or any paint slot (including Note headers)
    /// strictly above `slot` covers `(x, y)`.
    pub fn is_occluded_above(&self, slot: usize, x: f32, y: f32) -> bool {
        self.authoring.hit_test_frame_title_pill(x, y).is_some()
            || self
                .hit_test_layer_slot(slot + 1..self.authoring.painted_items.len(), x, y)
                .is_some()
    }
}

impl EdgelessAuthoringState {
    pub(super) fn set_painted_items(
        &mut self,
        items: Rc<[SpatialItemInfo]>,
        index: Rc<HashMap<String, usize>>,
    ) {
        if self
            .polyline_aabbs
            .get_mut()
            .as_ref()
            .is_some_and(|(owner, _)| !std::ptr::eq(owner.as_ptr(), Rc::as_ptr(&items)))
        {
            *self.polyline_aabbs.get_mut() = None;
        }
        self.painted_index_owner = Some(Rc::downgrade(&items));
        self.painted_items = items;
        self.painted_index_by_id = index;
    }

    pub(super) fn take_polyline_aabbs_if_owner(
        &mut self,
        items: &Rc<[SpatialItemInfo]>,
    ) -> Option<PolylineAabbSlots> {
        let (owner, aabbs) = self.polyline_aabbs.get_mut().take()?;
        std::ptr::eq(owner.as_ptr(), Rc::as_ptr(items)).then_some(aabbs)
    }

    pub(super) fn restore_polyline_aabbs(
        &mut self,
        items: &Rc<[SpatialItemInfo]>,
        aabbs: PolylineAabbSlots,
    ) {
        if aabbs.len() == items.len() {
            *self.polyline_aabbs.get_mut() = Some((Rc::downgrade(items), aabbs));
        }
    }

    pub fn painted_item(&self, id: &str) -> Option<&SpatialItemInfo> {
        if self
            .painted_index_owner
            .as_ref()
            .is_some_and(|o| std::ptr::eq(o.as_ptr(), Rc::as_ptr(&self.painted_items)))
        {
            return self
                .painted_index_by_id
                .get(id)
                .and_then(|&i| self.painted_items.get(i));
        }
        self.painted_items.iter().find(|i| i.id == id)
    }

    fn borrow_polyline_aabbs(&self) -> Option<Ref<'_, PolylineAabbSlots>> {
        let items_ptr = Rc::as_ptr(&self.painted_items);
        let guard = self.polyline_aabbs.try_borrow().ok()?;
        if let Ok(aabbs) = Ref::filter_map(guard, |slot| {
            slot.as_ref().and_then(|(owner, aabbs)| {
                (std::ptr::eq(owner.as_ptr(), items_ptr) && aabbs.len() == self.painted_items.len())
                    .then_some(aabbs)
            })
        }) {
            return Some(aabbs);
        }
        let slots = std::iter::repeat_with(OnceCell::new)
            .take(self.painted_items.len())
            .collect();
        *self.polyline_aabbs.try_borrow_mut().ok()? =
            Some((Rc::downgrade(&self.painted_items), slots));
        Ref::filter_map(self.polyline_aabbs.try_borrow().ok()?, |slot| {
            slot.as_ref().map(|(_, aabbs)| aabbs)
        })
        .ok()
    }

    /// Hit-test active selection handles in screen space (`vp_origin`-relative).
    pub fn hit_test_handles(
        &self,
        screen_pt: Point<Pixels>,
        vp_origin: Point<Pixels>,
        viewport_width: f32,
        viewport_height: f32,
        camera: EdgelessCamera,
    ) -> Option<HandleKind> {
        if self.selection_is_locked() {
            return None;
        }
        let sel_box = self.selection_world_box()?;
        let tl = camera.world_to_screen(point(px(sel_box.x), px(sel_box.y)), vp_origin);
        let br =
            camera.world_to_screen(point(px(sel_box.right()), px(sel_box.bottom())), vp_origin);
        let x0 = f32::from(tl.x);
        let y0 = f32::from(tl.y);
        let x1 = f32::from(br.x);
        let y1 = f32::from(br.y);
        let mx = (x0 + x1) * 0.5;
        let my = (y0 + y1) * 0.5;
        let px_s = f32::from(screen_pt.x);
        let py_s = f32::from(screen_pt.y);

        let single = self.single_selected();
        let rot_deg = single
            .filter(|s| s.rotate_deg.abs() > 1e-3)
            .map_or(0.0, |s| s.rotate_deg);
        let (rx_pt, ry_pt) = if rot_deg.abs() > 1e-3 {
            rotate_point_around(px_s, py_s, mx, my, -rot_deg)
        } else {
            (px_s, py_s)
        };

        // Edgeless gfx 2x3 drag handle left of single selected block (matches overlay.rs clamp).
        if let Some(single) = single
            && single.kind.has_gfx_drag_handle()
        {
            let vp_x = f32::from(vp_origin.x);
            let vp_y = f32::from(vp_origin.y);
            let hx = (x0 - vp_x - 20.0)
                .clamp(4.0, (viewport_width - 18.0).max(4.0))
                .round()
                + vp_x;
            let hy = (y0 - vp_y)
                .clamp(4.0, (viewport_height - 28.0).max(4.0))
                .round()
                + vp_y;
            if px_s >= hx && px_s <= hx + 14.0 && py_s >= hy && py_s <= hy + 24.0 {
                return Some(HandleKind::DragHandle);
            }
        }

        // Connector start/end endpoint handles for single selected connector.
        if let Some(single) = single
            && single.kind == SpatialItemKind::Connector
            && single.polyline.len() >= 2
            && let (Some(&start_pt), Some(&end_pt)) =
                (single.polyline.first(), single.polyline.last())
        {
            let start_s = camera.world_to_screen(point(px(start_pt.0), px(start_pt.1)), vp_origin);
            let end_s = camera.world_to_screen(point(px(end_pt.0), px(end_pt.1)), vp_origin);
            if (px_s - f32::from(start_s.x)).hypot(py_s - f32::from(start_s.y)) <= 10.0 {
                return Some(HandleKind::ConnectorStart);
            }
            if (px_s - f32::from(end_s.x)).hypot(py_s - f32::from(end_s.y)) <= 10.0 {
                return Some(HandleKind::ConnectorEnd);
            }
        }

        let resize_mode = self.selection_resize_mode();
        let rotatable = single.is_some_and(|s| self.can_rotate(s));
        if resize_mode == ResizeMode::None && !rotatable {
            return None;
        }

        // Corner handles (14x14px) take priority over full-edge bands and outer rotation zones.
        let corners = [
            (HandleKind::NW, x0, y0, -1.0_f32, -1.0_f32),
            (HandleKind::NE, x1, y0, 1.0_f32, -1.0_f32),
            (HandleKind::SE, x1, y1, 1.0_f32, 1.0_f32),
            (HandleKind::SW, x0, y1, -1.0_f32, 1.0_f32),
        ];
        for (kind, hx, hy, _, _) in corners {
            if resize_mode.allows_handle(kind)
                && (rx_pt - hx).abs() <= 7.0
                && (ry_pt - hy).abs() <= 7.0
            {
                return Some(kind);
            }
        }

        // Full-length 8px edge resize bands (+/-4px perpendicular to each allowed edge).
        const EDGE_HALF: f32 = 4.0;
        for (kind, perp, along, lo, hi) in [
            (HandleKind::N, (ry_pt - y0).abs(), rx_pt, x0, x1),
            (HandleKind::S, (ry_pt - y1).abs(), rx_pt, x0, x1),
            (HandleKind::W, (rx_pt - x0).abs(), ry_pt, y0, y1),
            (HandleKind::E, (rx_pt - x1).abs(), ry_pt, y0, y1),
        ] {
            if resize_mode.allows_handle(kind) && perp <= EDGE_HALF && along >= lo && along <= hi {
                return Some(kind);
            }
        }

        // Invisible outer-corner rotation hot zones (18px outward quadrant).
        if rotatable {
            for (_, cx, cy, sx, sy) in corners {
                let ox = (rx_pt - cx) * sx;
                let oy = (ry_pt - cy) * sy;
                if (0.0..=18.0).contains(&ox) && (0.0..=18.0).contains(&oy) {
                    return Some(HandleKind::Rotate);
                }
            }
        }
        None
    }

    /// Top-to-bottom hit-testing in exact reverse `edgeless_order.rs` paint order.
    pub fn hit_test_world(
        &self,
        world_x: f32,
        world_y: f32,
        zoom: f32,
    ) -> Option<&SpatialItemInfo> {
        self.hit_test_world_in(0..self.painted_items.len(), world_x, world_y, zoom)
    }

    /// The front element that BlockSuite `0.27.5` `getElementByPoint` picks at a world point.
    pub fn pick_world(&self, world_x: f32, world_y: f32, zoom: f32) -> Option<&SpatialItemInfo> {
        let slots = 0..self.painted_items.len();
        self.hit_test_world_with_headers(slots, world_x, world_y, zoom, None, HitQuery::Pick)
            .map(|slot| &self.painted_items[slot])
    }

    /// Frontmost Frame whose title pill covers `(world_x, world_y)`.
    /// Frame title pills render above all canvas items (`z-index: 1`), so pointer presses on a
    /// title pill take priority over Notes or other items painted above the Frame body.
    pub fn hit_test_frame_title_pill(
        &self,
        world_x: f32,
        world_y: f32,
    ) -> Option<&SpatialItemInfo> {
        self.painted_items
            .iter()
            .rev()
            .find(|item| item.title_pill_contains(world_x, world_y))
    }

    /// Whether a Frame title pill (`z-index: 1`) or any paint slot strictly above `slot`
    /// covers `(world_x, world_y)` at `zoom`.
    pub fn is_occluded_above(&self, slot: usize, world_x: f32, world_y: f32, zoom: f32) -> bool {
        self.hit_test_frame_title_pill(world_x, world_y).is_some()
            || self
                .hit_test_world_in(slot + 1..self.painted_items.len(), world_x, world_y, zoom)
                .is_some()
    }

    /// Test the given paint slots from front to back.
    pub fn hit_test_world_in(
        &self,
        slots: Range<usize>,
        world_x: f32,
        world_y: f32,
        zoom: f32,
    ) -> Option<&SpatialItemInfo> {
        self.hit_test_world_with_headers(slots, world_x, world_y, zoom, None, HitQuery::Press)
            .map(|slot| &self.painted_items[slot])
    }

    fn hit_test_world_with_headers(
        &self,
        slots: Range<usize>,
        world_x: f32,
        world_y: f32,
        zoom: f32,
        headers: Option<&super::canvas::NoteHeaderIndexCache>,
        query: HitQuery,
    ) -> Option<usize> {
        let pick = query == HitQuery::Pick;
        // `getElementByPoint` passes `hitThreshold: 10`, which shapes divide by the zoom.
        let stroke_margin = if pick { 10.0 / zoom.max(0.1) } else { 0.0 };
        let inv_zoom = 1.0 / zoom.max(0.1);
        let finite_query = world_x.is_finite() && world_y.is_finite();
        let mut aabbs = None;

        if !pick {
            for (idx, item) in self
                .painted_items
                .iter()
                .enumerate()
                .take(slots.end)
                .skip(slots.start)
                .rev()
            {
                if item.title_pill_contains(world_x, world_y) {
                    return Some(idx);
                }
            }
        }

        for (idx, item) in self
            .painted_items
            .iter()
            .enumerate()
            .take(slots.end)
            .skip(slots.start)
            .rev()
        {
            if pick {
                // `getElementByPoint` first asks the grid for elements whose bound strictly
                // overlaps a box of `PICK_SEARCH_HALF` around the point (`controller.ts`,
                // `grid.ts` `search`, `math.ts` `intersects`).
                let h = PICK_SEARCH_HALF;
                let search = WorldRect::new(world_x - h, world_y - h, 2.0 * h, 2.0 * h);
                if !rotated_bounds(item.rect, item.rotate_deg).intersects(search) {
                    continue;
                }
            }
            match item.kind {
                SpatialItemKind::Shape => {
                    let rect = item.rect;
                    let (cx, cy) = rect.center();
                    let (x, y) = rotate_point_around(world_x, world_y, cx, cy, -item.rotate_deg);
                    let m = stroke_margin;
                    if !(rect.x - m..=rect.right() + m).contains(&x)
                        || !(rect.y - m..=rect.bottom() + m).contains(&y)
                    {
                        continue;
                    }
                    // Match the local contours in surface/shapes.rs after undoing rotation.
                    let dx = (x - cx).abs() * 2.0 / rect.w;
                    let dy = (y - cy) * 2.0 / rect.h;
                    // The margin box only screens; the shape itself stays inside its own frame.
                    let in_frame = (rect.x..=rect.right()).contains(&x)
                        && (rect.y..=rect.bottom()).contains(&y);
                    let inside = in_frame
                        && match item.shape_type {
                            Some(ShapeType::Ellipse) => dx * dx + dy * dy <= 1.0,
                            Some(ShapeType::Diamond) => dx + dy.abs() <= 1.0,
                            Some(ShapeType::Triangle) => dx * 2.0 <= dy + 1.0,
                            Some(ShapeType::Rect) | None => true,
                        };
                    if inside || (pick && shape_stroke_near(item, rect, (x, y), m)) {
                        return Some(idx);
                    }
                }
                SpatialItemKind::SurfaceText
                | SpatialItemKind::EdgelessText
                | SpatialItemKind::SurfaceBlock
                | SpatialItemKind::SurfaceCard => {
                    if point_in_rotated_rect(world_x, world_y, item.rect, item.rotate_deg) {
                        return Some(idx);
                    }
                }
                SpatialItemKind::Note => {
                    let mut rect = item.rect;
                    if let Some(headers) = headers
                        && self.editing_spatial_block() == Some((item.id.as_str(), true))
                        && let Some(entry) = headers.note(&item.id)
                        && headers.first_page_note() == Some(entry.child_index)
                    {
                        rect = rect
                            .dilate(EdgelessCanvasState::ACTIVE_NOTE_EXTRA_PADDING * item.scale);
                    }
                    if world_x >= rect.x
                        && world_x <= rect.right()
                        && world_y >= rect.y
                        && world_y <= rect.bottom()
                    {
                        return Some(idx);
                    }
                }
                SpatialItemKind::Connector
                | SpatialItemKind::Brush
                | SpatialItemKind::Highlighter => {
                    let threshold = match (query, item.kind) {
                        // BlockSuite `0.27.5` connector `includesPoint`: half the stroke plus 8.
                        (HitQuery::Pick, SpatialItemKind::Connector) => {
                            item.stroke_width * 0.5 + 8.0
                        }
                        // Brush and highlighter `includesPoint`: `10 / min(zoom, 1)`.
                        (HitQuery::Pick, _) => 10.0 / zoom.clamp(0.1, 1.0),
                        (HitQuery::Press, _) => (item.stroke_width * 0.5 + 6.0 * inv_zoom).max(6.0),
                    };
                    if !item.polyline.is_empty() {
                        if finite_query && threshold.is_finite() {
                            if aabbs.is_none() {
                                aabbs = self.borrow_polyline_aabbs();
                            }
                            if let Some(cache) = &aabbs
                                && let Some([min_x, min_y, max_x, max_y]) =
                                    cache[idx].get_or_init(|| polyline_aabb(&item.polyline))
                                && (world_x < *min_x - threshold
                                    || world_x > *max_x + threshold
                                    || world_y < *min_y - threshold
                                    || world_y > *max_y + threshold)
                            {
                                continue;
                            }
                        }
                        let d = distance_to_polyline((world_x, world_y), &item.polyline);
                        // `connector.ts` and `isPointOnlines` (`gfx/math.ts`) take a line point
                        // strictly inside their margin.
                        let hit = if pick { d < threshold } else { d <= threshold };
                        if hit {
                            return Some(idx);
                        }
                    } else if world_x >= item.rect.x - threshold
                        && world_x <= item.rect.right() + threshold
                        && world_y >= item.rect.y - threshold
                        && world_y <= item.rect.bottom() + threshold
                    {
                        return Some(idx);
                    }
                }
                SpatialItemKind::Frame | SpatialItemKind::Group
                    if pick && point_in_rotated_rect(world_x, world_y, item.rect, 0.0) =>
                {
                    return Some(idx);
                }
                SpatialItemKind::Frame => {
                    // Frame hit-tests on its title pill and border so clicking inside an
                    // unselected frame can hit inner items or start a marquee selection.
                    if item.title_pill_contains(world_x, world_y) {
                        return Some(idx);
                    }
                    let tol = (8.0 * inv_zoom).max(6.0);
                    let in_outer = world_x >= item.rect.x - tol
                        && world_x <= item.rect.right() + tol
                        && world_y >= item.rect.y - tol
                        && world_y <= item.rect.bottom() + tol;
                    let in_inner = world_x > item.rect.x + tol
                        && world_x < item.rect.right() - tol
                        && world_y > item.rect.y + tol
                        && world_y < item.rect.bottom() - tol;
                    if in_outer && !in_inner {
                        return Some(idx);
                    }
                }
                SpatialItemKind::Group => {
                    if item
                        .title_pill_rect
                        .is_some_and(|rect| point_in_rotated_rect(world_x, world_y, rect, 0.0))
                    {
                        return Some(idx);
                    }
                }
            }
        }
        None
    }

    /// Snap a world coordinate to any connectable element (`Shape | Note | EdgelessText | Frame`).
    pub fn snap_connector_port(
        &self,
        world_x: f32,
        world_y: f32,
        zoom: f32,
        exclude_id: Option<&str>,
    ) -> Option<(String, [f64; 2], (f32, f32))> {
        snap_connector_port_on_items(&self.painted_items, world_x, world_y, zoom, exclude_id)
    }
}

/// Half the side of the box around the point in which `getElementByPoint` looks for candidates
/// (`hitThreshold / 2`).
const PICK_SEARCH_HALF: f32 = 5.0;

/// What a world-point query of the painted items asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HitQuery {
    /// What a press selects: a frame by its title and border, a group by its title.
    Press,
    /// BlockSuite `0.27.5` `getElementByPoint`: among the elements whose bound strictly overlaps
    /// the `PICK_SEARCH_HALF` box, a shape also within `10 / zoom` of its outline, a connector,
    /// brush, or highlighter within the BlockSuite margin of its line, and a frame, a group, or
    /// a mind map anywhere in its box.
    Pick,
}

/// Whether a point in the unrotated frame of a shape lies within `margin` of its outline
/// (BlockSuite `pointOnPolygonStoke`, and the two ellipses of the ellipse shape).
fn shape_stroke_near(item: &SpatialItemInfo, rect: WorldRect, p: (f32, f32), margin: f32) -> bool {
    let (cx, cy) = rect.center();
    let (l, t, r, b) = (rect.x, rect.y, rect.right(), rect.bottom());
    let outline: Vec<(f32, f32)> = match item.shape_type {
        Some(ShapeType::Ellipse) => {
            let (rx, ry) = (rect.w / 2.0 + margin, rect.h / 2.0 + margin);
            let (dx, dy) = ((p.0 - cx) / rx, (p.1 - cy) / ry);
            return dx * dx + dy * dy <= 1.0;
        }
        Some(ShapeType::Diamond) => vec![(cx, t), (r, cy), (cx, b), (l, cy), (cx, t)],
        Some(ShapeType::Triangle) => vec![(cx, t), (r, b), (l, b), (cx, t)],
        Some(ShapeType::Rect) | None => vec![(l, t), (r, t), (r, b), (l, b), (l, t)],
    };
    distance_to_polyline(p, &outline) <= margin
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        surface::{WorldBounds, layout_surface},
        theme::PlaygroundTheme,
    };
    use blocksuite_playground_doc::{
        read::{BlockContent, SurfaceElementKind},
        schema::{BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec},
        session::PageDocSession,
    };
    use std::collections::BTreeMap;
    use ui::{AppContext, Application, HeadlessPlatform};

    fn polyline_item(
        id: &str,
        kind: SpatialItemKind,
        rect: WorldRect,
        rotate_deg: f32,
        stroke_width: f32,
        polyline: Vec<(f32, f32)>,
    ) -> SpatialItemInfo {
        SpatialItemInfo {
            id: id.into(),
            kind,
            shape_type: None,
            surface_id: Some("surf".into()),
            rect,
            rotate_deg,
            index: "a0".into(),
            scale: 1.0,
            stroke_width,
            polyline,
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
            is_mindmap_container: false,
        }
    }

    fn hit_test_world_reference(
        items: &[SpatialItemInfo],
        world_x: f32,
        world_y: f32,
        zoom: f32,
    ) -> Option<&str> {
        let inv_zoom = 1.0 / zoom.max(0.1);
        for item in items.iter().rev() {
            if item.title_pill_contains(world_x, world_y) {
                return Some(item.id.as_str());
            }
        }
        for item in items.iter().rev() {
            let hit = match item.kind {
                SpatialItemKind::Shape
                | SpatialItemKind::SurfaceText
                | SpatialItemKind::EdgelessText
                | SpatialItemKind::SurfaceBlock
                | SpatialItemKind::SurfaceCard => {
                    point_in_rotated_rect(world_x, world_y, item.rect, item.rotate_deg)
                }
                SpatialItemKind::Note => {
                    world_x >= item.rect.x
                        && world_x <= item.rect.right()
                        && world_y >= item.rect.y
                        && world_y <= item.rect.bottom()
                }
                SpatialItemKind::Connector
                | SpatialItemKind::Brush
                | SpatialItemKind::Highlighter => {
                    let threshold = (item.stroke_width * 0.5 + 6.0 * inv_zoom).max(6.0);
                    if !item.polyline.is_empty() {
                        distance_to_polyline((world_x, world_y), &item.polyline) <= threshold
                    } else {
                        world_x >= item.rect.x - threshold
                            && world_x <= item.rect.right() + threshold
                            && world_y >= item.rect.y - threshold
                            && world_y <= item.rect.bottom() + threshold
                    }
                }
                SpatialItemKind::Frame => {
                    let pill = item.title_pill_rect.is_some_and(|p| {
                        world_x >= p.x
                            && world_x <= p.right()
                            && world_y >= p.y
                            && world_y <= p.bottom()
                    });
                    let tol = (8.0 * inv_zoom).max(6.0);
                    let in_outer = world_x >= item.rect.x - tol
                        && world_x <= item.rect.right() + tol
                        && world_y >= item.rect.y - tol
                        && world_y <= item.rect.bottom() + tol;
                    let in_inner = world_x > item.rect.x + tol
                        && world_x < item.rect.right() - tol
                        && world_y > item.rect.y + tol
                        && world_y < item.rect.bottom() - tol;
                    pill || (in_outer && !in_inner)
                }
                SpatialItemKind::Group => item
                    .title_pill_rect
                    .is_some_and(|rect| point_in_rotated_rect(world_x, world_y, rect, 0.0)),
            };
            if hit {
                return Some(item.id.as_str());
            }
        }
        None
    }

    #[test]
    fn polyline_aabb_slots_follow_the_hit_range_and_owner() {
        let brush = |id, polyline| {
            polyline_item(
                id,
                SpatialItemKind::Brush,
                WorldRect::default(),
                0.,
                4.,
                polyline,
            )
        };
        let mut state = EdgelessCanvasState::new();
        let a = &mut state.authoring;
        a.painted_items = vec![
            brush("back", (0..=2048).map(|x| (x as f32, 0.)).collect()),
            brush("front", vec![(0., 100.), (30., 100.)]),
        ]
        .into();

        for _ in 0..3 {
            assert_eq!(state.hit_test_layers(0..2, 20., 100.).unwrap().id, "front");
            let cache = state.authoring.polyline_aabbs.borrow();
            let (_, slots) = cache.as_ref().unwrap();
            assert!(slots[0].get().is_none());
            assert_eq!(slots[1].get(), Some(&Some([0., 100., 30., 100.])));
        }

        let a = &mut state.authoring;
        a.painted_items = vec![brush("front", vec![(100., 100.), (130., 100.)])].into();
        assert!(state.hit_test_layers(0..1, 20., 100.).is_none());
        assert_eq!(state.hit_test_layers(0..1, 120., 100.).unwrap().id, "front");
        let a = &mut state.authoring;
        a.painted_items = vec![brush("diagonal", vec![(100., 100.), (200., 200.)])].into();
        assert!(state.hit_test_layers(0..1, 100., 200.).is_none());
        let a = &mut state.authoring;
        a.painted_items = vec![brush(
            "invalid",
            vec![(f32::NAN, 0.), (100., 100.), (130., 100.)],
        )]
        .into();
        for _ in 0..2 {
            assert_eq!(
                state.hit_test_layers(0..1, 120., 100.).unwrap().id,
                "invalid"
            );
            let cache = state.authoring.polyline_aabbs.borrow();
            assert_eq!(cache.as_ref().unwrap().1[0].get(), Some(&None));
        }
    }

    #[test]
    fn foreground_hit_test_reuses_the_polyline_cache_for_one_paint_slot() {
        let mut state = EdgelessAuthoringState::default();
        state.painted_items = vec![
            polyline_item(
                "behind",
                SpatialItemKind::Note,
                WorldRect::new(0.0, 0.0, 300.0, 300.0),
                0.0,
                1.0,
                Vec::new(),
            ),
            polyline_item(
                "front",
                SpatialItemKind::Brush,
                WorldRect::default(),
                0.0,
                4.0,
                (0..4096).map(|x| (x as f32, 150.0)).collect(),
            ),
        ]
        .into();

        assert!(state.polyline_aabbs.borrow().is_none());
        assert!(state.hit_test_world_in(1..2, 20.0, 170.0, 1.0).is_none());
        let cache = state.polyline_aabbs.borrow();
        let (items, aabbs) = cache.as_ref().expect("single-slot lookup builds the cache");
        assert!(Weak::ptr_eq(items, &Rc::downgrade(&state.painted_items)));
        assert_eq!(aabbs[1].get(), Some(&Some([0.0, 150.0, 4095.0, 150.0])));
        assert!(aabbs[0].get().is_none());
        assert_eq!(
            state.hit_test_world_in(1..2, 20.0, 150.0, 1.0).unwrap().id,
            "front"
        );
        assert_eq!(state.hit_test_world(20.0, 170.0, 1.0).unwrap().id, "behind");
    }

    #[test]
    fn pick_world_takes_lines_strictly_inside_the_blocksuite_margin() {
        // Distance 9 from a connector of width 2 meets its margin of 9, distance 10 from a
        // brush meets 10, and distance 12 from a highlighter of width 22 passes its 10 although
        // a press takes it.
        let route = vec![(0., 0.), (100., 0.), (100., 100.)];
        let bound = WorldRect::new(0., 0., 100., 100.);
        for (kind, width, (x, y), pick, press) in [
            (SpatialItemKind::Connector, 2., (50., 9.), false, false),
            (SpatialItemKind::Connector, 2., (50., 8.), true, false),
            (SpatialItemKind::Brush, 4., (50., 10.), false, false),
            (SpatialItemKind::Brush, 4., (50., 9.), true, false),
            (SpatialItemKind::Highlighter, 22., (50., 7.), true, true),
            (SpatialItemKind::Highlighter, 22., (50., 12.), false, true),
        ] {
            let item = polyline_item("line", kind, bound, 0., width, route.clone());
            let mut state = EdgelessAuthoringState::default();
            state.painted_items = vec![item].into();
            let name = format!("{kind:?} at {x},{y}");
            assert_eq!(state.pick_world(x, y, 1.).is_some(), pick, "pick {name}");
            assert_eq!(
                state.hit_test_world(x, y, 1.).is_some(),
                press,
                "press {name}"
            );
        }
    }

    #[test]
    fn hit_test_world_follows_rotated_shape_contours() {
        for (kind, near_base, near_tip) in [
            (ShapeType::Rect, true, true),
            (ShapeType::Triangle, true, false),
            (ShapeType::Diamond, false, false),
            (ShapeType::Ellipse, false, false),
        ] {
            let mut shape = polyline_item(
                "front",
                SpatialItemKind::Shape,
                WorldRect::new(0., 0., 200., 100.),
                90.,
                1.,
                vec![],
            );
            shape.shape_type = Some(kind);
            let mut state = EdgelessAuthoringState::default();
            state.painted_items = vec![shape].into();
            for (x, y, expected) in [
                (100., 50., true),
                (60., 120., near_base),
                (140., 120., near_tip),
            ] {
                assert_eq!(
                    state.hit_test_world(x, y, 1.).is_some(),
                    expected,
                    "{kind:?} at {x},{y}"
                );
            }
        }
    }

    #[test]
    fn reverse_paint_order_hit_test_handles_rotated_obb_polyline_and_frame_border() {
        let mut state = EdgelessAuthoringState::default();
        state.painted_items = vec![
            SpatialItemInfo {
                id: "frame1".into(),
                kind: SpatialItemKind::Frame,
                shape_type: None,
                surface_id: None,
                rect: WorldRect::new(0.0, 0.0, 400.0, 300.0),
                rotate_deg: 0.0,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 1.0,
                polyline: vec![],
                frame_children: vec!["rot_shape".into()],
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: Some(WorldRect::new(0.0, -28.0, 80.0, 22.0)),
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
            SpatialItemInfo {
                id: "rot_shape".into(),
                kind: SpatialItemKind::Shape,
                shape_type: Some(blocksuite_playground_doc::read::ShapeType::Rect),
                surface_id: Some("surf".into()),
                rect: WorldRect::new(100.0, 100.0, 100.0, 40.0),
                rotate_deg: 90.0,
                index: "a1".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: vec![],
                frame_children: vec![],
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
            polyline_item(
                "brush1",
                SpatialItemKind::Brush,
                WorldRect::new(250.0, 50.0, 100.0, 10.0),
                0.0,
                4.0,
                vec![(250.0, 55.0), (350.0, 55.0)],
            ),
        ]
        .into();
        // Clicking empty interior of frame does not hit frame (allows marquee).
        assert!(state.hit_test_world(50.0, 50.0, 1.0).is_none());
        // Clicking frame title pill hits frame.
        assert_eq!(state.hit_test_world(20.0, -15.0, 1.0).unwrap().id, "frame1");
        // Clicking frame border hits frame.
        assert_eq!(state.hit_test_world(2.0, 150.0, 1.0).unwrap().id, "frame1");
        // Rotated 90 deg around (150, 120): (150, 75) is inside rotated 100x40 box.
        assert_eq!(
            state.hit_test_world(150.0, 75.0, 1.0).unwrap().id,
            "rot_shape"
        );
        // Polyline hit within stroke_width/2 + 6px.
        assert_eq!(state.hit_test_world(300.0, 58.0, 1.0).unwrap().id, "brush1");
        assert!(state.hit_test_world(300.0, 75.0, 1.0).is_none());
    }

    #[test]
    fn polyline_aabb_guard_handles_rotated_strokes_out_of_rect_zero_width_nan_and_cache_refresh() {
        // 1. Rotated 90 deg Brush and Highlighter whose world polyline extends far outside item.rect.
        // 2. Eraser-style polyline placed completely outside item.rect.
        // 3. Zero-width vertical connector and zero-height horizontal connector at +/-threshold.
        // 4. Single-point polyline and NaN-vertex polyline (fail-open).
        let mut state = EdgelessAuthoringState::default();
        state.painted_items = vec![
            polyline_item(
                "rot_brush",
                SpatialItemKind::Brush,
                WorldRect::new(100.0, 100.0, 200.0, 20.0),
                90.0,
                4.0,
                vec![(200.0, 10.0), (200.0, 210.0)],
            ),
            polyline_item(
                "rot_hl",
                SpatialItemKind::Highlighter,
                WorldRect::new(400.0, 100.0, 200.0, 20.0),
                90.0,
                12.0,
                vec![(500.0, 0.0), (500.0, 220.0)],
            ),
            polyline_item(
                "out_of_rect_brush",
                SpatialItemKind::Brush,
                WorldRect::new(100.0, 100.0, 100.0, 100.0),
                0.0,
                4.0,
                vec![(100.0, 300.0), (200.0, 300.0)],
            ),
            polyline_item(
                "vert_conn",
                SpatialItemKind::Connector,
                WorldRect::default(),
                0.0,
                2.0,
                vec![(700.0, 50.0), (700.0, 250.0)],
            ),
            polyline_item(
                "horiz_conn",
                SpatialItemKind::Connector,
                WorldRect::default(),
                0.0,
                2.0,
                vec![(800.0, 150.0), (1000.0, 150.0)],
            ),
            polyline_item(
                "single_pt",
                SpatialItemKind::Brush,
                WorldRect::default(),
                0.0,
                4.0,
                vec![(1100.0, 100.0)],
            ),
            polyline_item(
                "nan_poly",
                SpatialItemKind::Brush,
                WorldRect::default(),
                0.0,
                4.0,
                vec![(f32::NAN, 0.0), (1200.0, 100.0), (1300.0, 100.0)],
            ),
        ]
        .into();

        // Threshold at zoom=1.0: Brush(4.0)->8.0, Highlighter(12.0)->12.0, Connector(2.0)->7.0.
        let cases: &[(&str, (f32, f32), f32, Option<&str>)] = &[
            (
                "rot_brush_far_above_rect",
                (200.0, 25.0),
                1.0,
                Some("rot_brush"),
            ),
            (
                "rot_brush_far_below_rect",
                (200.0, 195.0),
                1.0,
                Some("rot_brush"),
            ),
            ("rot_brush_miss_past_threshold", (208.5, 25.0), 1.0, None),
            ("rot_hl_above_rect_edge", (511.9, 10.0), 1.0, Some("rot_hl")),
            ("rot_hl_miss_past_threshold", (512.1, 10.0), 1.0, None),
            (
                "out_of_rect_brush_hit",
                (150.0, 307.9),
                1.0,
                Some("out_of_rect_brush"),
            ),
            ("out_of_rect_brush_miss", (150.0, 308.1), 1.0, None),
            (
                "vert_conn_exact_boundary",
                (707.0, 150.0),
                1.0,
                Some("vert_conn"),
            ),
            ("vert_conn_past_boundary", (707.05, 150.0), 1.0, None),
            (
                "vert_conn_zoomed_out_band",
                (712.9, 150.0),
                0.5,
                Some("vert_conn"),
            ),
            ("vert_conn_zoomed_out_miss", (713.1, 150.0), 0.5, None),
            (
                "horiz_conn_exact_boundary",
                (900.0, 157.0),
                1.0,
                Some("horiz_conn"),
            ),
            ("horiz_conn_past_boundary", (900.0, 157.05), 1.0, None),
            ("single_pt_hit", (1107.9, 100.0), 1.0, Some("single_pt")),
            ("single_pt_miss", (1108.1, 100.0), 1.0, None),
            (
                "nan_poly_finite_segment_hit",
                (1250.0, 104.0),
                1.0,
                Some("nan_poly"),
            ),
            ("nan_query_x_safe_miss", (f32::NAN, 100.0), 1.0, None),
            ("nan_query_y_safe_miss", (200.0, f32::NAN), 1.0, None),
            ("inf_query_safe_miss", (f32::INFINITY, 100.0), 1.0, None),
        ];
        for &(label, (wx, wy), zoom, expected) in cases {
            let got = state.hit_test_world(wx, wy, zoom).map(|it| it.id.as_str());
            assert_eq!(got, expected, "case {label}");
        }

        // Direct painted_items overwrite invalidates cached AABBs without reading stale bounds.
        state.painted_items = vec![polyline_item(
            "moved_brush",
            SpatialItemKind::Brush,
            WorldRect::new(0.0, 0.0, 10.0, 10.0),
            0.0,
            4.0,
            vec![(2000.0, 2000.0), (2100.0, 2000.0)],
        )]
        .into();
        assert!(state.hit_test_world(200.0, 25.0, 1.0).is_none());
        assert_eq!(
            state
                .hit_test_world(2050.0, 2000.0, 1.0)
                .map(|i| i.id.as_str()),
            Some("moved_brush")
        );

        // set_painted_items preserves cache for identical Rc and clears it for a new Rc.
        let same_rc = Rc::clone(&state.painted_items);
        state.set_painted_items(same_rc, Rc::new(HashMap::new()));
        assert!(state.polyline_aabbs.borrow().is_some());
        let next_rc: Rc<[SpatialItemInfo]> = vec![polyline_item(
            "third_brush",
            SpatialItemKind::Brush,
            WorldRect::default(),
            0.0,
            4.0,
            vec![(3000.0, 3000.0), (3050.0, 3050.0)],
        )]
        .into();
        state.set_painted_items(next_rc, Rc::new(HashMap::new()));
        assert!(state.polyline_aabbs.borrow().is_none());
        assert!(state.hit_test_world(2050.0, 2000.0, 1.0).is_none());
        assert_eq!(
            state
                .hit_test_world(3025.0, 3025.0, 1.0)
                .map(|i| i.id.as_str()),
            Some("third_brush")
        );
    }

    #[test]
    fn hit_test_world_matches_unguarded_reference_on_grid_and_random_samples() {
        let mut items = vec![
            SpatialItemInfo {
                id: "frame".into(),
                kind: SpatialItemKind::Frame,
                shape_type: None,
                surface_id: None,
                rect: WorldRect::new(20.0, 20.0, 360.0, 260.0),
                rotate_deg: 0.0,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 1.0,
                polyline: Vec::new(),
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: Some(WorldRect::new(20.0, -4.0, 70.0, 20.0)),
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
            SpatialItemInfo {
                id: "shape".into(),
                kind: SpatialItemKind::Shape,
                shape_type: Some(blocksuite_playground_doc::read::ShapeType::Rect),
                surface_id: Some("surf".into()),
                rect: WorldRect::new(80.0, 90.0, 90.0, 50.0),
                rotate_deg: 37.0,
                index: "a1".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: Vec::new(),
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
            polyline_item(
                "rot_brush",
                SpatialItemKind::Brush,
                WorldRect::new(150.0, 120.0, 120.0, 14.0),
                90.0,
                5.0,
                vec![(210.0, 50.0), (225.0, 140.0), (195.0, 240.0)],
            ),
            polyline_item(
                "hl",
                SpatialItemKind::Highlighter,
                WorldRect::new(10.0, 10.0, 20.0, 20.0),
                45.0,
                16.0,
                vec![(60.0, 210.0), (180.0, 180.0), (310.0, 230.0)],
            ),
            polyline_item(
                "conn_v",
                SpatialItemKind::Connector,
                WorldRect::default(),
                0.0,
                2.0,
                vec![(280.0, 40.0), (280.0, 260.0)],
            ),
            polyline_item(
                "conn_h",
                SpatialItemKind::Connector,
                WorldRect::default(),
                0.0,
                3.0,
                vec![(40.0, 160.0), (340.0, 160.0)],
            ),
            polyline_item(
                "single",
                SpatialItemKind::Brush,
                WorldRect::default(),
                0.0,
                6.0,
                vec![(330.0, 75.0)],
            ),
            polyline_item(
                "nan_stroke",
                SpatialItemKind::Brush,
                WorldRect::default(),
                0.0,
                4.0,
                vec![(f32::NAN, 10.0), (50.0, 50.0), (120.0, 70.0)],
            ),
            polyline_item(
                "empty_poly_fallback",
                SpatialItemKind::Connector,
                WorldRect::new(300.0, 260.0, 50.0, 30.0),
                0.0,
                2.0,
                Vec::new(),
            ),
        ];
        // Add a deterministic zigzag brush with 60 vertices.
        let zigzag: Vec<(f32, f32)> = (0..60)
            .map(|k| (40.0 + k as f32 * 5.5, 290.0 + ((k % 5) as f32 - 2.0) * 14.0))
            .collect();
        items.push(polyline_item(
            "zigzag",
            SpatialItemKind::Brush,
            WorldRect::default(),
            0.0,
            4.0,
            zigzag,
        ));

        let mut state = EdgelessAuthoringState::default();
        state.painted_items = items.into();

        // Sweep grid and pseudo-random samples across three zoom tiers.
        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let mut next_f32 = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as f32) / ((1u64 << 31) as f32)
        };
        for zoom in [0.25_f32, 1.0, 3.0] {
            for gx in 0..40 {
                for gy in 0..36 {
                    let wx = -20.0 + gx as f32 * 11.0;
                    let wy = -20.0 + gy as f32 * 10.5;
                    let expected = hit_test_world_reference(&state.painted_items, wx, wy, zoom);
                    let got = state.hit_test_world(wx, wy, zoom).map(|it| it.id.as_str());
                    assert_eq!(got, expected, "grid ({wx}, {wy}) zoom={zoom}");
                }
            }
            for sample in 0..500 {
                let wx = -40.0 + next_f32() * 480.0;
                let wy = -40.0 + next_f32() * 420.0;
                let expected = hit_test_world_reference(&state.painted_items, wx, wy, zoom);
                let got = state.hit_test_world(wx, wy, zoom).map(|it| it.id.as_str());
                assert_eq!(got, expected, "rand #{sample} ({wx}, {wy}) zoom={zoom}");
            }
        }
    }

    #[test]
    fn hit_test_world_hits_shapes_and_routed_element_bound_connector() {
        let mut page = PageDocSession::new("p1", 1).unwrap();
        page.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Test".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        let surf = page.ensure_surface_block(2).unwrap();
        page.add_surface_element(
            &surf,
            "collect",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[818,522,150,82]".into(),
                seed: 31,
                filled: true,
                text: Some("Collect".into()),
            },
            3,
        )
        .unwrap();
        page.add_surface_element(
            &surf,
            "review",
            "a1",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[988,722,156,74]".into(),
                seed: 37,
                filled: true,
                text: Some("Review".into()),
            },
            4,
        )
        .unwrap();
        page.add_surface_element(
            &surf,
            "handoff",
            "a2",
            SurfaceElementSpec::Connector {
                mode: 1,
                seed: 41,
                source: ConnectorEndpointSpec::element("collect", Some([1.0, 0.5])),
                target: ConnectorEndpointSpec::element("review", Some([0.5, 0.0])),
                text: Some("Synthesize".into()),
                label_xywh: None,
            },
            5,
        )
        .unwrap();
        let snap = page.read_page_snapshot().unwrap();
        let surf_node = snap
            .root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find(|c| c.id == surf)
            .unwrap();
        let BlockContent::Surface { elements, .. } = &surf_node.content else {
            unreachable!()
        };

        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let hits: Vec<(&str, Option<String>)> = app.update(|cx| {
            let win = cx
                .open_window(Default::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            let layout = win
                .update(cx, |_, window, _| {
                    layout_surface(
                        elements,
                        &BTreeMap::<String, WorldBounds>::new(),
                        PlaygroundTheme::Light,
                        window,
                    )
                })
                .unwrap();
            let mut st = EdgelessAuthoringState::default();
            let mut items = Vec::new();
            for (idx, id) in layout.item_ids().enumerate() {
                let el = elements.iter().find(|e| e.id == id).unwrap();
                let (kind, rect) = match &el.kind {
                    SurfaceElementKind::Shape(s) => (
                        SpatialItemKind::Shape,
                        WorldRect::new(
                            s.xywh[0] as f32,
                            s.xywh[1] as f32,
                            s.xywh[2] as f32,
                            s.xywh[3] as f32,
                        ),
                    ),
                    SurfaceElementKind::Connector(_) => {
                        (SpatialItemKind::Connector, WorldRect::default())
                    }
                    _ => continue,
                };
                items.push(SpatialItemInfo {
                    id: id.to_string(),
                    kind,
                    shape_type: match &el.kind {
                        SurfaceElementKind::Shape(s) => Some(s.shape_type),
                        _ => None,
                    },
                    surface_id: Some(surf.clone()),
                    rect,
                    rotate_deg: el.rotate as f32,
                    index: el.index.clone(),
                    scale: 1.0,
                    stroke_width: layout.item_stroke_width(idx),
                    polyline: layout.item_polyline(idx).to_vec(),
                    frame_children: Vec::new(),
                    group_children: Vec::new(),
                    parent_group_id: None,
                    title_pill_rect: None,
                    locked: false,
                    in_mindmap: false,
                    is_mindmap_container: false,
                });
            }
            st.painted_items = items.into();
            [
                ("connector_mid", (1066.0, 640.0)),
                ("collect_shape", (893.0, 563.0)),
                ("review_shape", (1066.0, 759.0)),
                ("empty_canvas", (50.0, 50.0)),
            ]
            .into_iter()
            .map(|(case, (wx, wy))| (case, st.hit_test_world(wx, wy, 1.0).map(|it| it.id.clone())))
            .collect()
        });
        assert_eq!(
            hits,
            vec![
                ("connector_mid", Some("handoff".to_string())),
                ("collect_shape", Some("collect".to_string())),
                ("review_shape", Some("review".to_string())),
                ("empty_canvas", None),
            ]
        );
    }

    #[test]
    fn selection_handles_full_edge_corner_priority_outer_rotate_and_resize_mode_matrix() {
        let mk_item =
            |id: &str, kind: SpatialItemKind, rect: WorldRect, rotate_deg: f32| SpatialItemInfo {
                id: id.into(),
                kind,
                shape_type: (kind == SpatialItemKind::Shape)
                    .then_some(blocksuite_playground_doc::read::ShapeType::Rect),
                surface_id: (!kind.is_block()).then(|| "surf".into()),
                rect,
                rotate_deg,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: if kind == SpatialItemKind::Connector {
                    vec![(rect.x, rect.y), (rect.right(), rect.bottom())]
                } else {
                    Vec::new()
                },
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            };

        let rect = WorldRect::new(100.0, 100.0, 200.0, 120.0);
        let cam = EdgelessCamera {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
        };
        let vp_origin = point(px(0.0), px(0.0));

        // 1. Full-edge hits at 30% from corner + corner priority + outer-corner rotation on Shape.
        let mut st = EdgelessAuthoringState::default();
        st.painted_items = vec![mk_item("s1", SpatialItemKind::Shape, rect, 0.0)].into();
        st.selection.insert("s1".into());
        let shape_cases: &[(&str, (f32, f32), Option<HandleKind>)] = &[
            ("north_30pct", (160.0, 100.0), Some(HandleKind::N)),
            ("south_30pct", (160.0, 220.0), Some(HandleKind::S)),
            ("west_30pct", (100.0, 136.0), Some(HandleKind::W)),
            ("east_30pct", (300.0, 136.0), Some(HandleKind::E)),
            (
                "nw_priority_over_edge",
                (103.0, 102.0),
                Some(HandleKind::NW),
            ),
            (
                "ne_priority_over_edge",
                (297.0, 102.0),
                Some(HandleKind::NE),
            ),
            (
                "se_priority_over_edge",
                (297.0, 218.0),
                Some(HandleKind::SE),
            ),
            (
                "sw_priority_over_edge",
                (103.0, 218.0),
                Some(HandleKind::SW),
            ),
            (
                "outer_nw_rotate_8px",
                (92.0, 92.0),
                Some(HandleKind::Rotate),
            ),
            (
                "outer_ne_rotate_8px",
                (308.0, 92.0),
                Some(HandleKind::Rotate),
            ),
            (
                "outer_se_rotate_8px",
                (308.0, 228.0),
                Some(HandleKind::Rotate),
            ),
            (
                "outer_sw_rotate_8px",
                (92.0, 228.0),
                Some(HandleKind::Rotate),
            ),
            ("interior_miss", (200.0, 160.0), None),
        ];
        for &(label, (x, y), expected) in shape_cases {
            let got = st.hit_test_handles(point(px(x), px(y)), vp_origin, 1280.0, 800.0, cam);
            assert_eq!(got, expected, "shape case {label}");
        }

        // 2. ResizeMode matrix across Note, Shape, EdgelessText, Image, Frame, Connector.
        let mode_cases: &[(
            SpatialItemKind,
            ResizeMode,
            Option<HandleKind>,
            Option<HandleKind>,
            Option<HandleKind>,
            Option<HandleKind>,
        )] = &[
            (
                SpatialItemKind::Note,
                ResizeMode::Edge,
                Some(HandleKind::W),
                None,
                Some(HandleKind::E),
                None,
            ),
            (
                SpatialItemKind::Shape,
                ResizeMode::All,
                Some(HandleKind::NW),
                Some(HandleKind::N),
                Some(HandleKind::E),
                Some(HandleKind::Rotate),
            ),
            (
                SpatialItemKind::Frame,
                ResizeMode::All,
                Some(HandleKind::NW),
                Some(HandleKind::N),
                Some(HandleKind::E),
                None,
            ),
            (
                SpatialItemKind::EdgelessText,
                ResizeMode::EdgeAndCorner,
                Some(HandleKind::NW),
                None,
                Some(HandleKind::E),
                Some(HandleKind::Rotate),
            ),
            (
                SpatialItemKind::SurfaceBlock,
                ResizeMode::All,
                Some(HandleKind::NW),
                Some(HandleKind::N),
                Some(HandleKind::E),
                Some(HandleKind::Rotate),
            ),
            (
                SpatialItemKind::Connector,
                ResizeMode::None,
                Some(HandleKind::ConnectorStart),
                None,
                None,
                None,
            ),
        ];
        for &(kind, exp_mode, exp_nw, exp_n, exp_e, exp_rot) in mode_cases {
            let mut m = EdgelessAuthoringState::default();
            if kind == SpatialItemKind::SurfaceBlock {
                m.image_ids.insert("item".into());
            }
            m.painted_items = vec![mk_item("item", kind, rect, 0.0)].into();
            m.selection.insert("item".into());
            assert_eq!(m.selection_resize_mode(), exp_mode, "mode for {kind:?}");
            assert_eq!(
                m.hit_test_handles(point(px(100.0), px(100.0)), vp_origin, 1280.0, 800.0, cam),
                exp_nw,
                "nw for {kind:?}"
            );
            assert_eq!(
                m.hit_test_handles(point(px(160.0), px(100.0)), vp_origin, 1280.0, 800.0, cam),
                exp_n,
                "n edge for {kind:?}"
            );
            assert_eq!(
                m.hit_test_handles(point(px(300.0), px(136.0)), vp_origin, 1280.0, 800.0, cam),
                exp_e,
                "e edge for {kind:?}"
            );
            assert_eq!(
                m.hit_test_handles(point(px(92.0), px(92.0)), vp_origin, 1280.0, 800.0, cam),
                exp_rot,
                "outer rotate for {kind:?}"
            );
        }

        // 3. Multi-selection intersects allowed handles.
        let mut multi_shapes = EdgelessAuthoringState::default();
        multi_shapes.painted_items = vec![
            mk_item(
                "s1",
                SpatialItemKind::Shape,
                WorldRect::new(100.0, 100.0, 80.0, 80.0),
                0.0,
            ),
            mk_item(
                "s2",
                SpatialItemKind::Shape,
                WorldRect::new(220.0, 120.0, 80.0, 100.0),
                0.0,
            ),
        ]
        .into();
        multi_shapes.selection.insert("s1".into());
        multi_shapes.selection.insert("s2".into());
        assert_eq!(multi_shapes.selection_resize_mode(), ResizeMode::All);
        assert_eq!(
            multi_shapes.hit_test_handles(
                point(px(100.0), px(100.0)),
                vp_origin,
                1280.0,
                800.0,
                cam
            ),
            Some(HandleKind::NW)
        );
        assert_eq!(
            multi_shapes.hit_test_handles(
                point(px(160.0), px(100.0)),
                vp_origin,
                1280.0,
                800.0,
                cam
            ),
            Some(HandleKind::N)
        );
        assert_eq!(
            multi_shapes.hit_test_handles(point(px(92.0), px(92.0)), vp_origin, 1280.0, 800.0, cam),
            None
        );

        let mut multi = EdgelessAuthoringState::default();
        multi.painted_items = vec![
            mk_item(
                "a",
                SpatialItemKind::Shape,
                WorldRect::new(100.0, 100.0, 80.0, 80.0),
                0.0,
            ),
            mk_item(
                "b",
                SpatialItemKind::Note,
                WorldRect::new(220.0, 120.0, 80.0, 100.0),
                0.0,
            ),
        ]
        .into();
        multi.selection.insert("a".into());
        multi.selection.insert("b".into());
        assert_eq!(multi.selection_resize_mode(), ResizeMode::Edge);
        assert_eq!(
            multi.hit_test_handles(point(px(300.0), px(160.0)), vp_origin, 1280.0, 800.0, cam),
            Some(HandleKind::E)
        );
        assert_eq!(
            multi.hit_test_handles(point(px(160.0), px(100.0)), vp_origin, 1280.0, 800.0, cam),
            None
        );
        assert_eq!(
            multi.hit_test_handles(point(px(92.0), px(92.0)), vp_origin, 1280.0, 800.0, cam),
            None
        );
    }
}
