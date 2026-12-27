//! Static item tables for the mobile keyboard toolbar and docked tool panels.

use crate::i18n::Key;

use super::{
    KeyboardToolbarAction, KeyboardToolbarDateKind, KeyboardToolbarPanel, ToolPanelGroupSpec,
    ToolbarActionSpec, ToolbarItemSpec, act, brand_act, from_slash, hidden_act,
};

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
const LIST_TOOL_ACTION_ITEMS: [ToolbarActionSpec; 3] = [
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
