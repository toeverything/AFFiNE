//! Single authoritative registry of editor Slash `/` commands (`SLASH_ITEMS`),
//! shared by desktop Slash menu, desktop `FormatToolbar` `Turn into`, and mobile `KeyboardToolbar`.

use blocksuite_playground_doc::{
    read::TextAlign as BlockAlign,
    schema::{ListType, ParagraphType},
};

use ui_tokens::icons;

use super::{
    HostAction, KeyboardToolbarDateKind, SlashCommand, SlashContext, SlashEmbedKind,
    SlashSurfaceRef, format_slash_date,
};

/// One entry of the single authoritative editor block command registry
/// (shared by desktop Slash menu, desktop `FormatToolbar` `Turn into`, and mobile `KeyboardToolbar`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlashItem {
    /// Stable id, the last segment of the row's snapshot id.
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub group: &'static str,
    /// Name of the generated icon in `ui-tokens`.
    pub icon: &'static str,
    /// Lowercase search words matched by prefix/subsequence, besides the title.
    pub keywords: &'static [&'static str],
    pub command: SlashCommand,
    /// Required BlockSuite flavour for schema gating.
    pub required_flavour: &'static str,
    /// Optional desktop Slash submenu id when unfiltered (e.g. `"other_headings"` for H4–H6).
    pub submenu: Option<&'static str>,
}

const fn slash_item(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    group: &'static str,
    icon: &'static str,
    keywords: &'static [&'static str],
    command: SlashCommand,
    required_flavour: &'static str,
    submenu: Option<&'static str>,
) -> SlashItem {
    SlashItem {
        id,
        title,
        description,
        group,
        icon,
        keywords,
        command,
        required_flavour,
        submenu,
    }
}

/// Submenu id grouping `Heading 4..6` inside the unfiltered desktop Slash menu.
pub const OTHER_HEADINGS_SUBMENU_ID: &str = "other_headings";

/// Every block command in the single authoritative registry, in BlockSuite menu order;
/// items of one group are adjacent (`Basic`, `List`, `Align`, `Style`, `Page`,
/// `Content & Media`, `Edgeless Element`, `Date`, `Database`, `Actions`).
/// When unfiltered on desktop, `H4–H6` collapse into `Other Headings ▸`; when filtering,
/// every heading matches flatly.
pub const SLASH_ITEMS: [SlashItem; 49] = [
    // 0_Basic
    slash_item(
        "text",
        "Text",
        "Start typing with plain text.",
        "Basic",
        "TextIcon",
        &["plain"],
        SlashCommand::Paragraph(ParagraphType::Text),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h1",
        "Heading 1",
        "Headings in the largest font.",
        "Basic",
        "Heading1Icon",
        &["h1", "heading1", "title"],
        SlashCommand::Paragraph(ParagraphType::H1),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h2",
        "Heading 2",
        "Headings in the 2nd font size.",
        "Basic",
        "Heading2Icon",
        &["h2", "heading2"],
        SlashCommand::Paragraph(ParagraphType::H2),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h3",
        "Heading 3",
        "Headings in the 3rd font size.",
        "Basic",
        "Heading3Icon",
        &["h3", "heading3"],
        SlashCommand::Paragraph(ParagraphType::H3),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h4",
        "Heading 4",
        "Headings in the 4th font size.",
        "Basic",
        "Heading4Icon",
        &["h4", "heading4"],
        SlashCommand::Paragraph(ParagraphType::H4),
        "affine:paragraph",
        Some(OTHER_HEADINGS_SUBMENU_ID),
    ),
    slash_item(
        "h5",
        "Heading 5",
        "Headings in the 5th font size.",
        "Basic",
        "Heading5Icon",
        &["h5", "heading5"],
        SlashCommand::Paragraph(ParagraphType::H5),
        "affine:paragraph",
        Some(OTHER_HEADINGS_SUBMENU_ID),
    ),
    slash_item(
        "h6",
        "Heading 6",
        "Headings in the 6th font size.",
        "Basic",
        "Heading6Icon",
        &["h6", "heading6"],
        SlashCommand::Paragraph(ParagraphType::H6),
        "affine:paragraph",
        Some(OTHER_HEADINGS_SUBMENU_ID),
    ),
    slash_item(
        "code",
        "Code Block",
        "Code snippet with formatting.",
        "Basic",
        "CodeBlockIcon",
        &["snippet", "pre"],
        SlashCommand::Code,
        "affine:code",
        None,
    ),
    slash_item(
        "quote",
        "Quote",
        "Add a blockquote for emphasis.",
        "Basic",
        "QuoteIcon",
        &["blockquote"],
        SlashCommand::Paragraph(ParagraphType::Quote),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "divider",
        "Divider",
        "Visually separate content.",
        "Basic",
        "DividerIcon",
        &["hr", "line", "separator"],
        SlashCommand::Divider,
        "affine:divider",
        None,
    ),
    slash_item(
        "inline_equation",
        "Inline equation",
        "Create a inline equation.",
        "Basic",
        "TeXIcon",
        &["math", "tex", "latex", "formula", "$$"],
        SlashCommand::InlineEquation,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "callout",
        "Callout",
        "Let your words stand out.",
        "Basic",
        icons::FONT.name,
        &["callout", "note", "info", "tip"],
        SlashCommand::Callout,
        "affine:callout",
        None,
    ),
    // 1_List
    slash_item(
        "bulleted",
        "Bulleted List",
        "Create a bulleted list.",
        "List",
        "BulletedListIcon",
        &["ul", "unordered"],
        SlashCommand::List(ListType::Bulleted),
        "affine:list",
        None,
    ),
    slash_item(
        "numbered",
        "Numbered List",
        "Create a numbered list.",
        "List",
        "NumberedListIcon",
        &["ol", "ordered"],
        SlashCommand::List(ListType::Numbered),
        "affine:list",
        None,
    ),
    slash_item(
        "todo",
        "To-do List",
        "Add tasks to a to-do list.",
        "List",
        "CheckBoxCheckLinearIcon",
        &["todo", "task", "checkbox"],
        SlashCommand::List(ListType::Todo),
        "affine:list",
        None,
    ),
    // 2_Align
    slash_item(
        "align_left",
        "Align Left",
        "Align block text to the left.",
        "Align",
        icons::TEXT_ALIGN_LEFT.name,
        &["align", "left"],
        SlashCommand::Align(BlockAlign::Left),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "align_center",
        "Align Center",
        "Center align block text.",
        "Align",
        icons::TEXT_ALIGN_CENTER.name,
        &["align", "center", "middle"],
        SlashCommand::Align(BlockAlign::Center),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "align_right",
        "Align Right",
        "Align block text to the right.",
        "Align",
        icons::TEXT_ALIGN_RIGHT.name,
        &["align", "right"],
        SlashCommand::Align(BlockAlign::Right),
        "affine:paragraph",
        None,
    ),
    // 2_Style
    slash_item(
        "style_bold",
        "Bold",
        "Make text bold.",
        "Style",
        "BoldIcon",
        &["bold", "strong", "style"],
        SlashCommand::Style("bold"),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "style_italic",
        "Italic",
        "Italicize text.",
        "Style",
        "ItalicIcon",
        &["italic", "em", "style"],
        SlashCommand::Style("italic"),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "style_underline",
        "Underline",
        "Underline text.",
        "Style",
        "UnderLineIcon",
        &["underline", "style"],
        SlashCommand::Style("underline"),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "style_strike",
        "Strikethrough",
        "Strike through text.",
        "Style",
        "StrikeThroughIcon",
        &["strike", "strikethrough", "style"],
        SlashCommand::Style("strike"),
        "affine:paragraph",
        None,
    ),
    // 3_Page
    slash_item(
        "new_doc",
        "New Doc",
        "Start a new document.",
        "Page",
        icons::PLUS.name,
        &["subpage", "newdoc", "page"],
        SlashCommand::NewDoc,
        "affine:embed-linked-doc",
        None,
    ),
    slash_item(
        "linked_doc",
        "Linked Doc",
        "Link to another document.",
        "Page",
        "LinkedPageIcon",
        &["linkedpage", "at", "mention", "doc", "duallink"],
        SlashCommand::LinkedDoc,
        "affine:embed-linked-doc",
        None,
    ),
    // 4_Content & Media
    slash_item(
        "table",
        "Table",
        "Create a simple table.",
        "Content & Media",
        icons::TABLE.name,
        &["grid", "rows", "columns"],
        SlashCommand::Table,
        "affine:table",
        None,
    ),
    slash_item(
        "image",
        "Image",
        "Insert an image.",
        "Content & Media",
        "ImageIcon",
        &["photo", "picture", "img"],
        SlashCommand::Image,
        "affine:image",
        None,
    ),
    slash_item(
        "link",
        "Link",
        "Add a bookmark for reference.",
        "Content & Media",
        "LinkIcon",
        &["bookmark", "url", "embed"],
        SlashCommand::Bookmark,
        "affine:bookmark",
        None,
    ),
    slash_item(
        "attachment",
        "Attachment",
        "Attach a file to document.",
        "Content & Media",
        icons::FILE.name,
        &["file", "upload"],
        SlashCommand::Attachment,
        "affine:attachment",
        None,
    ),
    slash_item(
        "pdf",
        "PDF",
        "Upload a PDF to document.",
        "Content & Media",
        icons::EXPORT_TO_PDF.name,
        &["pdf", "document", "file"],
        SlashCommand::Pdf,
        "affine:attachment",
        None,
    ),
    slash_item(
        "embed_iframe",
        "Embed",
        "Embed a web page via URL.",
        "Content & Media",
        icons::EMBED.name,
        &["embed", "iframe", "web"],
        SlashCommand::Embed(SlashEmbedKind::Iframe),
        "affine:embed-iframe",
        None,
    ),
    slash_item(
        "embed_youtube",
        "YouTube",
        "Embed a YouTube video.",
        "Content & Media",
        icons::YOUTUBE_DUOTONE.name,
        &["youtube", "video", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Youtube),
        "affine:embed-youtube",
        None,
    ),
    slash_item(
        "embed_github",
        "GitHub",
        "Embed a GitHub issue or pull request.",
        "Content & Media",
        icons::GITHUB_DUOTONE.name,
        &["github", "repo", "pr", "issue", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Github),
        "affine:embed-github",
        None,
    ),
    slash_item(
        "embed_figma",
        "Figma",
        "Embed a Figma design.",
        "Content & Media",
        icons::FIGMA_DUOTONE.name,
        &["figma", "design", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Figma),
        "affine:embed-figma",
        None,
    ),
    slash_item(
        "embed_loom",
        "Loom",
        "Embed a Loom recording.",
        "Content & Media",
        icons::LOOM_LOGO_DUOTONE.name,
        &["loom", "video", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Loom),
        "affine:embed-loom",
        None,
    ),
    slash_item(
        "equation",
        "Equation",
        "Create a equation block.",
        "Content & Media",
        "TeXIcon",
        &["math", "latex", "formula", "tex"],
        SlashCommand::Equation,
        "affine:latex",
        None,
    ),
    // 5_Edgeless Element
    slash_item(
        "edgeless_frame",
        "Frame",
        "Insert a blank frame",
        "Edgeless Element",
        "FrameIcon",
        &["frame", "surface", "edgeless"],
        SlashCommand::EdgelessFrame,
        "affine:surface-ref",
        None,
    ),
    slash_item(
        "edgeless_mindmap",
        "Mind Map",
        "Insert a mind map",
        "Edgeless Element",
        "MindmapIcon",
        &["mindmap", "mind", "map", "edgeless"],
        SlashCommand::EdgelessMindMap,
        "affine:surface-ref",
        None,
    ),
    // 6_Date
    slash_item(
        "date_today",
        "Today",
        "Insert today's date.",
        "Date",
        "TodayIcon",
        &["date", "today"],
        SlashCommand::Date(KeyboardToolbarDateKind::Today),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "date_tomorrow",
        "Tomorrow",
        "Insert tomorrow's date.",
        "Date",
        "TomorrowIcon",
        &["date", "tomorrow"],
        SlashCommand::Date(KeyboardToolbarDateKind::Tomorrow),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "date_yesterday",
        "Yesterday",
        "Insert yesterday's date.",
        "Date",
        "YesterdayIcon",
        &["date", "yesterday"],
        SlashCommand::Date(KeyboardToolbarDateKind::Yesterday),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "date_now",
        "Now",
        "Insert the current date and time.",
        "Date",
        "NowIcon",
        &["date", "now", "time"],
        SlashCommand::Date(KeyboardToolbarDateKind::Now),
        "affine:paragraph",
        None,
    ),
    // 7_Database
    slash_item(
        "database",
        "Table View",
        "Display items in a table format.",
        "Database",
        icons::DATABASE_TABLE_VIEW.name,
        &["database", "table view", "db"],
        SlashCommand::Database,
        "affine:database",
        None,
    ),
    slash_item(
        "database_calendar",
        "Calendar View",
        "Display items by date in a calendar.",
        "Database",
        icons::TODAY.name,
        &["database", "calendar", "db"],
        SlashCommand::DatabaseCalendar,
        "affine:database",
        None,
    ),
    slash_item(
        "database_kanban",
        "Kanban View",
        "Visualize data in a dashboard.",
        "Database",
        icons::DATABASE_KANBAN_VIEW.name,
        &["database", "kanban", "board", "db"],
        SlashCommand::DatabaseKanban,
        "affine:database",
        None,
    ),
    // 8_Actions
    slash_item(
        "action_move_up",
        "Move Up",
        "Shift this line up.",
        "Actions",
        "ArrowUpBigIcon",
        &["move", "up", "reorder"],
        SlashCommand::MoveUp,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_move_down",
        "Move Down",
        "Shift this line down.",
        "Actions",
        "ArrowDownBigIcon",
        &["move", "down", "reorder"],
        SlashCommand::MoveDown,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_copy",
        "Copy",
        "Copy this line to clipboard.",
        "Actions",
        "CopyIcon",
        &["copy"],
        SlashCommand::Copy,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_duplicate",
        "Duplicate",
        "Create a duplicate of this line.",
        "Actions",
        icons::DUAL_LINK.name,
        &["duplicate", "clone"],
        SlashCommand::Duplicate,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_delete",
        "Delete",
        "Remove this line permanently.",
        "Actions",
        "DeleteIcon",
        &["delete", "remove"],
        SlashCommand::Delete,
        "affine:paragraph",
        None,
    ),
];

const fn str_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Const lookup of a built-in command in [`SLASH_ITEMS`] by its stable `id`.
/// Used by mobile `KeyboardToolbar` and desktop `FormatToolbar` to reuse the single registry.
pub const fn slash_item_const(id: &str) -> SlashItem {
    let mut i = 0;
    while i < SLASH_ITEMS.len() {
        if str_eq(SLASH_ITEMS[i].id, id) {
            return SLASH_ITEMS[i];
        }
        i += 1;
    }
    panic!("unknown slash_item_const id")
}

/// Block conversion commands offered by desktop `FormatToolbar`'s `Turn into ▾` dropdown,
/// derived from the single authoritative [`SLASH_ITEMS`] registry.
pub const FORMAT_TURN_INTO_IDS: [&str; 14] = [
    "text", "h1", "h2", "h3", "h4", "h5", "h6", "bulleted", "numbered", "todo", "code", "equation",
    "quote", "callout",
];

/// Look up a built-in slash item by its stable `id` (shared by `KeyboardToolbar`).
pub fn slash_item_by_id(id: &str) -> Option<&'static SlashItem> {
    SLASH_ITEMS.iter().find(|item| item.id == id)
}

/// One top-level entry in the desktop Slash menu: an executable item, a submenu trigger, or
/// an existing frame or group of the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlashEntry {
    Item(&'static SlashItem),
    Submenu {
        id: &'static str,
        title: &'static str,
        description: &'static str,
        group: &'static str,
        icon: &'static str,
    },
    SurfaceRef(SlashSurfaceRef),
    Host(HostAction),
}

impl SlashEntry {
    pub fn id(&self) -> &str {
        match self {
            Self::Item(item) => item.id,
            Self::Submenu { id, .. } => id,
            Self::SurfaceRef(target) => &target.row_id,
            Self::Host(action) => action.id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Item(item) => item.title,
            Self::Submenu { title, .. } => title,
            Self::SurfaceRef(target) => &target.title,
            Self::Host(action) => action.label,
        }
    }

    /// The subtitle; empty for a frame or a group. A `Date` item shows its date when
    /// `context` has a calendar clock (`0.27.5` `formatDate` / `formatTime`).
    pub fn description(&self, context: &SlashContext) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Item(item) => match (item.command, context.calendar_now) {
                (SlashCommand::Date(kind), Some((utc_ms, offset))) => {
                    format_slash_date(utc_ms, offset, kind).into()
                }
                _ => item.description.into(),
            },
            Self::Submenu { description, .. } => (*description).into(),
            Self::SurfaceRef(_) => "".into(),
            Self::Host(action) => action.description.into(),
        }
    }

    pub fn group(&self) -> &'static str {
        match self {
            Self::Item(item) => item.group,
            Self::Submenu { group, .. } => group,
            Self::SurfaceRef(_) => "Edgeless Element",
            Self::Host(action) => action.group,
        }
    }

    pub fn icon(&self) -> &'static str {
        match self {
            Self::Item(item) => item.icon,
            Self::Submenu { icon, .. } => icon,
            Self::SurfaceRef(target) => target.icon,
            Self::Host(action) => action.icon,
        }
    }

    /// The command the entry runs; `None` for a submenu trigger.
    pub fn command(&self) -> Option<SlashCommand> {
        match self {
            Self::Item(item) => Some(item.command),
            Self::Submenu { .. } => None,
            Self::SurfaceRef(target) => Some(target.command()),
            Self::Host(action) => Some(SlashCommand::Host(action.key())),
        }
    }
}

/// Items belonging to a collapsed desktop Slash submenu (e.g. `H4–H6` for `"other_headings"`).
pub fn slash_submenu_items(submenu_id: &str) -> Vec<&'static SlashItem> {
    SLASH_ITEMS
        .iter()
        .filter(|item| item.submenu == Some(submenu_id))
        .collect()
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn slash_commands_use_the_registered_block_and_alignment_icons() {
        for (id, icon) in [
            ("table", icons::TABLE),
            ("database", icons::DATABASE_TABLE_VIEW),
            ("database_calendar", icons::TODAY),
            ("database_kanban", icons::DATABASE_KANBAN_VIEW),
            ("align_left", icons::TEXT_ALIGN_LEFT),
            ("align_center", icons::TEXT_ALIGN_CENTER),
            ("align_right", icons::TEXT_ALIGN_RIGHT),
            ("callout", icons::FONT),
            ("attachment", icons::FILE),
            ("pdf", icons::EXPORT_TO_PDF),
            ("embed_iframe", icons::EMBED),
            ("embed_youtube", icons::YOUTUBE_DUOTONE),
            ("embed_github", icons::GITHUB_DUOTONE),
            ("embed_figma", icons::FIGMA_DUOTONE),
            ("embed_loom", icons::LOOM_LOGO_DUOTONE),
        ] {
            let item = slash_item_by_id(id).unwrap();
            assert_eq!(icons::icon_by_name(item.icon), Some(&icon), "{id}");
        }
    }
}
