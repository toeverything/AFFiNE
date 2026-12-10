//! Declarative `0.27.5` `defaultKeyboardToolbarConfig` tables.
//!
//! Mirrors `blocksuite/affine/widgets/keyboard-toolbar/src/config.ts`:
//! top-level items, `moreToolPanel` 8-group layout, `textSubToolbarConfig`,
//! `textToolPanel` (`Turn into`), and `showWhen` schema gating.

use std::rc::Rc;

use blocksuite_playground_doc::read::PageSnapshot;
use ui::SharedString;

use crate::i18n::{Key, Locale};

use super::{
    KeyboardToolbarAction, KeyboardToolbarDateKind, KeyboardToolbarPanel, SlashCommand,
    SurfaceRefFrameOrder, registered_surface_refs, slash_item_const, surface_ref_key,
};

/// Whether the current native Page editor registers and supports creating `flavour`.
/// Mirrors `std.store.schema.flavourSchemaMap.has(flavour)` in `0.27.5` `config.ts`.
pub const fn is_flavour_supported(flavour: &str) -> bool {
    matches!(
        flavour.as_bytes(),
        b"affine:paragraph"
            | b"affine:list"
            | b"affine:code"
            | b"affine:divider"
            | b"affine:latex"
            | b"affine:table"
            | b"affine:callout"
            | b"affine:embed-linked-doc"
            | b"affine:image"
            | b"affine:bookmark"
            | b"affine:attachment"
            | b"affine:database"
            | b"affine:embed-iframe"
            | b"affine:embed-youtube"
            | b"affine:embed-github"
            | b"affine:embed-figma"
            | b"affine:embed-loom"
            | b"affine:surface-ref"
    )
}

/// The name of a toolbar item: a catalog text, or a brand name that every language shows as is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolName {
    Text(Key),
    Brand(&'static str),
}

impl ToolName {
    pub fn text(self, locale: Locale) -> &'static str {
        match self {
            Self::Text(key) => key.t(locale),
            Self::Brand(name) => name,
        }
    }
}

/// One action entry in the toolbar strip or a docked tool panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolbarActionSpec {
    pub id: &'static str,
    pub name: ToolName,
    /// Icon name in `ui-tokens` (empty string falls back to the label).
    pub icon: &'static str,
    pub action: KeyboardToolbarAction,
    /// Required BlockSuite flavour for `showWhen` gating (`None` = always supported).
    pub required_flavour: Option<&'static str>,
    /// Explicit `showWhen: () => false` in `0.27.5` (e.g. `Attachment` at `config.ts:482,1104`).
    pub always_hidden: bool,
}

impl ToolbarActionSpec {
    pub const fn is_visible(&self) -> bool {
        if self.always_hidden {
            return false;
        }
        match self.required_flavour {
            Some(flavour) => is_flavour_supported(flavour),
            None => true,
        }
    }

    pub const fn is_visible_for(&self, can_pick_images: bool) -> bool {
        if !self.is_visible() {
            return false;
        }
        if matches!(self.action, KeyboardToolbarAction::Image) {
            return can_pick_images;
        }
        true
    }
}

/// One entry of a toolbar strip (action button, sub-toolbar trigger, or panel trigger).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarItemSpec {
    Action(ToolbarActionSpec),
    SubToolbar {
        id: &'static str,
        name: Key,
        icon: &'static str,
        action: KeyboardToolbarAction,
    },
    ToolPanel {
        id: &'static str,
        name: Key,
        icon: &'static str,
        panel: KeyboardToolbarPanel,
        action: KeyboardToolbarAction,
    },
}

impl ToolbarItemSpec {
    pub const fn id(&self) -> &'static str {
        match self {
            Self::Action(spec) => spec.id,
            Self::SubToolbar { id, .. } | Self::ToolPanel { id, .. } => id,
        }
    }

    pub const fn name(&self) -> ToolName {
        match self {
            Self::Action(spec) => spec.name,
            Self::SubToolbar { name, .. } | Self::ToolPanel { name, .. } => ToolName::Text(*name),
        }
    }

    pub const fn icon(&self) -> &'static str {
        match self {
            Self::Action(spec) => spec.icon,
            Self::SubToolbar { icon, .. } | Self::ToolPanel { icon, .. } => icon,
        }
    }

    pub const fn action(&self) -> KeyboardToolbarAction {
        match self {
            Self::Action(spec) => spec.action,
            Self::SubToolbar { action, .. } | Self::ToolPanel { action, .. } => *action,
        }
    }

    pub const fn is_visible(&self) -> bool {
        match self {
            Self::Action(spec) => spec.is_visible(),
            Self::SubToolbar { .. } | Self::ToolPanel { .. } => true,
        }
    }

    pub const fn is_visible_for(&self, can_pick_images: bool) -> bool {
        match self {
            Self::Action(spec) => spec.is_visible_for(can_pick_images),
            Self::SubToolbar { .. } | Self::ToolPanel { .. } => true,
        }
    }
}

/// One named group inside a docked tool panel (`moreToolPanel` / `textToolPanel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolPanelGroupSpec {
    pub id: &'static str,
    pub name: Key,
    pub items: &'static [ToolbarActionSpec],
}

const fn act(
    id: &'static str,
    name: Key,
    icon: &'static str,
    action: KeyboardToolbarAction,
    required_flavour: Option<&'static str>,
) -> ToolbarActionSpec {
    ToolbarActionSpec {
        id,
        name: ToolName::Text(name),
        icon,
        action,
        required_flavour,
        always_hidden: false,
    }
}

const fn hidden_act(
    id: &'static str,
    name: Key,
    icon: &'static str,
    action: KeyboardToolbarAction,
    required_flavour: Option<&'static str>,
) -> ToolbarActionSpec {
    ToolbarActionSpec {
        id,
        name: ToolName::Text(name),
        icon,
        action,
        required_flavour,
        always_hidden: true,
    }
}

const fn brand_act(
    id: &'static str,
    name: &'static str,
    icon: &'static str,
    action: KeyboardToolbarAction,
    required_flavour: Option<&'static str>,
) -> ToolbarActionSpec {
    ToolbarActionSpec {
        id,
        name: ToolName::Brand(name),
        icon,
        action,
        required_flavour,
        always_hidden: false,
    }
}

const fn from_slash(
    slash_id: &str,
    mobile_id: &'static str,
    mobile_name: Option<Key>,
    action_override: Option<KeyboardToolbarAction>,
) -> ToolbarActionSpec {
    let item = slash_item_const(slash_id);
    ToolbarActionSpec {
        id: mobile_id,
        name: ToolName::Text(match mobile_name {
            Some(name) => name,
            None => item.title,
        }),
        icon: item.icon,
        action: match action_override {
            Some(action) => action,
            None => KeyboardToolbarAction::Slash(item.command),
        },
        required_flavour: Some(item.required_flavour),
        always_hidden: false,
    }
}

/// `textToolActionItems` (`config.ts:190-330`), derived directly from the single authoritative
/// `SLASH_ITEMS` registry (flat on mobile, no nested hover submenu).
pub const TURN_INTO_PANEL_ITEMS: [ToolbarActionSpec; 14] = [
    from_slash("text", "text", None, None),
    from_slash("h1", "h1", None, None),
    from_slash("h2", "h2", None, None),
    from_slash("h3", "h3", None, None),
    from_slash("h4", "h4", None, None),
    from_slash("h5", "h5", None, None),
    from_slash("h6", "h6", None, None),
    from_slash("code", "code_block", None, None),
    from_slash(
        "equation",
        "equation_block",
        None,
        Some(KeyboardToolbarAction::EquationBlock),
    ),
    from_slash("quote", "quote", None, None),
    from_slash("divider", "divider", None, None),
    act(
        "inline_math",
        Key::EditorKeyboardToolbarInlineEq,
        "TeXIcon",
        KeyboardToolbarAction::InlineMath,
        Some("affine:paragraph"),
    ),
    from_slash("table", "table", None, Some(KeyboardToolbarAction::Table)),
    act(
        "callout",
        Key::EditorKeyboardToolbarCallout,
        "FontIcon",
        KeyboardToolbarAction::Callout,
        Some("affine:callout"),
    ),
];

/// `listToolActionItems` (`config.ts:332-372`), derived directly from `SLASH_ITEMS`.
pub const LIST_TOOL_ACTION_ITEMS: [ToolbarActionSpec; 3] = [
    from_slash(
        "bulleted",
        "bullet",
        Some(Key::EditorKeyboardToolbarBulleted),
        None,
    ),
    from_slash(
        "numbered",
        "numbered",
        Some(Key::EditorKeyboardToolbarNumbered),
        None,
    ),
    from_slash("todo", "todo", Some(Key::EditorKeyboardToolbarTodo), None),
];

const PAGE_TOOL_ITEMS: [ToolbarActionSpec; 2] = [
    ToolbarActionSpec {
        icon: "NewPageIcon",
        ..from_slash(
            "new_doc",
            "new_page",
            Some(Key::EditorKeyboardToolbarNewPage),
            None,
        )
    },
    from_slash(
        "linked_doc",
        "linked_page",
        Some(Key::EditorKeyboardToolbarLinkedPage),
        None,
    ),
];

const CONTENT_MEDIA_ITEMS: [ToolbarActionSpec; 4] = [
    act(
        "image",
        Key::EditorKeyboardToolbarImage,
        "ImageIcon",
        KeyboardToolbarAction::Image,
        Some("affine:image"),
    ),
    act(
        "bookmark",
        Key::EditorKeyboardToolbarLink,
        "LinkIcon",
        KeyboardToolbarAction::Bookmark,
        Some("affine:bookmark"),
    ),
    act(
        "attachment",
        Key::EditorKeyboardToolbarAttachment,
        "AttachmentIcon",
        KeyboardToolbarAction::Attachment,
        Some("affine:attachment"),
    ),
    from_slash(
        "equation",
        "equation_block",
        None,
        Some(KeyboardToolbarAction::EquationBlock),
    ),
];

const EMBED_TOOL_ITEMS: [ToolbarActionSpec; 6] = [
    act(
        "embed_iframe",
        Key::EditorKeyboardToolbarEmbed,
        "EmbedIcon",
        KeyboardToolbarAction::EmbedIframe,
        Some("affine:embed-iframe"),
    ),
    brand_act(
        "embed_youtube",
        "Youtube",
        "YoutubeDuotoneIcon",
        KeyboardToolbarAction::EmbedYoutube,
        Some("affine:embed-youtube"),
    ),
    brand_act(
        "embed_github",
        "Github",
        "GithubIcon",
        KeyboardToolbarAction::EmbedGithub,
        Some("affine:embed-github"),
    ),
    brand_act(
        "embed_figma",
        "Figma",
        "FigmaDuotoneIcon",
        KeyboardToolbarAction::EmbedFigma,
        Some("affine:embed-figma"),
    ),
    brand_act(
        "embed_loom",
        "Loom",
        "LoomLogoIcon",
        KeyboardToolbarAction::EmbedLoom,
        Some("affine:embed-loom"),
    ),
    act(
        "equation_block",
        Key::EditorKeyboardToolbarEquation,
        "TeXIcon",
        KeyboardToolbarAction::EquationBlock,
        Some("affine:latex"),
    ),
];

const DOC_GROUP_FRAME_ITEMS: [ToolbarActionSpec; 0] = [];

const DATE_TOOL_ITEMS: [ToolbarActionSpec; 4] = [
    act(
        "date_today",
        Key::EditorKeyboardToolbarDateToday,
        "TodayIcon",
        KeyboardToolbarAction::Date(KeyboardToolbarDateKind::Today),
        None,
    ),
    act(
        "date_tomorrow",
        Key::EditorKeyboardToolbarDateTomorrow,
        "TomorrowIcon",
        KeyboardToolbarAction::Date(KeyboardToolbarDateKind::Tomorrow),
        None,
    ),
    act(
        "date_yesterday",
        Key::EditorKeyboardToolbarDateYesterday,
        "YesterdayIcon",
        KeyboardToolbarAction::Date(KeyboardToolbarDateKind::Yesterday),
        None,
    ),
    act(
        "date_now",
        Key::EditorKeyboardToolbarDateNow,
        "NowIcon",
        KeyboardToolbarAction::Date(KeyboardToolbarDateKind::Now),
        None,
    ),
];

const DATABASE_TOOL_ITEMS: [ToolbarActionSpec; 2] = [
    from_slash(
        "database",
        "database_table",
        Some(Key::EditorKeyboardToolbarTableView),
        Some(KeyboardToolbarAction::DatabaseTableView),
    ),
    from_slash(
        "database_kanban",
        "database_kanban",
        Some(Key::EditorKeyboardToolbarKanbanView),
        Some(KeyboardToolbarAction::DatabaseKanbanView),
    ),
];

/// All 8 groups of `moreToolPanel` in exact `config.ts:862-871` order.
pub const MORE_TOOL_PANEL_GROUPS: [ToolPanelGroupSpec; 8] = [
    ToolPanelGroupSpec {
        id: "basic",
        name: Key::EditorKeyboardToolbarGroupBasic,
        items: &TURN_INTO_PANEL_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "list",
        name: Key::EditorKeyboardToolbarGroupList,
        items: &LIST_TOOL_ACTION_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "page",
        name: Key::EditorKeyboardToolbarGroupPage,
        items: &PAGE_TOOL_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "content_media",
        name: Key::EditorKeyboardToolbarGroupContentMedia,
        items: &CONTENT_MEDIA_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "embeds",
        name: Key::EditorKeyboardToolbarGroupEmbeds,
        items: &EMBED_TOOL_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "doc_group_frame",
        name: Key::EditorKeyboardToolbarGroupDocGroupFrame,
        items: &DOC_GROUP_FRAME_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "date",
        name: Key::EditorKeyboardToolbarGroupDate,
        items: &DATE_TOOL_ITEMS,
    },
    ToolPanelGroupSpec {
        id: "database",
        name: Key::EditorKeyboardToolbarGroupDatabase,
        items: &DATABASE_TOOL_ITEMS,
    },
];

/// Geometry of every docked tool panel, from `0.27.5` `keyboardToolPanelStyles`
/// (`keyboard-toolbar/src/styles.ts`). Scroll limits and painting both read it.
pub(super) mod panel_layout {
    /// Panel container padding (`padding: 16px 4px 8px 8px`).
    pub const PAD_TOP: f32 = 16.0;
    pub const PAD_RIGHT: f32 = 4.0;
    pub const PAD_BOTTOM: f32 = 8.0;
    pub const PAD_LEFT: f32 = 8.0;
    /// Space between groups (`gap: 24px`).
    pub const GROUP_GAP: f32 = 24.0;
    /// Space between a group header and its first row (`gap: 12px`).
    pub const HEADER_GAP: f32 = 12.0;
    /// Header font size and line height (`13px` / `18px`).
    pub const HEADER_FONT: f32 = 13.0;
    pub const HEADER_HEIGHT: f32 = 18.0;
    /// `grid-template-columns: repeat(4, minmax(0, 1fr))`.
    pub const COLUMNS: usize = 4;
    pub const COLUMN_GAP: f32 = 12.0;
    pub const ROW_GAP: f32 = 12.0;
    /// Button: `16px` padding around a `32px` icon, `4px` radius.
    pub const BUTTON_HEIGHT: f32 = 64.0;
    pub const BUTTON_RADIUS: f32 = 4.0;
    pub const ICON_SIZE: f32 = 32.0;
    /// Space between the button and its label (`gap: 4px`).
    pub const LABEL_GAP: f32 = 4.0;
    /// Label font size and line height (`13px` / `18px`).
    pub const LABEL_FONT: f32 = 13.0;
    pub const LABEL_HEIGHT: f32 = 18.0;
    /// One grid item: button, gap and label.
    pub const ITEM_HEIGHT: f32 = BUTTON_HEIGHT + LABEL_GAP + LABEL_HEIGHT;
    /// Border of the panel on each side.
    const BORDER: f32 = 1.0;

    /// Inner size of the scrolling list of a `panel_w` x `panel_h` panel whose bottom
    /// padding also keeps the last row above a `safe_bottom` safe-area inset.
    pub fn list_size(panel_w: f32, panel_h: f32, safe_bottom: f32) -> (f32, f32) {
        (
            (panel_w - PAD_LEFT - PAD_RIGHT - BORDER * 2.0).max(120.0),
            (panel_h - PAD_TOP - PAD_BOTTOM - safe_bottom - BORDER * 2.0).max(80.0),
        )
    }

    /// Width of one grid column in a list `inner_w` wide.
    pub fn tile_width(inner_w: f32) -> f32 {
        ((inner_w - COLUMN_GAP * (COLUMNS as f32 - 1.0)) / COLUMNS as f32).floor()
    }

    /// Offset of grid item `index` from the top-left corner of its group's first row.
    pub fn item_offset(index: usize, tile_w: f32) -> (f32, f32) {
        let (row, col) = (index / COLUMNS, index % COLUMNS);
        (
            col as f32 * (tile_w + COLUMN_GAP),
            row as f32 * (ITEM_HEIGHT + ROW_GAP),
        )
    }

    /// Height of one group with `count` items: header, header gap and rows.
    pub fn group_height(count: usize) -> f32 {
        let rows = count.div_ceil(COLUMNS) as f32;
        HEADER_HEIGHT + HEADER_GAP + rows * ITEM_HEIGHT + (rows - 1.0).max(0.0) * ROW_GAP
    }

    /// Height of a list of non-empty groups with the given item counts.
    pub fn content_height(counts: impl IntoIterator<Item = usize>) -> f32 {
        counts
            .into_iter()
            .enumerate()
            .map(|(idx, count)| group_height(count) + if idx > 0 { GROUP_GAP } else { 0.0 })
            .sum()
    }
}

/// One grid item of a docked tool panel.
pub(super) struct ToolPanelTile<'a> {
    pub id: &'a str,
    pub name: SharedString,
    pub icon: &'static str,
    pub action: KeyboardToolbarAction,
}

impl<'a> ToolPanelTile<'a> {
    /// The tile of `spec`, named in `locale`.
    pub fn of(spec: &'a ToolbarActionSpec, locale: Locale) -> Self {
        Self {
            id: spec.id,
            name: spec.name.text(locale).into(),
            icon: spec.icon,
            action: spec.action,
        }
    }
}

/// A `Frame: <title>` or `Group: <title>` item of `Document Group&Frame`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocTargetTile {
    /// Item id (`frame_<id>` or `group_<id>`), as in the slash menu.
    pub row_id: String,
    pub name: SharedString,
    pub icon: &'static str,
    pub action: KeyboardToolbarAction,
}

impl<'a> From<&'a DocTargetTile> for ToolPanelTile<'a> {
    fn from(target: &'a DocTargetTile) -> Self {
        Self {
            id: &target.row_id,
            name: target.name.clone(),
            icon: target.icon,
            action: target.action,
        }
    }
}

/// The frames in registration order, then the first surface's groups in registration order.
pub fn document_group_frame_tiles(snapshot: &PageSnapshot, locale: Locale) -> Rc<[DocTargetTile]> {
    registered_surface_refs(snapshot, SurfaceRefFrameOrder::Registration)
        .map(|target| DocTargetTile {
            row_id: target.row_id(),
            name: target.name(locale).into(),
            icon: target.icon,
            action: KeyboardToolbarAction::Slash(SlashCommand::SurfaceRef(surface_ref_key(
                target.id,
            ))),
        })
        .collect()
}

/// The non-empty `moreToolPanel` groups with their visible items, borrowing the static
/// tables and the cached `targets` without copying them.
pub(super) fn more_tool_groups<'a>(
    targets: &'a [DocTargetTile],
    can_pick_images: bool,
    can_pick_attachments: bool,
    database_readonly: bool,
    locale: Locale,
) -> impl Iterator<
    Item = (
        ToolPanelGroupSpec,
        impl Iterator<Item = ToolPanelTile<'a>> + Clone,
    ),
> {
    MORE_TOOL_PANEL_GROUPS
        .into_iter()
        .filter(move |group| !(database_readonly && group.id == "database"))
        .map(move |group| {
            let dynamic = if group.id == "doc_group_frame" {
                targets
            } else {
                &[]
            };
            let tiles = group
                .items
                .iter()
                .filter(move |item| {
                    item.is_visible_for(can_pick_images)
                        && (item.action != KeyboardToolbarAction::Attachment
                            || can_pick_attachments)
                })
                .map(move |item| ToolPanelTile::of(item, locale))
                .chain(dynamic.iter().map(ToolPanelTile::from));
            (group, tiles)
        })
        .filter(|(_, tiles)| tiles.clone().next().is_some())
}

/// `textSubToolbarConfig.items` (`config.ts:1056-1071`).
pub const TEXT_SUB_TOOLBAR_ITEMS: [ToolbarItemSpec; 9] = [
    ToolbarItemSpec::ToolPanel {
        id: "turn_into",
        name: Key::EditorKeyboardToolbarTurnInto,
        icon: "FontIcon",
        panel: KeyboardToolbarPanel::TurnInto,
        action: KeyboardToolbarAction::ToggleTurnIntoPanel,
    },
    ToolbarItemSpec::Action(act(
        "bold",
        Key::EditorKeyboardToolbarBold,
        "BoldIcon",
        KeyboardToolbarAction::Bold,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "italic",
        Key::EditorKeyboardToolbarItalic,
        "ItalicIcon",
        KeyboardToolbarAction::Italic,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "underline",
        Key::EditorKeyboardToolbarUnderline,
        "UnderLineIcon",
        KeyboardToolbarAction::Underline,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "strike",
        Key::EditorKeyboardToolbarStrike,
        "StrikeThroughIcon",
        KeyboardToolbarAction::Strike,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "inline_code",
        Key::EditorKeyboardToolbarCode,
        "CodeIcon",
        KeyboardToolbarAction::InlineCode,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "link",
        Key::EditorKeyboardToolbarLink,
        "LinkIcon",
        KeyboardToolbarAction::Link,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "inline_math",
        Key::EditorKeyboardToolbarInlineTex,
        "TeXIcon",
        KeyboardToolbarAction::InlineMath,
        None,
    )),
    ToolbarItemSpec::ToolPanel {
        id: "highlight",
        name: Key::EditorKeyboardToolbarHighlight,
        icon: "HighLightDuotoneIcon",
        panel: KeyboardToolbarPanel::Highlight,
        action: KeyboardToolbarAction::ToggleHighlightPanel,
    },
];

/// `defaultKeyboardToolbarConfig.items` (`config.ts:1082-1225`).
pub const DEFAULT_KEYBOARD_TOOLBAR_ITEMS: [ToolbarItemSpec; 15] = [
    ToolbarItemSpec::ToolPanel {
        id: "more_panel",
        name: Key::EditorCommonMore,
        icon: "PlusIcon",
        panel: KeyboardToolbarPanel::More,
        action: KeyboardToolbarAction::ToggleMorePanel,
    },
    ToolbarItemSpec::SubToolbar {
        id: "text_style",
        name: Key::EditorKeyboardToolbarTextStyle,
        icon: "TextIcon",
        action: KeyboardToolbarAction::OpenTextSubToolbar,
    },
    ToolbarItemSpec::Action(act(
        "image",
        Key::EditorKeyboardToolbarImage,
        "ImageIcon",
        KeyboardToolbarAction::Image,
        Some("affine:image"),
    )),
    ToolbarItemSpec::Action(hidden_act(
        "attachment",
        Key::EditorKeyboardToolbarAttachment,
        "AttachmentIcon",
        KeyboardToolbarAction::Attachment,
        Some("affine:attachment"),
    )),
    ToolbarItemSpec::Action(act(
        "undo",
        Key::EditorKeyboardToolbarUndo,
        "UndoIcon",
        KeyboardToolbarAction::Undo,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "redo",
        Key::EditorKeyboardToolbarRedo,
        "RedoIcon",
        KeyboardToolbarAction::Redo,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "indent",
        Key::EditorKeyboardToolbarIndent,
        "RightTabIcon",
        KeyboardToolbarAction::Indent,
        None,
    )),
    ToolbarItemSpec::Action(LIST_TOOL_ACTION_ITEMS[0]),
    ToolbarItemSpec::Action(LIST_TOOL_ACTION_ITEMS[1]),
    ToolbarItemSpec::Action(LIST_TOOL_ACTION_ITEMS[2]),
    ToolbarItemSpec::Action(from_slash("divider", "divider", None, None)),
    ToolbarItemSpec::Action(act(
        "outdent",
        Key::EditorKeyboardToolbarOutdent,
        "CollapseTabIcon",
        KeyboardToolbarAction::Outdent,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "copy",
        Key::EditorCommonCopy,
        "CopyIcon",
        KeyboardToolbarAction::Copy,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "duplicate",
        Key::EditorCommonDuplicate,
        "DuplicateIcon",
        KeyboardToolbarAction::Duplicate,
        None,
    )),
    ToolbarItemSpec::Action(act(
        "delete",
        Key::EditorCommonDelete,
        "DeleteIcon",
        KeyboardToolbarAction::Delete,
        None,
    )),
];

#[cfg(test)]
mod icon_tests {
    use ui_tokens::icons::{DATABASE_KANBAN_VIEW, DATABASE_TABLE_VIEW, TABLE, TEX, icon_by_name};

    use super::*;

    #[test]
    fn keyboard_tools_use_table_and_kanban_icons() {
        let tools = MORE_TOOL_PANEL_GROUPS.iter().flat_map(|group| group.items);
        for (id, icon) in [
            ("table", TABLE),
            ("database_table", DATABASE_TABLE_VIEW),
            ("database_kanban", DATABASE_KANBAN_VIEW),
        ] {
            let tool = tools.clone().find(|tool| tool.id == id).unwrap();
            assert_eq!(icon_by_name(tool.icon), Some(&icon), "{id}");
        }
    }

    #[test]
    fn insert_panel_math_uses_tex_and_fits_panel_height() {
        let eq = TURN_INTO_PANEL_ITEMS
            .iter()
            .find(|item| item.id == "equation_block")
            .expect("equation_block item");
        let inline_math = TURN_INTO_PANEL_ITEMS
            .iter()
            .find(|item| item.id == "inline_math")
            .expect("inline_math item");
        assert_eq!(eq.icon, TEX.name);
        assert_eq!(inline_math.icon, TEX.name);
        assert_eq!(
            crate::overlays::keyboard_toolbar::tool_panel_height(844.0, crate::TOPBAR_HEIGHT, None),
            crate::overlays::KEYBOARD_TOOL_PANEL_HEIGHT,
            "unknown keyboard height must fall back to 330px on portrait 844px viewport"
        );
        assert_eq!(
            crate::overlays::keyboard_toolbar::tool_panel_height(
                844.0,
                crate::TOPBAR_HEIGHT,
                Some(290.0)
            ),
            290.0,
            "panel height must match last known keyboard height when it fits"
        );
        assert_eq!(
            crate::overlays::keyboard_toolbar::tool_panel_height(390.0, crate::TOPBAR_HEIGHT, None),
            269.0,
            "narrow landscape 390px viewport must clamp panel height below topbar + toolbar"
        );
        let (_, list_h) = panel_layout::list_size(390.0, 344.0, 0.0);
        let rows_for_3 = TURN_INTO_PANEL_ITEMS
            .len()
            .min(12)
            .div_ceil(panel_layout::COLUMNS);
        assert_eq!(rows_for_3, 3);
        let row3_bottom = panel_layout::HEADER_HEIGHT
            + panel_layout::HEADER_GAP
            + 2.0 * (panel_layout::ITEM_HEIGHT + panel_layout::ROW_GAP)
            + panel_layout::ITEM_HEIGHT;
        assert!(
            row3_bottom <= list_h,
            "Row 3 button+label bottom ({row3_bottom}px) must fit inside 344px list height ({list_h}px)"
        );
    }
}
