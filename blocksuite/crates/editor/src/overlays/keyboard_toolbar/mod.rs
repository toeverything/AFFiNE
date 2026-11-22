//! Mobile soft-keyboard accessory toolbar (`KeyboardToolbar`), 1:1 with BlockSuite
//! `0.27.5` `defaultKeyboardToolbarConfig`.
//!
//! Docked above the soft keyboard on mobile / narrow viewports with `>= 44x44 pt`
//! touch targets, top-level bar (`+`, `Aa`, `Image`, `Undo`, `Redo`, `RightTab`,
//! lists, `Divider`, `CollapseTab`, `Copy`, `Duplicate`, `Delete`, fixed `Dismiss`),
//! `Aa` text-style sub-toolbar (with `autoShow` on non-collapsed selection),
//! 8-group `+` insert panel, `Turn into` panel, and 9-color `Highlight` panel.

mod a11y;
mod config;
mod panels;
mod render;
mod types;

use std::rc::Rc;

use blocksuite_playground_doc::read::PageSnapshot;

pub use a11y::KeyboardToolbarA11yItem;

pub use config::{
    DEFAULT_KEYBOARD_TOOLBAR_ITEMS, DocTargetTile, MORE_TOOL_PANEL_GROUPS, TEXT_SUB_TOOLBAR_ITEMS,
    TURN_INTO_PANEL_ITEMS, ToolPanelGroupSpec, ToolbarActionSpec, ToolbarItemSpec,
    document_group_frame_tiles, is_flavour_supported,
};
pub(super) use render::toolbar_icon;
pub use types::{
    HighlightColor, KeyboardToolbarAction, KeyboardToolbarDateKind, KeyboardToolbarLevel,
    KeyboardToolbarPanel,
};

use super::{
    HostAction, HostActionRequest, HostActionSurface, MarkState, OverlayEvent, OverlayHost,
    OverlayScene, Overlays, SlashCommand,
    paint_page::{emit, emit_bar_scroll, icon, place},
    slash::{SurfaceRefFrameOrder, registered_surface_refs, surface_ref_key},
    slash_item_const,
};
use config::{more_tool_groups, panel_layout};

const STRIP_PADDING: f32 = 4.0;
const STRIP_GAP: f32 = 2.0;

/// Minimum touch target dimension for every mobile keyboard toolbar button (44x44 pt).
pub const KEYBOARD_TOOLBAR_BUTTON: f32 = 44.0;
/// Total height of the docked mobile keyboard toolbar strip.
pub const KEYBOARD_TOOLBAR_HEIGHT: f32 = 52.0;
/// Preferred height of the docked mobile keyboard tool panel when the host has not
/// yet reported a software keyboard height (`0.27.5` `keyboard-toolbar.ts:60` `330`).
pub const KEYBOARD_TOOL_PANEL_HEIGHT: f32 = 330.0;

/// Per-frame dynamic editor capabilities fed to `KeyboardToolbar` and `SlashMenu`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardToolbarCapabilities {
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_indent: bool,
    pub can_dedent: bool,
    pub can_pick_images: bool,
    pub can_pick_attachments: bool,
    pub has_body_selection: bool,
    pub has_non_collapsed_selection: bool,
    pub title_focused: bool,
    /// Host revision of the shown `PageSnapshot`. With `PageSnapshot::doc_id` it keys the
    /// cached `Document Group&Frame` items, so a new revision or document reads them again.
    pub snapshot_rev: u64,
}

/// `Document Group&Frame` items of one snapshot revision, shared by the `More` panel
/// scroll limit and its painting.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DocTargetsCache {
    doc_id: String,
    snapshot_rev: u64,
    locale: crate::i18n::Locale,
    tiles: Rc<[DocTargetTile]>,
}

/// Complete state of the mobile `KeyboardToolbar` owned by [`Overlays`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyboardToolbarState {
    pub visible: bool,
    pub level: KeyboardToolbarLevel,
    pub manual_text_subtoolbar: bool,
    pub active_panel: Option<KeyboardToolbarPanel>,
    pub strip_scroll: f32,
    strip_rtl: bool,
    pub panel_scroll: f32,
    pub marks_disabled: bool,
    pub last_keyboard_height: Option<f32>,
    /// Bottom safe-area inset (logical px) that the toolbar and the panel content stay above.
    pub safe_bottom: f32,
    pub capabilities: KeyboardToolbarCapabilities,
    pub(super) last_marks: MarkState,
    doc_targets: Option<DocTargetsCache>,
}

/// Resolved screen-space geometry of the docked mobile `KeyboardToolbar` and its tool panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct KeyboardToolbarLayout {
    pub bar_rect: crate::block_flow::FlowRect,
    pub panel_rect: Option<crate::block_flow::FlowRect>,
    pub total_bottom_occlusion: f32,
}

/// Height of the docked tool panel in a window `win_h` tall below `topbar_h`,
/// matching `0.27.5` `staticHeight || 330` clamped safely to available height.
pub(super) fn tool_panel_height(
    win_h: f32,
    topbar_h: f32,
    last_keyboard_height: Option<f32>,
) -> f32 {
    let budget = (win_h - topbar_h - KEYBOARD_TOOLBAR_HEIGHT - 16.0).max(0.0);
    let max_panel = if budget >= 120.0 {
        budget
    } else {
        (win_h - topbar_h - KEYBOARD_TOOLBAR_HEIGHT).max(80.0)
    };
    let min_panel = 120.0_f32.min(max_panel);
    let desired = last_keyboard_height
        .filter(|h| h.is_finite() && *h > 0.0)
        .unwrap_or(KEYBOARD_TOOL_PANEL_HEIGHT);
    desired.clamp(min_panel, max_panel).floor()
}

impl KeyboardToolbarState {
    pub fn close_transient(&mut self) {
        self.active_panel = None;
        self.panel_scroll = 0.0;
        self.strip_scroll = 0.0;
        if !self.capabilities.has_non_collapsed_selection {
            self.level = KeyboardToolbarLevel::Main;
            self.manual_text_subtoolbar = false;
        }
    }
}

impl Overlays {
    /// Whether the mobile bottom `KeyboardToolbar` is currently visible.
    pub fn keyboard_toolbar_visible(&self) -> bool {
        self.keyboard_toolbar.visible
    }

    /// Show or hide the mobile bottom `KeyboardToolbar`.
    pub fn set_keyboard_toolbar_visible(&mut self, visible: bool) {
        self.keyboard_toolbar.visible = visible;
        if visible {
            if self.link_field().is_none() {
                self.toolbar = None;
            }
        } else {
            self.keyboard_toolbar.strip_scroll = 0.0;
            self.keyboard_toolbar.active_panel = None;
            self.keyboard_toolbar.panel_scroll = 0.0;
            self.keyboard_toolbar.level = KeyboardToolbarLevel::Main;
            self.keyboard_toolbar.manual_text_subtoolbar = false;
            self.keyboard_toolbar.last_marks = MarkState::default();
        }
    }

    /// Last selection marks painted by the keyboard toolbar strip.
    pub fn keyboard_toolbar_last_marks(&self) -> &MarkState {
        &self.keyboard_toolbar.last_marks
    }

    /// Whether body-selection-dependent mark/block buttons are disabled (e.g. table cell focus).
    /// Also auto-collapses any open `+` / `Aa` sub-panel per table-cell gating rules.
    pub fn set_keyboard_toolbar_marks_disabled(&mut self, disabled: bool) {
        self.keyboard_toolbar.marks_disabled = disabled;
        if disabled {
            self.keyboard_toolbar.active_panel = None;
            self.keyboard_toolbar.panel_scroll = 0.0;
            self.keyboard_toolbar.level = KeyboardToolbarLevel::Main;
            self.keyboard_toolbar.manual_text_subtoolbar = false;
            self.keyboard_toolbar.last_marks = MarkState::default();
        }
    }

    /// Record the most recent non-zero software keyboard height (logical px).
    pub fn set_keyboard_toolbar_last_keyboard_height(&mut self, height: Option<f32>) {
        self.keyboard_toolbar.last_keyboard_height = height.filter(|h| h.is_finite() && *h > 0.0);
    }

    /// Record the bottom safe-area inset (logical px), for example an Android gesture bar.
    pub fn set_keyboard_toolbar_safe_bottom(&mut self, safe_bottom: f32) {
        self.keyboard_toolbar.safe_bottom = if safe_bottom.is_finite() {
            safe_bottom.max(0.0)
        } else {
            0.0
        };
    }

    /// Sync per-frame undo/redo/indent/dedent and `autoShow` selection capabilities.
    pub fn set_keyboard_toolbar_capabilities(&mut self, caps: KeyboardToolbarCapabilities) {
        let prev_non_collapsed = self
            .keyboard_toolbar
            .capabilities
            .has_non_collapsed_selection;
        self.keyboard_toolbar.capabilities = caps;
        if self.keyboard_toolbar.marks_disabled {
            self.keyboard_toolbar.active_panel = None;
            self.keyboard_toolbar.level = KeyboardToolbarLevel::Main;
            self.keyboard_toolbar.manual_text_subtoolbar = false;
            return;
        }
        if caps.title_focused {
            if self.keyboard_toolbar.level == KeyboardToolbarLevel::TextStyle {
                self.keyboard_toolbar.level = KeyboardToolbarLevel::Main;
                self.keyboard_toolbar.manual_text_subtoolbar = false;
                self.keyboard_toolbar.strip_scroll = 0.0;
            }
            if matches!(
                self.keyboard_toolbar.active_panel,
                Some(KeyboardToolbarPanel::TurnInto | KeyboardToolbarPanel::Highlight)
            ) {
                self.keyboard_toolbar.active_panel = None;
                self.keyboard_toolbar.panel_scroll = 0.0;
            }
            return;
        }
        // `textSubToolbarConfig.autoShow`: switch to `Aa` when a non-collapsed text selection
        // opens, and return to top-level bar when collapsed unless opened manually.
        if caps.has_non_collapsed_selection && !prev_non_collapsed {
            self.keyboard_toolbar.level = KeyboardToolbarLevel::TextStyle;
            self.keyboard_toolbar.strip_scroll = 0.0;
        } else if !caps.has_non_collapsed_selection
            && prev_non_collapsed
            && !self.keyboard_toolbar.manual_text_subtoolbar
        {
            self.keyboard_toolbar.level = KeyboardToolbarLevel::Main;
            if matches!(
                self.keyboard_toolbar.active_panel,
                Some(KeyboardToolbarPanel::TurnInto | KeyboardToolbarPanel::Highlight)
            ) {
                self.keyboard_toolbar.active_panel = None;
                self.keyboard_toolbar.panel_scroll = 0.0;
            }
            self.keyboard_toolbar.strip_scroll = 0.0;
        }
    }

    /// Current navigation level (`Main` or `TextStyle`).
    pub fn keyboard_toolbar_level(&self) -> KeyboardToolbarLevel {
        self.keyboard_toolbar.level
    }

    /// Currently expanded docked tool panel, if any.
    pub fn keyboard_toolbar_active_panel(&self) -> Option<KeyboardToolbarPanel> {
        self.keyboard_toolbar.active_panel
    }

    /// Current horizontal scroll offset (logical px) of the `KeyboardToolbar` item strip.
    pub fn keyboard_toolbar_strip_scroll(&self) -> f32 {
        self.keyboard_toolbar.strip_scroll
    }

    /// The host actions displayed at the logical start of the toolbar.
    pub fn keyboard_toolbar_host_actions(&self) -> &[HostAction] {
        if self.keyboard_toolbar.visible {
            &self.host_keyboard_toolbar_actions
        } else {
            &[]
        }
    }

    /// Activate a visible host action and close the docked panel.
    pub fn take_keyboard_toolbar_host_action(&mut self, id: &str) -> Option<HostActionRequest> {
        let id = self
            .keyboard_toolbar_host_actions()
            .iter()
            .find(|a| a.id == id)?
            .id;
        self.close_keyboard_toolbar_panel();
        Some(HostActionRequest {
            id,
            surface: HostActionSurface::KeyboardToolbar,
            block_id: None,
        })
    }

    /// Window-relative callers add the pane origin to this button's canvas bounds.
    pub fn keyboard_toolbar_host_action_bounds(
        &self,
        (width, height): (f32, f32),
        topbar: f32,
        bottom_inset: f32,
        index: usize,
    ) -> Option<crate::block_flow::FlowRect> {
        if index >= self.keyboard_toolbar_host_actions().len() {
            return None;
        }
        let bar = self
            .keyboard_toolbar_layout(width, height, topbar, bottom_inset)?
            .bar_rect;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let slot = usize::from(self.keyboard_toolbar_shows_back()) + index;
        let inline = 1.0 + STRIP_PADDING + slot as f32 * (btn + STRIP_GAP);
        let x = if self.keyboard_toolbar.strip_rtl {
            bar.w - inline - btn
        } else {
            inline
        };
        Some(crate::block_flow::FlowRect::new(
            x,
            bar.y + (bar.h - btn) * 0.5,
            btn,
            btn,
        ))
    }

    fn keyboard_toolbar_shows_back(&self) -> bool {
        !self.keyboard_toolbar.marks_disabled
            && self.keyboard_toolbar.level == KeyboardToolbarLevel::TextStyle
    }

    pub(super) fn keyboard_toolbar_strip_avail_w(&self, bar_width: f32) -> f32 {
        let pad_x = STRIP_PADDING;
        let gap = STRIP_GAP;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let in_sub = self.keyboard_toolbar_shows_back();
        let fixed_right = btn + gap + 9.0;
        let fixed_left =
            (usize::from(in_sub) + self.keyboard_toolbar_host_actions().len()) as f32 * (btn + gap);
        (bar_width - pad_x * 2.0 - 2.0 - fixed_right - fixed_left).max(btn)
    }

    /// Items of the scrollable strip at the current level, in order.
    pub(super) fn keyboard_toolbar_strip_items(
        &self,
    ) -> impl Iterator<Item = &'static ToolbarItemSpec> + use<> {
        let in_sub = self.keyboard_toolbar_shows_back();
        let items: &'static [ToolbarItemSpec] = if in_sub {
            &TEXT_SUB_TOOLBAR_ITEMS
        } else {
            &DEFAULT_KEYBOARD_TOOLBAR_ITEMS
        };
        let can_pick_images = self.keyboard_toolbar.capabilities.can_pick_images;
        items
            .iter()
            .filter(move |item| item.is_visible_for(can_pick_images))
    }

    pub(super) fn keyboard_toolbar_max_strip_scroll(&self, bar_width: f32) -> f32 {
        let gap = STRIP_GAP;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let item_count = self.keyboard_toolbar_strip_items().count();
        let avail_w = self.keyboard_toolbar_strip_avail_w(bar_width);
        let content_w = if item_count == 0 {
            0.0
        } else {
            item_count as f32 * btn + (item_count - 1) as f32 * gap
        };
        (content_w - avail_w).max(0.0).ceil()
    }

    /// Scroll the horizontal `KeyboardToolbar` item strip by `delta_x` px (`delta_x < 0` scrolls right).
    pub(super) fn scroll_keyboard_toolbar_strip(
        &mut self,
        scene: &crate::overlays::OverlayScene<'_>,
        delta_x: f32,
    ) -> bool {
        if !self.keyboard_toolbar.visible {
            return false;
        }
        let max_scroll = self.keyboard_toolbar_max_strip_scroll(scene.window.0.max(0.0).floor());
        if max_scroll <= 0.0 {
            self.keyboard_toolbar.strip_scroll = 0.0;
            return true;
        }
        let delta_x = if self.keyboard_toolbar.strip_rtl {
            -delta_x
        } else {
            delta_x
        };
        self.keyboard_toolbar.strip_scroll =
            (self.keyboard_toolbar.strip_scroll - delta_x).clamp(0.0, max_scroll);
        true
    }

    /// Top edge (canvas Y coordinate, logical px) of the visible keyboard toolbar bar, or `None`
    /// when hidden.
    pub fn keyboard_toolbar_bar_y(
        &self,
        win_w: f32,
        win_h: f32,
        topbar_h: f32,
        bottom_inset: f32,
    ) -> Option<f32> {
        self.keyboard_toolbar_layout(win_w, win_h, topbar_h, bottom_inset)
            .map(|layout| layout.bar_rect.y)
    }

    /// Resolve screen-space strip & docked panel rects (`panel_rect` replaces the software
    /// keyboard area at the bottom of the window instead of stacking above `bottom_inset`).
    pub(super) fn keyboard_toolbar_layout(
        &self,
        win_w: f32,
        win_h: f32,
        topbar_h: f32,
        bottom_inset: f32,
    ) -> Option<KeyboardToolbarLayout> {
        if !self.keyboard_toolbar.visible {
            return None;
        }
        let width = win_w.max(0.0).floor();
        let win_h = win_h.max(topbar_h).floor();
        let active_panel = if self.keyboard_toolbar.marks_disabled {
            None
        } else {
            self.keyboard_toolbar.active_panel
        };
        let safe_bottom = self.keyboard_toolbar.safe_bottom;
        if active_panel.is_some() {
            // The panel takes the place of the keyboard, so the keyboard inset of an exit
            // animation does not move it. Only the safe area limits how low the bar goes.
            let panel_h =
                tool_panel_height(win_h, topbar_h, self.keyboard_toolbar.last_keyboard_height)
                    .max(safe_bottom);
            let bar_top = (win_h - panel_h - KEYBOARD_TOOLBAR_HEIGHT)
                .max(topbar_h)
                .floor();
            let panel_top = bar_top + KEYBOARD_TOOLBAR_HEIGHT;
            let bar_rect =
                crate::block_flow::FlowRect::new(0.0, bar_top, width, KEYBOARD_TOOLBAR_HEIGHT);
            let panel_rect = crate::block_flow::FlowRect::new(
                0.0,
                panel_top,
                width,
                (win_h - panel_top).max(0.0),
            );
            let total_bottom_occlusion = (win_h - bar_top).max(bottom_inset.max(0.0));
            Some(KeyboardToolbarLayout {
                bar_rect,
                panel_rect: Some(panel_rect),
                total_bottom_occlusion,
            })
        } else {
            let dock_bottom = (win_h - bottom_inset.max(safe_bottom).max(0.0))
                .max(topbar_h)
                .floor();
            let bar_top = (dock_bottom - KEYBOARD_TOOLBAR_HEIGHT)
                .max(topbar_h)
                .floor();
            let bar_rect =
                crate::block_flow::FlowRect::new(0.0, bar_top, width, KEYBOARD_TOOLBAR_HEIGHT);
            let total_bottom_occlusion = (win_h - bar_top).max(0.0);
            Some(KeyboardToolbarLayout {
                bar_rect,
                panel_rect: None,
                total_bottom_occlusion,
            })
        }
    }

    /// Scroll the horizontal `KeyboardToolbar` strip when `(x, y)` lies inside the toolbar bar rect.
    pub(super) fn scroll_keyboard_toolbar_at(
        &mut self,
        scene: &crate::overlays::OverlayScene<'_>,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    ) -> bool {
        let Some(layout) = self.keyboard_toolbar_layout(
            scene.window.0,
            scene.window.1,
            scene.topbar_height,
            scene.bottom_inset,
        ) else {
            return false;
        };
        if !layout.bar_rect.contains(x, y) {
            return false;
        }
        let step = crate::scroll::dominant_axis_delta(delta_x, delta_y);
        self.scroll_keyboard_toolbar_strip(scene, step)
    }

    /// Total height occluded at the bottom of the window (`bottom_inset` plus toolbar/panel,
    /// without double-counting when the panel occupies the keyboard region).
    pub fn keyboard_toolbar_bottom_occlusion(
        &self,
        win_h: f32,
        topbar_h: f32,
        bottom_inset: f32,
    ) -> f32 {
        self.keyboard_toolbar_layout(0.0, win_h, topbar_h, bottom_inset)
            .map_or_else(|| bottom_inset.max(0.0), |l| l.total_bottom_occlusion)
    }

    /// Additional bottom height reserved above `bottom_inset` by the toolbar and any open panel.
    pub fn keyboard_toolbar_extra_inset(
        &self,
        win_h: f32,
        topbar_h: f32,
        bottom_inset: f32,
    ) -> f32 {
        (self.keyboard_toolbar_bottom_occlusion(win_h, topbar_h, bottom_inset)
            - bottom_inset.max(0.0))
        .max(0.0)
    }

    /// Total vertical height occluded at the bottom of the window by the docked keyboard toolbar
    /// (plus its expanded tool panel when open), or `0.0` when hidden.
    pub fn keyboard_toolbar_reserved_height(&self, win_h: f32) -> f32 {
        self.keyboard_toolbar_extra_inset(win_h, crate::TOPBAR_HEIGHT, 0.0)
    }

    /// Whether `action` is currently disabled due to editor capabilities, table focus, or title focus.
    pub fn is_keyboard_toolbar_action_disabled(&self, action: KeyboardToolbarAction) -> bool {
        let state = &self.keyboard_toolbar;
        if (state.marks_disabled || !state.capabilities.has_body_selection)
            && action.requires_body_selection()
        {
            return true;
        }
        if state.capabilities.title_focused && !action.valid_on_title() {
            return true;
        }
        match action {
            KeyboardToolbarAction::Undo => !state.capabilities.can_undo,
            KeyboardToolbarAction::Redo => !state.capabilities.can_redo,
            KeyboardToolbarAction::Indent => !state.capabilities.can_indent,
            KeyboardToolbarAction::Outdent => !state.capabilities.can_dedent,
            _ => false,
        }
    }

    /// Toggle one docked bottom tool panel (`More`, `TurnInto`, or `Highlight`).
    pub fn toggle_keyboard_toolbar_panel(&mut self, panel: KeyboardToolbarPanel) {
        if self.keyboard_toolbar.marks_disabled {
            return;
        }
        if self.keyboard_toolbar.capabilities.title_focused
            && matches!(
                panel,
                KeyboardToolbarPanel::TurnInto | KeyboardToolbarPanel::Highlight
            )
        {
            return;
        }
        if self.keyboard_toolbar.active_panel == Some(panel) {
            self.keyboard_toolbar.active_panel = None;
        } else {
            self.keyboard_toolbar.active_panel = Some(panel);
        }
        self.keyboard_toolbar.panel_scroll = 0.0;
    }

    /// Close any open keyboard tool panel.
    pub fn close_keyboard_toolbar_panel(&mut self) {
        self.keyboard_toolbar.active_panel = None;
        self.keyboard_toolbar.panel_scroll = 0.0;
    }

    /// Enter the `Aa` text-style sub-toolbar manually.
    pub fn open_keyboard_text_subtoolbar(&mut self) {
        if self.keyboard_toolbar.marks_disabled || self.keyboard_toolbar.capabilities.title_focused
        {
            return;
        }
        self.keyboard_toolbar.active_panel = None;
        self.keyboard_toolbar.panel_scroll = 0.0;
        self.keyboard_toolbar.level = KeyboardToolbarLevel::TextStyle;
        self.keyboard_toolbar.manual_text_subtoolbar = true;
        self.keyboard_toolbar.strip_scroll = 0.0;
    }

    /// Return from the `Aa` text-style sub-toolbar to the top-level toolbar.
    pub fn close_keyboard_text_subtoolbar(&mut self) {
        self.keyboard_toolbar.active_panel = None;
        self.keyboard_toolbar.panel_scroll = 0.0;
        self.keyboard_toolbar.level = KeyboardToolbarLevel::Main;
        self.keyboard_toolbar.manual_text_subtoolbar = false;
        self.keyboard_toolbar.strip_scroll = 0.0;
    }

    /// Scroll an open keyboard tool panel (`+`, `Turn into`, or `Highlight`) by `delta_y` px.
    pub(super) fn scroll_active_keyboard_tool_panel(
        &mut self,
        scene: &crate::overlays::OverlayScene<'_>,
        delta_y: f32,
    ) -> bool {
        if !self.keyboard_toolbar.visible || self.keyboard_toolbar.marks_disabled {
            return false;
        }
        let Some(panel) = self.keyboard_toolbar.active_panel else {
            return false;
        };
        if delta_y == 0.0 {
            return true;
        }
        let Some(layout) = self.keyboard_toolbar_layout(
            scene.window.0,
            scene.window.1,
            scene.topbar_height,
            scene.bottom_inset,
        ) else {
            return false;
        };
        let Some(panel_rect) = layout.panel_rect else {
            return false;
        };
        let (_, list_h) = panel_layout::list_size(
            panel_rect.w,
            panel_rect.h,
            self.keyboard_toolbar.safe_bottom,
        );
        let can_pick_images = self.keyboard_toolbar.capabilities.can_pick_images;
        let content_h = match panel {
            KeyboardToolbarPanel::More => {
                let targets = self.keyboard_doc_targets(scene.snapshot, scene.locale);
                panel_layout::content_height(
                    more_tool_groups(
                        &targets,
                        can_pick_images,
                        self.keyboard_toolbar.capabilities.can_pick_attachments,
                        self.database_readonly,
                        scene.locale,
                    )
                    .map(|(_, tiles)| tiles.count()),
                )
            }
            KeyboardToolbarPanel::TurnInto => panel_layout::content_height([TURN_INTO_PANEL_ITEMS
                .iter()
                .filter(|i| i.is_visible_for(can_pick_images))
                .count()]),
            KeyboardToolbarPanel::Highlight => {
                panel_layout::content_height([HighlightColor::ALL.len(); 2])
            }
        };
        let max_scroll = (content_h - list_h).max(0.0);
        self.keyboard_toolbar.panel_scroll =
            (self.keyboard_toolbar.panel_scroll - delta_y).clamp(0.0, max_scroll);
        true
    }

    /// `Document Group&Frame` items of `snapshot`, read again only when the document, the
    /// host snapshot revision, or the locale changes.
    pub(super) fn keyboard_doc_targets(
        &mut self,
        snapshot: &PageSnapshot,
        locale: crate::i18n::Locale,
    ) -> Rc<[DocTargetTile]> {
        let snapshot_rev = self.keyboard_toolbar.capabilities.snapshot_rev;
        if let Some(cache) = &self.keyboard_toolbar.doc_targets
            && cache.snapshot_rev == snapshot_rev
            && cache.doc_id == snapshot.doc_id
            && cache.locale == locale
        {
            return cache.tiles.clone();
        }
        let tiles = document_group_frame_tiles(snapshot, locale);
        self.keyboard_toolbar.doc_targets = Some(DocTargetsCache {
            doc_id: snapshot.doc_id.clone(),
            snapshot_rev,
            locale,
            tiles: tiles.clone(),
        });
        tiles
    }

    /// Scroll an open keyboard tool panel when `(x, y)` lies inside its docked rect.
    pub(super) fn scroll_keyboard_tool_panel(
        &mut self,
        scene: &crate::overlays::OverlayScene<'_>,
        x: f32,
        y: f32,
        delta_y: f32,
    ) -> bool {
        if self.keyboard_toolbar.marks_disabled {
            return false;
        }
        let Some(layout) = self.keyboard_toolbar_layout(
            scene.window.0,
            scene.window.1,
            scene.topbar_height,
            scene.bottom_inset,
        ) else {
            return false;
        };
        let Some(panel_rect) = layout.panel_rect else {
            return false;
        };
        panel_rect.contains(x, y) && self.scroll_active_keyboard_tool_panel(scene, delta_y)
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, RichText, SurfaceElement, SurfaceElementKind,
    };

    use super::*;
    use crate::{i18n::Locale, overlays::slash_item_by_id};

    #[test]
    fn config_matches_0275_top_level_and_8_panel_groups_order() {
        let top_ids: Vec<&str> = DEFAULT_KEYBOARD_TOOLBAR_ITEMS
            .iter()
            .map(ToolbarItemSpec::id)
            .collect();
        assert_eq!(
            top_ids,
            vec![
                "more_panel",
                "text_style",
                "image",
                "attachment",
                "undo",
                "redo",
                "indent",
                "bullet",
                "numbered",
                "todo",
                "divider",
                "outdent",
                "copy",
                "duplicate",
                "delete",
            ]
        );

        let group_names: Vec<&str> = MORE_TOOL_PANEL_GROUPS
            .iter()
            .map(|g| g.name.t(Locale::En))
            .collect();
        assert_eq!(
            group_names,
            vec![
                "Basic",
                "List",
                "Page",
                "Content & Media",
                "Embeds",
                "Document Group&Frame",
                "Date",
                "Database",
            ]
        );

        // The main strip keeps Attachment hidden.
        let top_att = DEFAULT_KEYBOARD_TOOLBAR_ITEMS
            .iter()
            .find(|i| i.id() == "attachment")
            .expect("Attachment declared");
        assert!(!top_att.is_visible());

        // The native schema supports both database views.
        let db = MORE_TOOL_PANEL_GROUPS
            .iter()
            .find(|g| g.id == "database")
            .expect("Database group declared");
        assert_eq!(db.items.len(), 2);
        assert!(db.items.iter().all(ToolbarActionSpec::is_visible));
    }

    fn frame_node(id: &str, title: &str, presentation: &str) -> BlockNode {
        let mut props = std::collections::BTreeMap::new();
        props.insert("prop:presentationIndex".into(), presentation.into());
        BlockNode {
            id: id.into(),
            flavour: "affine:frame".into(),
            version: None,
            content: BlockContent::Frame {
                title: RichText {
                    plain: title.into(),
                    ..Default::default()
                },
                xywh: "[0,0,100,100]".into(),
            },
            props,
            children: Vec::new(),
        }
    }

    fn group_element(id: &str, title: &str) -> SurfaceElement {
        SurfaceElement {
            id: id.into(),
            index: "a0".into(),
            hidden: false,
            locked_by_self: false,
            seed: 0,
            rotate: 0.0,
            props: Default::default(),
            kind: SurfaceElementKind::Group {
                title: RichText {
                    plain: title.into(),
                    ..Default::default()
                },
                children: Vec::new(),
            },
        }
    }

    /// A page whose surface holds `frames` (in write order) and `groups`.
    fn page_with(doc_id: &str, frames: &[(&str, &str)], groups: &[(&str, &str)]) -> PageSnapshot {
        let surface = BlockNode {
            id: "surface".into(),
            flavour: "affine:surface".into(),
            version: None,
            content: BlockContent::Surface {
                element_count: groups.len(),
                elements: groups.iter().map(|(id, t)| group_element(id, t)).collect(),
            },
            props: Default::default(),
            // Presentation indices run against write order: Web lists frames by write order.
            children: frames
                .iter()
                .enumerate()
                .map(|(idx, (id, t))| frame_node(id, t, &format!("a{}", frames.len() - idx)))
                .collect(),
        };
        PageSnapshot {
            doc_id: doc_id.into(),
            surface_ref_registration: std::sync::Arc::new(
                blocksuite_playground_doc::read::SurfaceRefRegistration {
                    frame_ids: frames.iter().map(|(id, _)| (*id).to_owned()).collect(),
                    surface_id: Some("surface".into()),
                    group_ids: groups.iter().map(|(id, _)| (*id).to_owned()).collect(),
                },
            ),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: None,
                content: BlockContent::Page {
                    title: Default::default(),
                },
                props: Default::default(),
                children: vec![surface],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    fn names(tiles: &[DocTargetTile]) -> Vec<&str> {
        tiles.iter().map(|tile| tile.name.as_ref()).collect()
    }

    #[test]
    fn document_group_frame_tiles_list_frames_in_write_order_then_groups() {
        for (frames, groups, expected) in [
            (
                [("f1", "One"), ("f2", "Two")],
                [("g1", "Alpha")],
                ["Frame: One", "Frame: Two", "Group: Alpha"],
            ),
            (
                [("f2", "Two"), ("f1", "One")],
                [("g1", "Alpha")],
                ["Frame: Two", "Frame: One", "Group: Alpha"],
            ),
        ] {
            let tiles = document_group_frame_tiles(&page_with("doc", &frames, &groups), Locale::En);
            assert_eq!(names(&tiles), expected);
            let first = &frames[0].0;
            assert_eq!(tiles[0].row_id, format!("frame_{first}"));
            assert_eq!(
                tiles[0].action,
                KeyboardToolbarAction::Slash(SlashCommand::SurfaceRef(surface_ref_key(first)))
            );
        }
    }

    #[test]
    fn surface_ref_menus_follow_live_registration_presentation_and_title_revisions()
    -> blocksuite_playground_doc::DocResult {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("menu-order", 42)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Order".into(),
            },
            None,
            None,
            0,
        )?;
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 0)?;
        for (id, parent) in [("B", Some("surface")), ("A", None)] {
            page.add_block(
                id,
                BlockSpec::Frame {
                    title: id.into(),
                    xywh: None,
                    presentation_index: Some("a1".into()),
                },
                parent,
                None,
                0,
            )?;
        }
        for (id, index) in [("10", "a1"), ("2", "a0")] {
            page.add_surface_element(
                "surface",
                id,
                index,
                SurfaceElementSpec::Group {
                    seed: 1,
                    title: id.into(),
                    children: vec![],
                },
                0,
            )?;
        }

        let mut overlays = Overlays::new();
        let mut names_for = |page: &PageDocSession| -> blocksuite_playground_doc::DocResult<_> {
            let snapshot = page.read_page_snapshot()?;
            overlays.set_keyboard_toolbar_capabilities(KeyboardToolbarCapabilities {
                snapshot_rev: page.revision(),
                ..Default::default()
            });
            let more = overlays.keyboard_doc_targets(&snapshot, Locale::En);
            let slash = crate::overlays::slash_surface_refs(&snapshot, Locale::En)
                .into_iter()
                .map(|row| row.title)
                .collect::<Vec<_>>();
            Ok((more, slash))
        };

        let (more, slash) = names_for(&page)?;
        assert_eq!(
            names(&more),
            ["Frame: B", "Frame: A", "Group: 10", "Group: 2"]
        );
        assert_eq!(slash, names(&more));
        assert!(Rc::ptr_eq(&more, &names_for(&page)?.0));

        page.delete_block_subtree("surface", "B", 1000)?;
        let (more, slash) = names_for(&page)?;
        assert_eq!(names(&more), ["Frame: A", "Group: 10", "Group: 2"]);
        assert_eq!(slash, names(&more));
        page.add_block(
            "B",
            BlockSpec::Frame {
                title: "B".into(),
                xywh: None,
                presentation_index: Some("a0".into()),
            },
            Some("surface"),
            None,
            2000,
        )?;
        let (more, slash) = names_for(&page)?;
        assert_eq!(
            names(&more),
            ["Frame: A", "Frame: B", "Group: 10", "Group: 2"]
        );
        assert_eq!(slash, ["Frame: B", "Frame: A", "Group: 10", "Group: 2"]);

        page.set_block_title_text("A", "Renamed frame", 3000)?;
        page.set_surface_element_text("surface", "10", "title", "Renamed group", 4000)?;
        let (more, slash) = names_for(&page)?;
        assert_eq!(
            names(&more),
            [
                "Frame: Renamed frame",
                "Frame: B",
                "Group: Renamed group",
                "Group: 2"
            ]
        );
        assert_eq!(
            slash,
            [
                "Frame: B",
                "Frame: Renamed frame",
                "Group: Renamed group",
                "Group: 2"
            ]
        );
        Ok(())
    }

    #[test]
    fn more_panel_groups_borrow_targets_and_hide_unavailable_insertions() {
        let tiles =
            document_group_frame_tiles(&page_with("doc", &[], &[("demo", "Demo")]), Locale::En);
        let visible = more_tool_groups(&tiles, true, true, false, Locale::En)
            .map(|(group, tiles)| (group.id, tiles.map(|t| t.id).collect::<Vec<_>>()))
            .collect::<Vec<_>>();
        let group = |id| &visible.iter().find(|(group, _)| *group == id).unwrap().1;
        assert_eq!(group("embeds").len(), 6);
        assert_eq!(group("database").len(), 2);
        assert_eq!(group("doc_group_frame"), &["group_demo"]);
        assert!(group("content_media").contains(&"attachment"));

        let restricted = more_tool_groups(&[], false, false, true, Locale::En).collect::<Vec<_>>();
        assert!(
            !restricted
                .iter()
                .any(|(group, _)| matches!(group.id, "database" | "doc_group_frame"))
        );
        assert!(
            !restricted
                .into_iter()
                .flat_map(|(_, tiles)| tiles)
                .any(|tile| matches!(tile.id, "image" | "attachment"))
        );
    }

    #[test]
    fn panel_layout_has_four_columns_and_web_gaps_at_every_width() {
        use panel_layout::*;
        for (width, tile_w) in [(320.0, 67.0), (390.0, 85.0), (568.0, 129.0)] {
            let (inner_w, _) = list_size(width, KEYBOARD_TOOL_PANEL_HEIGHT, 0.0);
            assert_eq!(tile_width(inner_w), tile_w, "{width}px");
            assert_eq!(item_offset(3, tile_w), (3.0 * (tile_w + 12.0), 0.0));
            assert_eq!(item_offset(4, tile_w), (0.0, 86.0 + 12.0));
            assert!(item_offset(3, tile_w).0 + tile_w <= inner_w, "{width}px");
        }
        // Header, header gap, two rows; then a group gap and a one-row group.
        assert_eq!(group_height(5), 18.0 + 12.0 + 86.0 * 2.0 + 12.0);
        assert_eq!(
            content_height([5, 1]),
            group_height(5) + 24.0 + 18.0 + 12.0 + 86.0
        );
    }

    #[test]
    fn more_panel_targets_stay_cached_until_revision_or_document_changes() {
        let frames: Vec<(String, String)> = (0..128)
            .map(|i| (format!("f{i}"), format!("Frame {i}")))
            .collect();
        let refs: Vec<(&str, &str)> = frames
            .iter()
            .map(|(id, t)| (id.as_str(), t.as_str()))
            .collect();
        let page = page_with("doc-a", &refs, &[]);
        let mut renamed = refs.clone();
        renamed[0].1 = "Renamed";
        let renamed = page_with("doc-a", &renamed, &[]);
        let other_doc = page_with("doc-b", &refs[..1], &[]);

        let mut overlays = Overlays::new();
        let set_rev = |overlays: &mut Overlays, snapshot_rev| {
            overlays.set_keyboard_toolbar_capabilities(KeyboardToolbarCapabilities {
                snapshot_rev,
                ..Default::default()
            })
        };
        set_rev(&mut overlays, 1);
        let first = overlays.keyboard_doc_targets(&page, Locale::En);
        assert_eq!(first.len(), 128);
        // Scroll frames and paint passes of one revision share one read of the page.
        for _ in 0..4 {
            assert!(Rc::ptr_eq(
                &first,
                &overlays.keyboard_doc_targets(&page, Locale::En)
            ));
        }
        set_rev(&mut overlays, 2);
        let after_rename = overlays.keyboard_doc_targets(&renamed, Locale::En);
        assert_eq!(after_rename[0].name.as_ref(), "Frame: Renamed");
        let switched = overlays.keyboard_doc_targets(&other_doc, Locale::En);
        assert_eq!(names(&switched), ["Frame: Frame 0"]);
    }

    #[test]
    fn slash_backed_toolbar_items_reuse_slash_items_definitions() {
        for (slash_id, expected_action) in [
            (
                "text",
                KeyboardToolbarAction::Slash(SlashCommand::Paragraph(
                    blocksuite_playground_doc::schema::ParagraphType::Text,
                )),
            ),
            (
                "h1",
                KeyboardToolbarAction::Slash(SlashCommand::Paragraph(
                    blocksuite_playground_doc::schema::ParagraphType::H1,
                )),
            ),
            (
                "h6",
                KeyboardToolbarAction::Slash(SlashCommand::Paragraph(
                    blocksuite_playground_doc::schema::ParagraphType::H6,
                )),
            ),
            ("code", KeyboardToolbarAction::Slash(SlashCommand::Code)),
            (
                "quote",
                KeyboardToolbarAction::Slash(SlashCommand::Paragraph(
                    blocksuite_playground_doc::schema::ParagraphType::Quote,
                )),
            ),
            (
                "divider",
                KeyboardToolbarAction::Slash(SlashCommand::Divider),
            ),
            (
                "bulleted",
                KeyboardToolbarAction::Slash(SlashCommand::List(
                    blocksuite_playground_doc::schema::ListType::Bulleted,
                )),
            ),
            (
                "numbered",
                KeyboardToolbarAction::Slash(SlashCommand::List(
                    blocksuite_playground_doc::schema::ListType::Numbered,
                )),
            ),
            (
                "todo",
                KeyboardToolbarAction::Slash(SlashCommand::List(
                    blocksuite_playground_doc::schema::ListType::Todo,
                )),
            ),
            (
                "new_doc",
                KeyboardToolbarAction::Slash(SlashCommand::NewDoc),
            ),
            (
                "linked_doc",
                KeyboardToolbarAction::Slash(SlashCommand::LinkedDoc),
            ),
        ] {
            let slash = slash_item_by_id(slash_id).expect("slash item exists");
            assert_eq!(KeyboardToolbarAction::Slash(slash.command), expected_action);
        }
    }

    #[test]
    fn autoshow_switches_to_text_subtoolbar_and_table_gate_collapses_panels() {
        let mut overlays = Overlays::new();
        overlays.set_keyboard_toolbar_visible(true);
        assert_eq!(
            overlays.keyboard_toolbar_level(),
            KeyboardToolbarLevel::Main
        );

        overlays.set_keyboard_toolbar_capabilities(KeyboardToolbarCapabilities {
            has_body_selection: true,
            has_non_collapsed_selection: true,
            ..Default::default()
        });
        assert_eq!(
            overlays.keyboard_toolbar_level(),
            KeyboardToolbarLevel::TextStyle
        );

        overlays.toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::Highlight);
        assert_eq!(
            overlays.keyboard_toolbar_active_panel(),
            Some(KeyboardToolbarPanel::Highlight)
        );

        // Collapsing selection returns to Main and closes sub-panel.
        overlays.set_keyboard_toolbar_capabilities(KeyboardToolbarCapabilities {
            has_body_selection: true,
            has_non_collapsed_selection: false,
            ..Default::default()
        });
        assert_eq!(
            overlays.keyboard_toolbar_level(),
            KeyboardToolbarLevel::Main
        );
        assert_eq!(overlays.keyboard_toolbar_active_panel(), None);

        // Table cell focus gate collapses any open panel immediately.
        overlays.toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::More);
        assert_eq!(
            overlays.keyboard_toolbar_active_panel(),
            Some(KeyboardToolbarPanel::More)
        );
        overlays.set_keyboard_toolbar_marks_disabled(true);
        assert_eq!(overlays.keyboard_toolbar_active_panel(), None);
        assert_eq!(
            overlays.keyboard_toolbar_level(),
            KeyboardToolbarLevel::Main
        );
    }

    #[test]
    fn safe_bottom_keeps_bar_and_last_panel_row_above_the_gesture_bar() {
        const WIN_H: f32 = 844.0;
        let topbar = crate::TOPBAR_HEIGHT;
        // (safe bottom, bottom inset, panel open)
        for (safe_bottom, bottom_inset, panel) in [
            (0.0, 0.0, false),
            (48.0, 0.0, false),
            (48.0, 20.0, false),
            (48.0, 300.0, false),
            (0.0, 0.0, true),
            (48.0, 0.0, true),
            (48.0, 300.0, true),
        ] {
            let case = format!("safe {safe_bottom}, inset {bottom_inset}, panel {panel}");
            let mut overlays = Overlays::new();
            overlays.set_keyboard_toolbar_visible(true);
            overlays.set_keyboard_toolbar_safe_bottom(safe_bottom);
            overlays.set_keyboard_toolbar_last_keyboard_height(Some(290.0));
            overlays.keyboard_toolbar.active_panel = panel.then_some(KeyboardToolbarPanel::More);
            let layout = overlays
                .keyboard_toolbar_layout(390.0, WIN_H, topbar, bottom_inset)
                .expect("visible toolbar");
            let bar_bottom = layout.bar_rect.y + KEYBOARD_TOOLBAR_HEIGHT;
            let Some(panel_rect) = layout.panel_rect else {
                assert_eq!(bar_bottom, WIN_H - bottom_inset.max(safe_bottom), "{case}");
                continue;
            };
            // The panel takes the keyboard's place: an exit animation inset does not move it.
            assert_eq!(panel_rect.y, bar_bottom, "{case}");
            assert_eq!(panel_rect.y + panel_rect.h, WIN_H, "{case}");
            assert_eq!(panel_rect.h, 290.0, "{case}");
            let (_, list_h) = panel_layout::list_size(panel_rect.w, panel_rect.h, safe_bottom);
            assert_eq!(
                panel_rect.y + panel_layout::PAD_TOP + 1.0 + list_h,
                WIN_H - panel_layout::PAD_BOTTOM - safe_bottom - 1.0,
                "{case}: the list ends above the safe area"
            );
        }
        let mut overlays = Overlays::new();
        for (reported, kept) in [
            (-4.0, 0.0),
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (34.0, 34.0),
        ] {
            overlays.set_keyboard_toolbar_safe_bottom(reported);
            assert_eq!(overlays.keyboard_toolbar.safe_bottom, kept, "{reported}");
        }
    }
}
