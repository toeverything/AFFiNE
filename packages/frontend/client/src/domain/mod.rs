//! Core L3 workspace domain models and services (`Workspace`, `Doc`, `Folder`, `Collection`,
//! `Tag`, `Favorite`, `Journal`, `Trash`) backed by a shared `Arc<Mutex<WorkspaceDirectory>>`.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard},
};

use affine_store::{
    directory::{DocId, WorkspaceDirectory},
    workspace_db::{
        DocCustomPropertyInfoRow, DocPropertiesRow, FavoriteRow, FolderRow, UserdataTableName,
        WorkspaceDb, WorkspaceDbTableName,
    },
};
use serde::{Deserialize, Serialize};

use crate::{ClientError, ClientResult};

mod filter;
pub use filter::*;

/// High-level workspace identity and sync flavour.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceModel {
    pub id: String,
    pub name: String,
    pub flavour: String,
    pub is_cloud: bool,
}

/// Projected document summary in the L3 client domain.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocModel {
    pub id: String,
    pub title: String,
    pub mode: String,
    pub create_date_ms: i64,
    pub updated_date_ms: Option<i64>,
    pub trashed: bool,
    pub tags: Vec<String>,
    pub journal_date: Option<String>,
    pub is_favorite: bool,
}

/// Tree node in the workspace folder hierarchy (`db$folders`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderNode {
    pub id: String,
    pub parent_id: Option<String>,
    pub node_type: String,
    pub data: String,
    pub index: String,
}

/// A calendar date as days since `1970-01-01`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CivilDate(i32);

impl CivilDate {
    pub fn from_ymd(year: i32, month: u32, day: u32) -> Option<Self> {
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let days = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        if !(1..=12).contains(&month) || day == 0 || day > days[month as usize - 1] {
            return None;
        }
        // Days from civil, after Howard Hinnant.
        let year = if month <= 2 { year - 1 } else { year };
        let era = year.div_euclid(400);
        let year_of_era = year - era * 400;
        let month_index = (month as i32 + 9) % 12;
        let day_of_year = (153 * month_index + 2) / 5 + day as i32 - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        Some(Self(era * 146_097 + day_of_era - 719_468))
    }

    /// Parse `YYYY-MM-DD`.
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let number = |range: std::ops::Range<usize>| {
            text.get(range)
                .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|part| part.parse().ok())
        };
        Self::from_ymd(number(0..4)? as i32, number(5..7)?, number(8..10)?)
    }

    /// The UTC date of a Unix time in milliseconds.
    pub fn from_unix_ms(ms: i64) -> Self {
        Self(ms.div_euclid(86_400_000) as i32)
    }

    pub fn ymd(self) -> (i32, u32, u32) {
        let days = self.0 + 719_468;
        let era = days.div_euclid(146_097);
        let day_of_era = days - era * 146_097;
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_index = (5 * day_of_year + 2) / 153;
        let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
        let month = if month_index < 10 {
            month_index + 3
        } else {
            month_index - 9
        } as u32;
        (year_of_era + era * 400 + i32::from(month <= 2), month, day)
    }

    pub fn add_days(self, days: i32) -> Self {
        Self(self.0 + days)
    }

    /// The first day of the method's relative range: weeks start on Sunday.
    fn range_start(self, method: &str) -> Option<Self> {
        let (year, month, _) = self.ymd();
        match method {
            "last-3-days" => Some(self.add_days(-3)),
            "last-7-days" => Some(self.add_days(-7)),
            "last-15-days" => Some(self.add_days(-15)),
            "last-30-days" => Some(self.add_days(-30)),
            // 1970-01-01 was a Thursday.
            "this-week" => Some(self.add_days(-(self.0 + 4).rem_euclid(7))),
            "this-month" => Self::from_ymd(year, month, 1),
            "this-quarter" => Self::from_ymd(year, (month - 1) / 3 * 3 + 1, 1),
            "this-year" => Self::from_ymd(year, 1, 1),
            _ => None,
        }
    }
}

impl std::fmt::Display for CivilDate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (year, month, day) = self.ymd();
        write!(f, "{year:04}-{month:02}-{day:02}")
    }
}

/// The local time zone that splits times into calendar days, as `dayjs` does in the web
/// client. The default is UTC.
#[derive(Clone, Default)]
pub struct LocalCalendar(Option<Arc<dyn Fn(i64) -> i32 + Send + Sync>>);

impl LocalCalendar {
    /// A calendar whose `offset_minutes` tells how many minutes the local time runs ahead of
    /// UTC at a Unix time in milliseconds.
    pub fn new(offset_minutes: impl Fn(i64) -> i32 + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(offset_minutes)))
    }

    /// The local date of a Unix time in milliseconds.
    pub fn date(&self, ms: i64) -> CivilDate {
        let offset = self
            .0
            .as_ref()
            .map_or(0, |offset_minutes| offset_minutes(ms));
        CivilDate::from_unix_ms(ms.saturating_add(i64::from(offset) * 60_000))
    }
}

impl std::fmt::Debug for LocalCalendar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "LocalCalendar(local)"
        } else {
            "LocalCalendar(UTC)"
        })
    }
}

impl PartialEq for LocalCalendar {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        }
    }
}

impl Eq for LocalCalendar {}

/// Workspace facts that filters read besides the document itself.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FilterScope {
    /// The current local date. Relative date methods match nothing without it.
    pub today: Option<CivilDate>,
    /// The zone that turns document times into local dates.
    pub calendar: LocalCalendar,
    /// Defined tag IDs, or `None` when the workspace has no tag table and every tag counts.
    pub tags: Option<BTreeSet<String>>,
    /// Creation times in Unix milliseconds by document ID. Documents not in this map were
    /// created today.
    pub created: BTreeMap<String, i64>,
    /// The custom properties of the workspace. A store reads them only when a collection
    /// filters by a custom property. Custom property filters are errors without them.
    pub properties: Option<Arc<PropertySource>>,
}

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
enum WorkspacePropertyKind {
    Tags,
    Mode,
    Journal,
    Template,
    CreatedAt,
    UpdatedAt,
    CreatedBy,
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
            "edgelessTheme" => Self::EdgelessTheme,
            "pageWidth" => Self::PageWidth,
            _ => return None,
        })
    }
}

#[derive(Debug, Default)]
struct PropertySnapshot {
    columns: Arc<PropertyColumns>,
    kinds: BTreeMap<String, WorkspacePropertyKind>,
    template_docs: BTreeSet<String>,
    creators: BTreeMap<String, String>,
    edgeless_themes: BTreeMap<String, String>,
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

    fn snapshot(&self) -> RwLockReadGuard<'_, Arc<PropertySnapshot>> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn read(&self) -> PropertyReadGuard<'_> {
        PropertyReadGuard(self.snapshot())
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
        let mut snapshot = PropertySnapshot {
            columns: Arc::new(read_property_columns(db)),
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
            .into_iter()
            .filter(|row| row.is_deleted != Some(true))
        {
            if let Some(kind) = WorkspacePropertyKind::parse(&row.property_type) {
                snapshot.kinds.insert(row.id, kind);
            }
        }
        if let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties) {
            let mut templates = Vec::new();
            table.for_each_row_field(|doc, field, read_text| match field {
                "isTemplate" => templates.push(doc.to_owned()),
                "createdBy" => {
                    if let Some(id) = read_text() {
                        snapshot.creators.insert(doc.to_owned(), id);
                    }
                }
                "edgelessColorTheme" => {
                    if let Some(theme) = read_text() {
                        snapshot.edgeless_themes.insert(doc.to_owned(), theme);
                    }
                }
                _ => {}
            });
            snapshot
                .template_docs
                .extend(templates.into_iter().filter(|doc| {
                    table
                        .get_raw_row(doc)
                        .and_then(|row| row.get("isTemplate").and_then(serde_json::Value::as_bool))
                        == Some(true)
                }));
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
    let mut columns: PropertyColumns = db
        .db_table(WorkspaceDbTableName::DocCustomPropertyInfo)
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
        })
        .collect();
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

/// User-defined collection grouping documents by explicit IDs and filter rules.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionModel {
    pub id: String,
    pub name: String,
    pub rules: Vec<CollectionRule>,
}

/// Tag descriptor with document count.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagModel {
    pub id: String,
    pub name: String,
    pub color: String,
    pub doc_count: usize,
}

/// Pinned favorite entry (`userdata$<uid>$favorite`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoriteItem {
    pub key: String,
    pub index: String,
}

/// Daily journal entry keyed by `YYYY-MM-DD`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalEntry {
    pub date: String,
    pub doc_id: String,
    pub title: String,
}

/// Soft-deleted document in workspace Trash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashItem {
    pub doc_id: String,
    pub title: String,
    pub trashed_at_ms: Option<i64>,
}

/// L3 domain service projecting and mutating workspace entities over a shared [`WorkspaceDirectory`].
pub struct WorkspaceDomainService {
    directory: Arc<Mutex<WorkspaceDirectory>>,
    collections: BTreeMap<String, CollectionModel>,
    tag_palette: BTreeMap<String, (String, String)>,
}

impl WorkspaceDomainService {
    /// Wrap a newly owned [`WorkspaceDirectory`] in a shared single-root-writer handle.
    pub fn new(directory: WorkspaceDirectory) -> Self {
        Self::from_shared(Arc::new(Mutex::new(directory)))
    }

    /// Attach to an existing shared [`WorkspaceDirectory`] (shared with [`crate::StoreBackedDocDirectory`]).
    pub fn from_shared(directory: Arc<Mutex<WorkspaceDirectory>>) -> Self {
        Self {
            directory,
            collections: BTreeMap::new(),
            tag_palette: BTreeMap::new(),
        }
    }

    pub fn shared_directory(&self) -> Arc<Mutex<WorkspaceDirectory>> {
        Arc::clone(&self.directory)
    }

    pub fn lock_directory(&self) -> MutexGuard<'_, WorkspaceDirectory> {
        self.directory.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn register_tag_meta(
        &mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        color: impl Into<String>,
    ) {
        self.tag_palette
            .insert(id.into(), (name.into(), color.into()));
    }

    pub fn upsert_collection(&mut self, collection: CollectionModel) {
        self.collections.insert(collection.id.clone(), collection);
    }

    /// List all non-trashed documents enriched with `journal` and `favorite` metadata.
    pub fn list_docs(&self) -> ClientResult<Vec<DocModel>> {
        let fav_keys = self.favorite_keys()?;
        let dir = self.lock_directory();
        let props_table = dir.db().db_table(WorkspaceDbTableName::DocProperties);
        let page = dir.query_docs(
            &affine_store::directory::DocQuery {
                include_trashed: false,
                ..Default::default()
            },
            None,
        )?;

        let mut docs = Vec::with_capacity(page.entries.len());
        for entry in page.entries {
            let journal_date = props_table
                .and_then(|t| t.get_row::<DocPropertiesRow>(entry.id.as_str()).ok())
                .flatten()
                .and_then(|r| r.journal);
            let fav_key = format!("doc:{}", entry.id.as_str());
            docs.push(DocModel {
                id: entry.id.as_str().to_string(),
                title: entry.title,
                mode: entry.mode.as_str().to_string(),
                create_date_ms: entry.create_date_ms,
                updated_date_ms: entry.updated_date_ms,
                trashed: entry.trashed,
                tags: entry.tags,
                journal_date,
                is_favorite: fav_keys.contains(&fav_key),
            });
        }
        Ok(docs)
    }

    /// List soft-deleted documents in Trash.
    pub fn list_trash(&self) -> ClientResult<Vec<TrashItem>> {
        let page = self.lock_directory().query_docs(
            &affine_store::directory::DocQuery {
                include_trashed: true,
                ..Default::default()
            },
            None,
        )?;
        Ok(page
            .entries
            .into_iter()
            .filter(|e| e.trashed)
            .map(|e| TrashItem {
                doc_id: e.id.as_str().to_string(),
                title: e.title,
                trashed_at_ms: e.updated_date_ms,
            })
            .collect())
    }

    /// List daily journal entries ordered by date (`YYYY-MM-DD`).
    pub fn list_journals(&self) -> ClientResult<Vec<JournalEntry>> {
        let mut journals: Vec<JournalEntry> = self
            .list_docs()?
            .into_iter()
            .filter_map(|doc| {
                doc.journal_date.map(|date| JournalEntry {
                    date,
                    doc_id: doc.id,
                    title: doc.title,
                })
            })
            .collect();
        journals.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.doc_id.cmp(&b.doc_id)));
        Ok(journals)
    }

    /// Aggregate tags across active documents.
    pub fn list_tags(&self) -> ClientResult<Vec<TagModel>> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for doc in self.list_docs()? {
            for tag in doc.tags {
                *counts.entry(tag).or_insert(0) += 1;
            }
        }
        for id in self.tag_palette.keys() {
            counts.entry(id.clone()).or_insert(0);
        }
        Ok(counts
            .into_iter()
            .map(|(id, doc_count)| {
                let (name, color) = self
                    .tag_palette
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| (id.clone(), "default".to_string()));
                TagModel {
                    id,
                    name,
                    color,
                    doc_count,
                }
            })
            .collect())
    }

    /// Evaluate a collection's rules against active documents.
    pub fn evaluate_collection(&self, collection_id: &str) -> ClientResult<Vec<DocModel>> {
        let Some(col) = self.collections.get(collection_id) else {
            return Ok(Vec::new());
        };
        let docs = self.list_docs()?;
        let filters: Vec<_> = col.rules.iter().map(CollectionRule::compile).collect();
        let mut scratch = String::new();
        Ok(docs
            .into_iter()
            .filter(|doc| {
                let facts = doc.facts();
                filters
                    .iter()
                    .all(|rule| rule.matches(&facts, &mut scratch) == Some(true))
            })
            .collect())
    }

    /// Upsert a folder node in `db$folders`.
    pub fn upsert_folder(&mut self, node: FolderNode) -> ClientResult<()> {
        self.lock_directory().db_mut().upsert_db_row(
            WorkspaceDbTableName::Folders,
            &FolderRow {
                id: node.id,
                parent_id: node.parent_id,
                data: node.data,
                folder_type: node.node_type,
                index: node.index,
            },
        )?;
        Ok(())
    }

    /// List all folder nodes from `db$folders` sorted by `(parent_id, index, id)`.
    pub fn list_folders(&self) -> ClientResult<Vec<FolderNode>> {
        let dir = self.lock_directory();
        let Some(table) = dir.db().db_table(WorkspaceDbTableName::Folders) else {
            return Ok(Vec::new());
        };
        let mut rows: Vec<FolderNode> = table
            .list_rows::<FolderRow>()?
            .into_iter()
            .map(|r| FolderNode {
                id: r.id,
                parent_id: r.parent_id,
                node_type: r.folder_type,
                data: r.data,
                index: r.index,
            })
            .collect();
        rows.sort_by(|a, b| {
            a.parent_id
                .cmp(&b.parent_id)
                .then_with(|| a.index.cmp(&b.index))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(rows)
    }

    /// Pin a favorite item in `userdata$<uid>$favorite`.
    pub fn add_favorite(
        &mut self,
        key: impl Into<String>,
        index: impl Into<String>,
    ) -> ClientResult<()> {
        self.lock_directory().db_mut().upsert_userdata_row(
            UserdataTableName::Favorite,
            &FavoriteRow {
                key: key.into(),
                index: index.into(),
            },
        )?;
        Ok(())
    }

    /// List favorites from `userdata$<uid>$favorite` ordered by fractional index.
    pub fn list_favorites(&self) -> ClientResult<Vec<FavoriteItem>> {
        let dir = self.lock_directory();
        let Some(table) = dir.db().userdata_table(UserdataTableName::Favorite) else {
            return Ok(Vec::new());
        };
        let mut items: Vec<FavoriteItem> = table
            .list_rows::<FavoriteRow>()?
            .into_iter()
            .map(|r| FavoriteItem {
                key: r.key,
                index: r.index,
            })
            .collect();
        items.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.key.cmp(&b.key)));
        Ok(items)
    }

    /// Mark an existing non-trashed document as a daily journal entry for `date` (`YYYY-MM-DD`).
    ///
    /// Rejects missing/trashed documents and tombstoned rows, and preserves all existing
    /// `DocPropertiesRow` fields (including `primaryMode = edgeless` and custom fields).
    pub fn set_journal_date(&mut self, doc_id: &DocId, date: &str) -> ClientResult<()> {
        let mut dir = self.lock_directory();
        let entry = dir
            .get_doc(doc_id)?
            .filter(|e| !e.trashed)
            .ok_or_else(|| ClientError::DocNotFound(doc_id.as_str().to_string()))?;

        let existing_row =
            if let Some(table) = dir.db().db_table(WorkspaceDbTableName::DocProperties) {
                if table.is_soft_deleted(doc_id.as_str())? {
                    return Err(ClientError::RowTombstoned(doc_id.as_str().to_string()));
                }
                table.get_row::<DocPropertiesRow>(doc_id.as_str())?
            } else {
                None
            };

        let mut row = existing_row.unwrap_or_else(|| DocPropertiesRow {
            id: doc_id.as_str().to_string(),
            primary_mode: Some(entry.mode.as_str().to_string()),
            edgeless_color_theme: None,
            journal: None,
            page_width: None,
            is_template: None,
            integration_type: None,
            created_by: None,
            updated_by: None,
            custom_fields: BTreeMap::new(),
        });
        row.journal = Some(date.to_string());
        dir.db_mut()
            .upsert_db_row(WorkspaceDbTableName::DocProperties, &row)?;
        Ok(())
    }

    fn favorite_keys(&self) -> ClientResult<Vec<String>> {
        Ok(self.list_favorites()?.into_iter().map(|f| f.key).collect())
    }
}

impl DocModel {
    fn facts(&self) -> DocFacts<'_> {
        DocFacts {
            id: &self.id,
            title: &self.title,
            tags: &self.tags,
            mode: &self.mode,
            page_width: None,
            favorite: self.is_favorite,
            journal: self.journal_date.is_some(),
            trashed: self.trashed,
            created: Some(self.create_date_ms),
            updated: Some(self.updated_date_ms.unwrap_or(self.create_date_ms)),
        }
    }
}

#[cfg(test)]
mod tests {
    use affine_store::{
        directory::{CreateDocId, CreateDocRequest, DocMode},
        workspace_db::WorkspaceDb,
    };
    use blocksuite_editor::{EditorDocMode, WorkspaceDocDirectory};

    use super::*;
    use crate::doc_directory::StoreBackedDocDirectory;

    #[test]
    fn domain_service_projects_docs_folders_collections_favorites_journals_and_trash() {
        let mut db = WorkspaceDb::new("ws-dom", "u1", 1);
        db.initialize_meta().unwrap();
        let mut svc = WorkspaceDomainService::new(WorkspaceDirectory::new(db));

        let d1 = svc
            .lock_directory()
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-1").unwrap(),
                title: "Daily Standup".into(),
                mode: DocMode::Edgeless,
                now_ms: 100,
            })
            .unwrap()
            .doc_id;
        let d2 = svc
            .lock_directory()
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-2").unwrap(),
                title: "Trash Candidate".into(),
                mode: DocMode::Page,
                now_ms: 200,
            })
            .unwrap()
            .doc_id;

        // Seed existing Edgeless DocProperties fields before calling set_journal_date.
        svc.lock_directory()
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &DocPropertiesRow {
                    id: d1.as_str().to_string(),
                    primary_mode: Some("edgeless".into()),
                    edgeless_color_theme: Some("dark".into()),
                    journal: None,
                    page_width: Some("fullWidth".into()),
                    is_template: Some(true),
                    integration_type: None,
                    created_by: Some("u1".into()),
                    updated_by: Some("u1".into()),
                    custom_fields: BTreeMap::from([(
                        "custom:priority".into(),
                        serde_json::json!("high"),
                    )]),
                },
            )
            .unwrap();
        svc.set_journal_date(&d1, "2026-11-25").unwrap();
        let preserved = svc
            .lock_directory()
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .unwrap()
            .get_row::<DocPropertiesRow>(d1.as_str())
            .unwrap()
            .unwrap();
        assert_eq!(preserved.primary_mode.as_deref(), Some("edgeless"));
        assert_eq!(preserved.journal.as_deref(), Some("2026-11-25"));
        assert_eq!(preserved.page_width.as_deref(), Some("fullWidth"));
        assert_eq!(
            preserved.custom_fields.get("custom:priority"),
            Some(&serde_json::json!("high"))
        );

        // Tombstoned DocProperties row MUST NOT be revived by set_journal_date.
        svc.lock_directory()
            .db_mut()
            .soft_delete_db_row(WorkspaceDbTableName::DocProperties, d1.as_str())
            .unwrap();
        assert_eq!(
            svc.set_journal_date(&d1, "2026-11-26"),
            Err(ClientError::RowTombstoned(d1.as_str().to_string()))
        );

        svc.add_favorite(format!("doc:{}", d1.as_str()), "a0")
            .unwrap();
        svc.upsert_folder(FolderNode {
            id: "f-1".into(),
            parent_id: None,
            node_type: "folder".into(),
            data: "Projects".into(),
            index: "a0".into(),
        })
        .unwrap();
        svc.upsert_collection(CollectionModel {
            id: "col-1".into(),
            name: "Standups".into(),
            rules: vec![CollectionRule::TitleContains("standup".into())],
        });
        svc.lock_directory().trash_doc(&d2, 300).unwrap();

        assert_eq!(svc.list_trash().unwrap().len(), 1);
        assert_eq!(svc.list_folders().unwrap().len(), 1);
        assert_eq!(svc.evaluate_collection("col-1").unwrap().len(), 1);
    }

    #[test]
    fn property_columns_read_text_values_of_remaining_properties_and_rows() {
        let mut db = WorkspaceDb::new("ws", "u1", 1);
        let info = WorkspaceDbTableName::DocCustomPropertyInfo;
        let values = WorkspaceDbTableName::DocProperties;
        for row in [
            serde_json::json!({"id": "state", "type": "text"}),
            serde_json::json!({"id": "gone", "type": "text", "isDeleted": true}),
            serde_json::json!({"id": "rank", "type": "rating"}),
        ] {
            db.upsert_db_row(info, &row).unwrap();
        }
        for row in [
            serde_json::json!({"id": "a", "custom:state": "ready", "custom:gone": "old"}),
            serde_json::json!({"id": "b", "custom:state": 5, "custom:rank": "3"}),
            serde_json::json!({"id": "c", "custom:state": "trashed row"}),
        ] {
            db.upsert_db_row(values, &row).unwrap();
        }
        db.soft_delete_db_row(values, "c").unwrap();
        let columns = read_property_columns(&db);
        let read: Vec<_> = columns
            .iter()
            .map(|(id, column)| (id.as_str(), column.kind, column.values.clone()))
            .collect();
        assert_eq!(
            read,
            [
                (
                    "rank",
                    PropertyKind::Other,
                    BTreeMap::from([("b".to_owned(), "3".to_owned())])
                ),
                (
                    "state",
                    PropertyKind::Text,
                    BTreeMap::from([("a".to_owned(), "ready".to_owned())])
                ),
            ]
        );
    }

    #[test]
    fn shared_single_root_writer_exposes_linked_doc_immediately_in_domain_service() {
        let mut db = WorkspaceDb::new("ws-shared", "u1", 1);
        db.initialize_meta().unwrap();
        let shared = Arc::new(Mutex::new(WorkspaceDirectory::new(db)));

        let mut editor_dir = StoreBackedDocDirectory::from_shared(Arc::clone(&shared), 500);
        let domain_svc = WorkspaceDomainService::from_shared(Arc::clone(&shared));

        let created = editor_dir
            .create_linked_doc("Shared Note", EditorDocMode::Page, Some("intent-shared"))
            .unwrap();
        let docs = domain_svc.list_docs().unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].id, created.id.as_str());
        assert_eq!(docs[0].title, "Shared Note");
    }
}
