//! Host callback trait, layout constants, and per-frame `OverlayScene` of Page overlays.

use std::{
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};
use ui::{Context, Pixels, Point, Window};

use crate::block_flow::{FlowLayout, FlowRect, PageGeometry, PageViewport};

use super::{AudioOverlayUiState, OverlayEvent, OverlayScreenTransform, SelectionFormat};

/// Host callbacks required by [`super::Overlays`] page-layer and popover builders.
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
