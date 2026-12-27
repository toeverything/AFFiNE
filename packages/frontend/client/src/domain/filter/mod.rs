mod prepared;
mod property;
#[cfg(test)]
mod tests;

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use serde::{Deserialize, Serialize};

use super::{CivilDate, FilterScope, PropertyKind, PropertySnapshot, WorkspacePropertyKind};
#[cfg(test)]
use super::{LocalCalendar, PropertyColumn, PropertyColumns, PropertySource};
use prepared::PreparedFilter;

/// Smart collection filter rule.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CollectionRule {
    HasTag(String),
    ModeIs(String),
    TitleContains(String),
    IncludeDocIds(Vec<String>),
    /// One `rules.filters` entry, kept as it is stored.
    Filter(FilterRule),
}

/// One `rules.filters` entry of a collection (`FilterParams`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FilterParams {
    #[serde(rename = "type")]
    pub kind: String,
    pub key: String,
    pub method: String,
    pub value: Option<String>,
}

/// A stored filter with the workspace facts it reads.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilterRule {
    params: FilterParams,
    #[serde(skip)]
    scope: Arc<FilterScope>,
    #[serde(skip)]
    prepared: OnceLock<PreparedFilter>,
}

/// The document fields that collection filters read.
#[derive(Clone, Copy, Debug)]
pub struct DocFacts<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub tags: &'a [String],
    /// `page` or `edgeless`.
    pub mode: &'a str,
    /// `standard` or `fullWidth`, or `None` for the default width.
    pub page_width: Option<&'a str>,
    pub favorite: bool,
    pub journal: bool,
    pub trashed: bool,
    /// Creation time in Unix milliseconds.
    pub created: Option<i64>,
    /// Time of the last change in Unix milliseconds.
    pub updated: Option<i64>,
}

/// A journal is empty until its workspace metadata has an update time.
pub fn is_empty_journal(journal: bool, updated: Option<i64>) -> bool {
    journal && updated.is_none()
}

impl FilterRule {
    pub fn new(params: FilterParams, scope: Arc<FilterScope>) -> Self {
        let prepared = PreparedFilter::new(
            &params.kind,
            &params.key,
            &params.method,
            params.value.as_deref(),
            &scope,
        );
        Self {
            params,
            scope,
            prepared: OnceLock::from(prepared),
        }
    }

    pub fn params(&self) -> &FilterParams {
        &self.params
    }

    /// The workspace facts that the filter reads.
    pub fn scope(&self) -> &Arc<FilterScope> {
        &self.scope
    }

    /// Whether the document matches the filter, or `None` for an unsupported filter.
    pub fn matches(&self, doc: &DocFacts<'_>) -> Option<bool> {
        self.matches_with_scratch(doc, &mut String::new())
    }

    fn prepared(&self) -> &PreparedFilter {
        self.prepared.get_or_init(|| {
            let FilterParams {
                kind,
                key,
                method,
                value,
            } = &self.params;
            PreparedFilter::new(kind, key, method, value.as_deref(), &self.scope)
        })
    }

    #[inline]
    fn matches_with_scratch(&self, doc: &DocFacts<'_>, scratch: &mut String) -> Option<bool> {
        let (prepared, value) = (self.prepared(), self.params.value.as_deref());
        if prepared.reads_properties() {
            let columns = self.scope.properties.as_ref()?.snapshot();
            return prepared.matches(value, &self.scope, doc, scratch, Some(&columns));
        }
        prepared.matches(value, &self.scope, doc, scratch, None)
    }
}

impl PartialEq for FilterRule {
    fn eq(&self, other: &Self) -> bool {
        self.params == other.params && self.scope == other.scope
    }
}

impl Eq for FilterRule {}

/// A filter for a document list.
pub enum CompiledFilter<'a> {
    HasTag(&'a str),
    ModeIs(&'a str),
    IncludeDocIds(&'a [String]),
    Title(TitleFilter),
    System(PreparedRule<'a>),
}

/// One prepared system filter and the values it reads.
pub struct PreparedRule<'a> {
    filter: Cow<'a, PreparedFilter>,
    value: Option<&'a str>,
    scope: &'a FilterScope,
    /// The custom properties at compile time, for a filter that reads them.
    properties: Option<Arc<PropertySnapshot>>,
}

impl<'a> PreparedRule<'a> {
    fn new(
        filter: Cow<'a, PreparedFilter>,
        value: Option<&'a str>,
        scope: &'a FilterScope,
    ) -> Self {
        let properties = filter
            .reads_properties()
            .then(|| scope.properties.as_ref())
            .flatten()
            .map(|source| Arc::clone(&source.snapshot()));
        Self {
            filter,
            value,
            scope,
            properties,
        }
    }
}

impl<'a> CompiledFilter<'a> {
    pub fn new(
        kind: &str,
        key: &str,
        method: &str,
        value: Option<&'a str>,
        scope: &'a FilterScope,
    ) -> Self {
        Self::System(PreparedRule::new(
            Cow::Owned(PreparedFilter::new(kind, key, method, value, scope)),
            value,
            scope,
        ))
    }

    /// Match a tag ID directly, as legacy collection rules do.
    pub fn has_tag(tag: &'a str) -> Self {
        Self::HasTag(tag)
    }

    /// Use the same scratch string for each document in the list.
    #[inline]
    pub fn matches(&self, doc: &DocFacts<'_>, scratch: &mut String) -> Option<bool> {
        Some(match self {
            Self::HasTag(tag) => doc.tags.iter().any(|id| id == tag),
            Self::ModeIs(mode) => doc.mode == *mode,
            Self::IncludeDocIds(ids) => ids.iter().any(|id| id == doc.id),
            Self::Title(title) => title.matches(doc.title, scratch),
            Self::System(rule) => {
                return rule.filter.matches(
                    rule.value,
                    rule.scope,
                    doc,
                    scratch,
                    rule.properties.as_deref(),
                );
            }
        })
    }
}

/// A lower-case search term for a document title.
#[derive(Clone, Debug)]
pub struct TitleFilter {
    needle: String,
    sigma: bool,
}

impl TitleFilter {
    pub(super) fn new(needle: &str) -> Self {
        let needle = needle.to_lowercase();
        let sigma = needle.contains(['σ', 'ς']);
        Self { needle, sigma }
    }

    pub(super) fn matches(&self, title: &str, scratch: &mut String) -> bool {
        let needle = &self.needle;
        if needle.is_empty() {
            return true;
        }
        if title.is_ascii() {
            return needle.is_ascii()
                && title
                    .as_bytes()
                    .windows(needle.len())
                    .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()));
        }
        if let [byte] = needle.as_bytes() {
            return title
                .chars()
                .flat_map(char::to_lowercase)
                .any(|ch| ch == char::from(*byte));
        }
        if self.sigma && title.contains('Σ') {
            // Greek capital sigma depends on its surrounding text.
            return title.to_lowercase().contains(needle);
        }
        scratch.clear();
        scratch.extend(title.chars().flat_map(char::to_lowercase));
        scratch.contains(needle)
    }
}

/// A saved collection compiled once for a document list.
pub struct CompiledCollection<'a> {
    include_ids: Vec<&'a [String]>,
    first_filter: Option<CompiledFilter<'a>>,
    filters: Vec<CompiledFilter<'a>>,
}

impl<'a> CompiledCollection<'a> {
    pub fn new(rules: &'a [CollectionRule]) -> Self {
        let mut collection = Self {
            include_ids: Vec::new(),
            first_filter: None,
            filters: Vec::new(),
        };
        for rule in rules {
            match rule.compile() {
                CompiledFilter::IncludeDocIds(ids) => collection.include_ids.push(ids),
                filter if collection.first_filter.is_none() => {
                    collection.first_filter = Some(filter)
                }
                filter => collection.filters.push(filter),
            }
        }
        collection
    }

    /// Use the same scratch string for each document in the list.
    #[inline]
    pub fn matches(&self, doc: &DocFacts<'_>, scratch: &mut String) -> bool {
        !doc.trashed
            && (self
                .include_ids
                .iter()
                .any(|ids| ids.iter().any(|id| id == doc.id))
                || filters_match(
                    self.first_filter
                        .iter()
                        .chain(&self.filters)
                        .map(|filter| filter.matches(doc, scratch)),
                ))
    }
}

impl CollectionRule {
    pub(super) fn compile(&self) -> CompiledFilter<'_> {
        match self {
            Self::HasTag(tag) => CompiledFilter::has_tag(tag),
            Self::ModeIs(mode) => CompiledFilter::ModeIs(mode),
            Self::TitleContains(needle) => CompiledFilter::Title(TitleFilter::new(needle)),
            Self::IncludeDocIds(ids) => CompiledFilter::IncludeDocIds(ids),
            Self::Filter(rule) => CompiledFilter::System(PreparedRule::new(
                Cow::Borrowed(rule.prepared()),
                rule.params.value.as_deref(),
                &rule.scope,
            )),
        }
    }
}

/// Whether a collection holds a document, as `CollectionService` decides: a document that is
/// not in Trash is in the collection when its ID is in an allow list or when it matches all
/// filters. A collection without filters matches only its allow list. When the first filter is
/// unsupported, no document matches the filters, and later unsupported filters are ignored.
pub fn collection_holds(rules: &[CollectionRule], doc: &DocFacts<'_>) -> bool {
    if doc.trashed {
        return false;
    }
    if rules
        .iter()
        .any(|rule| matches!(rule, CollectionRule::IncludeDocIds(ids) if ids.iter().any(|id| id == doc.id)))
    {
        return true;
    }
    let mut scratch = String::new();
    filters_match(
        rules
            .iter()
            .filter(|rule| !matches!(rule, CollectionRule::IncludeDocIds(_)))
            .map(|rule| match rule {
                CollectionRule::Filter(rule) => rule.matches_with_scratch(doc, &mut scratch),
                _ => rule.compile().matches(doc, &mut scratch),
            }),
    )
}

/// Apply collection filters in order. The first filter must match.
pub fn filters_match(mut results: impl Iterator<Item = Option<bool>>) -> bool {
    results.next() == Some(Some(true)) && results.all(|result| result != Some(false))
}
