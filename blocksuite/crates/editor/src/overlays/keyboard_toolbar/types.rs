//! Action, level, panel, color, and date types for the mobile `KeyboardToolbar`.

use super::SlashCommand;
use crate::i18n::Key;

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

    pub const fn label(self) -> Key {
        match self {
            Self::Default => Key::EditorKeyboardToolbarColorDefault,
            Self::Red => Key::EditorKeyboardToolbarColorRed,
            Self::Orange => Key::EditorKeyboardToolbarColorOrange,
            Self::Yellow => Key::EditorKeyboardToolbarColorYellow,
            Self::Green => Key::EditorKeyboardToolbarColorGreen,
            Self::Teal => Key::EditorKeyboardToolbarColorTeal,
            Self::Blue => Key::EditorKeyboardToolbarColorBlue,
            Self::Purple => Key::EditorKeyboardToolbarColorPurple,
            Self::Grey => Key::EditorKeyboardToolbarColorGrey,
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

    pub const fn label(self) -> Key {
        match self {
            Self::Today => Key::EditorKeyboardToolbarDateToday,
            Self::Tomorrow => Key::EditorKeyboardToolbarDateTomorrow,
            Self::Yesterday => Key::EditorKeyboardToolbarDateYesterday,
            Self::Now => Key::EditorKeyboardToolbarDateNow,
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

    /// Whether this action is valid when the document title (`affine:page`) has focus.
    pub const fn valid_on_title(self) -> bool {
        matches!(
            self,
            Self::ToggleMorePanel
                | Self::Undo
                | Self::Redo
                | Self::Copy
                | Self::Date(_)
                | Self::Dismiss
        )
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
                SlashCommand::Host(_) => "host",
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
