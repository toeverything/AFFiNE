//! Workspace custom property columns and the property source that collection filters read.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard},
};

use affine_store::workspace_db::{DocCustomPropertyInfoRow, WorkspaceDb, WorkspaceDbTableName};

/// Workspace custom properties that remain, by property ID.
pub type PropertyColumns = BTreeMap<String, PropertyColumn>;

/// The type of a workspace custom property.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropertyKind {
    Text,
    Number,
    Checkbox,
    Date,
    /// A type that collection filters do not read.
    Other,
}

impl PropertyKind {
    pub fn parse(kind: &str) -> Self {
        match kind {
            "text" => Self::Text,
            "number" => Self::Number,
            "checkbox" => Self::Checkbox,
            "date" => Self::Date,
            _ => Self::Other,
        }
    }
}

/// One workspace custom property and its text values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PropertyColumn {
    pub kind: PropertyKind,
    /// The `custom:<id>` text value of each document that has one, by document ID.
    pub values: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspacePropertyKind {
    Tags,
    Mode,
    Journal,
    Template,
    CreatedAt,
    UpdatedAt,
    CreatedBy,
    UpdatedBy,
    EdgelessTheme,
    PageWidth,
}

impl WorkspacePropertyKind {
    fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "tags" => Self::Tags,
            "docPrimaryMode" => Self::Mode,
            "journal" => Self::Journal,
            "template" => Self::Template,
            "createdAt" => Self::CreatedAt,
            "updatedAt" => Self::UpdatedAt,
            "createdBy" => Self::CreatedBy,
            "updatedBy" => Self::UpdatedBy,
            "edgelessTheme" => Self::EdgelessTheme,
            "pageWidth" => Self::PageWidth,
            _ => return None,
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct PropertySnapshot {
    pub(super) columns: Arc<PropertyColumns>,
    pub(super) kinds: BTreeMap<String, WorkspacePropertyKind>,
    pub(super) template_docs: BTreeSet<String>,
    pub(super) creators: BTreeMap<String, String>,
    pub(super) updaters: BTreeMap<String, String>,
    pub(super) edgeless_themes: BTreeMap<String, String>,
}

/// The `DocProperties` fields that the built-in workspace property types read, collected
/// while a caller visits the table with `for_each_row_field`.
#[derive(Debug, Default)]
pub struct DocPropertyFacts {
    template_candidates: Vec<String>,
    creators: BTreeMap<String, String>,
    updaters: BTreeMap<String, String>,
    edgeless_themes: BTreeMap<String, String>,
}

impl DocPropertyFacts {
    /// Record one field of a live `DocProperties` row. Returns `true` when the field is one of
    /// these facts, so the caller can skip its other checks.
    pub fn visit(
        &mut self,
        doc: &str,
        field: &str,
        read_text: &dyn Fn() -> Option<String>,
    ) -> bool {
        let texts = match field {
            "isTemplate" => {
                self.template_candidates.push(doc.to_owned());
                return true;
            }
            "createdBy" => &mut self.creators,
            "updatedBy" => &mut self.updaters,
            "edgelessColorTheme" => &mut self.edgeless_themes,
            _ => return false,
        };
        if let Some(text) = read_text() {
            texts.insert(doc.to_owned(), text);
        }
        true
    }
}

/// Single-source built-in Edgeless theme value shared by filters and explorer display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgelessThemeValue {
    System,
    Light,
    Dark,
}

/// Borrowed built-in document properties from [`BuiltinPropertySnapshot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocBuiltinProperties<'a> {
    pub is_template: bool,
    pub edgeless_theme: EdgelessThemeValue,
    pub created_by: Option<&'a str>,
    pub updated_by: Option<&'a str>,
}

/// Immutable handle to the workspace's single-source built-in document properties snapshot.
#[derive(Clone, Debug, Default)]
pub struct BuiltinPropertySnapshot(Arc<PropertySnapshot>);

impl BuiltinPropertySnapshot {
    pub fn doc(&self, doc_id: &str) -> DocBuiltinProperties<'_> {
        let edgeless_theme = match self.0.edgeless_themes.get(doc_id).map(String::as_str) {
            Some("light") => EdgelessThemeValue::Light,
            Some("dark") => EdgelessThemeValue::Dark,
            _ => EdgelessThemeValue::System,
        };
        DocBuiltinProperties {
            is_template: self.0.template_docs.contains(doc_id),
            edgeless_theme,
            created_by: self
                .0
                .creators
                .get(doc_id)
                .map(String::as_str)
                .filter(|id| !id.is_empty()),
            updated_by: self
                .0
                .updaters
                .get(doc_id)
                .map(String::as_str)
                .filter(|id| !id.is_empty()),
        }
    }
}

pub struct PropertyReadGuard<'a>(RwLockReadGuard<'a, Arc<PropertySnapshot>>);

impl Deref for PropertyReadGuard<'_> {
    type Target = Arc<PropertyColumns>;

    fn deref(&self) -> &Self::Target {
        &self.0.columns
    }
}

/// The current custom properties of a workspace. A store replaces them when the property
/// tables change, and each filter reads the current properties.
#[derive(Debug, Default)]
pub struct PropertySource(RwLock<Arc<PropertySnapshot>>);

impl PropertySource {
    pub fn new(columns: PropertyColumns) -> Self {
        Self(RwLock::new(Arc::new(PropertySnapshot {
            columns: Arc::new(columns),
            ..PropertySnapshot::default()
        })))
    }

    pub(super) fn snapshot(&self) -> RwLockReadGuard<'_, Arc<PropertySnapshot>> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn read(&self) -> PropertyReadGuard<'_> {
        PropertyReadGuard(self.snapshot())
    }

    pub fn builtin_snapshot(&self) -> BuiltinPropertySnapshot {
        BuiltinPropertySnapshot(Arc::clone(&self.snapshot()))
    }

    pub fn replace(&self, columns: PropertyColumns) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(PropertySnapshot {
            columns: Arc::new(columns),
            ..PropertySnapshot::default()
        });
    }

    /// Resolve property IDs to the document fields used by the workspace property types.
    pub fn replace_workspace(&self, db: &WorkspaceDb) {
        let definitions = crate::WorkspaceSession::custom_property_definitions(db);
        let mut facts = DocPropertyFacts::default();
        if let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties) {
            table.for_each_row_field(|doc, field, read_text| {
                facts.visit(doc, field, read_text);
            });
        }
        self.replace_workspace_with_scanned(db, &definitions, read_property_columns(db), facts);
    }

    /// Resolve property IDs as [`Self::replace_workspace`] does, from tables that the caller
    /// already read. `definitions` must keep the deleted rows: a deleted built-in property
    /// stays out of the filters. Only the template candidates read their rows again.
    pub fn replace_workspace_with_scanned(
        &self,
        db: &WorkspaceDb,
        definitions: &[DocCustomPropertyInfoRow],
        columns: PropertyColumns,
        facts: DocPropertyFacts,
    ) {
        let mut snapshot = PropertySnapshot {
            columns: Arc::new(columns),
            creators: facts.creators,
            updaters: facts.updaters,
            edgeless_themes: facts.edgeless_themes,
            ..PropertySnapshot::default()
        };
        for (id, _, _) in crate::WorkspaceSession::BUILTIN_PROPERTIES {
            if definitions.iter().all(|row| row.id != id)
                && let Some(kind) = WorkspacePropertyKind::parse(id)
            {
                snapshot.kinds.insert(id.to_owned(), kind);
            }
        }
        for row in definitions
            .iter()
            .filter(|row| row.is_deleted != Some(true))
        {
            if let Some(kind) = WorkspacePropertyKind::parse(&row.property_type) {
                snapshot.kinds.insert(row.id.clone(), kind);
            }
        }
        if let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties) {
            snapshot.template_docs.extend(
                facts
                    .template_candidates
                    .into_iter()
                    .filter(|doc| table.get_row_bool(doc, "isTemplate") == Some(true)),
            );
        }
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(snapshot);
    }
}

impl PartialEq for PropertySource {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for PropertySource {}

/// The revisions of the property definition and document property tables of a workspace.
pub fn property_table_revisions(db: &WorkspaceDb) -> (Option<u64>, Option<u64>) {
    let revision = |table| db.db_table(table).map(|table| table.revision());
    (
        revision(WorkspaceDbTableName::DocCustomPropertyInfo),
        revision(WorkspaceDbTableName::DocProperties),
    )
}

/// Read the custom properties of a workspace and the text value of each document, in one
/// pass over each table.
pub fn read_property_columns(db: &WorkspaceDb) -> PropertyColumns {
    let mut columns: PropertyColumns = crate::collect_btree_map(
        db.db_table(WorkspaceDbTableName::DocCustomPropertyInfo)
            .and_then(|table| table.list_rows::<DocCustomPropertyInfoRow>().ok())
            .into_iter()
            .flatten()
            .filter(|row| row.is_deleted != Some(true))
            .map(|row| {
                let column = PropertyColumn {
                    kind: PropertyKind::parse(&row.property_type),
                    values: BTreeMap::new(),
                };
                (row.id, column)
            }),
    );
    let Some(table) = db
        .db_table(WorkspaceDbTableName::DocProperties)
        .filter(|_| !columns.is_empty())
    else {
        return columns;
    };
    table.for_each_row_field(|doc, field, read_text| {
        if let Some(id) = field.strip_prefix("custom:")
            && let Some(column) = columns.get_mut(id)
            && let Some(value) = read_text()
        {
            column.values.insert(doc.to_owned(), value);
        }
    });
    columns
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_snapshot_reads_single_source_template_theme_and_exact_member_ids() {
        let mut db = WorkspaceDb::new("ws-builtin-src", "u-1", 1);
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({
                "id": "doc-a",
                "isTemplate": true,
                "edgelessColorTheme": "dark",
                "createdBy": "u-author",
                "updatedBy": "  u-editor  ",
            }),
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({
                "id": "doc-b",
                "isTemplate": false,
                "edgelessColorTheme": "light",
                "createdBy": "",
            }),
        )
        .unwrap();

        let source = PropertySource::default();
        source.replace_workspace(&db);
        let snap = source.builtin_snapshot();
        assert_eq!(
            snap.doc("doc-a"),
            DocBuiltinProperties {
                is_template: true,
                edgeless_theme: EdgelessThemeValue::Dark,
                created_by: Some("u-author"),
                updated_by: Some("  u-editor  "),
            }
        );
        assert_eq!(
            snap.doc("doc-b"),
            DocBuiltinProperties {
                is_template: false,
                edgeless_theme: EdgelessThemeValue::Light,
                created_by: None,
                updated_by: None,
            }
        );
        assert_eq!(
            snap.doc("doc-missing"),
            DocBuiltinProperties {
                is_template: false,
                edgeless_theme: EdgelessThemeValue::System,
                created_by: None,
                updated_by: None,
            }
        );
    }
}
