//! Mobile soft-keyboard accessory toolbar (`KeyboardToolbar`), 1:1 with BlockSuite
//! `0.27.5` `defaultKeyboardToolbarConfig`.
//!
//! Docked above the soft keyboard on mobile / narrow viewports with `>= 44x44 pt`
//! touch targets, top-level bar (`+`, `Aa`, `Image`, `Undo`, `Redo`, `RightTab`,
//! lists, `Divider`, `CollapseTab`, `Copy`, `Duplicate`, `Delete`, fixed `Dismiss`),
//! `Aa` text-style sub-toolbar (with `autoShow` on non-collapsed selection),
//! 8-group `+` insert panel, `Turn into` panel, and 9-color `Highlight` panel.

mod config;
mod panels;
mod render;

use std::rc::Rc;

use blocksuite_playground_doc::read::PageSnapshot;

pub use config::{
    DEFAULT_KEYBOARD_TOOLBAR_ITEMS, DocTargetTile, MORE_TOOL_PANEL_GROUPS, TEXT_SUB_TOOLBAR_ITEMS,
    TURN_INTO_PANEL_ITEMS, ToolPanelGroupSpec, ToolbarActionSpec, ToolbarItemSpec,
    document_group_frame_tiles, is_flavour_supported,
};

use super::{
    Overlays, SlashCommand,
    slash::{SurfaceRefFrameOrder, registered_surface_refs, surface_ref_key},
    slash_item_const,
};
use config::{more_tool_groups, panel_layout};

/// Minimum touch target dimension for every mobile keyboard toolbar button (44x44 pt).
pub const KEYBOARD_TOOLBAR_BUTTON: f32 = 44.0;
/// Total height of the docked mobile keyboard toolbar strip.
pub const KEYBOARD_TOOLBAR_HEIGHT: f32 = 52.0;
/// Preferred height of the docked mobile keyboard tool panel below the toolbar strip
/// (aligned with BlockSuite `0.27.5` `keyboard-toolbar.ts` `330px` panel budget).
pub const KEYBOARD_TOOL_PANEL_HEIGHT: f32 = 316.0;

/// Highlight palette matching `0.27.5` `highlightToolPanel` (Default + 8 semantic colors).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HighlightColor {
    Default,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Grey,
}

impl HighlightColor {
    pub const ALL: [Self; 9] = [
        Self::Default,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Grey,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Teal => "teal",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Grey => "grey",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Red => "Red",
            Self::Orange => "Orange",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Teal => "Teal",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
            Self::Grey => "Grey",
        }
    }

    /// Foreground text highlight CSS variable (`var(--affine-v2-text-highlight-fg-*)`),
    /// or `None` for Default (clears the `color` mark).
    pub const fn fg_css_var(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Red => Some("var(--affine-v2-text-highlight-fg-red)"),
            Self::Orange => Some("var(--affine-v2-text-highlight-fg-orange)"),
            Self::Yellow => Some("var(--affine-v2-text-highlight-fg-yellow)"),
            Self::Green => Some("var(--affine-v2-text-highlight-fg-green)"),
            Self::Teal => Some("var(--affine-v2-text-highlight-fg-teal)"),
            Self::Blue => Some("var(--affine-v2-text-highlight-fg-blue)"),
            Self::Purple => Some("var(--affine-v2-text-highlight-fg-purple)"),
            Self::Grey => Some("var(--affine-v2-text-highlight-fg-grey)"),
        }
    }

    /// Background highlight CSS variable (`var(--affine-v2-text-highlight-bg-*)`),
    /// or `None` for Default (clears the `background` mark).
    pub const fn bg_css_var(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Red => Some("var(--affine-v2-text-highlight-bg-red)"),
            Self::Orange => Some("var(--affine-v2-text-highlight-bg-orange)"),
            Self::Yellow => Some("var(--affine-v2-text-highlight-bg-yellow)"),
            Self::Green => Some("var(--affine-v2-text-highlight-bg-green)"),
            Self::Teal => Some("var(--affine-v2-text-highlight-bg-teal)"),
            Self::Blue => Some("var(--affine-v2-text-highlight-bg-blue)"),
            Self::Purple => Some("var(--affine-v2-text-highlight-bg-purple)"),
            Self::Grey => Some("var(--affine-v2-text-highlight-bg-grey)"),
        }
    }
}

/// Date insertion presets matching `0.27.5` `dateToolGroup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyboardToolbarDateKind {
    Today,
    Tomorrow,
    Yesterday,
    Now,
}

impl KeyboardToolbarDateKind {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Today => "date_today",
            Self::Tomorrow => "date_tomorrow",
            Self::Yesterday => "date_yesterday",
            Self::Now => "date_now",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Tomorrow => "Tomorrow",
            Self::Yesterday => "Yesterday",
            Self::Now => "Now",
        }
    }

    pub const fn badge(self) -> &'static str {
        match self {
            Self::Today => "0d",
            Self::Tomorrow => "+1",
            Self::Yesterday => "-1",
            Self::Now => "Now",
        }
    }
}

/// Active docked bottom panel of `KeyboardToolbar`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyboardToolbarPanel {
    /// `+` (`moreToolPanel`): 8-group block insert panel.
    More,
    /// `Turn into` (`textToolPanel`): block conversion panel inside `Aa`.
    TurnInto,
    /// `Highlight` (`highlightToolPanel`): 9-color fg + 9-color bg panel inside `Aa`.
    Highlight,
}

/// Active navigation level of `KeyboardToolbar`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum KeyboardToolbarLevel {
    #[default]
    Main,
    /// `Aa` (`textSubToolbarConfig`).
    TextStyle,
}

/// Actions exposed by the mobile `KeyboardToolbar` and its panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardToolbarAction {
    /// Toggle `+` (`moreToolPanel`).
    ToggleMorePanel,
    /// Enter `Aa` (`textSubToolbarConfig`).
    OpenTextSubToolbar,
    /// Return from `Aa` sub-toolbar to top-level toolbar.
    BackToMainToolbar,
    /// Toggle `Turn into` panel inside `Aa`.
    ToggleTurnIntoPanel,
    /// Toggle `Highlight` panel inside `Aa`.
    ToggleHighlightPanel,
    /// Reuse `SlashCommand` for block conversions & inserts (`Text`, `H1..H6`, `Code`,
    /// `Quote`, `Divider`, `Bulleted`, `Numbered`, `Todo`, `Toggle`, `NewDoc`, `LinkedDoc`).
    Slash(SlashCommand),
    /// Insert a block LaTeX equation and open the equation editor.
    EquationBlock,
    /// Insert a 2x2 table block.
    Table,
    /// Insert a callout block with a child paragraph.
    Callout,
    /// Insert an image block.
    Image,
    /// Insert a bookmark card block.
    Bookmark,
    /// Open the host attachment picker.
    Attachment,
    /// Open the URL prompt for an external embed.
    EmbedIframe,
    EmbedYoutube,
    EmbedGithub,
    EmbedFigma,
    EmbedLoom,
    /// Insert a database with a table or Kanban view.
    DatabaseTableView,
    DatabaseKanbanView,
    /// Insert formatted date/time text using the deterministic scheduler clock.
    Date(KeyboardToolbarDateKind),
    Undo,
    Redo,
    Indent,
    Outdent,
    Copy,
    Duplicate,
    Delete,
    Bold,
    Italic,
    Underline,
    Strike,
    InlineCode,
    Link,
    InlineMath,
    SetTextColor(HighlightColor),
    SetBgColor(HighlightColor),
    Dismiss,
}

impl KeyboardToolbarAction {
    /// Whether this action requires an active body `EditorSession` selection.
    /// When a table cell is focused without a body selection, these buttons render disabled.
    pub fn requires_body_selection(self) -> bool {
        !matches!(self, Self::Undo | Self::Redo | Self::Dismiss)
    }

    /// Stable snapshot id suffix for `overlay.keyboard_toolbar.<id>`.
    pub fn id(self) -> &'static str {
        match self {
            Self::ToggleMorePanel => "more_panel",
            Self::OpenTextSubToolbar => "text_style",
            Self::BackToMainToolbar => "back",
            Self::ToggleTurnIntoPanel => "turn_into",
            Self::ToggleHighlightPanel => "highlight",
            Self::Slash(cmd) => match cmd {
                SlashCommand::Paragraph(p) => match p {
                    blocksuite_playground_doc::schema::ParagraphType::Text => "text",
                    blocksuite_playground_doc::schema::ParagraphType::H1 => "h1",
                    blocksuite_playground_doc::schema::ParagraphType::H2 => "h2",
                    blocksuite_playground_doc::schema::ParagraphType::H3 => "h3",
                    blocksuite_playground_doc::schema::ParagraphType::H4 => "h4",
                    blocksuite_playground_doc::schema::ParagraphType::H5 => "h5",
                    blocksuite_playground_doc::schema::ParagraphType::H6 => "h6",
                    blocksuite_playground_doc::schema::ParagraphType::Quote => "quote",
                },
                SlashCommand::List(l) => match l {
                    blocksuite_playground_doc::schema::ListType::Bulleted => "bullet",
                    blocksuite_playground_doc::schema::ListType::Numbered => "numbered",
                    blocksuite_playground_doc::schema::ListType::Todo => "todo",
                    blocksuite_playground_doc::schema::ListType::Toggle => "toggle",
                },
                SlashCommand::Divider => "divider",
                SlashCommand::Code => "code_block",
                SlashCommand::NewDoc => "new_page",
                SlashCommand::LinkedDoc => "linked_page",
                SlashCommand::Table => "table",
                SlashCommand::Equation => "equation",
                SlashCommand::Database => "database",
                SlashCommand::Image => "image",
                SlashCommand::Bookmark => "bookmark",
                SlashCommand::Attachment => "attachment",
                SlashCommand::InlineEquation => "inline_equation",
                SlashCommand::Callout => "callout",
                SlashCommand::Align(_) => "align",
                SlashCommand::Style(_) => "style",
                SlashCommand::Pdf => "pdf",
                SlashCommand::Embed(_) => "embed",
                SlashCommand::EdgelessFrame => "edgeless_frame",
                SlashCommand::EdgelessMindMap => "edgeless_mindmap",
                SlashCommand::SurfaceRef(_) => "surface_ref",
                SlashCommand::Date(_) => "date",
                SlashCommand::DatabaseKanban => "database_kanban",
                SlashCommand::DatabaseCalendar => "database_calendar",
                SlashCommand::MoveUp => "move_up",
                SlashCommand::MoveDown => "move_down",
                SlashCommand::Copy => "copy",
                SlashCommand::Duplicate => "duplicate",
                SlashCommand::Delete => "delete",
            },
            Self::EquationBlock => "equation_block",
            Self::Table => "table",
            Self::Callout => "callout",
            Self::Image => "image",
            Self::Bookmark => "bookmark",
            Self::Attachment => "attachment",
            Self::EmbedIframe => "embed_iframe",
            Self::EmbedYoutube => "embed_youtube",
            Self::EmbedGithub => "embed_github",
            Self::EmbedFigma => "embed_figma",
            Self::EmbedLoom => "embed_loom",
            Self::DatabaseTableView => "database_table",
            Self::DatabaseKanbanView => "database_kanban",
            Self::Date(kind) => kind.id(),
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Indent => "indent",
            Self::Outdent => "outdent",
            Self::Copy => "copy",
            Self::Duplicate => "duplicate",
            Self::Delete => "delete",
            Self::Bold => "bold",
            Self::Italic => "italic",
            Self::Underline => "underline",
            Self::Strike => "strike",
            Self::InlineCode => "inline_code",
            Self::Link => "link",
            Self::InlineMath => "inline_math",
            Self::SetTextColor(c) => match c {
                HighlightColor::Default => "fg_default",
                HighlightColor::Red => "fg_red",
                HighlightColor::Orange => "fg_orange",
                HighlightColor::Yellow => "fg_yellow",
                HighlightColor::Green => "fg_green",
                HighlightColor::Teal => "fg_teal",
                HighlightColor::Blue => "fg_blue",
                HighlightColor::Purple => "fg_purple",
                HighlightColor::Grey => "fg_grey",
            },
            Self::SetBgColor(c) => match c {
                HighlightColor::Default => "bg_default",
                HighlightColor::Red => "bg_red",
                HighlightColor::Orange => "bg_orange",
                HighlightColor::Yellow => "bg_yellow",
                HighlightColor::Green => "bg_green",
                HighlightColor::Teal => "bg_teal",
                HighlightColor::Blue => "bg_blue",
                HighlightColor::Purple => "bg_purple",
                HighlightColor::Grey => "bg_grey",
            },
            Self::Dismiss => "dismiss",
        }
    }
}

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
    pub panel_scroll: f32,
    pub marks_disabled: bool,
    pub capabilities: KeyboardToolbarCapabilities,
    doc_targets: Option<DocTargetsCache>,
}

/// Height of the docked tool panel in a window `win_h` tall above the keyboard.
fn tool_panel_height(win_h: f32) -> f32 {
    let max_panel = (win_h - crate::TOPBAR_HEIGHT - KEYBOARD_TOOLBAR_HEIGHT - 16.0).max(120.0);
    KEYBOARD_TOOL_PANEL_HEIGHT.min(max_panel).floor()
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
        }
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
        }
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

    pub(super) fn keyboard_toolbar_strip_avail_w(&self, bar_width: f32) -> f32 {
        let pad_x = 4.0;
        let gap = 2.0;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let in_sub = !self.keyboard_toolbar.marks_disabled
            && self.keyboard_toolbar.level == KeyboardToolbarLevel::TextStyle;
        let fixed_right = btn + gap + 9.0;
        let fixed_left = if in_sub { btn + gap } else { 0.0 };
        (bar_width - pad_x * 2.0 - 2.0 - fixed_right - fixed_left).max(btn)
    }

    pub(super) fn keyboard_toolbar_max_strip_scroll(&self, bar_width: f32) -> f32 {
        let gap = 2.0;
        let btn = KEYBOARD_TOOLBAR_BUTTON;
        let in_sub = !self.keyboard_toolbar.marks_disabled
            && self.keyboard_toolbar.level == KeyboardToolbarLevel::TextStyle;
        let can_pick_images = self.keyboard_toolbar.capabilities.can_pick_images;
        let item_count = if in_sub {
            TEXT_SUB_TOOLBAR_ITEMS
                .iter()
                .filter(|item| item.is_visible_for(can_pick_images))
                .count()
        } else {
            DEFAULT_KEYBOARD_TOOLBAR_ITEMS
                .iter()
                .filter(|item| item.is_visible_for(can_pick_images))
                .count()
        };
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
        self.keyboard_toolbar.strip_scroll =
            (self.keyboard_toolbar.strip_scroll - delta_x).clamp(0.0, max_scroll);
        true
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
        if !self.keyboard_toolbar.visible {
            return false;
        }
        let width = scene.window.0.max(0.0).floor();
        let win_h = (scene.window.1 - scene.bottom_inset.max(0.0))
            .max(crate::TOPBAR_HEIGHT)
            .floor();
        let panel_height = if !self.keyboard_toolbar.marks_disabled
            && self.keyboard_toolbar.active_panel.is_some()
        {
            tool_panel_height(win_h)
        } else {
            0.0
        };
        let top = (win_h - (KEYBOARD_TOOLBAR_HEIGHT + panel_height))
            .max(crate::TOPBAR_HEIGHT)
            .floor();
        let bar_rect = crate::block_flow::FlowRect::new(0.0, top, width, KEYBOARD_TOOLBAR_HEIGHT);
        if !bar_rect.contains(x, y) {
            return false;
        }
        let step = crate::scroll::dominant_axis_delta(delta_x, delta_y);
        self.scroll_keyboard_toolbar_strip(scene, step)
    }

    /// Total vertical height occluded at the bottom of the window by the docked keyboard toolbar
    /// (plus its expanded tool panel when open), or `0.0` when hidden.
    pub fn keyboard_toolbar_reserved_height(&self, win_h: f32) -> f32 {
        if !self.keyboard_toolbar.visible {
            return 0.0;
        }
        let panel_height = if !self.keyboard_toolbar.marks_disabled
            && self.keyboard_toolbar.active_panel.is_some()
        {
            tool_panel_height(win_h)
        } else {
            0.0
        };
        KEYBOARD_TOOLBAR_HEIGHT + panel_height
    }

    /// Toggle one docked bottom tool panel (`More`, `TurnInto`, or `Highlight`).
    pub fn toggle_keyboard_toolbar_panel(&mut self, panel: KeyboardToolbarPanel) {
        if self.keyboard_toolbar.marks_disabled {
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
        if self.keyboard_toolbar.marks_disabled {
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
        let width = scene.window.0.max(0.0).floor();
        let win_h = (scene.window.1 - scene.bottom_inset.max(0.0))
            .max(crate::TOPBAR_HEIGHT)
            .floor();
        let (_, list_h) = panel_layout::list_size(width, tool_panel_height(win_h));
        let can_pick_images = self.keyboard_toolbar.capabilities.can_pick_images;
        let content_h = match panel {
            KeyboardToolbarPanel::More => {
                let targets = self.keyboard_doc_targets(scene.snapshot);
                panel_layout::content_height(
                    more_tool_groups(
                        &targets,
                        can_pick_images,
                        self.keyboard_toolbar.capabilities.can_pick_attachments,
                        self.database_readonly,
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

    /// `Document Group&Frame` items of `snapshot`, read again only when the document or the
    /// host snapshot revision changes.
    pub(super) fn keyboard_doc_targets(&mut self, snapshot: &PageSnapshot) -> Rc<[DocTargetTile]> {
        let snapshot_rev = self.keyboard_toolbar.capabilities.snapshot_rev;
        if let Some(cache) = &self.keyboard_toolbar.doc_targets
            && cache.snapshot_rev == snapshot_rev
            && cache.doc_id == snapshot.doc_id
        {
            return cache.tiles.clone();
        }
        let tiles = document_group_frame_tiles(snapshot);
        self.keyboard_toolbar.doc_targets = Some(DocTargetsCache {
            doc_id: snapshot.doc_id.clone(),
            snapshot_rev,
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
        if !self.keyboard_toolbar.visible
            || self.keyboard_toolbar.marks_disabled
            || self.keyboard_toolbar.active_panel.is_none()
        {
            return false;
        }
        let width = scene.window.0.max(0.0).floor();
        let win_h = (scene.window.1 - scene.bottom_inset.max(0.0))
            .max(crate::TOPBAR_HEIGHT)
            .floor();
        let panel_height = tool_panel_height(win_h);
        let top = (win_h - (KEYBOARD_TOOLBAR_HEIGHT + panel_height))
            .max(crate::TOPBAR_HEIGHT)
            .floor();
        let panel_rect = crate::block_flow::FlowRect::new(
            0.0,
            top + KEYBOARD_TOOLBAR_HEIGHT,
            width,
            panel_height,
        );
        panel_rect.contains(x, y) && self.scroll_active_keyboard_tool_panel(scene, delta_y)
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, RichText, SurfaceElement, SurfaceElementKind,
    };

    use super::*;
    use crate::overlays::slash_item_by_id;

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

        let group_names: Vec<&str> = MORE_TOOL_PANEL_GROUPS.iter().map(|g| g.name).collect();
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
            .find(|g| g.name == "Database")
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
            let tiles = document_group_frame_tiles(&page_with("doc", &frames, &groups));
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
            let more = overlays.keyboard_doc_targets(&snapshot);
            let slash = crate::overlays::slash_surface_refs(&snapshot)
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
        let tiles = document_group_frame_tiles(&page_with("doc", &[], &[("demo", "Demo")]));
        let visible = more_tool_groups(&tiles, true, true, false)
            .map(|(group, tiles)| (group.id, tiles.map(|t| t.id).collect::<Vec<_>>()))
            .collect::<Vec<_>>();
        let group = |id| &visible.iter().find(|(group, _)| *group == id).unwrap().1;
        assert_eq!(group("embeds").len(), 6);
        assert_eq!(group("database").len(), 2);
        assert_eq!(group("doc_group_frame"), &["group_demo"]);
        assert!(group("content_media").contains(&"attachment"));

        let restricted = more_tool_groups(&[], false, false, true).collect::<Vec<_>>();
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
            let (inner_w, _) = list_size(width, KEYBOARD_TOOL_PANEL_HEIGHT);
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
        let first = overlays.keyboard_doc_targets(&page);
        assert_eq!(first.len(), 128);
        // Scroll frames and paint passes of one revision share one read of the page.
        for _ in 0..4 {
            assert!(Rc::ptr_eq(&first, &overlays.keyboard_doc_targets(&page)));
        }
        set_rev(&mut overlays, 2);
        let after_rename = overlays.keyboard_doc_targets(&renamed);
        assert_eq!(after_rename[0].name.as_ref(), "Frame: Renamed");
        let switched = overlays.keyboard_doc_targets(&other_doc);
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
}
