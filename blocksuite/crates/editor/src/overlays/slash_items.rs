//! Single authoritative registry of editor Slash `/` commands (`SLASH_ITEMS`),
//! shared by desktop Slash menu, desktop `FormatToolbar` `Turn into`, and mobile `KeyboardToolbar`.

use blocksuite_playground_doc::{
    read::TextAlign as BlockAlign,
    schema::{ListType, ParagraphType},
};

use ui_tokens::icons;

use crate::i18n::{Key, Locale};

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
    /// The shown title; the menu filter matches it in the shown locale.
    pub title: Key,
    pub description: Option<Key>,
    /// Stable group id; [`slash_group_title`] gives the shown group header.
    pub group: &'static str,
    /// Name of the generated icon in `ui-tokens`.
    pub icon: &'static str,
    /// Search aliases matched by subsequence alongside the title.
    pub keywords: &'static [&'static str],
    pub command: SlashCommand,
    /// Required BlockSuite flavour for schema gating.
    pub required_flavour: &'static str,
    /// Optional desktop Slash submenu id when unfiltered (e.g. `"other_headings"` for H4–H6).
    pub submenu: Option<&'static str>,
}

const fn slash_item(
    id: &'static str,
    title: Key,
    description: Option<Key>,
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
        Key::EditorSlashMenuText,
        Some(Key::EditorSlashMenuTextDescription),
        "Basic",
        "TextIcon",
        &[],
        SlashCommand::Paragraph(ParagraphType::Text),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h1",
        Key::EditorSlashMenuHeading1,
        Some(Key::EditorSlashMenuHeading1Description),
        "Basic",
        "Heading1Icon",
        &["h1", "heading1", "title"],
        SlashCommand::Paragraph(ParagraphType::H1),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h2",
        Key::EditorSlashMenuHeading2,
        Some(Key::EditorSlashMenuHeading2Description),
        "Basic",
        "Heading2Icon",
        &["h2", "heading2"],
        SlashCommand::Paragraph(ParagraphType::H2),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h3",
        Key::EditorSlashMenuHeading3,
        Some(Key::EditorSlashMenuHeading3Description),
        "Basic",
        "Heading3Icon",
        &["h3", "heading3"],
        SlashCommand::Paragraph(ParagraphType::H3),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "h4",
        Key::EditorSlashMenuHeading4,
        Some(Key::EditorSlashMenuHeading4Description),
        "Basic",
        "Heading4Icon",
        &["h4", "heading4"],
        SlashCommand::Paragraph(ParagraphType::H4),
        "affine:paragraph",
        Some(OTHER_HEADINGS_SUBMENU_ID),
    ),
    slash_item(
        "h5",
        Key::EditorSlashMenuHeading5,
        Some(Key::EditorSlashMenuHeading5Description),
        "Basic",
        "Heading5Icon",
        &["h5", "heading5"],
        SlashCommand::Paragraph(ParagraphType::H5),
        "affine:paragraph",
        Some(OTHER_HEADINGS_SUBMENU_ID),
    ),
    slash_item(
        "h6",
        Key::EditorSlashMenuHeading6,
        Some(Key::EditorSlashMenuHeading6Description),
        "Basic",
        "Heading6Icon",
        &["h6", "heading6"],
        SlashCommand::Paragraph(ParagraphType::H6),
        "affine:paragraph",
        Some(OTHER_HEADINGS_SUBMENU_ID),
    ),
    slash_item(
        "code",
        Key::EditorSlashMenuCodeBlock,
        Some(Key::EditorSlashMenuCodeBlockDescription),
        "Basic",
        "CodeBlockIcon",
        &["snippet", "pre"],
        SlashCommand::Code,
        "affine:code",
        None,
    ),
    slash_item(
        "quote",
        Key::EditorSlashMenuQuote,
        Some(Key::EditorSlashMenuQuoteDescription),
        "Basic",
        "QuoteIcon",
        &["blockquote"],
        SlashCommand::Paragraph(ParagraphType::Quote),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "divider",
        Key::EditorSlashMenuDivider,
        Some(Key::EditorSlashMenuDividerDescription),
        "Basic",
        "DividerIcon",
        &["hr", "line", "separator"],
        SlashCommand::Divider,
        "affine:divider",
        None,
    ),
    slash_item(
        "inline_equation",
        Key::EditorSlashMenuInlineEquation,
        Some(Key::EditorSlashMenuInlineEquationDescription),
        "Basic",
        "TeXIcon",
        &[
            "math",
            "tex",
            "latex",
            "formula",
            "$$",
            "inlineMath, inlineEquation",
            "inlineLatex",
        ],
        SlashCommand::InlineEquation,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "callout",
        Key::EditorSlashMenuCallout,
        Some(Key::EditorSlashMenuCalloutDescription),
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
        Key::EditorSlashMenuBulletedList,
        Some(Key::EditorSlashMenuBulletedListDescription),
        "List",
        "BulletedListIcon",
        &["ul"],
        SlashCommand::List(ListType::Bulleted),
        "affine:list",
        None,
    ),
    slash_item(
        "numbered",
        Key::EditorSlashMenuNumberedList,
        Some(Key::EditorSlashMenuNumberedListDescription),
        "List",
        "NumberedListIcon",
        &["ol", "ordered"],
        SlashCommand::List(ListType::Numbered),
        "affine:list",
        None,
    ),
    slash_item(
        "todo",
        Key::EditorSlashMenuToDoList,
        Some(Key::EditorSlashMenuToDoListDescription),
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
        Key::EditorCommonAlignLeft,
        None,
        "Align",
        icons::TEXT_ALIGN_LEFT.name,
        &["align", "left"],
        SlashCommand::Align(BlockAlign::Left),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "align_center",
        Key::EditorCommonAlignCenter,
        None,
        "Align",
        icons::TEXT_ALIGN_CENTER.name,
        &["align", "center", "middle"],
        SlashCommand::Align(BlockAlign::Center),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "align_right",
        Key::EditorCommonAlignRight,
        None,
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
        Key::EditorCommonBold,
        None,
        "Style",
        "BoldIcon",
        &["bold", "strong", "style"],
        SlashCommand::Style("bold"),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "style_italic",
        Key::EditorCommonItalic,
        None,
        "Style",
        "ItalicIcon",
        &["italic", "em", "style"],
        SlashCommand::Style("italic"),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "style_underline",
        Key::EditorCommonUnderline,
        None,
        "Style",
        "UnderLineIcon",
        &["underline", "style"],
        SlashCommand::Style("underline"),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "style_strike",
        Key::EditorCommonStrikethrough,
        None,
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
        Key::EditorSlashMenuNewDoc,
        Some(Key::EditorSlashMenuNewDocDescription),
        "Page",
        icons::PLUS.name,
        &["subpage", "newdoc", "page"],
        SlashCommand::NewDoc,
        "affine:embed-linked-doc",
        None,
    ),
    slash_item(
        "linked_doc",
        Key::EditorSlashMenuLinkedDoc,
        Some(Key::EditorSlashMenuLinkedDocDescription),
        "Page",
        "LinkedPageIcon",
        &["linkedpage", "at", "mention", "doc", "dual link"],
        SlashCommand::LinkedDoc,
        "affine:embed-linked-doc",
        None,
    ),
    // 4_Content & Media
    slash_item(
        "table",
        Key::EditorSlashMenuTable,
        Some(Key::EditorSlashMenuTableDescription),
        "Content & Media",
        icons::TABLE.name,
        &["grid", "rows", "columns"],
        SlashCommand::Table,
        "affine:table",
        None,
    ),
    slash_item(
        "image",
        Key::EditorSlashMenuImage,
        Some(Key::EditorSlashMenuImageDescription),
        "Content & Media",
        "ImageIcon",
        &["photo", "picture", "img"],
        SlashCommand::Image,
        "affine:image",
        None,
    ),
    slash_item(
        "link",
        Key::EditorCommonLink,
        Some(Key::EditorSlashMenuLinkDescription),
        "Content & Media",
        "LinkIcon",
        &["bookmark", "url", "embed"],
        SlashCommand::Bookmark,
        "affine:bookmark",
        None,
    ),
    slash_item(
        "attachment",
        Key::EditorSlashMenuAttachment,
        Some(Key::EditorSlashMenuAttachmentDescription),
        "Content & Media",
        icons::FILE.name,
        &["file", "upload"],
        SlashCommand::Attachment,
        "affine:attachment",
        None,
    ),
    slash_item(
        "pdf",
        Key::EditorSlashMenuPdf,
        Some(Key::EditorSlashMenuPdfDescription),
        "Content & Media",
        icons::EXPORT_TO_PDF.name,
        &["pdf", "document", "file"],
        SlashCommand::Pdf,
        "affine:attachment",
        None,
    ),
    slash_item(
        "embed_iframe",
        Key::EditorSlashMenuEmbed,
        Some(Key::EditorSlashMenuEmbedDescription),
        "Content & Media",
        icons::EMBED.name,
        &["embed", "iframe", "web"],
        SlashCommand::Embed(SlashEmbedKind::Iframe),
        "affine:embed-iframe",
        None,
    ),
    slash_item(
        "embed_youtube",
        Key::EditorSlashMenuYoutube,
        Some(Key::EditorSlashMenuYoutubeDescription),
        "Content & Media",
        icons::YOUTUBE_DUOTONE.name,
        &["youtube", "video", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Youtube),
        "affine:embed-youtube",
        None,
    ),
    slash_item(
        "embed_github",
        Key::EditorSlashMenuGithub,
        Some(Key::EditorSlashMenuGithubDescription),
        "Content & Media",
        icons::GITHUB_DUOTONE.name,
        &["github", "repo", "pr", "issue", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Github),
        "affine:embed-github",
        None,
    ),
    slash_item(
        "embed_figma",
        Key::EditorSlashMenuFigma,
        Some(Key::EditorSlashMenuFigmaDescription),
        "Content & Media",
        icons::FIGMA_DUOTONE.name,
        &["figma", "design", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Figma),
        "affine:embed-figma",
        None,
    ),
    slash_item(
        "embed_loom",
        Key::EditorSlashMenuLoom,
        Some(Key::EditorSlashMenuLoomDescription),
        "Content & Media",
        icons::LOOM_LOGO_DUOTONE.name,
        &["loom", "video", "embed"],
        SlashCommand::Embed(SlashEmbedKind::Loom),
        "affine:embed-loom",
        None,
    ),
    slash_item(
        "equation",
        Key::EditorSlashMenuEquation,
        Some(Key::EditorSlashMenuEquationDescription),
        "Content & Media",
        "TeXIcon",
        &[
            "math",
            "latex",
            "formula",
            "tex",
            "mathBlock, equationBlock",
            "latexBlock",
        ],
        SlashCommand::Equation,
        "affine:latex",
        None,
    ),
    // 5_Edgeless Element
    slash_item(
        "edgeless_frame",
        Key::EditorSlashMenuFrame,
        Some(Key::EditorSlashMenuFrameDescription),
        "Edgeless Element",
        "FrameIcon",
        &["frame", "surface", "edgeless"],
        SlashCommand::EdgelessFrame,
        "affine:surface-ref",
        None,
    ),
    slash_item(
        "edgeless_mindmap",
        Key::EditorSlashMenuMindMap,
        Some(Key::EditorSlashMenuMindMapDescription),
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
        Key::EditorCommonToday,
        Some(Key::EditorSlashMenuTodayDescription),
        "Date",
        "TodayIcon",
        &["date", "today"],
        SlashCommand::Date(KeyboardToolbarDateKind::Today),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "date_tomorrow",
        Key::EditorCommonTomorrow,
        Some(Key::EditorSlashMenuTomorrowDescription),
        "Date",
        "TomorrowIcon",
        &["date", "tomorrow"],
        SlashCommand::Date(KeyboardToolbarDateKind::Tomorrow),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "date_yesterday",
        Key::EditorCommonYesterday,
        Some(Key::EditorSlashMenuYesterdayDescription),
        "Date",
        "YesterdayIcon",
        &["date", "yesterday"],
        SlashCommand::Date(KeyboardToolbarDateKind::Yesterday),
        "affine:paragraph",
        None,
    ),
    slash_item(
        "date_now",
        Key::EditorSlashMenuNow,
        Some(Key::EditorSlashMenuNowDescription),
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
        Key::EditorSlashMenuTableView,
        Some(Key::EditorSlashMenuTableViewDescription),
        "Database",
        icons::DATABASE_TABLE_VIEW.name,
        &["database", "table view", "db"],
        SlashCommand::Database,
        "affine:database",
        None,
    ),
    slash_item(
        "database_calendar",
        Key::EditorSlashMenuCalendarView,
        Some(Key::EditorSlashMenuCalendarViewDescription),
        "Database",
        icons::TODAY.name,
        &["database", "calendar", "db"],
        SlashCommand::DatabaseCalendar,
        "affine:database",
        None,
    ),
    slash_item(
        "database_kanban",
        Key::EditorSlashMenuKanbanView,
        Some(Key::EditorSlashMenuKanbanViewDescription),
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
        Key::EditorSlashMenuMoveUp,
        Some(Key::EditorSlashMenuMoveUpDescription),
        "Actions",
        "ArrowUpBigIcon",
        &["move", "up", "reorder"],
        SlashCommand::MoveUp,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_move_down",
        Key::EditorSlashMenuMoveDown,
        Some(Key::EditorSlashMenuMoveDownDescription),
        "Actions",
        "ArrowDownBigIcon",
        &["move", "down", "reorder"],
        SlashCommand::MoveDown,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_copy",
        Key::EditorCommonCopy,
        Some(Key::EditorSlashMenuCopyDescription),
        "Actions",
        "CopyIcon",
        &["copy"],
        SlashCommand::Copy,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_duplicate",
        Key::EditorCommonDuplicate,
        Some(Key::EditorSlashMenuDuplicateDescription),
        "Actions",
        icons::DUAL_LINK.name,
        &["duplicate", "clone"],
        SlashCommand::Duplicate,
        "affine:paragraph",
        None,
    ),
    slash_item(
        "action_delete",
        Key::EditorCommonDelete,
        Some(Key::EditorSlashMenuDeleteDescription),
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
        title: Key,
        description: Key,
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

    /// The shown title in `locale`.
    pub fn title(&self, locale: Locale) -> &str {
        match self {
            Self::Item(item) => item.title.t(locale),
            Self::Submenu { title, .. } => title.t(locale),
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
                _ => item
                    .description
                    .map_or("", |key| key.t(context.locale))
                    .into(),
            },
            Self::Submenu { description, .. } => description.t(context.locale).into(),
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

/// The shown header of the group `group` in `locale`. A host group shows its own name.
pub fn slash_group_title(group: &'static str, locale: Locale) -> &'static str {
    let key = match group {
        "Basic" => Key::EditorSlashMenuGroupBasic,
        "List" => Key::EditorSlashMenuGroupList,
        "Align" => Key::EditorSlashMenuGroupAlign,
        "Style" => Key::EditorSlashMenuGroupStyle,
        "Page" => Key::EditorSlashMenuGroupPage,
        "Content & Media" => Key::EditorSlashMenuGroupContentAndMedia,
        "Edgeless Element" => Key::EditorSlashMenuGroupEdgelessElement,
        "Date" => Key::EditorSlashMenuGroupDate,
        "Database" => Key::EditorSlashMenuGroupDatabase,
        "Actions" => Key::EditorSlashMenuGroupActions,
        _ => return group,
    };
    key.t(locale)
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

    #[test]
    fn align_and_style_items_omit_description_matching_web_0275() {
        let no_desc_ids = [
            "align_left",
            "align_center",
            "align_right",
            "style_bold",
            "style_italic",
            "style_underline",
            "style_strike",
        ];
        let ctx = SlashContext::default();
        for item in &SLASH_ITEMS {
            if no_desc_ids.contains(&item.id) {
                assert_eq!(item.description, None, "{} must omit description", item.id);
                assert_eq!(SlashEntry::Item(item).description(&ctx), "", "{}", item.id);
            } else {
                let key = item
                    .description
                    .unwrap_or_else(|| panic!("{} must keep description", item.id));
                assert!(!key.t(Locale::En).is_empty(), "{}", item.id);
                assert!(
                    !SlashEntry::Item(item).description(&ctx).is_empty(),
                    "{}",
                    item.id
                );
            }
        }
        // Actions keep their Web 0.27.5 descriptions.
        for id in [
            "action_move_up",
            "action_move_down",
            "action_copy",
            "action_duplicate",
            "action_delete",
        ] {
            let item = slash_item_by_id(id).unwrap();
            assert!(item.description.is_some(), "{id} must retain description");
        }
    }
}
