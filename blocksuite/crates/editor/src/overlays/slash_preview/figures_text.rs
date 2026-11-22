//! Text, list, date, action, and link tooltip figures, from the BlockSuite `0.27.5` tooltips of
//! `blocks/note`, `blocks/embed-doc`, `blocks/bookmark`, `blocks/callout`, `blocks/latex`,
//! and `widgets/slash-menu`.

use super::figure::{
    BLACK, Figure, INK, ITALIC, MONO, MUTED, STRIKE, UNDERLINE, circle, line, path, rect, styled,
    text,
};

/// `TextTooltip`.
#[rustfmt::skip]
pub(super) const TEXT: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 15.0, 10.0, INK, "In a decentralized system,"),
        text(8.0, 27.0, 10.0, INK, "people can choose what data"),
        text(8.0, 39.0, 10.0, INK, "to share with each other."),
        text(8.0, 51.0, 10.0, INK, "They can also choose which"),
        text(8.0, 63.0, 10.0, INK, "changes to accept."),
    ],
);

/// `Heading1Tooltip`.
#[rustfmt::skip]
pub(super) const HEADING_1: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 34.18, 28.0, 700, 0, INK, "Heading 1"),
        text(8.0, 51.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 63.64, 10.0, INK, "people can share their data."),
    ],
);

/// `Heading2Tooltip`.
#[rustfmt::skip]
pub(super) const HEADING_2: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 33.45, 26.0, 600, 0, INK, "Heading 2"),
        text(8.0, 51.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 63.64, 10.0, INK, "people can share their data."),
    ],
);

/// `Heading3Tooltip`.
#[rustfmt::skip]
pub(super) const HEADING_3: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 30.73, 24.0, 600, 0, INK, "Heading 3"),
        text(8.0, 47.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 59.64, 10.0, INK, "people can share their data."),
    ],
);

/// `Heading4Tooltip`.
#[rustfmt::skip]
pub(super) const HEADING_4: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 29.0, 22.0, 600, 0, INK, "Heading 4"),
        text(8.0, 45.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 57.64, 10.0, INK, "people can share their data."),
    ],
);

/// `Heading5Tooltip`.
#[rustfmt::skip]
pub(super) const HEADING_5: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 27.27, 20.0, 600, 0, INK, "Heading 5"),
        text(8.0, 43.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 55.64, 10.0, INK, "people can share their data."),
    ],
);

/// `Heading6Tooltip`.
#[rustfmt::skip]
pub(super) const HEADING_6: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 25.55, 18.0, 600, 0, INK, "Heading 6"),
        text(8.0, 41.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 53.64, 10.0, INK, "people can share their data."),
    ],
);

/// `CodeBlockTooltip`.
#[rustfmt::skip]
pub(super) const CODE_BLOCK: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 16.0, 10.0, 400, MONO, 0x0782A0FF, "struct"),
        styled(50.0, 16.0, 10.0, 400, MONO, INK, "Greeting {"),
        styled(20.0, 29.0, 10.0, 400, MONO, 0x0782A0FF, "var"),
        styled(44.0, 29.0, 10.0, 400, MONO, INK, "name ="),
        styled(86.0, 29.0, 10.0, 400, MONO, 0xD34F0BFF, "\"World\""),
        styled(20.0, 42.0, 10.0, 400, MONO, 0x2159D3FF, "print"),
        styled(50.0, 42.0, 10.0, 400, MONO, INK, "(name)"),
        styled(8.0, 55.0, 10.0, 400, MONO, INK, "}"),
    ],
);

/// `QuoteTooltip`.
#[rustfmt::skip]
pub(super) const QUOTE: Figure = Figure::new(
    68.0,
    &[
        rect(12.0, 14.0, 2.0, 33.0, 1.0, 0xC2C1C5FF),
        text(24.0, 26.64, 10.0, INK, "In a decentralized system,"),
        text(24.0, 40.64, 10.0, INK, "people can share their data."),
    ],
);

/// `DividerTooltip`.
#[rustfmt::skip]
pub(super) const DIVIDER: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 16.64, 10.0, BLACK, "In a decentralized system,"),
        text(8.0, 30.64, 10.0, BLACK, "people can share their data."),
        text(8.0, 54.64, 10.0, BLACK, "People can choose what to share."),
        text(8.0, 63.5, 10.0, BLACK, "They can choose what to accept."),
        line(8.25, 40.75, 169.75, 40.75, 0xE3E2E4FF, 0.5),
    ],
);

/// `BulletedListTooltip`.
#[rustfmt::skip]
pub(super) const BULLETED_LIST: Figure = Figure::new(
    68.0,
    &[
        circle(14.0, 26.0, 1.5, 0x1C81D9FF, 0, 1.0),
        text(22.0, 29.64, 10.0, INK, "An example of a bulleted list."),
        circle(14.0, 42.0, 1.5, 0x1C81D9FF, 0, 1.0),
        text(22.0, 45.64, 10.0, INK, "List each step of your plan."),
    ],
);

/// `NumberedListTooltip`.
#[rustfmt::skip]
pub(super) const NUMBERED_LIST: Figure = Figure::new(
    68.0,
    &[
        text(10.0, 29.64, 10.0, 0x1C81D9FF, "1."),
        text(24.0, 29.64, 10.0, INK, "An example of a numbered list."),
        text(10.0, 45.64, 10.0, 0x1C81D9FF, "2."),
        text(24.0, 45.64, 10.0, INK, "List each step of your plan."),
    ],
);

/// `TodoTooltip`.
#[rustfmt::skip]
pub(super) const TODO: Figure = Figure::new(
    68.0,
    &[
        path("M13.6667 19C12.7462 19 12 19.7462 12 20.6667V27.3333C12 28.2538 12.7462 29 13.6667 29H20.3333C21.2538 29 22 28.2538 22 27.3333V20.6667C22 19.7462 21.2538 19 20.3333 19H13.6667ZM12.9091 20.6667C12.9091 20.2483 13.2483 19.9091 13.6667 19.9091H20.3333C20.7517 19.9091 21.0909 20.2483 21.0909 20.6667V27.3333C21.0909 27.7517 20.7517 28.0909 20.3333 28.0909H13.6667C13.2483 28.0909 12.9091 27.7517 12.9091 27.3333V20.6667Z", 0x77757DFF),
        text(28.0, 27.64, 10.0, INK, "Start a to-do list."),
        path("M12 40.6667C12 39.7462 12.7462 39 13.6667 39H20.3333C21.2538 39 22 39.7462 22 40.6667V47.3333C22 48.2538 21.2538 49 20.3333 49H13.6667C12.7462 49 12 48.2538 12 47.3333V40.6667ZM19.7457 42.5032C19.9232 42.3257 19.9232 42.0379 19.7457 41.8604C19.5681 41.6829 19.2803 41.6829 19.1028 41.8604L16.0909 44.8723L15.2002 43.9816C15.0227 43.8041 14.7349 43.8041 14.5574 43.9816C14.3799 44.1591 14.3799 44.4469 14.5574 44.6244L15.7695 45.8366C15.947 46.0141 16.2348 46.0141 16.4123 45.8366L19.7457 42.5032Z", 0x1E96EBFF),
        text(28.0, 47.64, 10.0, MUTED, "Build the preview."),
    ],
);

/// `BoldTextTooltip`.
#[rustfmt::skip]
pub(super) const BOLD_TEXT: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
        styled(8.0, 15.64, 10.0, 700, 0, INK, "In a decentralized system,"),
        styled(8.0, 27.64, 10.0, 700, 0, INK, "people can share their data."),
    ],
);

/// `ItalicTooltip`.
#[rustfmt::skip]
pub(super) const ITALIC_TEXT: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
        styled(8.0, 15.64, 10.0, 400, ITALIC, INK, "In a decentralized system,"),
        styled(8.0, 27.64, 10.0, 400, ITALIC, INK, "people can share their data."),
    ],
);

/// `UnderlineTooltip`.
#[rustfmt::skip]
pub(super) const UNDERLINE_TEXT: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
        styled(8.0, 15.64, 10.0, 400, UNDERLINE, INK, "In a decentralized system,"),
        styled(8.0, 27.64, 10.0, 400, UNDERLINE, INK, "people can share their data."),
    ],
);

/// `StrikethroughTooltip`.
#[rustfmt::skip]
pub(super) const STRIKETHROUGH: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
        styled(8.0, 15.64, 10.0, 400, STRIKE, INK, "In a decentralized system,"),
        styled(8.0, 27.64, 10.0, 400, STRIKE, INK, "people can share their data."),
    ],
);

/// `TodayTooltip`.
#[rustfmt::skip]
pub(super) const TODAY: Figure = Figure::new(
    68.0,
    &[
        text(95.51, 16.64, 10.0, MUTED, "."),
        text(8.0, 34.64, 10.0, INK, "Wed 3 Aug, 2022"),
        text(8.0, 16.64, 10.0, MUTED, "Insert today’s date"),
    ],
);

/// `TomorrowTooltip`.
#[rustfmt::skip]
pub(super) const TOMORROW: Figure = Figure::new(
    68.0,
    &[
        text(38.05, 16.64, 10.0, MUTED, "tomorrow’s"),
        text(114.21, 16.64, 10.0, MUTED, "."),
        text(8.0, 34.64, 10.0, INK, "Wed 3 Aug, 2022"),
        text(8.0, 16.64, 10.0, MUTED, "Insert"),
        text(90.16, 16.64, 10.0, MUTED, " date"),
    ],
);

/// `YesterdayTooltip`.
#[rustfmt::skip]
pub(super) const YESTERDAY: Figure = Figure::new(
    68.0,
    &[
        text(38.05, 16.64, 10.0, MUTED, "yesterday’s"),
        text(115.33, 16.64, 10.0, MUTED, "."),
        text(8.0, 34.64, 10.0, INK, "Wed 3 Aug, 2022"),
        text(8.0, 16.64, 10.0, MUTED, "Insert"),
        text(91.28, 16.64, 10.0, MUTED, " date"),
    ],
);

/// `NowTooltip`.
#[rustfmt::skip]
pub(super) const NOW: Figure = Figure::new(
    68.0,
    &[
        text(38.05, 16.64, 10.0, MUTED, "now"),
        text(81.86, 16.64, 10.0, MUTED, " and time."),
        text(8.0, 16.64, 10.0, MUTED, "Insert"),
        text(57.8, 16.64, 10.0, MUTED, " date"),
        text(8.0, 34.64, 10.0, INK, "11:45:14 Wed 3 Aug, 2022"),
    ],
);

/// `MoveUpTooltip`.
#[rustfmt::skip]
pub(super) const MOVE_UP: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
        text(8.0, 15.64, 10.0, 0xA9A9ADFF, "In a decentralized system,"),
        text(8.0, 27.64, 10.0, 0xA9A9ADFF, "people can share their data."),
        path("M25.5073 16.9968C25.2022 17.277 24.7278 17.2568 24.4476 16.9517L20.75 12.9255L20.75 25C20.75 25.4142 20.4142 25.75 20 25.75C19.5858 25.75 19.25 25.4142 19.25 25L19.25 12.9255L15.5524 16.9517C15.2722 17.2568 14.7978 17.277 14.4927 16.9968C14.1876 16.7167 14.1674 16.2422 14.4476 15.9371L19.4476 10.4927C19.5896 10.338 19.79 10.25 20 10.25C20.21 10.25 20.4104 10.338 20.5524 10.4927L25.5524 15.9371C25.8326 16.2422 25.8124 16.7167 25.5073 16.9968Z", INK),
    ],
);

/// `MoveDownTooltip`.
#[rustfmt::skip]
pub(super) const MOVE_DOWN: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 15.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 27.64, 10.0, INK, "people can share their data."),
        text(8.0, 43.64, 10.0, 0xA9A9ADFF, "People can choose what to share."),
        text(8.0, 55.64, 10.0, 0xA9A9ADFF, "They can choose what to accept."),
        text(8.0, 63.65, 10.0, 0xA9A9ADFF, "For example, document edits."),
        path("M25.5073 51.0032C25.2022 50.723 24.7278 50.7432 24.4476 51.0483L20.75 55.0745L20.75 43C20.75 42.5858 20.4142 42.25 20 42.25C19.5858 42.25 19.25 42.5858 19.25 43L19.25 55.0745L15.5524 51.0483C15.2722 50.7432 14.7978 50.723 14.4927 51.0032C14.1876 51.2833 14.1674 51.7578 14.4476 52.0629L19.4476 57.5073C19.5896 57.662 19.79 57.75 20 57.75C20.21 57.75 20.4104 57.662 20.5524 57.5073L25.5524 52.0629C25.8326 51.7578 25.8124 51.2833 25.5073 51.0032Z", INK),
    ],
);

/// `CopyTooltip`.
#[rustfmt::skip]
pub(super) const COPY: Figure = Figure::new(
    68.0,
    &[
        path("M4 7C4 5.89543 4.89543 5 6 5H172V32H6C4.89543 32 4 31.1046 4 30V7Z", 0xF4F4F5FF),
        text(8.0, 15.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 27.64, 10.0, INK, "people can share their data."),
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
    ],
);

/// `DeleteTooltip`.
#[rustfmt::skip]
pub(super) const DELETE: Figure = Figure::new(
    68.0,
    &[
        path("M4 7C4 5.89543 4.89543 5 6 5H172V32H6C4.89543 32 4 31.1046 4 30V7Z", 0xFDECEBFF),
        text(8.0, 39.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 51.64, 10.0, INK, "They can choose what to accept."),
        text(8.0, 63.64, 10.0, INK, "For example, document edits."),
        text(8.0, 15.64, 10.0, 0xEB4335FF, "In a decentralized system,"),
        text(8.0, 27.64, 10.0, 0xEB4335FF, "people can share their data."),
    ],
);

/// `NewDocTooltip`.
#[rustfmt::skip]
pub(super) const NEW_DOC: Figure = Figure::new(
    68.0,
    &[
        styled(8.0, 27.5, 22.0, 600, 0, MUTED, "Title"),
        text(8.0, 44.64, 10.0, MUTED, "Type '/' for commands"),
    ],
);

/// `LinkDocTooltip`.
#[rustfmt::skip]
pub(super) const LINK_DOC: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 15.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 27.64, 10.0, INK, "people can share their data."),
        text(8.0, 63.64, 10.0, INK, "People can choose what to share."),
        path("M10.125 39C10.125 38.2406 10.7406 37.625 11.5 37.625H16.5C17.2594 37.625 17.875 38.2406 17.875 39V42C17.875 42.2071 17.7071 42.375 17.5 42.375C17.2929 42.375 17.125 42.2071 17.125 42V39C17.125 38.6548 16.8452 38.375 16.5 38.375H11.5C11.1548 38.375 10.875 38.6548 10.875 39V45C10.875 45.3452 11.1548 45.625 11.5 45.625H14C14.2071 45.625 14.375 45.7929 14.375 46C14.375 46.2071 14.2071 46.375 14 46.375H11.5C10.7406 46.375 10.125 45.7594 10.125 45V39ZM12.125 40C12.125 39.7929 12.2929 39.625 12.5 39.625H14C14.2071 39.625 14.375 39.7929 14.375 40C14.375 40.2071 14.2071 40.375 14 40.375H12.5C12.2929 40.375 12.125 40.2071 12.125 40ZM12.5 41.375C12.2929 41.375 12.125 41.5429 12.125 41.75C12.125 41.9571 12.2929 42.125 12.5 42.125H15.5C15.7071 42.125 15.875 41.9571 15.875 41.75C15.875 41.5429 15.7071 41.375 15.5 41.375H12.5ZM12.125 43.5C12.125 43.2929 12.2929 43.125 12.5 43.125H13.75C13.9571 43.125 14.125 43.2929 14.125 43.5C14.125 43.7071 13.9571 43.875 13.75 43.875H12.5C12.2929 43.875 12.125 43.7071 12.125 43.5ZM15.75 43.125C15.5429 43.125 15.375 43.2929 15.375 43.5C15.375 43.7071 15.5429 43.875 15.75 43.875H17.0947L15.2348 45.7348C15.0884 45.8813 15.0884 46.1187 15.2348 46.2652C15.3813 46.4116 15.6187 46.4116 15.7652 46.2652L17.625 44.4053V45.75C17.625 45.9571 17.7929 46.125 18 46.125C18.2071 46.125 18.375 45.9571 18.375 45.75V43.5C18.375 43.4005 18.3355 43.3052 18.2652 43.2348C18.1948 43.1645 18.0995 43.125 18 43.125H15.75Z", 0x77757DFF),
        path("M98 48.5H24V49.5H98V48.5Z", 0xE3E2E4FF),
        text(24.0, 45.64, 10.0, INK, "What’s AFFiNE?"),
    ],
);

/// `LinkTooltip`.
#[rustfmt::skip]
pub(super) const LINK: Figure = Figure::new(
    68.0,
    &[
        text(8.0, 15.64, 10.0, INK, "In a decentralized system,"),
        text(8.0, 27.64, 10.0, INK, "people can share their data."),
        text(8.0, 63.64, 10.0, INK, "People can choose what to share."),
        text(8.0, 45.5, 11.0, 0x1E67AFFF, "Learn about AFFiNE"),
    ],
);

/// `calloutTooltip`.
#[rustfmt::skip]
pub(super) const CALLOUT: Figure = Figure::new(
    106.0,
    &[
        text(8.0, 16.64, 10.0, MUTED, "Highlight important notes."),
        rect(8.0, 27.0, 154.0, 69.0, 5.0, 0xEEFFFDFF),
        styled(14.75, 50.17, 15.0, 500, 0, BLACK, "👋"),
        text(36.0, 47.0, 10.0, INK, "A storyboard shows"),
        text(36.0, 61.0, 10.0, INK, "the order of scenes"),
        text(36.0, 75.0, 10.0, INK, "and what happens."),
    ],
);

/// `LatexTooltip('Energy. Mass. Light. In a single equation,', 'E=mc^2')`: a 10 px line in a
/// 5 px padded box, with the inline KaTeX formula.
#[rustfmt::skip]
pub(super) const INLINE_EQUATION: Figure = Figure::new(
    34.0,
    &[
        text(6.0, 14.68, 10.0, INK, "Energy. Mass. Light. In a single"),
        text(6.0, 26.78, 10.0, INK, "equation,"),
        styled(51.0, 26.78, 10.0, 400, ITALIC, INK, "E"),
        text(58.5, 26.78, 10.0, INK, "="),
        styled(67.0, 26.78, 10.0, 400, ITALIC, INK, "mc"),
        text(80.5, 22.5, 7.0, INK, "2"),
    ],
);

/// `LatexTooltip('Create a equation via LaTeX.', '\frac{a}{b} \pm \frac{c}{d} = ...', true)`:
/// the line above the display formula, 1 em apart.
#[rustfmt::skip]
pub(super) const EQUATION: Figure = Figure::new(
    66.0,
    &[
        text(6.0, 14.68, 10.0, INK, "Create a equation via LaTeX."),
        styled(33.0, 38.0, 10.0, 400, ITALIC, INK, "a"),
        line(31.0, 41.0, 40.0, 41.0, INK, 0.6),
        styled(33.0, 51.5, 10.0, 400, ITALIC, INK, "b"),
        text(44.0, 44.5, 10.0, INK, "±"),
        styled(56.0, 38.0, 10.0, 400, ITALIC, INK, "c"),
        line(54.0, 41.0, 63.0, 41.0, INK, 0.6),
        styled(56.0, 51.5, 10.0, 400, ITALIC, INK, "d"),
        text(67.0, 44.5, 10.0, INK, "="),
        styled(80.0, 38.0, 10.0, 400, ITALIC, INK, "ad ± bc"),
        line(78.0, 41.0, 121.0, 41.0, INK, 0.6),
        styled(92.0, 51.5, 10.0, 400, ITALIC, INK, "bd"),
    ],
);
