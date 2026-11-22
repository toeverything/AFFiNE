//! Labels of the groups of a grouped view, resolved in the locale of the view where they show.

use std::borrow::Cow;

use crate::i18n::{self, Key, Locale};

/// Label of a group: the text of its cells, or a text that the view shows in its locale.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupLabel {
    /// Text of the cells, of the select option, or of the number range.
    Text(String),
    /// The rows without a value in the column with this name (`None`: no name).
    Ungrouped(Option<String>),
    /// A fixed text (`Checked`, `Today`, `Next 7 days`, ...).
    Fixed(Key),
    /// A month: `Mar 2026`.
    Month { year: i64, month: u32 },
    /// A day: `Mar 8 2026`.
    Day { year: i64, month: u32, day: u32 },
    /// A week from its first to its last day.
    Week {
        start: (i64, u32, u32),
        end: (i64, u32, u32),
    },
}

impl GroupLabel {
    /// The text of the label in `locale`.
    pub fn text(&self, locale: Locale) -> Cow<'_, str> {
        let day = |(year, month, day): (i64, u32, u32)| {
            i18n::editor_database_group_day(locale, &month_abbr(month).t(locale), &day, &year)
        };
        match self {
            Self::Text(text) => Cow::Borrowed(text),
            Self::Ungrouped(column) => {
                let column = column
                    .as_deref()
                    .unwrap_or(Key::EditorDatabaseGroupValue.t(locale));
                Cow::Owned(i18n::editor_database_group_no_value(locale, &column))
            }
            Self::Fixed(key) => Cow::Borrowed(key.t(locale)),
            Self::Month { year, month } => Cow::Owned(i18n::editor_database_group_month(
                locale,
                &month_abbr(*month).t(locale),
                year,
            )),
            Self::Day {
                year,
                month,
                day: d,
            } => Cow::Owned(day((*year, *month, *d))),
            Self::Week { start, end } => Cow::Owned(i18n::editor_database_group_week(
                locale,
                &day(*start),
                &day(*end),
            )),
        }
    }

    /// The cell text that a new row of this group takes, when the label is such a text.
    pub(super) fn cell_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) if !text.is_empty() => Some(text),
            _ => None,
        }
    }
}

/// Short month names, January first.
pub(crate) const MONTH_SHORT: [Key; 12] = [
    Key::EditorDateMonthShortJan,
    Key::EditorDateMonthShortFeb,
    Key::EditorDateMonthShortMar,
    Key::EditorDateMonthShortApr,
    Key::EditorDateMonthShortMay,
    Key::EditorDateMonthShortJun,
    Key::EditorDateMonthShortJul,
    Key::EditorDateMonthShortAug,
    Key::EditorDateMonthShortSep,
    Key::EditorDateMonthShortOct,
    Key::EditorDateMonthShortNov,
    Key::EditorDateMonthShortDec,
];

pub(crate) fn month_abbr(month: u32) -> Key {
    MONTH_SHORT
        .get(month.saturating_sub(1) as usize)
        .copied()
        .unwrap_or(Key::EditorDateMonthShortJan)
}
