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
    BlockSelectionVisualItem, SelectionGeometryWork, TextSelectionStyle,
    block_selection_visual_items, block_selection_visual_rects, block_text, block_text_spans,
    bounding_rect, find_parent, selection_geometry_work, text_selection_rects,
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
    filter_slash_items_with_caps, format_slash_date, slash_entries_for, slash_entries_in_context,
    slash_entries_with_caps, slash_group_title, slash_item_by_id, slash_item_const, slash_rows,
    slash_rows_for_entries, slash_rows_for_query, slash_submenu_items, slash_surface_refs,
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
pub use transform::OverlayScreenTransform;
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
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};
use ui::{Context, Motion, MotionCurve, Pixels, Point, Window};

/// Host callbacks required by [`Overlays`] page-layer and popover builders.
pub trait OverlayHost: 'static + Sized {
    fn block_url(&self, doc_id: &str, block_id: &str) -> String;

    /// Window coordinates of the editor pane's top-left corner.
    fn overlay_pane_origin(&self) -> Point<Pixels> {
        Point::default()
    }

    /// Check the target of a rendered code toolbar action.
    fn code_toolbar_target_is_current(&self, generation: u64, doc_id: &str, block_id: &str)
    -> bool;

    /// Check that a rendered action belongs to the current opening of the code menu.
    fn code_menu_target_is_current(
        &self,
        generation: u64,
        doc_id: &str,
        block_id: &str,
        open_seq: u64,
    ) -> bool;

    /// Check that a rendered action belongs to the current opening of the Callout picker.
    fn callout_picker_target_is_current(
        &self,
        scope: (u64, u64),
        doc_id: &str,
        block_id: &str,
    ) -> bool;

    /// The current `(language, text)` for the open code menu in this overlay generation.
    fn code_menu_source(
        &self,
        generation: u64,
        doc_id: &str,
        block_id: &str,
    ) -> Option<(&str, &str)>;

    fn dispatch_overlay(
        &mut self,
        event: OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

use crate::block_flow::{FlowLayout, FlowRect, PageGeometry, PageViewport};

/// Duration of every overlay transition.
pub const OVERLAY_MOTION_MS: f64 = 150.0;
/// Duration of the to-do checkbox 6-dot radial pulse feedback in milliseconds.
pub const TODO_PULSE_MS: f64 = 600.0;
/// How long a code block's copy button reads `Copied`.
pub const COPIED_MS: u64 = 1_500;

/// Gap between a popover and the text it is anchored to.
pub const POPOVER_GAP: f32 = 8.0;
/// Closest a popover comes to the edges of its viewport.
pub const POPOVER_EDGE_MARGIN: f32 = 8.0;

/// Width of the slash menu on viewports that have room for it.
pub const SLASH_MENU_WIDTH: f32 = 280.0;
/// Maximum outer height of the slash menu container before internal scrolling kicks in.
pub const SLASH_MENU_MAX_HEIGHT: f32 = 390.0;
/// Tallest the slash menu's list grows before it scrolls (390 px container minus 8 px padding).
pub const SLASH_LIST_MAX_HEIGHT: f32 = 382.0;
/// Corner radius of the slash menu, as in BlockSuite. The menu has no border; its shadow
/// lifts it off the page.
pub const SLASH_MENU_RADIUS: f32 = 8.0;
/// Padding between the slash menu's edge and its rows. BlockSuite pads `8px 4px 8px 8px`;
/// 4 px all around keeps the 4 px row radius concentric with the menu's 8 px.
pub const SLASH_MENU_PADDING: f32 = 4.0;
/// Height of an item row: its 28 px icon box alongside title and description subtitle.
pub const SLASH_ITEM_HEIGHT: f32 = 44.0;
/// Side of the bordered box around an item's icon.
pub(super) const SLASH_ICON_BOX: f32 = 28.0;
/// Gap between an item's icon box and its title.
pub(super) const SLASH_ICON_GAP: f32 = 10.0;
pub(super) const SLASH_HEADER_HEIGHT: f32 = 28.0;
pub(super) const SLASH_GROUP_GAP: f32 = 4.0;
pub(super) const SLASH_QUERY_HEIGHT: f32 = 28.0;
pub(super) const SLASH_SCROLL_GUTTER: f32 = 6.0;

/// Side of a formatting toolbar button.
pub const TOOLBAR_BUTTON: f32 = 28.0;
/// Corner radius of the formatting toolbar.
pub const TOOLBAR_RADIUS: f32 = 8.0;
/// Padding between the toolbar's edge and its buttons.
pub const TOOLBAR_PADDING: f32 = 4.0;
pub(super) const LINK_APPLY_WIDTH: f32 = 52.0;
pub(super) const LINK_REMOVE_WIDTH: f32 = 64.0;
pub(super) const LINK_GAP: f32 = 4.0;
pub(super) const POPOVER_BORDER: f32 = 1.0;

/// Side of the gutter drag handle's hit target.
pub const DRAG_HANDLE_SIZE: f32 = 24.0;
/// The Page-mode handle at rest: BlockSuite's 4 × 12 px upright grabber bar.
pub(super) const DRAG_GRABBER_WIDTH: f32 = 4.0;
/// The Page-mode handle under the pointer or in a drag: narrows to a 2 × 12 px vertical bar
/// (the 2 × 3 six-dot pill is reserved for Edgeless `gfx` drag handles).
pub(super) const DRAG_GRABBER_HOT_WIDTH: f32 = 2.0;
pub(super) const DRAG_GRABBER_HEIGHT: f32 = 12.0;
/// Closest the drag handle comes to the left window edge.
pub const DRAG_HANDLE_MIN_X: f32 = 4.0;
/// Thickness of the drop indicator line (aligned with BlockSuite `3px`).
pub const DROP_INDICATOR_THICKNESS: f32 = 3.0;
/// Side of the hit target of a to-do box, a toggle chevron and a heading chevron.
pub const CONTROL_HIT_SIZE: f32 = 24.0;
pub(super) const COPY_BUTTON_SIZE: f32 = 28.0;
/// A pointer this close to a block's row still counts as hovering it.
pub(super) const HOVER_SLACK: f32 = 9.0;

pub use events::{
    AudioOverlayAction, AudioOverlayUiState, BlockMenuAction, DocEdit, OverlayEffects,
    OverlayEvent, SelectionFormatKind,
};

/// The outermost Callout that contains `block_id` under `node`: `None` when `node` does not
/// contain the block, `Some(None)` when no Callout contains it. One pass from the top that only
/// enters blocks with children and stops at the block.
pub fn outermost_callout_of<'a>(
    node: &'a BlockNode,
    block_id: &str,
    outer: Option<&'a str>,
) -> Option<Option<&'a str>> {
    let outer = outer.or_else(|| {
        matches!(node.content, BlockContent::Callout { .. }).then_some(node.id.as_str())
    });
    node.children.iter().find_map(|child| {
        if child.id == block_id {
            Some(outer)
        } else if child.children.is_empty() {
            None
        } else {
            outermost_callout_of(child, block_id, outer)
        }
    })
}

/// Everything the overlays read about the page for one event or frame.
#[derive(Clone)]
pub struct OverlayScene<'a> {
    pub snapshot: &'a PageSnapshot,
    /// The document that holds the element of the shown `affine:surface-ref` toolbar, when
    /// that is another document of the workspace.
    pub surface_ref_owner: Option<std::sync::Arc<PageSnapshot>>,
    pub layout: &'a Rc<FlowLayout>,
    pub geometry: PageGeometry,
    /// Editor pane size in logical pixels.
    pub window: (f32, f32),
    /// Window coordinates of the editor pane's top-left corner.
    pub pane_origin: Point<Pixels>,
    /// Bottom window inset (effective soft-keyboard / safe-area occlusion in logical px).
    pub bottom_inset: f32,
    /// Additional bottom height reserved by the docked mobile toolbar / context bar.
    pub bottom_toolbar_inset: f32,
    pub scroll_y: f32,
    /// Explicit layout direction supplied by the host shell.
    pub direction: ui::Direction,
    /// Language of the editor texts, supplied by the host shell.
    pub locale: ui_i18n::Locale,
    /// Explicit device form factor supplied by the host shell.
    pub form_factor: crate::block_flow::FormFactor,
    /// Optional host override for code block line numbers when a block has no explicit
    /// `prop:lineNumber` set.
    pub default_code_line_numbers: Option<bool>,
    /// True when either the form factor or active pointer input is touch (`is_touch_host()`).
    pub is_touch: bool,
    /// Code block currently holding the caret or included in whole-block selection.
    pub focused_code_block: Option<&'a str>,
    /// Single `affine:code` block currently selected in whole-block selection, if any.
    pub selected_code_block: Option<&'a str>,
    pub selected_image_block: Option<&'a str>,
    /// Whether the host saves blob bytes as a file (the Web, or a registered download callback).
    pub can_download_blobs: bool,
    /// Whether the selected attachment can be rendered or fetched again.
    pub can_reload_attachment: bool,
    /// Single `affine:attachment` block currently selected in whole-block selection, if any.
    pub selected_attachment_block: Option<&'a str>,
    /// Single `affine:bookmark` block currently selected in whole-block selection, if any.
    pub selected_bookmark_block: Option<&'a str>,
    /// Single `EmbedLinkedDoc`/`EmbedSyncedDoc`/`ExternalEmbed` block selected, if any.
    pub selected_embed_block: Option<&'a str>,
    /// Single `affine:callout` block currently selected in whole-block selection, if any.
    pub selected_callout_block: Option<&'a str>,
    /// Single `affine:latex` block currently selected in whole-block selection, if any.
    pub selected_latex_block: Option<&'a str>,
    /// The editor's finished, formattable text selection, for frames.
    pub selection: Option<&'a SelectionFormat>,
    /// A selected block is inside a Callout and cannot turn into another Callout.
    pub selection_inside_callout: bool,
    /// Optional camera-mapped transform when editing inside an Edgeless Note / EdgelessText.
    pub screen_transform: Option<OverlayScreenTransform>,
    /// Suppress the desktop floating format button row when native mobile selection UI owns the menu.
    pub suppress_floating_format_buttons: bool,
    /// Suppress block drag handles and mutations when the page is in read-only mode.
    pub page_readonly: bool,
    /// Non-heading `Paragraph`/`Quote` block ids currently collapsed in local view state only.
    pub local_collapsed: &'a BTreeSet<String>,
    /// Effective top-bar height (`0.0` when embedded with `hide_chrome`, `TOPBAR_HEIGHT` standalone).
    pub topbar_height: f32,
    /// Per-audio-block UI flags for hit targets and the rate menu.
    pub audio_ui: Option<Rc<HashMap<String, AudioOverlayUiState>>>,
}

impl OverlayScene<'_> {
    /// Translate pane-local bounds for comparison with window input events.
    pub(crate) fn rect_to_window(rect: FlowRect, pane_origin: Point<Pixels>) -> FlowRect {
        rect.translated(pane_origin.x.into(), pane_origin.y.into())
    }

    /// The page viewport below the top bar.
    pub fn page_viewport(&self) -> PageViewport {
        PageViewport {
            column_x: self.geometry.column_x,
            height: (self.window.1 - self.topbar_height).max(0.0),
            scroll_y: self.scroll_y,
        }
    }

    /// Screen-space area popovers may cover: the window below the top bar and above any bottom inset.
    pub fn popover_viewport(&self) -> FlowRect {
        let bottom = self.bottom_inset.max(0.0) + self.bottom_toolbar_inset.max(0.0);
        FlowRect::new(
            0.0,
            self.topbar_height,
            self.window.0,
            (self.window.1 - self.topbar_height - bottom).max(0.0),
        )
    }

    pub(super) fn anchor_visible(&self, world: &FlowRect) -> bool {
        if self.screen_transform.is_some() {
            let s = self.world_to_screen(world);
            let v = self.popover_viewport();
            s.bottom() > v.y && s.y < v.bottom() && s.right() > v.x && s.x < v.right()
        } else {
            self.page_viewport().intersects(world)
        }
    }

    pub(super) fn world_to_screen(&self, rect: &FlowRect) -> FlowRect {
        match self.screen_transform {
            Some(t) => t.rect_to_screen(rect),
            None => rect.translated(self.geometry.column_x, self.topbar_height - self.scroll_y),
        }
    }

    pub(super) fn screen_to_world(&self, x: f32, y: f32) -> (f32, f32) {
        match self.screen_transform {
            Some(t) => t.screen_to_local(x, y),
            None => (
                x - self.geometry.column_x,
                y - self.topbar_height + self.scroll_y,
            ),
        }
    }
}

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

/// Check if the target points to the open document in its current view.
pub fn is_same_open_doc_target(
    current_doc_id: &str,
    current_is_edgeless: bool,
    target_doc_id: &str,
    target_mode: Option<&str>,
) -> bool {
    current_doc_id == target_doc_id
        && match target_mode {
            Some(mode) if mode.eq_ignore_ascii_case("edgeless") => current_is_edgeless,
            Some(mode) if mode.eq_ignore_ascii_case("page") => !current_is_edgeless,
            _ => true,
        }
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
}

/// A row of the clipboard group in a block toolbar `More` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockCopyRow {
    Copy,
    CopyAsMarkdown,
    CopyLinkToBlock,
    Duplicate,
}

impl BlockCopyRow {
    /// The snapshot suffix, the label in `locale`, and the icon of the row.
    pub(crate) fn label(
        self,
        locale: ui_i18n::Locale,
    ) -> (&'static str, &'static str, &'static str) {
        use crate::i18n::Key;
        let (suffix, label, icon) = match self {
            Self::Copy => ("copy", Key::EditorCommonCopy, "CopyIcon"),
            Self::CopyAsMarkdown => (
                "copy_markdown",
                Key::EditorCommonCopyAsMarkdown,
                ui_tokens::icons::EXPORT_TO_MARKDOWN.name,
            ),
            Self::CopyLinkToBlock => (
                "copy_link_to_block",
                Key::EditorCommonCopyLinkToBlock,
                "LinkIcon",
            ),
            Self::Duplicate => ("duplicate", Key::EditorCommonDuplicate, "DuplicateIcon"),
        };
        (suffix, label.t(locale), icon)
    }
}

/// The clipboard rows of a block toolbar `More` menu, in the AFFiNE order. A block link
/// opens a Page block, so a block inside an Edgeless note offers none.
pub(crate) fn block_copy_rows(scene: &OverlayScene<'_>) -> Vec<BlockCopyRow> {
    let mut rows = vec![BlockCopyRow::Copy];
    if !scene.is_touch && !scene.form_factor.is_touch_form_factor() {
        rows.push(BlockCopyRow::CopyAsMarkdown);
        if scene.screen_transform.is_none() {
            rows.push(BlockCopyRow::CopyLinkToBlock);
        }
    }
    rows.push(BlockCopyRow::Duplicate);
    rows
}

#[cfg(test)]
mod pane_dismissal_tests {
    use super::*;
    use crate::{
        block_flow::{FlowStats, FormFactor, page_geometry},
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
}
