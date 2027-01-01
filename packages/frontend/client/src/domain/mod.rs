//! Core L3 workspace domain models and services (`Workspace`, `Doc`, `Folder`, `Collection`,
//! `Tag`, `Favorite`, `Journal`, `Trash`) backed by a shared `Arc<Mutex<WorkspaceDirectory>>`.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
};

use affine_store::{
    directory::{DocDirectoryEntry, DocId, WorkspaceDirectory},
    workspace_db::{
        DocPropertiesRow, FavoriteRow, FolderRow, UserdataTableName, WorkspaceDbTableName,
        YjsTableDoc,
    },
};
use serde::{Deserialize, Serialize};

use crate::{ClientError, ClientResult};

mod filter;
mod properties;
pub mod tag_color;
pub use filter::*;
pub use properties::*;
use properties::{PropertySnapshot, WorkspacePropertyKind};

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

    /// Minutes that local time runs ahead of UTC at `ms` (`0` for the default UTC calendar).
    pub fn offset_minutes(&self, ms: i64) -> i32 {
        self.0
            .as_ref()
            .map_or(0, |offset_minutes| offset_minutes(ms))
    }

    /// The local date of a Unix time in milliseconds.
    pub fn date(&self, ms: i64) -> CivilDate {
        CivilDate::from_unix_ms(ms.saturating_add(i64::from(self.offset_minutes(ms)) * 60_000))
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
    /// filters by a custom property, `createdBy`, or `updatedBy`. These filters are errors
    /// without them.
    pub properties: Option<Arc<PropertySource>>,
    /// The IDs of the documents that the workspace publishes to the web, or `None` while they
    /// are unknown. `shared` filters are errors without them. A local workspace publishes none.
    pub shared: Option<BTreeSet<String>>,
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
        let dir = self.lock_directory();
        let (fav_doc_ids, journal_dates) = collect_doc_metadata(&dir, None);
        Ok(dir.with_entries(|entries| {
            entries
                .iter()
                .filter(|entry| !entry.trashed)
                .map(|entry| {
                    let journal_date = journal_dates.get(entry.id.as_str()).cloned();
                    let is_favorite = fav_doc_ids.contains(entry.id.as_str());
                    entry_ref_to_doc_model(entry, journal_date, is_favorite)
                })
                .collect()
        })?)
    }

    /// List soft-deleted documents in Trash.
    pub fn list_trash(&self) -> ClientResult<Vec<TrashItem>> {
        let mut items: Vec<(i64, TrashItem)> = Vec::new();
        self.lock_directory().db().root().for_each_page(|page| {
            if page.trashed && is_canonical_doc_id(&page.id) {
                items.push((
                    page.create_date_ms,
                    TrashItem {
                        doc_id: page.id.clone(),
                        title: page.title.clone(),
                        trashed_at_ms: page.updated_date_ms,
                    },
                ));
            }
        })?;
        crate::sort_slice_by(&mut items, |a, b| {
            a.0.cmp(&b.0).then_with(|| a.1.doc_id.cmp(&b.1.doc_id))
        });
        Ok(items.into_iter().map(|(_, item)| item).collect())
    }

    /// List daily journal entries ordered by date (`YYYY-MM-DD`).
    pub fn list_journals(&self) -> ClientResult<Vec<JournalEntry>> {
        let dir = self.lock_directory();
        let mut journal_dates = dir
            .db()
            .db_table(WorkspaceDbTableName::DocProperties)
            .map(|table| collect_journal_dates(table, None))
            .unwrap_or_default();
        if journal_dates.is_empty() {
            return Ok(Vec::new());
        }
        let mut journals = Vec::with_capacity(journal_dates.len());
        dir.db().root().for_each_page(|page| {
            if !page.trashed
                && is_canonical_doc_id(&page.id)
                && let Some(date) = journal_dates.remove(page.id.as_str())
            {
                journals.push(JournalEntry {
                    date,
                    doc_id: page.id.clone(),
                    title: page.title.clone(),
                });
            }
        })?;
        crate::sort_slice_by(&mut journals, |a, b| {
            a.date.cmp(&b.date).then_with(|| a.doc_id.cmp(&b.doc_id))
        });
        Ok(journals)
    }

    /// Aggregate tags across active documents.
    pub fn list_tags(&self) -> ClientResult<Vec<TagModel>> {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        {
            let dir = self.lock_directory();
            dir.db().root().for_each_page(|page| {
                if !page.trashed && is_canonical_doc_id(&page.id) {
                    for tag in &page.tags {
                        if let Some(count) = counts.get_mut(tag.as_str()) {
                            *count += 1;
                        } else {
                            counts.insert(tag.clone(), 1);
                        }
                    }
                }
            })?;
        }
        for id in self.tag_palette.keys() {
            if !counts.contains_key(id.as_str()) {
                counts.insert(id.clone(), 0);
            }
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
        let dir = self.lock_directory();
        let filters: Vec<_> = col.rules.iter().map(CollectionRule::compile).collect();
        let mut scratch = String::new();
        let needs_metadata = col.rules.iter().any(rule_reads_journal_or_favorite);

        if !needs_metadata {
            let matched: Vec<DocDirectoryEntry> = dir.with_entries(|entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        !entry.trashed && {
                            let facts = entry_facts(entry, false, false);
                            filters
                                .iter()
                                .all(|rule| rule.matches(&facts, &mut scratch) == Some(true))
                        }
                    })
                    .cloned()
                    .collect()
            })?;
            if matched.is_empty() {
                return Ok(Vec::new());
            }
            let matched_ids: Vec<&str> = matched.iter().map(|e| e.id.as_str()).collect();
            let (fav_doc_ids, journal_dates) = collect_doc_metadata(&dir, Some(&matched_ids));
            return Ok(matched
                .into_iter()
                .map(|entry| {
                    let journal_date = journal_dates.get(entry.id.as_str()).cloned();
                    let is_favorite = fav_doc_ids.contains(entry.id.as_str());
                    entry_to_doc_model(entry, journal_date, is_favorite)
                })
                .collect());
        }

        let (fav_doc_ids, journal_dates) = collect_doc_metadata(&dir, None);
        Ok(dir.with_entries(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    if entry.trashed {
                        return None;
                    }
                    let is_favorite = fav_doc_ids.contains(entry.id.as_str());
                    let journal_date = journal_dates.get(entry.id.as_str());
                    let facts = entry_facts(entry, is_favorite, journal_date.is_some());
                    filters
                        .iter()
                        .all(|rule| rule.matches(&facts, &mut scratch) == Some(true))
                        .then(|| entry_ref_to_doc_model(entry, journal_date.cloned(), is_favorite))
                })
                .collect()
        })?)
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
        crate::sort_slice_by(&mut rows, |a, b| {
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
        crate::sort_slice_by(&mut items, |a, b| {
            a.index.cmp(&b.index).then_with(|| a.key.cmp(&b.key))
        });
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
}

fn is_canonical_doc_id(id: &str) -> bool {
    !id.is_empty() && !id.starts_with("db$") && !id.starts_with("userdata$")
}

fn collect_doc_metadata(
    dir: &WorkspaceDirectory,
    selected: Option<&[&str]>,
) -> (HashSet<String>, HashMap<String, String>) {
    let only_ids: Option<HashSet<&str>> = selected.map(|ids| ids.iter().copied().collect());
    let fav_doc_ids = dir
        .db()
        .userdata_table(UserdataTableName::Favorite)
        .map(|table| collect_favorite_doc_ids(table, only_ids.as_ref()))
        .unwrap_or_default();
    let journal_dates = dir
        .db()
        .db_table(WorkspaceDbTableName::DocProperties)
        .map(|table| collect_journal_dates(table, selected))
        .unwrap_or_default();
    (fav_doc_ids, journal_dates)
}

fn collect_journal_dates(
    table: &YjsTableDoc,
    selected: Option<&[&str]>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut cur_pk_buf = String::new();
    let mut has_cur = false;
    let mut has_valid_id = false;
    let mut journal: Option<String> = None;
    let mut visit = |row_pk: &str, field: &str, read: &dyn Fn() -> Option<String>| {
        if !has_cur || row_pk != cur_pk_buf.as_str() {
            let taken = journal.take();
            if has_cur
                && has_valid_id
                && let Some(date) = taken
            {
                out.insert(cur_pk_buf.clone(), date);
            }
            cur_pk_buf.clear();
            cur_pk_buf.push_str(row_pk);
            has_cur = true;
            has_valid_id = false;
        }
        match field {
            "id" if read().is_some() => has_valid_id = true,
            "journal" => {
                if let Some(date) = read() {
                    journal = Some(date);
                }
            }
            _ => {}
        }
    };
    if let Some(keys) = selected {
        table.for_each_selected_row_field(keys, |k, f, r| visit(k, f, r));
    } else {
        table.for_each_row_field(|k, f, r| visit(k, f, r));
    }
    if has_cur
        && has_valid_id
        && let Some(date) = journal
    {
        out.insert(cur_pk_buf, date);
    }
    out
}

fn collect_favorite_doc_ids(
    table: &YjsTableDoc,
    only_ids: Option<&HashSet<&str>>,
) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut cur_pk_buf = String::new();
    let mut has_cur = false;
    let mut doc_id: Option<String> = None;
    let mut has_valid_index = false;
    table.for_each_row_field(|row_pk, field, read| {
        if !has_cur || row_pk != cur_pk_buf.as_str() {
            if let Some(id) = doc_id.take()
                && has_cur
                && has_valid_index
            {
                out.insert(id);
            }
            cur_pk_buf.clear();
            cur_pk_buf.push_str(row_pk);
            has_cur = true;
            has_valid_index = false;
        }
        match field {
            "key" => {
                doc_id = read().and_then(|key| {
                    let id = key.strip_prefix("doc:")?;
                    if only_ids.is_some_and(|set| !set.contains(id)) {
                        return None;
                    }
                    Some(id.to_owned())
                });
            }
            "index" if read().is_some() => has_valid_index = true,
            _ => {}
        }
    });
    if let Some(id) = doc_id
        && has_cur
        && has_valid_index
    {
        out.insert(id);
    }
    out
}

fn rule_reads_journal_or_favorite(rule: &CollectionRule) -> bool {
    let CollectionRule::Filter(filter) = rule else {
        return false;
    };
    let params = filter.params();
    params.kind == "property"
        || (params.kind == "system" && matches!(params.key.as_str(), "favorite" | "journal"))
}

fn entry_facts(entry: &DocDirectoryEntry, favorite: bool, journal: bool) -> DocFacts<'_> {
    DocFacts {
        id: entry.id.as_str(),
        title: &entry.title,
        tags: &entry.tags,
        mode: entry.mode.as_str(),
        page_width: None,
        favorite,
        journal,
        trashed: entry.trashed,
        created: Some(entry.create_date_ms),
        updated: entry.updated_date_ms,
    }
}

fn entry_to_doc_model(
    entry: DocDirectoryEntry,
    journal_date: Option<String>,
    is_favorite: bool,
) -> DocModel {
    DocModel {
        id: entry.id.as_str().to_string(),
        title: entry.title,
        mode: entry.mode.as_str().to_string(),
        create_date_ms: entry.create_date_ms,
        updated_date_ms: entry.updated_date_ms,
        trashed: entry.trashed,
        tags: entry.tags,
        journal_date,
        is_favorite,
    }
}

fn entry_ref_to_doc_model(
    entry: &DocDirectoryEntry,
    journal_date: Option<String>,
    is_favorite: bool,
) -> DocModel {
    DocModel {
        id: entry.id.as_str().to_string(),
        title: entry.title.clone(),
        mode: entry.mode.as_str().to_string(),
        create_date_ms: entry.create_date_ms,
        updated_date_ms: entry.updated_date_ms,
        trashed: entry.trashed,
        tags: entry.tags.clone(),
        journal_date,
        is_favorite,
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
    fn updated_at_filter_keeps_a_missing_update_time() {
        let filter = |method: &str| {
            FilterRule::new(
                FilterParams {
                    kind: "system".into(),
                    key: "updatedAt".into(),
                    method: method.into(),
                    value: None,
                },
                Arc::new(FilterScope::default()),
            )
        };
        let mut entry = DocDirectoryEntry {
            id: DocId::new("page").unwrap(),
            title: String::new(),
            mode: DocMode::Page,
            create_date_ms: 1_794_376_800_000,
            updated_date_ms: None,
            trashed: false,
            tags: Vec::new(),
        };
        for (updated, empty) in [(None, true), (Some(entry.create_date_ms), false)] {
            entry.updated_date_ms = updated;
            let doc = entry_facts(&entry, false, true);
            assert_eq!(doc.updated, updated);
            assert_eq!(is_empty_journal(doc.journal, doc.updated), empty);
            assert_eq!(filter("is-empty").matches(&doc), Some(empty));
            assert_eq!(filter("is-not-empty").matches(&doc), Some(!empty));
            assert!(!is_empty_journal(false, doc.updated));
        }
    }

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

    #[test]
    fn evaluate_collection_preserves_favorite_and_journal_and_short_circuits_empty_matches() {
        let mut db = WorkspaceDb::new("ws-col-meta", "u1", 1);
        db.initialize_meta().unwrap();
        let mut svc = WorkspaceDomainService::new(WorkspaceDirectory::new(db));

        let d1 = svc
            .lock_directory()
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-meta-1").unwrap(),
                title: "Daily Standup".into(),
                mode: DocMode::Page,
                now_ms: 100,
            })
            .unwrap()
            .doc_id;
        let _d2 = svc
            .lock_directory()
            .create_doc(CreateDocRequest {
                id: CreateDocId::from_op("op-meta-2").unwrap(),
                title: "Design Doc".into(),
                mode: DocMode::Page,
                now_ms: 200,
            })
            .unwrap()
            .doc_id;

        svc.add_favorite(format!("doc:{}", d1.as_str()), "a0")
            .unwrap();
        svc.set_journal_date(&d1, "2026-12-09").unwrap();
        svc.upsert_collection(CollectionModel {
            id: "col-hit".into(),
            name: "Standups".into(),
            rules: vec![CollectionRule::TitleContains("standup".into())],
        });
        svc.upsert_collection(CollectionModel {
            id: "col-miss".into(),
            name: "Empty".into(),
            rules: vec![CollectionRule::TitleContains("nonexistent-xyz".into())],
        });

        let hit = svc.evaluate_collection("col-hit").unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].id, d1.as_str());
        assert!(hit[0].is_favorite);
        assert_eq!(hit[0].journal_date.as_deref(), Some("2026-12-09"));

        assert!(svc.evaluate_collection("col-miss").unwrap().is_empty());
        assert!(svc.evaluate_collection("missing-col").unwrap().is_empty());
    }

    #[test]
    fn corrupt_favorite_and_doc_properties_rows_missing_required_fields_are_skipped() {
        use y_octo::{Any, DocOptions, Value};

        let mut db = WorkspaceDb::new("ws-corrupt", "u1", 1);
        db.initialize_meta().unwrap();
        let mut svc = WorkspaceDomainService::new(WorkspaceDirectory::new(db));

        let make_doc = |svc: &WorkspaceDomainService, op: &str, title: &str| {
            svc.lock_directory()
                .create_doc(CreateDocRequest {
                    id: CreateDocId::from_op(op).unwrap(),
                    title: title.into(),
                    mode: DocMode::Page,
                    now_ms: 100,
                })
                .unwrap()
                .doc_id
        };
        let d_bad_fav = make_doc(&svc, "op-c1", "Bad Fav");
        let d_good_fav = make_doc(&svc, "op-c2", "Good Fav");
        let d_bad_prop = make_doc(&svc, "op-c3", "Bad Prop");
        let d_good_prop = make_doc(&svc, "op-c4", "Good Prop");

        // Favorite row missing required `index` must be skipped; row with separate row_pk and valid
        // `key` + `index` must be included.
        let fav_doc = DocOptions::from_identity(2, "userdata$u1$favorite".into()).build();
        let mut bad_fav_map = fav_doc.get_or_create_map("fav-bad").unwrap();
        bad_fav_map
            .insert(
                "key".to_string(),
                Value::Any(Any::String(format!("doc:{}", d_bad_fav.as_str()))),
            )
            .unwrap();
        let mut good_fav_map = fav_doc.get_or_create_map("fav-pk-differs").unwrap();
        good_fav_map
            .insert(
                "key".to_string(),
                Value::Any(Any::String(format!("doc:{}", d_good_fav.as_str()))),
            )
            .unwrap();
        good_fav_map
            .insert("index".to_string(), Value::Any(Any::String("a0".into())))
            .unwrap();
        let fav_update = fav_doc.encode_update_v1().unwrap();
        svc.lock_directory()
            .db_mut()
            .load_userdata_table(UserdataTableName::Favorite, &fav_update)
            .unwrap();

        // DocProperties row missing required `id` must be skipped; valid row is included.
        let prop_doc = DocOptions::from_identity(2, "db$docProperties".into()).build();
        let mut bad_prop_map = prop_doc.get_or_create_map(d_bad_prop.as_str()).unwrap();
        bad_prop_map
            .insert(
                "journal".to_string(),
                Value::Any(Any::String("2026-12-01".into())),
            )
            .unwrap();
        let mut good_prop_map = prop_doc.get_or_create_map(d_good_prop.as_str()).unwrap();
        good_prop_map
            .insert(
                "id".to_string(),
                Value::Any(Any::String(d_good_prop.as_str().to_string())),
            )
            .unwrap();
        good_prop_map
            .insert(
                "journal".to_string(),
                Value::Any(Any::String("2026-12-02".into())),
            )
            .unwrap();
        let prop_update = prop_doc.encode_update_v1().unwrap();
        svc.lock_directory()
            .db_mut()
            .load_db_table(WorkspaceDbTableName::DocProperties, &prop_update)
            .unwrap();

        let docs = svc.list_docs().unwrap();
        let by_id: BTreeMap<&str, &DocModel> = docs.iter().map(|d| (d.id.as_str(), d)).collect();
        assert!(!by_id[d_bad_fav.as_str()].is_favorite);
        assert!(by_id[d_good_fav.as_str()].is_favorite);
        assert_eq!(by_id[d_bad_prop.as_str()].journal_date, None);
        assert_eq!(
            by_id[d_good_prop.as_str()].journal_date.as_deref(),
            Some("2026-12-02")
        );

        // Verify `fav-pk-differs` and corrupt rows across `!needs_metadata` and `needs_metadata`
        // collection evaluations as well as `list_docs()`.
        svc.upsert_collection(CollectionModel {
            id: "col-good-fav".into(),
            name: "Good Fav".into(),
            rules: vec![CollectionRule::TitleContains("Good Fav".into())],
        });
        svc.upsert_collection(CollectionModel {
            id: "col-bad-fav".into(),
            name: "Bad Fav".into(),
            rules: vec![CollectionRule::TitleContains("Bad Fav".into())],
        });
        svc.upsert_collection(CollectionModel {
            id: "col-good-prop".into(),
            name: "Good Prop".into(),
            rules: vec![CollectionRule::TitleContains("Good Prop".into())],
        });
        svc.upsert_collection(CollectionModel {
            id: "col-bad-prop".into(),
            name: "Bad Prop".into(),
            rules: vec![CollectionRule::TitleContains("Bad Prop".into())],
        });
        svc.upsert_collection(CollectionModel {
            id: "col-fav-meta".into(),
            name: "Favorites".into(),
            rules: vec![CollectionRule::Filter(FilterRule::new(
                FilterParams {
                    kind: "system".into(),
                    key: "favorite".into(),
                    method: "is".into(),
                    value: Some("true".into()),
                },
                Arc::new(FilterScope::default()),
            ))],
        });

        let good_fav_no_meta = svc.evaluate_collection("col-good-fav").unwrap();
        assert_eq!(good_fav_no_meta.len(), 1);
        assert_eq!(good_fav_no_meta[0].id, d_good_fav.as_str());
        assert!(good_fav_no_meta[0].is_favorite);

        let bad_fav_no_meta = svc.evaluate_collection("col-bad-fav").unwrap();
        assert_eq!(bad_fav_no_meta.len(), 1);
        assert!(!bad_fav_no_meta[0].is_favorite);

        let good_prop_no_meta = svc.evaluate_collection("col-good-prop").unwrap();
        assert_eq!(good_prop_no_meta.len(), 1);
        assert_eq!(
            good_prop_no_meta[0].journal_date.as_deref(),
            Some("2026-12-02")
        );

        let bad_prop_no_meta = svc.evaluate_collection("col-bad-prop").unwrap();
        assert_eq!(bad_prop_no_meta.len(), 1);
        assert_eq!(bad_prop_no_meta[0].journal_date, None);

        let fav_with_meta = svc.evaluate_collection("col-fav-meta").unwrap();
        assert_eq!(fav_with_meta.len(), 1);
        assert_eq!(fav_with_meta[0].id, d_good_fav.as_str());
        assert!(fav_with_meta[0].is_favorite);
    }

    #[test]
    fn is_canonical_doc_id_matches_doc_id_validation() {
        for candidate in [
            "",
            "db$",
            "db$folders",
            "db$docProperties",
            "userdata$",
            "userdata$u1$favorite",
            "doc-1",
            "abc123",
            "xdb$1",
            "xuserdata$1",
        ] {
            assert_eq!(
                is_canonical_doc_id(candidate),
                DocId::new(candidate).is_ok(),
                "mismatch for {candidate:?}"
            );
        }
    }

    #[test]
    fn domain_queries_match_reference_for_1000_docs() {
        use y_octo::{Any, DocOptions, Value};

        let mut db = WorkspaceDb::new("ws-1k", "u1", 1);
        db.initialize_meta().unwrap();
        let mut svc = WorkspaceDomainService::new(WorkspaceDirectory::new(db));
        svc.register_tag_meta("tag-00", "Tag Zero", "red");
        svc.register_tag_meta("tag-unused", "Unused", "blue");

        let mut trashed_indices = Vec::new();
        for i in 0..1_000 {
            let create_ms = match i {
                // Deliberate same-timestamp tie-break docs (both active and trashed).
                981 | 982 => 5_000,
                _ => 1_000 + i as i64,
            };
            let doc_id = svc
                .lock_directory()
                .create_doc(CreateDocRequest {
                    id: CreateDocId::from_op(&format!("op-1k-{i}")).unwrap(),
                    title: if i % 20 == 0 {
                        format!("Alpha Doc {i}")
                    } else {
                        format!("Note {i}")
                    },
                    mode: if i % 3 == 0 {
                        DocMode::Edgeless
                    } else {
                        DocMode::Page
                    },
                    now_ms: create_ms,
                })
                .unwrap()
                .doc_id;
            let tags = vec![
                format!("tag-{:02}", i % 50),
                format!("tag-{:02}", (i + 7) % 50),
            ];
            svc.lock_directory()
                .db_mut()
                .set_page_tags(doc_id.as_str(), &tags)
                .unwrap();

            if i % 5 == 0 {
                svc.add_favorite(format!("doc:{}", doc_id.as_str()), format!("a{i:04}"))
                    .unwrap();
            }
            // Exactly 20 active journals (plus 1 trashed journal below) and extra DocProperties rows.
            let is_trashed_candidate = (981..=990).contains(&i);
            let has_journal = (i < 400 && i % 20 == 1) || i == 981;
            if i % 2 == 0 || has_journal {
                svc.lock_directory()
                    .db_mut()
                    .upsert_db_row(
                        WorkspaceDbTableName::DocProperties,
                        &DocPropertiesRow {
                            id: doc_id.as_str().to_string(),
                            primary_mode: Some("page".into()),
                            edgeless_color_theme: None,
                            journal: has_journal.then(|| format!("2026-12-{:02}", (i % 28) + 1)),
                            page_width: None,
                            is_template: None,
                            integration_type: None,
                            created_by: None,
                            updated_by: None,
                            custom_fields: BTreeMap::from([(
                                "custom:k".into(),
                                serde_json::json!(i),
                            )]),
                        },
                    )
                    .unwrap();
            }
            if is_trashed_candidate {
                trashed_indices.push((i, doc_id));
            }
        }

        // Trash 10 docs with updated_date_ms reversed relative to create_date_ms.
        for (idx, doc_id) in trashed_indices {
            svc.lock_directory()
                .trash_doc(&doc_id, 50_000 - (idx as i64) * 100)
                .unwrap();
        }

        // Inject non-canonical `db$*`, `userdata$*`, and empty IDs into `meta.pages`.
        {
            let mut dir = svc.lock_directory();
            let snapshot = dir.db().root().encode_update_v1().unwrap();
            let mut peer = DocOptions::from_identity(99, "ws-1k".into()).build();
            peer.apply_update_from_binary_v1(&snapshot).unwrap();
            let before = peer.get_state_vector();
            let meta = peer.get_or_create_map("meta").unwrap();
            let Some(Value::Array(mut pages)) = meta.get("pages") else {
                panic!("meta.pages missing");
            };
            for (bad_id, trashed) in [
                ("db$ghost", false),
                ("db$trashed", true),
                ("userdata$u1$ghost", true),
                ("", true),
            ] {
                let mut m = peer.create_map().unwrap();
                m.insert("id".into(), Value::Any(Any::String(bad_id.into())))
                    .unwrap();
                m.insert(
                    "title".into(),
                    Value::Any(Any::String("Alpha Ghost".into())),
                )
                .unwrap();
                m.insert("createDate".into(), Value::Any(Any::BigInt64(500)))
                    .unwrap();
                m.insert(
                    "trash".into(),
                    Value::Any(if trashed { Any::True } else { Any::False }),
                )
                .unwrap();
                pages.push(Value::Map(m)).unwrap();
            }
            let diff = peer.encode_state_as_update_v1(&before).unwrap();
            dir.db_mut().apply_remote_root_update(&diff).unwrap();
        }

        // Reference projections using `query_docs` + naive `get_row::<DocPropertiesRow>` + `list_favorites()`.
        let (reference_docs, reference_trash, reference_journals, reference_tags) = {
            let fav_keys: BTreeSet<String> = svc
                .list_favorites()
                .unwrap()
                .into_iter()
                .map(|f| f.key)
                .collect();
            let dir = svc.lock_directory();
            let props = dir.db().db_table(WorkspaceDbTableName::DocProperties);
            let active_page = dir
                .query_docs(
                    &affine_store::directory::DocQuery {
                        include_trashed: false,
                        ..Default::default()
                    },
                    None,
                )
                .unwrap();
            let trashed_page = dir
                .query_docs(
                    &affine_store::directory::DocQuery {
                        include_trashed: true,
                        ..Default::default()
                    },
                    None,
                )
                .unwrap();

            let mut ref_journals = Vec::new();
            let mut ref_tag_counts: BTreeMap<String, usize> = BTreeMap::new();
            let ref_docs: Vec<DocModel> = active_page
                .entries
                .into_iter()
                .map(|entry| {
                    for tag in &entry.tags {
                        *ref_tag_counts.entry(tag.clone()).or_insert(0) += 1;
                    }
                    let journal_date = props
                        .and_then(|t| t.get_row::<DocPropertiesRow>(entry.id.as_str()).ok())
                        .flatten()
                        .and_then(|r| r.journal);
                    if let Some(ref date) = journal_date {
                        ref_journals.push(JournalEntry {
                            date: date.clone(),
                            doc_id: entry.id.as_str().to_string(),
                            title: entry.title.clone(),
                        });
                    }
                    let is_favorite = fav_keys.contains(&format!("doc:{}", entry.id.as_str()));
                    entry_to_doc_model(entry, journal_date, is_favorite)
                })
                .collect();
            ref_journals.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.doc_id.cmp(&b.doc_id)));

            for id in svc.tag_palette.keys() {
                ref_tag_counts.entry(id.clone()).or_insert(0);
            }
            let ref_tags: Vec<TagModel> = ref_tag_counts
                .into_iter()
                .map(|(id, doc_count)| {
                    let (name, color) = svc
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
                .collect();

            let ref_trash: Vec<TrashItem> = trashed_page
                .entries
                .into_iter()
                .filter(|e| e.trashed)
                .map(|e| TrashItem {
                    doc_id: e.id.as_str().to_string(),
                    title: e.title,
                    trashed_at_ms: e.updated_date_ms,
                })
                .collect();

            (ref_docs, ref_trash, ref_journals, ref_tags)
        };

        assert_eq!(svc.list_docs().unwrap(), reference_docs);
        assert_eq!(svc.list_trash().unwrap(), reference_trash);
        assert_eq!(svc.list_journals().unwrap(), reference_journals);
        assert_eq!(svc.list_tags().unwrap(), reference_tags);
        assert_eq!(reference_trash.len(), 10);
        assert_eq!(reference_journals.len(), 20);
        assert_eq!(reference_tags.len(), 51);

        svc.upsert_collection(CollectionModel {
            id: "col-alpha".into(),
            name: "Alpha".into(),
            rules: vec![CollectionRule::TitleContains("alpha".into())],
        });
        let expected_alpha: Vec<_> = reference_docs
            .iter()
            .filter(|d| d.title.to_ascii_lowercase().contains("alpha"))
            .cloned()
            .collect();
        assert_eq!(expected_alpha.len(), 50);
        assert_eq!(
            svc.evaluate_collection("col-alpha").unwrap(),
            expected_alpha
        );

        svc.upsert_collection(CollectionModel {
            id: "col-fav-journal".into(),
            name: "FavJournal".into(),
            rules: vec![
                CollectionRule::Filter(FilterRule::new(
                    FilterParams {
                        kind: "system".into(),
                        key: "favorite".into(),
                        method: "is".into(),
                        value: Some("true".into()),
                    },
                    Arc::new(FilterScope::default()),
                )),
                CollectionRule::Filter(FilterRule::new(
                    FilterParams {
                        kind: "system".into(),
                        key: "journal".into(),
                        method: "is".into(),
                        value: Some("true".into()),
                    },
                    Arc::new(FilterScope::default()),
                )),
            ],
        });
        let expected_fav_journal: Vec<_> = reference_docs
            .iter()
            .filter(|d| d.is_favorite && d.journal_date.is_some())
            .cloned()
            .collect();
        assert_eq!(
            svc.evaluate_collection("col-fav-journal").unwrap(),
            expected_fav_journal
        );
    }
}
