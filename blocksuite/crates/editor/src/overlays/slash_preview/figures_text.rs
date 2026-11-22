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
        path("M13.67 19C12.75 19 12 19.75 12 20.67V27.33C12 28.25 12.75 29 13.67 29H20.33C21.25 29 22 28.25 22 27.33V20.67C22 19.75 21.25 19 20.33 19H13.67ZM12.91 20.67C12.91 20.25 13.25 19.91 13.67 19.91H20.33C20.75 19.91 21.09 20.25 21.09 20.67V27.33C21.09 27.75 20.75 28.09 20.33 28.09H13.67C13.25 28.09 12.91 27.75 12.91 27.33V20.67Z", 0x77757DFF),
        text(28.0, 27.64, 10.0, INK, "Start a to-do list."),
        path("M12 40.67C12 39.75 12.75 39 13.67 39H20.33C21.25 39 22 39.75 22 40.67V47.33C22 48.25 21.25 49 20.33 49H13.67C12.75 49 12 48.25 12 47.33V40.67ZM19.75 42.5C19.92 42.33 19.92 42.04 19.75 41.86C19.57 41.68 19.28 41.68 19.1 41.86L16.09 44.87L15.2 43.98C15.02 43.8 14.73 43.8 14.56 43.98C14.38 44.16 14.38 44.45 14.56 44.62L15.77 45.84C15.95 46.01 16.23 46.01 16.41 45.84L19.75 42.5Z", 0x1E96EBFF),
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
        path("M25.51 17C25.2 17.28 24.73 17.26 24.45 16.95L20.75 12.93L20.75 25C20.75 25.41 20.41 25.75 20 25.75C19.59 25.75 19.25 25.41 19.25 25L19.25 12.93L15.55 16.95C15.27 17.26 14.8 17.28 14.49 17C14.19 16.72 14.17 16.24 14.45 15.94L19.45 10.49C19.59 10.34 19.79 10.25 20 10.25C20.21 10.25 20.41 10.34 20.55 10.49L25.55 15.94C25.83 16.24 25.81 16.72 25.51 17Z", INK),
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
        path("M25.51 51C25.2 50.72 24.73 50.74 24.45 51.05L20.75 55.07L20.75 43C20.75 42.59 20.41 42.25 20 42.25C19.59 42.25 19.25 42.59 19.25 43L19.25 55.07L15.55 51.05C15.27 50.74 14.8 50.72 14.49 51C14.19 51.28 14.17 51.76 14.45 52.06L19.45 57.51C19.59 57.66 19.79 57.75 20 57.75C20.21 57.75 20.41 57.66 20.55 57.51L25.55 52.06C25.83 51.76 25.81 51.28 25.51 51Z", INK),
    ],
);

/// `CopyTooltip`.
#[rustfmt::skip]
pub(super) const COPY: Figure = Figure::new(
    68.0,
    &[
        path("M4 7C4 5.9 4.9 5 6 5H172V32H6C4.9 32 4 31.1 4 30V7Z", 0xF4F4F5FF),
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
        path("M4 7C4 5.9 4.9 5 6 5H172V32H6C4.9 32 4 31.1 4 30V7Z", 0xFDECEBFF),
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
        path("M10.12 39C10.12 38.24 10.74 37.62 11.5 37.62H16.5C17.26 37.62 17.88 38.24 17.88 39V42C17.88 42.21 17.71 42.38 17.5 42.38C17.29 42.38 17.12 42.21 17.12 42V39C17.12 38.65 16.85 38.38 16.5 38.38H11.5C11.15 38.38 10.88 38.65 10.88 39V45C10.88 45.35 11.15 45.62 11.5 45.62H14C14.21 45.62 14.38 45.79 14.38 46C14.38 46.21 14.21 46.38 14 46.38H11.5C10.74 46.38 10.12 45.76 10.12 45V39ZM12.12 40C12.12 39.79 12.29 39.62 12.5 39.62H14C14.21 39.62 14.38 39.79 14.38 40C14.38 40.21 14.21 40.38 14 40.38H12.5C12.29 40.38 12.12 40.21 12.12 40ZM12.5 41.38C12.29 41.38 12.12 41.54 12.12 41.75C12.12 41.96 12.29 42.12 12.5 42.12H15.5C15.71 42.12 15.88 41.96 15.88 41.75C15.88 41.54 15.71 41.38 15.5 41.38H12.5ZM12.12 43.5C12.12 43.29 12.29 43.12 12.5 43.12H13.75C13.96 43.12 14.12 43.29 14.12 43.5C14.12 43.71 13.96 43.88 13.75 43.88H12.5C12.29 43.88 12.12 43.71 12.12 43.5ZM15.75 43.12C15.54 43.12 15.38 43.29 15.38 43.5C15.38 43.71 15.54 43.88 15.75 43.88H17.09L15.23 45.73C15.09 45.88 15.09 46.12 15.23 46.27C15.38 46.41 15.62 46.41 15.77 46.27L17.62 44.41V45.75C17.62 45.96 17.79 46.12 18 46.12C18.21 46.12 18.38 45.96 18.38 45.75V43.5C18.38 43.4 18.34 43.31 18.27 43.23C18.19 43.16 18.1 43.12 18 43.12H15.75Z", 0x77757DFF),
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
