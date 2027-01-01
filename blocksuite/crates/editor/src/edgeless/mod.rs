//! Edgeless spatial whiteboard subsystem: camera, paint ordering, canvas rendering,
//! interactive authoring toolbar, hit-testing, overlays, and inline label editor.

mod brush_panel;
mod camera;
mod canvas;
mod canvas_paint;
mod connector_label;
pub mod defaults;
mod element_toolbar;
mod eraser;
mod find;
mod frame_membership;
mod geometry;
mod gesture_state;
mod hit_test;
mod label_editor;
mod link_picker;
mod mindmap_controls;
mod mindmap_drag;
mod mindmap_nav;
mod note_slicer;
mod order;
mod overlay;
mod overlay_label;
mod overlay_outline;
mod present;
mod quick_connect;
mod quick_connect_panel;
mod quick_connect_preview;
mod region_tool;
mod remote_presence;
mod scene;
mod scene_headers;
mod scene_surfaces;
mod scene_surfaces_patch;
mod snap_guides;
mod surface_card;
mod text_block;
mod toolbar;

pub use brush_panel::{
    BRUSH_WIDTH_TIERS, DEFAULT_BRUSH_COLOR, HIGHLIGHTER_WIDTH_TIERS, active_pen_swatch,
    pen_swatch_color,
};
pub use camera::{
    CAMERA_TRANSITION_MS, CameraTransition, EdgelessCamera, SHAPE_PICKER_MOTION_MS,
    ShapePickerPresence, WorldRect, bg_grid_gap, parse_xywh,
};
pub use canvas::{
    DEFAULT_NOTE_OFFSET_X, DEFAULT_NOTE_OFFSET_Y, EDGELESS_TEXT_AUTO_MIN_WIDTH,
    EDGELESS_TEXT_BLOCK_MIN_HEIGHT, EDGELESS_TEXT_BLOCK_MIN_WIDTH, EDGELESS_TEXT_LINE_HEIGHT,
    EDGELESS_VIEWPORT_ID, EMBED_SYNCED_HEADER_HEIGHT, EdgelessCanvasState, EdgelessRenderInput,
    NOTE_CARD_PADDING, NOTE_MIN_HEIGHT, NOTE_MIN_WIDTH, canvas_caption_shift,
    embed_synced_pre_fold_height, is_registered_surface_card, note_border_radius,
    note_border_style, note_collapse, note_collapsed_height, note_scale, note_shadow_type,
    prop_bool, prop_f32, resolve_edgeless_color, rotated_bounds, spatial_blocks,
    spatial_blocks_with, world_bounds, world_rect,
};

impl EdgelessCanvasState {
    /// Drop cached note, text, frame header, and surface block layouts when global flow defaults change.
    pub fn clear_flow_caches(&mut self) {
        self.note_flows.clear();
        self.text_flows.clear();
        self.surface_block_flows.clear();
        self.surface_card_cache.clear();
        self.frame_headers.clear();
        self.prepared_scene = None;
        self.group_order = None;
    }
}
pub use canvas_paint::{build_edgeless_layer, build_edgeless_layer_prepared, canvas_tool_cursor};
pub use connector_label::{ConnectorLabelDrag, ConnectorLabelPlacement, project_connector_label};
pub use defaults::{EdgelessColor, EdgelessDefaults, EdgelessProps, EdgelessPropsKey};
pub use element_toolbar::{
    AlignOp, BRUSH_LINE_WIDTHS, CanvasCardScale, DEFAULT_HIGHLIGHTER_LINE_WIDTH, DEFAULT_PALETTES,
    EdgelessDocOpenMode, EdgelessElementAction, EdgelessElementToolbarHost, EdgelessMoreDocActions,
    ElementColorSlot, ElementSubMenu, ElementToolbarSummary, FONT_SIZE_LIST, FontFaceOption,
    HIGHLIGHTER_LINE_WIDTHS, MindmapToolbarSummary, NOTE_BACKGROUND_PALETTES, NOTE_BORDER_SIZES,
    NOTE_CORNER_RADII, NOTE_SCALE_PRESETS, NOTE_SHADOW_PRESETS, PaletteSwatch, SHAPE_TEXT_PALETTES,
    SurfaceBlockKind, SurfaceBlockToolbarSummary, adjust_color_alpha,
    build_edgeless_element_toolbar, color_value_matches_swatch, font_faces_for_family,
    is_font_style_supported, is_font_weight_supported, is_neutral_shape_text_color,
    is_transparent_color, json_to_color_value, measure_surface_text_xywh, palette_for_slot,
    parse_custom_hex_color, shape_text_color_for_fill, summarize_element_toolbar,
    sync_selection_from_snapshot,
};
pub use eraser::{ERASER_TRAIL_POINTS, eraser_step_hits};
pub use find::{EdgelessFind, EdgelessFindHit};
pub use frame_membership::{
    compute_frame_membership_updates, find_frame_containing_point, hovered_frame_for_drag,
};
pub use geometry::{
    ResizeMode, constrain_shift_drag, constrain_shift_square, distance_to_polyline,
    distance_to_segment, edgeless_handle_cursor, normalized_rect, point_in_rotated_rect,
    resized_rect, resized_rect_constrained, resized_rect_with_min, rotate_point_around,
    snap_connector_port_on_items,
};
pub use gesture_state::{DragItemInitial, EdgelessGesture, LiveGeomOverride};
pub use hit_test::{EdgelessAuthoringState, HandleKind, SpatialItemInfo, SpatialItemKind};
pub use label_editor::{
    EdgelessInlineEdit, EdgelessLabelEditor, LabelSplice, LabelTarget, ShapeTextStyle,
    label_editor_screen_box, utf16_len, utf16_to_byte,
};
pub use link_picker::{
    EdgelessLinkPickerHost, LINK_PICKER_LIMIT, LinkPicker, LinkPickerRow, build_link_picker,
};
pub(crate) use mindmap_drag::MindmapDragPaint;
pub use mindmap_drag::{MindmapBranchDrag, MindmapBranchDrop};
pub use mindmap_nav::{ArrowKey, mindmap_arrow_target};
pub use note_slicer::{
    NoteSliceBoundary, build_note_slicer_overlay, compute_note_slice_boundary,
    hit_test_note_slice_gap,
};
pub use order::{Layers, PaintItem};
pub use overlay::build_edgeless_authoring_overlay;
pub use overlay_label::{label_editor_text_origin, layout_label_editor_paragraph};
pub use quick_connect::{
    AUTO_COMPLETE_OFFSET_PX, AUTO_COMPLETE_SIZE_PX, QUICK_CONNECT_GAP_WORLD, QuickConnectDirection,
    auto_complete_arrow_center, build_auto_complete_arrows, cloned_shape_world_rect,
    cloned_shape_world_rect_avoiding, hit_test_auto_complete_arrow,
};
pub use quick_connect_panel::{AutoCompleteChoice, AutoCompletePanel, AutoCompleteTarget};
pub use quick_connect_preview::{
    QUICK_CONNECT_GHOST_DELAY_MS, QuickConnectHoverState, build_quick_connect_ghost_preview,
};
pub use region_tool::{
    EdgelessRegionDispatch, EdgelessRegionOutcome, EdgelessRegionToolSpec, PinnedEdgelessRegion,
    REGION_TOOL_ID_PREFIX, collect_region_intersecting_ids,
};
pub use remote_presence::{EdgelessRemotePeer, build_remote_presence_overlay};
pub(crate) use scene::block_index;
pub use scene::{PreparedEdgelessScene, prepare_edgeless_scene};
pub use scene_headers::collect_frame_children;
pub use scene_surfaces_patch::PendingSurfaceGeomPatch;
pub use snap_guides::{
    EDGELESS_SNAP_THRESHOLD_PX, EdgelessSnapResult, SnapGuideLine,
    compute_drag_selection_snap_delta, compute_edgeless_drag_snap, format_rotation_hud,
    format_size_hud,
};
pub use surface_card::{
    PreparedSurfaceCard, SurfaceCardAction, SurfaceCardPaintFn, SurfaceCardPrepareContext,
    SurfaceCardRegistrationError, SurfaceCardRegistrationErrorKind, SurfaceCardRegistry,
    SurfaceCardRenderer, SurfaceCardResizeInput, SurfaceCardResizeOutput, anchor_clamped_rect,
    is_builtin_block_flavour, resolve_card_resize,
};
pub(crate) use text_block::{EdgelessTextGeometry, paint_edgeless_text_blocks};
pub use toolbar::{
    EdgelessTool, EdgelessToolbarHost, ShapePickerVisualState, ShapePreset, build_edgeless_toolbar,
    build_mobile_zoom_ruler, build_zoom_controls, dismiss_edgeless_toolbar_menus,
    edgeless_bottom_bar_bounds, edgeless_bottom_bar_bounds_with_extra_quick,
};

use canvas::{
    CachedNoteFlow, FRAME_RADIUS, FRAME_TITLE_GAP, FRAME_TITLE_HEIGHT, PaintEdgelessText,
    PaintFrame, PaintNote, PaintSurfaceBlock, ZOOM_BAR_MARGIN, ZOOM_BAR_PAD, ZOOM_BAR_RADIUS,
    ZOOM_BTN_HEIGHT, ZOOM_BTN_RADIUS, is_spatial_surface_block, prepare_surface_block,
};
use quick_connect::build_connector_preview;
use scene::CachedSpatialScene;
use scene_headers::{CachedFrameHeader, NoteOrderBadgeKey};
use scene_surfaces::{CachedGroupOrder, CachedSurfaces};

pub use present::{NavigatorMode, PresentationFrame, presentation_frames, presentation_mask};
