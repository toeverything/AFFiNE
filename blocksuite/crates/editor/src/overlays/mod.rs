//! Screen-space overlays and interactive block controls of the Page view (`Overlays`).
//!
//! State transitions are pure functions of `OverlayScene` and scheduler time `now_ms`,
//! emitting `OverlayEffects` (single-undo-step `DocEdit`s, clipboard writes, and timers).
//! Popovers mount at `>= 0.01` opacity while opening and drop listeners while fading out.

mod attachment_toolbar;
mod audio_rate_menu;
mod block_toggles;
mod bookmark_prompt;
mod bookmark_toolbar;
mod bookmark_touch_bar;
mod callout_bar;
mod caption_editor;
mod code_lang_picker;
mod code_toolbar;
mod context_menu;
mod drag;
mod embed_toolbar;
mod embed_url;
mod equation;
mod events;
mod find_bar;
mod helpers;
mod host_actions;
mod image_lightbox;
mod image_toolbar;
mod input_field;
pub use find_bar::{FindBarAction, FindBarInput, FindBarLayout, find_bar};
mod keyboard_toolbar;
mod link_popup;
mod linked_doc_title_prompt;
mod motion;
mod paint_linked_doc;
mod paint_page;
mod paint_popovers;
mod paint_slash;
mod paint_toolbar;
mod pdf_viewer;
mod scene;
mod scrollbar;
mod selection_cache;
mod slash;
mod slash_items;
mod slash_preview;
mod state;
mod table_cell;
mod toolbar;
mod toolbar_chrome;
mod transform;

pub use attachment_toolbar::AttachmentToolbarAction;
pub use bookmark_prompt::{BookmarkPrompt, BookmarkPromptKind};
pub use bookmark_toolbar::{BookmarkCardStyle, BookmarkToolbarAction};
pub use callout_bar::{
    CALLOUT_BG_COLORS, CALLOUT_ICON_PRESETS, CalloutAction, RecentIconKind, RecentIcons,
};
pub use caption_editor::{InlineCaptionEditor, block_caption_text};
pub use code_lang_picker::{
    CODE_LANGUAGE_CATALOG, CODE_LANGUAGES, CodeLangPicker, CodeLanguageSpec,
    canonical_code_language, display_code_language, filter_code_languages,
    filter_code_languages_ordered,
};
pub use code_toolbar::{
    CODE_MORE_MENU_MIN_WIDTH, CODE_TOOLBAR_FADE_MS, CODE_TOOLBAR_LEAVE_DELAY_MS,
    CodeMoreActionKind, CodeMoreMenuState, CodeToolbarHover,
};
pub use context_menu::{
    CONTEXT_MENU_PADDING, CONTEXT_MENU_RADIUS, CONTEXT_MENU_ROW_HEIGHT, CONTEXT_MENU_WIDTH,
    CONTEXT_TOAST_MS, ContextMenuAction, ContextMenuState, ContextToast, place_context_menu,
};
pub use drag::{
    ADD_BLOCK_BUTTON_GAP, ADD_BLOCK_BUTTON_SIZE, DATABASE_HEADER_HOVER_HEIGHT,
    DRAG_START_THRESHOLD_PX, DROP_INDICATOR_MOTION_MS, EDGE_AUTO_SCROLL_MAX_DELTA_PX,
    EDGE_AUTO_SCROLL_SPEED, EDGE_AUTO_SCROLL_THRESHOLD_PX, HANDLE_STRETCH_MS,
    MARQUEE_START_THRESHOLD_PX, TreeDropTarget, can_accept_nested_child, can_hold_children,
    covering_collapsed_headings_for_slot, edge_auto_scroll_delta, is_valid_drop_parent,
    is_valid_reparent_target, resolve_marquee_selection, resolve_tree_drop_target,
};
use drag::{BlockDrag, DropIndicatorMotion, PageMarquee};
pub use embed_toolbar::{CardAliasEdit, CardAliasField, EmbedToolbarAction};
pub use embed_url::{card_embed_kind_for_url, embed_view_kind_for_url};
pub use equation::{EquationEditor, EquationTarget};
use helpers::place_touch_docked_toolbar;
use helpers::typed_text;
pub use host_actions::{HostAction, HostActionRequest, HostActionSurface};
pub use image_lightbox::ImageLightboxState;
pub use image_toolbar::{ImageResizeSide, ImageToolbarAction};
use input_field::paint_single_line_input_inner;
pub(crate) use input_field::{SingleLineInputSpec, paint_single_line_input_inner_sized};
pub use keyboard_toolbar::{
    DEFAULT_KEYBOARD_TOOLBAR_ITEMS, HighlightColor, KEYBOARD_TOOL_PANEL_HEIGHT,
    KEYBOARD_TOOLBAR_BUTTON, KEYBOARD_TOOLBAR_HEIGHT, KeyboardToolbarA11yItem,
    KeyboardToolbarAction, KeyboardToolbarCapabilities, KeyboardToolbarDateKind,
    KeyboardToolbarLevel, KeyboardToolbarPanel, KeyboardToolbarState, MORE_TOOL_PANEL_GROUPS,
    TEXT_SUB_TOOLBAR_ITEMS, TURN_INTO_PANEL_ITEMS, ToolPanelGroupSpec, ToolbarActionSpec,
    ToolbarItemSpec, is_flavour_supported,
};
pub use link_popup::{
    InlineAnchor, InlineContent, LINK_HOVER_DELAY_MS, LinkPopupAction, LinkPopupState,
    LinkPopupTarget, domain_preview, live_link_popup_anchor_world,
};
pub use linked_doc_title_prompt::{LinkedDocSource, UNTITLED_DOC_TITLE};
pub use motion::{EaseOut, Presence, ease_out_cubic};
pub use paint_linked_doc::{
    LINKED_DOC_MAX_DISPLAY, LinkedDocDatePickerAction, LinkedDocDatePickerState,
    LinkedDocJournalItem, LinkedDocMenuState, LinkedDocRowKind, linked_doc_anchor,
    linked_doc_journal_entries,
};
pub use paint_page::{
    AudioControlHitRects, AudioHitSpace, BlockSelectionVisualItem, SelectionGeometryWork,
    TextSelectionStyle, block_selection_visual_items, block_selection_visual_rects, block_text,
    block_text_spans, bounding_rect, find_parent, selection_geometry_work, text_selection_rects,
};
pub use paint_popovers::{PlacedPopover, Placement, PopoverSide, place_popover};
pub use pdf_viewer::{
    PDF_THUMBNAIL_GAP, PDF_THUMBNAIL_PANEL_WIDTH, PDF_THUMBNAIL_WIDTH, PDF_VIEWER_LIST_PADDING,
    PDF_VIEWER_PAGE_GAP, PdfPageSlot, PdfViewerEvent, PdfViewerLayout, PdfViewerState,
    PdfViewerStatus, compute_pdf_thumbnail_layout, compute_pdf_viewer_layout,
    current_page_for_scroll, fit_pdf_page_contain, scroll_y_for_page, visible_page_range,
};
pub use scrollbar::{
    SCROLLBAR_EDGE_INSET, SCROLLBAR_HIT_WIDTH, SCROLLBAR_MIN_THUMB, SCROLLBAR_VERTICAL_INSET,
    SCROLLBAR_WIDTH, ScrollCodeOutcome, ScrollbarDrag, ScrollbarMetrics, build_page_scrollbar,
};
pub use selection_cache::{
    BlockFormatCache, BlockSelectionRectsCache, FormatCache, LayoutCacheKey,
    TextSelectionRectsCache,
};
pub use slash::{
    FORMAT_TURN_INTO_IDS, OTHER_HEADINGS_SUBMENU_ID, SLASH_ITEMS, SLASH_PREVIEW_DELAY_MS,
    SlashCommand, SlashContext, SlashEmbedKind, SlashEntry, SlashItem, SlashMenu, SlashRow,
    SlashSurfaceRef, filter_slash_items, filter_slash_items_for, filter_slash_items_in_context,
    filter_slash_items_with_caps, format_slash_date, slash_context_for_block, slash_entries_for,
    slash_entries_in_context, slash_entries_with_caps, slash_group_title, slash_item_by_id,
    slash_item_const, slash_rows, slash_rows_for_entries, slash_rows_for_query,
    slash_submenu_items, slash_surface_refs,
};
pub use table_cell::{
    InlineTableCell, TableAddDrag, TableAddDragKind, TableAxisDrag, TableAxisMenu,
    TableCellDragMode, TableColResizeDrag, TableHoverState,
};
pub use toolbar::{
    ActiveSelection, FormatAction, FormatMoreAction, LinkBar, LinkEditField, MarkState,
    SelectedBlockText, SelectionFormat, SelectionLinkSpans, ToolbarSubmenu, database_link_url,
    link_spans_in_range, marks_in_range, normalize_link_url, normalize_url,
};
pub use toolbar_chrome::*;
pub use transform::{OverlayScreenTransform, viewport_contains, viewport_intersects};
pub(crate) use ui_kit::{effective_min_width, measured_popover};

pub(crate) fn text_align_icon(
    align: blocksuite_playground_doc::read::TextAlign,
    color: ui::Hsla,
) -> impl ui::IntoElement {
    use blocksuite_playground_doc::read::TextAlign;
    use ui_tokens::icons;

    let def = match align {
        TextAlign::Left => icons::TEXT_ALIGN_LEFT,
        TextAlign::Center => icons::TEXT_ALIGN_CENTER,
        TextAlign::Right => icons::TEXT_ALIGN_RIGHT,
    };
    icon(def.name, TOOLBAR_CHROME_ICON, color)
}
use paint_page::{
    caret_world_rect, emit, emit_bar_scroll, emit_val, hover_block, icon, place, text_len,
};
use toolbar::{FormatToolbar, utf16_to_byte};

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use ui::{Motion, MotionCurve, Pixels, Point, Window};

use crate::block_flow::{FlowRect, PageViewport};

pub use events::{
    AudioOverlayAction, AudioOverlayUiState, BlockMenuAction, DocEdit, OverlayEffects,
    OverlayEvent, SelectionFormatKind,
};
pub(crate) use scene::{BlockCopyRow, block_copy_rows};
pub use scene::{
    CONTROL_HIT_SIZE, COPIED_MS, DRAG_HANDLE_MIN_X, DRAG_HANDLE_SIZE, DROP_INDICATOR_THICKNESS,
    OVERLAY_MOTION_MS, OverlayHost, OverlayScene, POPOVER_EDGE_MARGIN, POPOVER_GAP,
    SLASH_ITEM_HEIGHT, SLASH_LIST_MAX_HEIGHT, SLASH_MENU_MAX_HEIGHT, SLASH_MENU_PADDING,
    SLASH_MENU_RADIUS, SLASH_MENU_WIDTH, TODO_PULSE_MS, TOOLBAR_BUTTON, TOOLBAR_PADDING,
    TOOLBAR_RADIUS, is_same_open_doc_target, outermost_callout_of,
};
use scene::{
    COPY_BUTTON_SIZE, DRAG_GRABBER_HEIGHT, DRAG_GRABBER_HOT_WIDTH, DRAG_GRABBER_WIDTH, HOVER_SLACK,
    LINK_APPLY_WIDTH, LINK_GAP, LINK_REMOVE_WIDTH, POPOVER_BORDER, SLASH_GROUP_GAP,
    SLASH_HEADER_HEIGHT, SLASH_ICON_BOX, SLASH_ICON_GAP, SLASH_QUERY_HEIGHT, SLASH_SCROLL_GUTTER,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct OpenDocHostCapabilities {
    desktop_open_menu: bool,
    new_tab: bool,
    split_view: bool,
    center_peek: bool,
}

#[derive(Default)]
struct OpenDocMenuState {
    caps: OpenDocHostCapabilities,
    // The canvas callback shares only the viewport measurement.
    viewport_split_allowed: OnceCell<Rc<Cell<Option<bool>>>>,
    embed_open_menu_block: Option<String>,
    link_open_menu_open: bool,
    link_target_mode: Option<String>,
    menu_scroll: f32,
    menu_max_scroll: f32,
}

/// Overlay and block-control state of the Page view.
#[derive(Default)]
pub struct Overlays {
    reset_generation: u64,
    toolbar_bounds: ToolbarBounds,
    open_doc_menu: RefCell<OpenDocMenuState>,
    pub table_axis_scroll: std::rc::Rc<std::cell::Cell<f32>>,
    pub(super) hovered: Option<String>,
    /// Wide Table/Database block whose body is under the pointer (used to reveal its horizontal
    /// scrollbar even when `hovered` hides the outer Page drag handle inside a Database body).
    pub(super) hscroll_hovered: Option<String>,
    /// Active thumb drag session for a block's horizontal scrollbar.
    pub(super) hscroll_drag: Option<scrollbar::BlockHScrollDrag>,
    /// Whether the pointer is on the hovered block's drag handle itself.
    pub(super) handle_hot: bool,
    /// Smooth 250 ms grabber hover-stretch progress (`0.0` rest -> `1.0` stretched).
    pub(super) handle_stretch: Option<EaseOut>,
    pub(super) slash: Option<SlashMenu>,
    toolbar: Option<FormatToolbar>,
    comment_enabled: bool,
    host_toolbar_actions: Vec<HostAction>,
    host_slash_actions: Vec<HostAction>,
    host_code_toolbar_actions: Vec<HostAction>,
    host_image_toolbar_actions: Vec<HostAction>,
    host_keyboard_toolbar_actions: Vec<HostAction>,
    drag: Option<BlockDrag>,
    /// Smooth 100 ms transition for the drop indicator line geometry.
    drop_indicator_motion: Option<DropIndicatorMotion>,
    /// Active Page-margin marquee selection (`PageDraggingArea`).
    marquee: Option<PageMarquee>,
    /// Last observed `scroll_y` to auto-hide the gutter drag handle on scroll.
    pub(super) last_scroll_y: Option<f32>,
    /// Chevrons in flight by block id: `0.0` collapsed to `1.0` expanded.
    pub(super) chevrons: HashMap<String, EaseOut>,
    /// Scroll offset of the `Highlight` dropdown when it is taller than the viewport allows.
    pub(super) highlight_menu_scroll: f32,
    pub(super) format_more_menu_scroll: f32,
    /// Active to-do checkbox 2-phase radial burst animations by block id (linear `0.0 -> 1.0`).
    pub(super) todo_pulses: HashMap<String, Motion>,
    /// Sideways scroll of unwrapped code blocks by block id.
    pub(super) code_scroll: HashMap<String, f32>,
    /// Code block whose copy button reads `Copied`, with the generation of its timer.
    pub(super) copied: Option<(String, u64)>,
    pub(super) copied_generation: u64,
    pub(super) linked_doc: Option<LinkedDocMenuState>,
    pub(super) linked_doc_date_picker: Option<LinkedDocDatePickerState>,
    pub(super) link_popup: Option<LinkPopupState>,
    pub(super) equation: Option<EquationEditor>,
    pub(super) bookmark: Option<BookmarkPrompt>,
    pub(super) code_lang_picker: Option<CodeLangPicker>,
    pub(super) recent_code_languages: Vec<String>,
    pub(super) code_toolbar_hover: Option<CodeToolbarHover>,
    pub(super) code_toolbar_rect: Option<FlowRect>,
    /// Clipped pane-local bounds of the touch code toolbar's interactive `⋮` button for the
    /// current frame `(block_id, clipped_rect)`, refreshed by `render_touch_code_toolbar`.
    pub(super) touch_code_more_anchor: Option<(String, FlowRect)>,
    /// Identity-keyed frame-scoped prepaint trigger bounds probes shared across Active Note and
    /// floating block toolbars.
    pub(super) trigger_bounds: TriggerBounds,
    pub(super) code_more_menu: Option<CodeMoreMenuState>,
    pub(super) code_menu_open_seq: u64,
    pub(super) image_lightbox: Option<ImageLightboxState>,
    pub(super) image_toolbar_rect: Option<FlowRect>,
    pub(super) attachment_toolbar_rect: Option<FlowRect>,
    pub(super) bookmark_toolbar_rect: Option<FlowRect>,
    pub(super) embed_toolbar_rect: Option<FlowRect>,
    pub(super) callout_toolbar_rect: Option<FlowRect>,
    /// Frame-scoped prepaint measured bounds for the active block toolbar dropdown submenu.
    pub(super) block_submenu_measure: Rc<Cell<MeasuredOverlayRect>>,
    pub(super) callout_icon_picker_block: Option<String>,
    callout_picker_open_seq: u64,
    pub(super) callout_icon_picker_rect: Option<FlowRect>,
    pub(super) block_submenu: Option<BlockToolbarSubmenu>,
    pub(super) hovered_tooltip: Option<ToolbarTooltip>,
    /// Pane-local rectangles of currently mounted Edgeless Active Note code toolbars,
    /// used to validate tooltip persistence and clear stale `Copied` tooltips on expiry.
    pub(super) active_note_code_toolbars: Vec<(String, FlowRect)>,
    pub image_hover: HoverController<String>,
    /// Desktop hover over a Page `affine:surface-ref`.
    pub surface_ref_hover: HoverController<String>,
    pub table_hover: TableHoverState,
    pub(super) touch_bar_scroll_x: f32,
    pub(super) touch_bar_block_id: Option<String>,
    pub(super) keyboard_toolbar: KeyboardToolbarState,
    pub(super) context_menu: Option<ContextMenuState>,
    pub(super) context_toast: Option<ContextToast>,
    pub(super) context_toast_generation: u64,
    pub(super) database_readonly: bool,
    pub format_cache: Option<FormatCache>,
    pub block_selection_rects_cache: Option<BlockSelectionRectsCache>,
    pub text_selection_rects_cache: Option<TextSelectionRectsCache>,
    pub block_format_cache: Option<BlockFormatCache>,
}

impl Overlays {
    /// Wrap `child` in a frame-scoped prepaint bounds probe isolated by `key`.
    ///
    /// Consumed by a sibling `ui_kit::MeasuredPopover` later in the same frame so placement reads
    /// the exact laid-out, clipped pane-local trigger rectangle during `prepaint`.
    pub fn probe_trigger_bounds(
        &self,
        key: TriggerKey,
        pane_origin: Point<Pixels>,
        clip_pane: Option<FlowRect>,
        child: ui::AnyElement,
    ) -> ui::AnyElement {
        self.trigger_bounds
            .probe(key, pane_origin, clip_pane, child)
    }

    /// Drop any unconsumed frame-scoped trigger bounds slots when popover rendering is skipped.
    pub fn clear_trigger_bounds(&self) {
        self.trigger_bounds.clear();
    }

    /// Record the pane-local rectangles of Active Note code toolbars mounted in this frame.
    pub fn set_active_note_code_toolbars(&mut self, bars: Vec<(String, FlowRect)>) {
        self.active_note_code_toolbars = bars;
    }

    /// Clear any currently displayed desktop toolbar hover tooltip.
    pub fn clear_toolbar_tooltip(&mut self) {
        self.hovered_tooltip = None;
    }

    /// Whether any popup menu, picker, or inline editor currently suppresses desktop toolbar tooltips.
    pub fn toolbar_tooltips_suppressed(&self) -> bool {
        self.has_block_submenu()
            || self.toolbar_submenu().is_some()
            || self.code_more_menu().is_some()
            || self.code_lang_picker().is_some()
            || self.context_menu().is_some()
            || self.slash_menu().is_some()
            || self.linked_doc_menu().is_some()
            || self.linked_doc_date_picker().is_some()
            || self.callout_icon_picker_block.is_some()
            || self.image_lightbox().is_some()
            || self.equation_editor().is_some()
            || self.bookmark_prompt().is_some()
            || self.link_field().is_some()
    }

    /// Clear a stale `"Copied"` tooltip when `expired_block`'s feedback timer expires,
    /// without clobbering tooltips belonging to other buttons or blocks.
    pub(super) fn clear_expired_copied_tooltip(&mut self, expired_block: &str) {
        let Some(tip) = self.hovered_tooltip.as_ref() else {
            return;
        };
        let is_copied_label = crate::i18n::Locale::ALL
            .iter()
            .any(|&loc| crate::i18n::Key::EditorCommonCopied.t(loc) == tip.label);
        if !is_copied_label {
            return;
        }
        let (cx, cy) = tip.center();
        let on_page_block = self
            .code_toolbar_hover
            .as_ref()
            .is_some_and(|hover| hover.block_id == expired_block);
        let on_active_note_block = self.active_note_code_toolbars.iter().any(|(id, rect)| {
            id == expired_block
                && (rect.contains(cx, cy)
                    || (cx >= rect.x - 4.0
                        && cx <= rect.right() + 4.0
                        && cy >= rect.y - 4.0
                        && cy <= rect.bottom() + 4.0))
        });
        if on_page_block || on_active_note_block {
            self.hovered_tooltip = None;
        }
    }

    /// Whether the menu of a block toolbar or of an audio player is open.
    pub fn has_block_submenu(&self) -> bool {
        self.block_submenu.is_some()
    }

    /// Active block toolbar submenu rect measured during the current frame's `prepaint`.
    pub(super) fn block_submenu_rect(&self) -> Option<FlowRect> {
        self.block_submenu_measure.get().rect()
    }

    /// True when `(x, y)` lies inside the open `ImageMore` dropdown measured during `prepaint`.
    pub(super) fn image_submenu_contains(&self, x: f32, y: f32) -> bool {
        matches!(self.block_submenu, Some(BlockToolbarSubmenu::ImageMore(_)))
            && self.block_submenu_rect().is_some_and(|r| r.contains(x, y))
    }

    /// True when `(x, y)` lies inside an open Embed / SurfaceRef dropdown measured during `prepaint`.
    pub(super) fn embed_submenu_contains(&self, x: f32, y: f32) -> bool {
        matches!(
            self.block_submenu,
            Some(
                BlockToolbarSubmenu::EmbedView(_)
                    | BlockToolbarSubmenu::EmbedStyle(_)
                    | BlockToolbarSubmenu::EmbedMore(_)
            )
        ) && self.block_submenu_rect().is_some_and(|r| r.contains(x, y))
    }

    /// Check that the editor has not reset since a code toolbar was rendered.
    pub fn code_toolbar_generation_is_current(&self, generation: u64) -> bool {
        self.reset_generation == generation
    }

    /// Check that a rendered copy action still belongs to the open code menu.
    pub fn code_menu_is_current(&self, generation: u64, block_id: &str) -> bool {
        self.code_toolbar_generation_is_current(generation)
            && self
                .code_more_menu()
                .is_some_and(|menu| menu.block_id == block_id)
    }

    /// True when `(x, y)` in screen coordinates falls inside any open floating overlay popover
    /// or toolbar, so pointer hover does not bleed through to underlying blocks.
    pub fn shields_point(&self, x: f32, y: f32) -> bool {
        if let Some(menu) = self.code_more_menu()
            && menu.shields_point(x, y)
        {
            return true;
        }
        if self.block_submenu.as_ref().is_some_and(|sub| {
            !matches!(
                sub,
                BlockToolbarSubmenu::LinkPopupView | BlockToolbarSubmenu::LinkPopupMore
            )
        }) && self.block_submenu_measure.get().shields_point(x, y)
        {
            return true;
        }
        [
            self.slash_menu().and_then(|menu| menu.rect),
            self.slash_menu().and_then(|menu| menu.submenu_rect),
            self.slash_menu().and_then(|menu| menu.preview_rect),
            self.linked_doc_menu().and_then(|menu| menu.rect),
            self.linked_doc_date_picker().and_then(|picker| picker.rect),
            self.link_popup().and_then(|popup| popup.rect),
            self.link_popup().and_then(|popup| popup.submenu_rect),
            self.open_toolbar().and_then(|toolbar| toolbar.rect),
            self.open_toolbar().and_then(|toolbar| toolbar.submenu_rect),
            self.code_toolbar_rect,
            self.image_toolbar_rect,
            self.attachment_toolbar_rect,
            self.bookmark_toolbar_rect,
            self.embed_toolbar_rect,
            self.callout_toolbar_rect,
            self.callout_icon_picker_rect,
            self.code_lang_picker().and_then(|p| p.rect),
            self.equation_editor().and_then(|editor| editor.rect),
            self.bookmark_prompt().and_then(|prompt| prompt.rect),
            self.context_menu().and_then(|menu| menu.rect),
        ]
        .into_iter()
        .flatten()
        .any(|rect| rect.contains(x, y))
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Reconcile popover state (formatting toolbar, slash/linked-doc fade-out) when editing
    /// inside an Edgeless Note or EdgelessText where `page_layer` is not invoked.
    pub fn reconcile_edgeless(
        &mut self,
        scene: &OverlayScene<'_>,
        now_ms: f64,
        window: &mut Window,
    ) {
        self.reconcile(scene, now_ms);
        if self.in_flight(now_ms) {
            window.request_animation_frame();
        }
    }
    /// Active `@` linked-document menu state, if open (not closing).
    pub fn linked_doc_menu(&self) -> Option<&LinkedDocMenuState> {
        self.linked_doc
            .as_ref()
            .filter(|menu| !menu.presence.closing)
    }

    /// Mutable access to the open `@` linked-document menu state.
    pub fn linked_doc_menu_mut(&mut self) -> Option<&mut LinkedDocMenuState> {
        self.linked_doc
            .as_mut()
            .filter(|menu| !menu.presence.closing)
    }

    /// Updates or clears the `@` linked-document menu state.
    pub fn set_linked_doc_menu(&mut self, state: Option<LinkedDocMenuState>) {
        self.linked_doc = state;
    }

    /// Dismiss the `@` linked-document menu with a fade-out transition.
    pub fn close_linked_doc(&mut self, now_ms: f64) -> bool {
        match self.linked_doc_menu_mut() {
            Some(menu) => {
                menu.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    /// Active `@` journal `Select a specific date` calendar popover, if open (not closing).
    pub fn linked_doc_date_picker(&self) -> Option<&LinkedDocDatePickerState> {
        self.linked_doc_date_picker
            .as_ref()
            .filter(|picker| !picker.presence.closing)
    }

    /// Mutable access to the active `@` journal date picker popover.
    pub fn linked_doc_date_picker_mut(&mut self) -> Option<&mut LinkedDocDatePickerState> {
        self.linked_doc_date_picker
            .as_mut()
            .filter(|picker| !picker.presence.closing)
    }

    /// Set or clear the `@` journal date picker popover state.
    pub fn set_linked_doc_date_picker(&mut self, state: Option<LinkedDocDatePickerState>) {
        self.linked_doc_date_picker = state;
    }

    /// Dismiss the `@` journal date picker popover with a fade-out transition.
    pub fn close_linked_doc_date_picker(&mut self, now_ms: f64) -> bool {
        match self.linked_doc_date_picker_mut() {
            Some(picker) => {
                picker.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    /// Cancel any in-flight Page block drag, drop indicator motion, or margin marquee selection.
    pub fn cancel_page_drag_and_marquee(&mut self) {
        self.drag = None;
        self.drop_indicator_motion = None;
        self.marquee = None;
    }
}

#[cfg(test)]
mod pane_dismissal_tests {
    use std::collections::BTreeSet;

    use blocksuite_playground_doc::read::PageSnapshot;

    use super::*;
    use crate::{
        block_flow::{FlowLayout, FlowStats, FormFactor, page_geometry},
        theme::{PlaygroundTheme, register_bundled_fonts},
    };
    use ui::{
        AppContext, Application, Bounds, Direction, HeadlessPlatform, Render, WindowBounds,
        WindowOptions, div, point, prelude::*, px, size,
    };

    #[derive(Clone, Copy, Debug)]
    enum Surface {
        Toolbar,
        LinkPopup,
        Slash,
    }

    struct Pane {
        origin: Point<Pixels>,
        surface: Surface,
        exempt: Vec<FlowRect>,
        dismissals: usize,
    }

    impl OverlayHost for Pane {
        fn block_url(&self, _: &str, _: &str) -> String {
            String::new()
        }

        fn overlay_pane_origin(&self) -> Point<Pixels> {
            self.origin
        }

        fn code_toolbar_target_is_current(&self, _: u64, _: &str, _: &str) -> bool {
            false
        }

        fn callout_picker_target_is_current(&self, _: (u64, u64), _: &str, _: &str) -> bool {
            false
        }

        fn code_menu_target_is_current(&self, _: u64, _: &str, _: &str, _: u64) -> bool {
            false
        }

        fn code_menu_source(&self, _: u64, _: &str, _: &str) -> Option<(&str, &str)> {
            None
        }

        fn dispatch_overlay(&mut self, event: OverlayEvent, _: &mut Window, _: &mut Context<Self>) {
            if matches!(
                event,
                OverlayEvent::CloseBlockSubmenu
                    | OverlayEvent::CloseLinkPopup
                    | OverlayEvent::CloseSlashMenu
            ) {
                self.dismissals += 1;
            }
        }
    }

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let snapshot = PageSnapshot {
                doc_id: "doc".into(),
                surface_ref_registration: Default::default(),
                root: None,
                detached: vec![],
                lookup: Default::default(),
            };
            let layout = Rc::new(FlowLayout {
                blocks: vec![crate::block_flow::FlowBlock {
                    block_id: "block".into(),
                    is_title_block: false,
                    x: 80.0,
                    y: 200.0,
                    has_gutter_chevron: false,
                    args: Default::default(),
                    body: std::rc::Rc::new(crate::block_flow::BlockBody::test_paragraph(
                        40.0, 26.0,
                    )),
                }],
                width: 400.0,
                height: 800.0,
                direction: Direction::Ltr,
                stats: FlowStats::default(),
                lookup: Default::default(),
            });
            let scene = OverlayScene {
                snapshot: &snapshot,
                surface_ref_owner: None,
                layout: &layout,
                geometry: page_geometry(590.0),
                window: (590.0, 800.0),
                pane_origin: self.origin,
                bottom_inset: 0.0,
                bottom_toolbar_inset: 0.0,
                scroll_y: 0.0,
                direction: Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                is_touch: false,
                focused_code_block: None,
                selected_code_block: None,
                selected_image_block: None,
                can_download_blobs: false,
                can_reload_attachment: false,
                selected_attachment_block: None,
                selected_bookmark_block: None,
                selected_embed_block: None,
                selected_callout_block: None,
                selected_latex_block: None,
                selection: None,
                selection_inside_callout: false,
                screen_transform: None,
                suppress_floating_format_buttons: false,
                page_readonly: false,
                local_collapsed: &BTreeSet::new(),
                topbar_height: 0.0,
                audio_ui: None,
            };
            let palette = PlaygroundTheme::Light.palette();
            let mut overlays = Overlays::new();
            let anchor = FlowRect::new(80.0, 200.0, 40.0, 26.0);
            let children = match self.surface {
                Surface::Toolbar => {
                    let panel_rect = FlowRect::new(80.0, 240.0, 176.0, 90.0);
                    let panel = toolbar_dropdown_panel(
                        "test",
                        panel_rect,
                        1.0,
                        true,
                        ui::snap_id!("test"),
                        ui::snap_id!("root"),
                        &palette,
                    );
                    self.exempt = vec![anchor, panel_rect];
                    vec![dismiss_submenu_outside(panel, anchor, cx).into_any_element()]
                }
                Surface::LinkPopup => {
                    overlays.open_link_popup(
                        LinkPopupTarget::Link {
                            block_id: "block".into(),
                            start_utf16: 0,
                            end_utf16: 3,
                            url: "https://example.test/".into(),
                        },
                        None,
                        None,
                        false,
                        0.0,
                    );
                    overlays.block_submenu = Some(BlockToolbarSubmenu::LinkPopupMore);
                    let children = overlays.render_link_popup(&scene, &palette, 200.0, cx);
                    self.exempt = vec![overlays.link_popup().unwrap().submenu_rect.unwrap()];
                    children
                }
                Surface::Slash => {
                    overlays.open_slash("block".into(), 0, false, 0.0);
                    overlays.slash.as_mut().unwrap().submenu_open = true;
                    let children = overlays.render_slash(&scene, &palette, 200.0, cx);
                    self.exempt = vec![overlays.slash_menu().unwrap().submenu_rect.unwrap()];
                    children
                }
            };
            div().size_full().relative().child(
                div()
                    .absolute()
                    .left(self.origin.x)
                    .top(self.origin.y)
                    .w(px(scene.window.0))
                    .h(px(scene.window.1))
                    .children(children),
            )
        }
    }

    #[test]
    fn overlay_dismissal_respects_pane_origin_for_triggers_and_submenus() {
        for origin in [point(px(0.0), px(0.0)), point(px(850.0), px(84.0))] {
            for surface in [Surface::Toolbar, Surface::LinkPopup, Surface::Slash] {
                let platform = HeadlessPlatform::new(1440, 900, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
                let window = app.update(|cx| {
                    register_bundled_fonts(cx).unwrap();
                    cx.open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(px(1440.0), px(900.0)),
                            ))),
                            ..WindowOptions::default()
                        },
                        |_, cx| {
                            cx.new(|_| Pane {
                                origin,
                                surface,
                                exempt: Vec::new(),
                                dismissals: 0,
                            })
                        },
                    )
                    .unwrap()
                });
                let headless = platform.windows().into_iter().next().unwrap();
                headless.request_frame();
                let positions =
                    app.update(|cx| window.update(cx, |pane, _, _| pane.exempt.clone()).unwrap());
                assert!(!positions.is_empty(), "{surface:?}");
                let press = |position| {
                    headless.simulate_click(position);
                    app.update(|cx| window.update(cx, |pane, _, _| pane.dismissals).unwrap())
                };
                let first = positions[0];
                for rect in positions {
                    let position =
                        origin + point(px(rect.x + rect.w * 0.5), px(rect.y + rect.h * 0.5));
                    assert_eq!(press(position), 0, "{surface:?} at {origin:?}");
                }
                let outside = if origin.x > px(0.0) {
                    point(px(first.x + first.w * 0.5), px(first.y + first.h * 0.5))
                } else {
                    point(px(730.0), px(10.0))
                };
                assert_eq!(press(outside), 1, "{surface:?} at {origin:?}");
            }
        }
    }

    #[test]
    fn deleted_synced_doc_card_clicks_select_only_and_hit_box_excludes_caption() {
        use std::{collections::BTreeMap, rc::Rc};

        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText,
        };
        use ui::{AppContext as _, Bounds, Context, HeadlessPlatform, IntoElement, Render, Window};

        use crate::{
            block_flow::{BlockFlow, FlowInput, FormFactor},
            directory::{EditorDocId, EditorDocMode, EditorDocSummary, InMemoryDocDirectory},
        };

        struct Host {
            snapshot: PageSnapshot,
            dir: InMemoryDocDirectory,
            page_readonly: bool,
            events: Vec<OverlayEvent>,
            del_card_screen_rect: FlowRect,
            del_card_height: f32,
            del_block_height: f32,
            del_flag: bool,
            live_card_screen_rect: FlowRect,
            live_flag: bool,
        }

        impl OverlayHost for Host {
            fn block_url(&self, _: &str, _: &str) -> String {
                String::new()
            }

            fn code_toolbar_target_is_current(&self, _: u64, _: &str, _: &str) -> bool {
                false
            }

            fn callout_picker_target_is_current(&self, _: (u64, u64), _: &str, _: &str) -> bool {
                false
            }

            fn code_menu_target_is_current(&self, _: u64, _: &str, _: &str, _: u64) -> bool {
                false
            }

            fn code_menu_source(&self, _: u64, _: &str, _: &str) -> Option<(&str, &str)> {
                None
            }

            fn dispatch_overlay(
                &mut self,
                event: OverlayEvent,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) {
                self.events.push(event);
            }
        }

        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let titles = BTreeMap::new();
                let images = HashMap::new();
                let mut flow = BlockFlow::new();
                let input = FlowInput {
                    typography: Default::default(),
                    snapshot: &self.snapshot,
                    width: 600.0,
                    theme: PlaygroundTheme::Light,
                    page_titles: &titles,
                    images: &images,
                    pdf_previews: None,
                    doc_directory: Some(&self.dir),
                    equation_draft: None,
                    env_rev: 1,
                    direction: Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                };
                let layout = Rc::new(flow.layout(&input, window));
                let geom = page_geometry(800.0);
                let blk_del = layout.block("synced-del").expect("synced-del");
                self.del_card_height = blk_del.body.content_height();
                self.del_block_height = blk_del.body.height;
                self.del_flag = blk_del.body.deleted_embed_card;
                self.del_card_screen_rect = FlowRect::new(
                    geom.column_x + blk_del.x,
                    blk_del.y,
                    blk_del.body.width,
                    self.del_card_height,
                );
                let blk_live = layout.block("synced-live").expect("synced-live");
                self.live_flag = blk_live.body.deleted_embed_card;
                self.live_card_screen_rect = FlowRect::new(
                    geom.column_x + blk_live.x,
                    blk_live.y,
                    blk_live.body.width,
                    blk_live.body.content_height(),
                );
                let scene = OverlayScene {
                    snapshot: &self.snapshot,
                    surface_ref_owner: None,
                    layout: &layout,
                    geometry: geom,
                    window: (800.0, 600.0),
                    pane_origin: point(px(0.0), px(0.0)),
                    bottom_inset: 0.0,
                    bottom_toolbar_inset: 0.0,
                    scroll_y: 0.0,
                    direction: Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    is_touch: false,
                    focused_code_block: None,
                    selected_code_block: None,
                    selected_image_block: None,
                    can_download_blobs: false,
                    can_reload_attachment: false,
                    selected_attachment_block: None,
                    selected_bookmark_block: None,
                    selected_embed_block: None,
                    selected_callout_block: None,
                    selected_latex_block: None,
                    selection: None,
                    selection_inside_callout: false,
                    screen_transform: None,
                    suppress_floating_format_buttons: false,
                    page_readonly: self.page_readonly,
                    local_collapsed: &BTreeSet::new(),
                    topbar_height: 0.0,
                    audio_ui: None,
                };
                let palette = PlaygroundTheme::Light.palette();
                let mut overlays = Overlays::new();
                let (_, children) = overlays.page_layer(&scene, &palette, 0.0, window, cx);
                div().size_full().children(children)
            }
        }

        let dispatch_click =
            |headless: &ui::HeadlessWindow, pos: ui::Point<ui::Pixels>, click_count: usize| {
                headless.dispatch_input(ui::PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: pos,
                    modifiers: ui::Modifiers::default(),
                    click_count,
                    first_mouse: false,
                }));
                headless.dispatch_input(ui::PlatformInput::MouseUp(ui::MouseUpEvent {
                    button: ui::MouseButton::Left,
                    position: pos,
                    modifiers: ui::Modifiers::default(),
                    click_count,
                }));
            };

        let mut dir = InMemoryDocDirectory::new();
        dir.upsert(EditorDocSummary {
            id: EditorDocId::new("doc:other"),
            title: "Other".into(),
            mode: EditorDocMode::Page,
            updated_at_ms: 1_000,
        });
        let snapshot = PageSnapshot {
            doc_id: "doc:host".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "page".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: BTreeMap::new(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: vec![BlockNode {
                    id: "note".into(),
                    flavour: "affine:note".into(),
                    version: Some(1),
                    props: BTreeMap::new(),
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[0,0,800,400]".into(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    children: vec![
                        BlockNode {
                            id: "synced-del".into(),
                            flavour: "affine:embed-synced-doc".into(),
                            version: Some(1),
                            props: BTreeMap::new(),
                            content: BlockContent::EmbedSyncedDoc {
                                page_id: "doc:gone".into(),
                                caption: "Caption below card".into(),
                            },
                            children: Vec::new(),
                        },
                        BlockNode {
                            id: "synced-live".into(),
                            flavour: "affine:embed-synced-doc".into(),
                            version: Some(1),
                            props: BTreeMap::new(),
                            content: BlockContent::EmbedSyncedDoc {
                                page_id: "doc:other".into(),
                                caption: String::new(),
                            },
                            children: Vec::new(),
                        },
                    ],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };

        for page_readonly in [false, true] {
            let platform = HeadlessPlatform::new(800, 600, 1.0);
            let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let snapshot = snapshot.clone();
            let dir = dir.clone();
            let window = app.update(|cx| {
                cx.open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(800.0), px(600.0)),
                        ))),
                        ..ui::WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|_| Host {
                            snapshot,
                            dir,
                            page_readonly,
                            events: Vec::new(),
                            del_card_screen_rect: FlowRect::new(0.0, 0.0, 0.0, 0.0),
                            del_card_height: 0.0,
                            del_block_height: 0.0,
                            del_flag: false,
                            live_card_screen_rect: FlowRect::new(0.0, 0.0, 0.0, 0.0),
                            live_flag: true,
                        })
                    },
                )
                .unwrap()
            });
            let headless = platform.windows().into_iter().next().unwrap();
            headless.request_frame();
            let (del_rect, card_h, block_h, del_flag, live_rect, live_flag) = app.update(|cx| {
                window
                    .update(cx, |h, _, _| {
                        (
                            h.del_card_screen_rect,
                            h.del_card_height,
                            h.del_block_height,
                            h.del_flag,
                            h.live_card_screen_rect,
                            h.live_flag,
                        )
                    })
                    .unwrap()
            });
            assert!(del_flag, "deleted synced card must mark deleted_embed_card");
            assert!(
                !live_flag,
                "live synced card must keep deleted_embed_card=false"
            );
            assert_eq!(card_h, 80.0);
            assert!(block_h > card_h, "caption must extend block height");

            // Single-click and explicit double-click (click_count: 2) inside deleted card: select only.
            let del_pos = point(
                px(del_rect.x + del_rect.w * 0.5),
                px(del_rect.y + del_rect.h * 0.5),
            );
            dispatch_click(&headless, del_pos, 1);
            dispatch_click(&headless, del_pos, 2);
            let events = app.update(|cx| window.update(cx, |h, _, _| h.events.clone()).unwrap());
            assert!(
                events.len() >= 2,
                "expected single+double click events (readonly={page_readonly}): {events:?}"
            );
            assert!(
                events
                    .iter()
                    .all(|ev| matches!(ev, OverlayEvent::SelectBlock(id) if id == "synced-del")),
                "deleted synced-doc card must select only, never OpenEmbedDoc (readonly={page_readonly}): {events:?}"
            );

            // Click below the 80px card in the caption band: must not hit the card overlay.
            let before_caption = events.len();
            let caption_pos = point(
                px(del_rect.x + del_rect.w * 0.5),
                px(del_rect.y + card_h + (block_h - card_h) * 0.5),
            );
            dispatch_click(&headless, caption_pos, 1);
            let after_caption =
                app.update(|cx| window.update(cx, |h, _, _| h.events.clone()).unwrap());
            assert!(
                after_caption[before_caption..].iter().all(|ev| !matches!(
                    ev,
                    OverlayEvent::SelectBlock(_) | OverlayEvent::OpenEmbedDoc { .. }
                )),
                "caption click must not hit card body overlay (readonly={page_readonly}): {:?}",
                &after_caption[before_caption..]
            );

            // Positive control: live synced card opens doc:other on double-click (writable) or single-click (readonly).
            let before_live = after_caption.len();
            let live_pos = point(
                px(live_rect.x + live_rect.w * 0.5),
                px(live_rect.y + live_rect.h * 0.5),
            );
            let open_click_count = if page_readonly { 1 } else { 2 };
            dispatch_click(&headless, live_pos, open_click_count);
            let after_live =
                app.update(|cx| window.update(cx, |h, _, _| h.events.clone()).unwrap());
            assert!(
                after_live[before_live..].iter().any(|ev| matches!(
                    ev,
                    OverlayEvent::OpenEmbedDoc { page_id, .. } if page_id == "doc:other"
                )),
                "live synced-doc card must emit OpenEmbedDoc on click_count={open_click_count} (readonly={page_readonly}): {:?}",
                &after_live[before_live..]
            );
        }
    }
}
