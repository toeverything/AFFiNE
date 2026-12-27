//! Custom and built-in workspace property filter predicates.

use std::ops::RangeInclusive;

use super::{
    CivilDate, DocFacts, FilterScope, PropertyKind, PropertySnapshot, WorkspacePropertyKind,
    prepared::{PreparedFilter, date_range, document_date, includes_person},
};

/// A test of the `custom:<id>` text value of a document, as the property filters of the web
/// client do. A document without the value reads as `undefined`. The type of the property
/// selects the methods that apply when the filter reads the value.
#[derive(Clone, Debug)]
pub(super) enum PropertyTest {
    /// `is` or `is-not` the filter value, for text and checkbox properties. A checkbox reads
    /// `false` unless its value is `true`.
    Equal(bool),
    /// `is-empty` or `is-not-empty`, for text, number, and date properties: no value or an
    /// empty text.
    Empty(bool),
    /// A number comparison with `Number(value)`, where `Number(undefined)` is `NaN`.
    Number {
        op: NumberOp,
        target: f64,
    },
    /// A `YYYY-MM-DD` value in the range, for date properties.
    Date(RangeInclusive<CivilDate>),
    People,
    Tags(Box<PreparedFilter>),
}

#[derive(Clone, Copy, Debug)]
pub(super) enum NumberOp {
    Equal,
    NotEqual,
    Greater,
    Less,
    GreaterOrEqual,
    LessOrEqual,
}

impl PropertyTest {
    pub(super) fn new(method: &str, value: Option<&str>, scope: &FilterScope) -> Option<Self> {
        let op = match method {
            "is" | "is-not" => return Some(Self::Equal(method == "is")),
            "include" => return Some(Self::People),
            "include-all" | "include-any-of" | "not-include-all" | "not-include-any-of" => {
                return Some(Self::Tags(Box::new(PreparedFilter::new(
                    "system", "tags", method, value, scope,
                ))));
            }
            "is-empty" | "is-not-empty" => return Some(Self::Empty(method == "is-empty")),
            "=" => NumberOp::Equal,
            "≠" => NumberOp::NotEqual,
            ">" => NumberOp::Greater,
            "<" => NumberOp::Less,
            "≥" => NumberOp::GreaterOrEqual,
            "≤" => NumberOp::LessOrEqual,
            _ => return date_range(method, value, scope.today).map(Self::Date),
        };
        Some(Self::Number {
            op,
            target: value.map_or(f64::NAN, js_number),
        })
    }

    /// Whether the stored value matches, or `None` when the method does not apply to the type.
    #[inline]
    pub(super) fn matches(
        &self,
        kind: PropertyKind,
        stored: Option<&str>,
        value: Option<&str>,
    ) -> Option<bool> {
        use PropertyKind::{Checkbox, Date, Number, Text};
        Some(match (self, kind) {
            (Self::Equal(equal), Text) => (stored == value) == *equal,
            (Self::Equal(equal), Checkbox) => {
                let checked = if stored == Some("true") {
                    "true"
                } else {
                    "false"
                };
                (Some(checked) == value) == *equal
            }
            (Self::Empty(empty), Text | Number | Date) => {
                stored.is_none_or(str::is_empty) == *empty
            }
            (Self::Number { op, target }, Number) => {
                let (number, target) = (stored.map_or(f64::NAN, js_number), *target);
                match op {
                    NumberOp::Equal => (number - target).abs() < f64::EPSILON,
                    NumberOp::NotEqual => (number - target).abs() >= f64::EPSILON,
                    NumberOp::Greater => number > target,
                    NumberOp::Less => number < target,
                    NumberOp::GreaterOrEqual => number >= target,
                    NumberOp::LessOrEqual => number <= target,
                }
            }
            (Self::Date(range), Date) => stored
                .and_then(CivilDate::parse)
                .is_some_and(|date| range.contains(&date)),
            _ => return None,
        })
    }

    pub(super) fn matches_workspace(
        &self,
        kind: WorkspacePropertyKind,
        properties: &PropertySnapshot,
        doc: &DocFacts<'_>,
        value: Option<&str>,
        scope: &FilterScope,
        scratch: &mut String,
    ) -> Option<bool> {
        use WorkspacePropertyKind::*;
        Some(match (self, kind) {
            (Self::Equal(equal), Journal) => (doc.journal == (value == Some("true"))) == *equal,
            (Self::Equal(equal), Template) => {
                let stored = if properties.template_docs.contains(doc.id) {
                    "true"
                } else {
                    "false"
                };
                (Some(stored) == value) == *equal
            }
            (Self::Equal(equal), Mode) => (Some(doc.mode) == value) == *equal,
            (Self::Equal(equal), PageWidth) => {
                (Some(doc.page_width.unwrap_or("standard")) == value) == *equal
            }
            (Self::Equal(equal), EdgelessTheme) => {
                let stored = properties
                    .edgeless_themes
                    .get(doc.id)
                    .map_or("system", String::as_str);
                (Some(stored) == value) == *equal
            }
            (Self::Empty(empty), CreatedAt | UpdatedAt) => {
                document_date(kind == CreatedAt, scope, doc).is_none() == *empty
            }
            (Self::Date(range), CreatedAt | UpdatedAt) => {
                document_date(kind == CreatedAt, scope, doc)
                    .is_some_and(|date| range.contains(&date))
            }
            (Self::People, CreatedBy) => includes_person(&properties.creators, doc, value),
            (Self::People, UpdatedBy) => includes_person(&properties.updaters, doc, value),
            (Self::Empty(empty), Tags) => {
                return PreparedFilter::TagPresence { present: !empty }
                    .matches(value, scope, doc, scratch, None);
            }
            (Self::Tags(filter), Tags) => return filter.matches(value, scope, doc, scratch, None),
            _ => return None,
        })
    }
}

/// JavaScript `Number(text)`: blank text is `0`, and text that is not a number is `NaN`.
pub(super) fn js_number(text: &str) -> f64 {
    let text = text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}');
    let radix = match text.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 10,
    };
    match text {
        "" => 0.0,
        "Infinity" | "+Infinity" => f64::INFINITY,
        "-Infinity" => f64::NEG_INFINITY,
        _ if radix != 10 => {
            let digits = &text[2..];
            digits
                .chars()
                .try_fold(0.0, |number, ch| {
                    Some(number * f64::from(radix) + f64::from(ch.to_digit(radix)?))
                })
                .filter(|_| !digits.is_empty())
                .unwrap_or(f64::NAN)
        }
        _ if text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) =>
        {
            text.parse().unwrap_or(f64::NAN)
        }
        _ => f64::NAN,
    }
}
