//! Prepared system and property collection filter evaluation.

use std::ops::{Range, RangeInclusive};

use super::{
    CivilDate, DocFacts, FilterScope, PropertySnapshot, TitleFilter, property::PropertyTest,
};

#[derive(Clone, Debug)]
pub(super) enum DateTest {
    Empty(bool),
    Range(RangeInclusive<CivilDate>),
}

#[derive(Clone, Debug)]
pub(super) enum PreparedFilter {
    Unsupported,
    NoMatch,
    Mode {
        equal: bool,
    },
    PageWidth {
        equal: bool,
    },
    Title(TitleFilter),
    TagPresence {
        present: bool,
    },
    Tag {
        range: Range<usize>,
        include: bool,
    },
    Tags {
        ids: Vec<Range<usize>>,
        all: bool,
        include: bool,
    },
    Date {
        created: bool,
        test: DateTest,
    },
    Favorite(bool),
    Trash(bool),
    Journal(bool),
    /// `createdBy` or `updatedBy` includes one of the user IDs of the value.
    People {
        updated: bool,
    },
    /// The document is published to the web, or is not.
    Shared(bool),
    /// A workspace custom property, by property ID.
    Property {
        key: String,
        test: PropertyTest,
    },
}

impl PreparedFilter {
    pub(super) fn new(
        kind: &str,
        key: &str,
        method: &str,
        value: Option<&str>,
        scope: &FilterScope,
    ) -> Self {
        if kind == "property" {
            // The filter reads the property and its type with each value, so it stays valid when
            // the properties change. An unknown method is an error for every type.
            return PropertyTest::new(method, value, scope).map_or(Self::Unsupported, |test| {
                Self::Property {
                    key: key.to_owned(),
                    test,
                }
            });
        }
        if kind != "system" {
            return Self::Unsupported;
        }
        let equal = method == "is";
        match (key, method) {
            ("title", "match") => Self::Title(TitleFilter::new(value.unwrap_or_default())),
            ("tags", "is-empty" | "is-not-empty") => Self::TagPresence {
                present: method == "is-not-empty",
            },
            (
                "tags",
                "include-all" | "include-any-of" | "not-include-all" | "not-include-any-of",
            ) => {
                let mut start = 0;
                let mut ids = value.unwrap_or_default().split(',').filter_map(|id| {
                    let range = start..start + id.len();
                    start = range.end + 1;
                    (!id.is_empty() && scope.tags.as_ref().is_none_or(|tags| tags.contains(id)))
                        .then_some(range)
                });
                let Some(first) = ids.next() else {
                    return Self::NoMatch;
                };
                let include = !method.starts_with("not-");
                let Some(second) = ids.next() else {
                    return Self::Tag {
                        range: first,
                        include,
                    };
                };
                Self::Tags {
                    ids: [first, second].into_iter().chain(ids).collect(),
                    all: method.ends_with("-all"),
                    include,
                }
            }
            ("createdAt" | "updatedAt", _) => {
                let test = match method {
                    "is-empty" => DateTest::Empty(true),
                    "is-not-empty" => DateTest::Empty(false),
                    _ => {
                        let Some(range) = date_range(method, value, scope.today) else {
                            return Self::Unsupported;
                        };
                        DateTest::Range(range)
                    }
                };
                Self::Date {
                    created: key == "createdAt",
                    test,
                }
            }
            ("favorite", "is") => match value {
                Some("true") => Self::Favorite(true),
                Some("false") => Self::Favorite(false),
                _ => Self::Unsupported,
            },
            ("trash", "is") => match value {
                Some("true") => Self::Trash(true),
                Some("false") => Self::Trash(false),
                _ => Self::Unsupported,
            },
            ("journal", "is" | "is-not") => Self::Journal(equal == (value == Some("true"))),
            ("createdBy" | "updatedBy", "include") => Self::People {
                updated: key == "updatedBy",
            },
            ("shared", "is") => match value {
                Some("true") => Self::Shared(true),
                Some("false") => Self::Shared(false),
                _ => Self::Unsupported,
            },
            ("docPrimaryMode", "is" | "is-not") => Self::Mode { equal },
            ("pageWidth", "is" | "is-not") => Self::PageWidth { equal },
            _ => Self::Unsupported,
        }
    }

    /// Whether the filter reads the property snapshot of its scope.
    pub(super) fn reads_properties(&self) -> bool {
        matches!(self, Self::Property { .. } | Self::People { .. })
    }

    #[inline]
    pub(super) fn matches(
        &self,
        value: Option<&str>,
        scope: &FilterScope,
        doc: &DocFacts<'_>,
        scratch: &mut String,
        properties: Option<&PropertySnapshot>,
    ) -> Option<bool> {
        Some(match self {
            Self::Unsupported => return None,
            Self::NoMatch => false,
            Self::Mode { equal } => (Some(doc.mode) == value) == *equal,
            Self::PageWidth { equal } => {
                (Some(doc.page_width.unwrap_or("standard")) == value) == *equal
            }
            Self::Title(title) => title.matches(doc.title, scratch),
            Self::TagPresence { present } => {
                doc.tags
                    .iter()
                    .any(|tag| scope.tags.as_ref().is_none_or(|tags| tags.contains(tag)))
                    == *present
            }
            Self::Tag { range, include } => has_tag_at(value?, range, doc.tags) == *include,
            Self::Tags { ids, all, include } => {
                let value = value?;
                let has = |range: &Range<usize>| has_tag_at(value, range, doc.tags);
                let matched = if *all {
                    ids.iter().all(has)
                } else {
                    ids.iter().any(has)
                };
                matched == *include
            }
            Self::Date { created, test } => {
                let date = document_date(*created, scope, doc);
                match test {
                    DateTest::Empty(empty) => date.is_none() == *empty,
                    DateTest::Range(range) => date.is_some_and(|date| range.contains(&date)),
                }
            }
            Self::Favorite(expected) => doc.favorite == *expected,
            Self::Trash(expected) => doc.trashed == *expected,
            Self::Journal(expected) => doc.journal == *expected,
            Self::People { updated } => {
                let properties = properties?;
                let people = if *updated {
                    &properties.updaters
                } else {
                    &properties.creators
                };
                includes_person(people, doc, value)
            }
            // A workspace whose published documents are unknown cannot answer.
            Self::Shared(expected) => scope.shared.as_ref()?.contains(doc.id) == *expected,
            // An unknown or deleted property is an error.
            Self::Property { key, test } => {
                let properties = properties?;
                if let Some(kind) = properties.kinds.get(key) {
                    return test.matches_workspace(*kind, properties, doc, value, scope, scratch);
                }
                let column = properties.columns.get(key)?;
                let stored = column.values.get(doc.id).map(String::as_str);
                return test.matches(column.kind, stored, value);
            }
        })
    }
}

pub(super) fn document_date(
    created: bool,
    scope: &FilterScope,
    doc: &DocFacts<'_>,
) -> Option<CivilDate> {
    if created {
        doc.created
            .or_else(|| scope.created.get(doc.id).copied())
            .map(|ms| scope.calendar.date(ms))
            .or(scope.today)
    } else {
        doc.updated.map(|ms| scope.calendar.date(ms))
    }
}

/// Whether the user ID that `people` holds for the document is one of the comma-separated
/// IDs of `value`. A document without a user ID matches nothing.
pub(super) fn includes_person(
    people: &std::collections::BTreeMap<String, String>,
    doc: &DocFacts<'_>,
    value: Option<&str>,
) -> bool {
    people.get(doc.id).is_some_and(|person| {
        value
            .unwrap_or_default()
            .split(',')
            .any(|id| !id.is_empty() && id == person)
    })
}

fn has_tag_at(value: &str, range: &Range<usize>, tags: &[String]) -> bool {
    value
        .get(range.clone())
        .is_some_and(|id| tags.iter().any(|tag| tag == id))
}

pub(super) fn date_range(
    method: &str,
    value: Option<&str>,
    today: Option<CivilDate>,
) -> Option<RangeInclusive<CivilDate>> {
    let mut dates = value
        .unwrap_or_default()
        .split(',')
        .filter_map(CivilDate::parse);
    let (min, max) = (CivilDate(i32::MIN), CivilDate(i32::MAX));
    Some(match method {
        "between" => dates.next()?..=dates.next()?,
        "after" => dates.next()?..=max,
        "before" => min..=dates.next()?,
        _ => today?.range_start(method)?..=max,
    })
}
