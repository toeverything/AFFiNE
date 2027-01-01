//! Per-workspace explorer display preferences, pinned collections, and batch property snapshots.

use std::collections::{BTreeMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use affine_client::WorkspaceSession;
use affine_store::workspace_db::{
    DocCustomPropertyInfoRow, PinnedCollectionRow, WorkspaceDb, WorkspaceDbTableName,
};
use serde::{Deserialize, Serialize};

use super::{DesktopDocStore, stored_ms};
#[cfg(test)]
use super::{PendingUpdates, SessionWriter};
use crate::split_view::DesktopRoute;

const STORAGE_PREFIX: &str = "affine.desktop.explorerPrefs.";

/// Route dimension for explorer display preferences (`All Docs` / `Collection` / `Tag`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerRouteScope {
    #[default]
    AllDocs,
    Collection,
    Tag,
}

impl ExplorerRouteScope {
    pub(crate) fn from_route(route: &DesktopRoute) -> Self {
        match route {
            DesktopRoute::Collection(_) => Self::Collection,
            DesktopRoute::Tag(_) => Self::Tag,
            _ => Self::AllDocs,
        }
    }
}

/// Explorer layout mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerViewMode {
    #[default]
    List,
    Grid,
    Masonry,
}

/// Document sort dimension matching `0.27.5` `OrderByList` (`allowInOrderBy`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerOrder {
    #[default]
    Updated,
    Created,
    Title,
    Tags,
    CreatedBy,
    UpdatedBy,
    EdgelessTheme,
    PageWidth,
    Template,
    DocPrimaryMode,
    Journal,
    Property(String),
}

/// Document grouping dimension matching `0.27.5` `GroupByList`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "key", rename_all = "camelCase")]
pub enum ExplorerGroupBy {
    CreatedAt,
    UpdatedAt,
    CreatedBy,
    UpdatedBy,
    Tags,
    Favourites,
    DocPrimaryMode,
    EdgelessTheme,
    PageWidth,
    Template,
    Journal,
    Property(String),
}

impl ExplorerGroupBy {
    pub(crate) fn label(&self, custom_defs: &[DocCustomPropertyInfoRow]) -> String {
        match self {
            Self::CreatedAt => "Created".into(),
            Self::UpdatedAt => "Updated".into(),
            Self::CreatedBy => "Created by".into(),
            Self::UpdatedBy => "Last edited by".into(),
            Self::Tags => "Tags".into(),
            Self::Favourites => "Favourites".into(),
            Self::DocPrimaryMode => "Doc mode".into(),
            Self::EdgelessTheme => "Edgeless theme".into(),
            Self::PageWidth => "Page width".into(),
            Self::Template => "Template".into(),
            Self::Journal => "Journal".into(),
            Self::Property(id) => custom_defs
                .iter()
                .find(|def| &def.id == id)
                .and_then(|def| def.name.as_deref())
                .filter(|name| !name.is_empty())
                .unwrap_or("Property")
                .to_owned(),
        }
    }
}

/// Display, grouping, ordering, and quick-action preferences for one route + view mode.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayPreference {
    pub group_by: Option<ExplorerGroupBy>,
    pub order: ExplorerOrder,
    pub ascending: bool,
    pub display_properties: Vec<String>,
    pub show_doc_icon: bool,
    pub show_doc_preview: bool,
    pub quick_favorite: bool,
    pub quick_split: bool,
    pub quick_tab: bool,
    pub quick_trash: bool,
    pub quick_select: bool,
}

impl Default for DisplayPreference {
    fn default() -> Self {
        Self::default_for(ExplorerViewMode::List)
    }
}

impl DisplayPreference {
    pub fn default_for(view: ExplorerViewMode) -> Self {
        Self {
            group_by: (view == ExplorerViewMode::List).then_some(ExplorerGroupBy::UpdatedAt),
            order: ExplorerOrder::Updated,
            ascending: false,
            display_properties: vec![
                "system:createdAt".into(),
                "system:updatedAt".into(),
                "system:createdBy".into(),
                "system:tags".into(),
            ],
            show_doc_icon: true,
            show_doc_preview: true,
            quick_favorite: true,
            quick_split: false,
            quick_tab: false,
            quick_trash: false,
            quick_select: false,
        }
    }

    pub(crate) fn has_property(&self, key: &str) -> bool {
        self.display_properties
            .iter()
            .any(|existing| existing == key)
    }

    pub(crate) fn toggle_property(&mut self, key: &str) {
        if let Some(index) = self
            .display_properties
            .iter()
            .position(|existing| existing == key)
        {
            self.display_properties.remove(index);
        } else {
            self.display_properties.push(key.to_owned());
        }
    }

    pub(crate) fn has_custom_property(&self, id: &str) -> bool {
        self.display_properties
            .iter()
            .any(|existing| existing.strip_prefix("property:") == Some(id))
    }

    pub(crate) fn toggle_custom_property(&mut self, id: &str) {
        if let Some(index) = self
            .display_properties
            .iter()
            .position(|existing| existing.strip_prefix("property:") == Some(id))
        {
            self.display_properties.remove(index);
        } else {
            self.display_properties.push(format!("property:{id}"));
        }
    }

    /// Hash of fields that alter document row layout or rendered content.
    pub(crate) fn row_layout_hash(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.display_properties.hash(&mut hasher);
        self.show_doc_icon.hash(&mut hasher);
        self.show_doc_preview.hash(&mut hasher);
        self.quick_favorite.hash(&mut hasher);
        self.quick_split.hash(&mut hasher);
        self.quick_tab.hash(&mut hasher);
        self.quick_trash.hash(&mut hasher);
        self.quick_select.hash(&mut hasher);
        hasher.finish()
    }
}

fn default_masonry_prefs() -> DisplayPreference {
    DisplayPreference::default_for(ExplorerViewMode::Masonry)
}

/// View mode + separate `List` / `Grid` / `Masonry` display preferences for one route scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteExplorerState {
    pub view: ExplorerViewMode,
    pub list: DisplayPreference,
    pub grid: DisplayPreference,
    #[serde(default = "default_masonry_prefs")]
    pub masonry: DisplayPreference,
}

impl Default for RouteExplorerState {
    fn default() -> Self {
        Self {
            view: ExplorerViewMode::List,
            list: DisplayPreference::default_for(ExplorerViewMode::List),
            grid: DisplayPreference::default_for(ExplorerViewMode::Grid),
            masonry: DisplayPreference::default_for(ExplorerViewMode::Masonry),
        }
    }
}

impl RouteExplorerState {
    pub(crate) fn active_prefs(&self) -> &DisplayPreference {
        match self.view {
            ExplorerViewMode::List => &self.list,
            ExplorerViewMode::Grid => &self.grid,
            ExplorerViewMode::Masonry => &self.masonry,
        }
    }

    pub(crate) fn active_prefs_mut(&mut self) -> &mut DisplayPreference {
        match self.view {
            ExplorerViewMode::List => &mut self.list,
            ExplorerViewMode::Grid => &mut self.grid,
            ExplorerViewMode::Masonry => &mut self.masonry,
        }
    }
}

/// Persisted explorer state for one workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceExplorerPrefs {
    pub scopes: BTreeMap<ExplorerRouteScope, RouteExplorerState>,
    pub pinned_collections: Vec<String>,
    pub active_pinned_collection: Option<String>,
    #[serde(default)]
    pub pinned_seeded_from_db: bool,
}

impl WorkspaceExplorerPrefs {
    pub(crate) fn route_state(&mut self, scope: ExplorerRouteScope) -> &mut RouteExplorerState {
        self.scopes.entry(scope).or_default()
    }

    pub(crate) fn active_prefs(
        &mut self,
        scope: ExplorerRouteScope,
    ) -> (ExplorerViewMode, &DisplayPreference) {
        let state = self.route_state(scope);
        (state.view, state.active_prefs())
    }

    pub(crate) fn pin_collection(&mut self, col_id: &str) -> bool {
        if self.pinned_collections.iter().any(|id| id == col_id) {
            return false;
        }
        self.pinned_collections.push(col_id.to_owned());
        true
    }

    /// Remove the pin after the workspace accepts the change.
    pub(crate) fn unpin_collection(&mut self, col_id: &str, remove: impl FnOnce() -> bool) -> bool {
        let Some(index) = self.pinned_collections.iter().position(|id| id == col_id) else {
            return false;
        };
        let is_active = self.active_pinned_collection.as_deref() == Some(col_id);
        let previous = index
            .checked_sub(1)
            .filter(|_| is_active)
            .and_then(|prev| self.pinned_collections.get(prev))
            .cloned();
        if !remove() {
            return false;
        }
        self.pinned_collections.remove(index);
        if is_active {
            self.active_pinned_collection = previous;
        }
        true
    }

    /// Drop pinned or active collection IDs that no longer exist in the workspace.
    pub(crate) fn reconcile_collections(&mut self, valid_ids: &HashSet<&str>) -> bool {
        let before_len = self.pinned_collections.len();
        self.pinned_collections
            .retain(|id| valid_ids.contains(id.as_str()));
        let mut changed = self.pinned_collections.len() != before_len;
        if let Some(active) = self.active_pinned_collection.as_deref()
            && (!valid_ids.contains(active)
                || !self.pinned_collections.iter().any(|id| id == active))
        {
            self.active_pinned_collection = None;
            changed = true;
        }
        changed
    }
}

/// Key-value storage abstraction for diff-gated preference persistence.
pub(crate) trait PrefsStorageBackend {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&mut self, key: &str, value: &str);
}

#[derive(Default)]
struct PlatformPrefsStorage;

impl PrefsStorageBackend for PlatformPrefsStorage {
    fn get(&self, key: &str) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        {
            get_local_storage(key)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = key;
            None
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        #[cfg(target_arch = "wasm32")]
        {
            set_local_storage(key, value);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (key, value);
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_storage {
    use wasm_bindgen::prelude::wasm_bindgen;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["globalThis", "localStorage"], js_name = getItem, catch)]
        fn get_item(key: &str) -> Result<Option<String>, wasm_bindgen::JsValue>;

        #[wasm_bindgen(js_namespace = ["globalThis", "localStorage"], js_name = setItem, catch)]
        fn set_item(key: &str, value: &str) -> Result<(), wasm_bindgen::JsValue>;
    }

    pub(super) fn get(key: &str) -> Option<String> {
        get_item(key).ok().flatten()
    }

    pub(super) fn set(key: &str, value: &str) {
        let _ = set_item(key, value);
    }
}

#[cfg(target_arch = "wasm32")]
fn get_local_storage(key: &str) -> Option<String> {
    wasm_storage::get(key)
}

#[cfg(target_arch = "wasm32")]
fn set_local_storage(key: &str, value: &str) {
    wasm_storage::set(key, value);
}

/// Per-window / per-session explorer preference manager with diff-gated storage writes.
pub(crate) struct ExplorerPrefsStore {
    workspaces: Vec<(String, WorkspaceExplorerPrefs)>,
    last_saved_json: BTreeMap<String, String>,
    bound_ids: Vec<(String, usize)>,
    pin_revisions: BTreeMap<String, u64>,
    storage: Box<dyn PrefsStorageBackend>,
}

impl Default for ExplorerPrefsStore {
    fn default() -> Self {
        Self::with_backend(Box::new(PlatformPrefsStorage))
    }
}

impl ExplorerPrefsStore {
    pub(crate) fn with_backend(storage: Box<dyn PrefsStorageBackend>) -> Self {
        Self {
            workspaces: Vec::new(),
            last_saved_json: BTreeMap::new(),
            bound_ids: Vec::new(),
            pin_revisions: BTreeMap::new(),
            storage,
        }
    }

    fn storage_key(workspace_id: &str) -> String {
        format!("{STORAGE_PREFIX}{workspace_id}")
    }

    pub(crate) fn workspace_prefs(&mut self, workspace_id: &str) -> &mut WorkspaceExplorerPrefs {
        let index = match self.workspace_index(workspace_id) {
            Ok(index) => index,
            Err(index) => {
                self.workspaces.insert(
                    index,
                    (workspace_id.to_owned(), WorkspaceExplorerPrefs::default()),
                );
                index
            }
        };
        &mut self.workspaces[index].1
    }

    fn workspace_index(&self, workspace_id: &str) -> Result<usize, usize> {
        self.workspaces
            .binary_search_by(|(key, _)| key.as_str().cmp(workspace_id))
    }

    pub(crate) fn sync_workspace_prefs_with_local(
        &mut self,
        workspace_id: &str,
        store: &DesktopDocStore,
        bind_id: usize,
        load_local: impl FnOnce() -> Option<String>,
        save_local: &mut dyn FnMut(&str, &str) -> bool,
    ) {
        let new_workspace = self.workspace_index(workspace_id).is_err();
        let binding = self
            .bound_ids
            .binary_search_by(|(key, _)| key.as_str().cmp(workspace_id));
        let bind_changed =
            bind_id != 0 && binding.ok().map(|index| self.bound_ids[index].1) != Some(bind_id);
        let local_raw = bind_changed.then(load_local).flatten();
        let reload = new_workspace || (bind_changed && local_raw.is_some());
        let save_to_new_binding = bind_changed
            && local_raw.is_none()
            && self.last_saved_json.remove(workspace_id).is_some();
        if bind_changed {
            match binding {
                Ok(index) => self.bound_ids[index].1 = bind_id,
                Err(index) => self
                    .bound_ids
                    .insert(index, (workspace_id.to_owned(), bind_id)),
            }
        }

        let revision = store.derived.meta_rev;
        if !reload && !bind_changed && self.pin_revisions.get(workspace_id) == Some(&revision) {
            return;
        }
        self.pin_revisions.insert(workspace_id.to_owned(), revision);
        let has_db_table = store.has_pinned_collections_table();
        if reload {
            let raw = if bind_id == 0 {
                self.storage.get(&Self::storage_key(workspace_id))
            } else {
                local_raw
            };
            let loaded = raw.and_then(|raw| {
                let parsed = serde_json::from_str::<WorkspaceExplorerPrefs>(&raw).ok()?;
                self.last_saved_json.insert(workspace_id.to_owned(), raw);
                Some(parsed)
            });
            if let Some(prefs) = loaded {
                *self.workspace_prefs(workspace_id) = prefs;
            }
        }

        let prefs = self.workspace_prefs(workspace_id);
        if !prefs.pinned_seeded_from_db || has_db_table {
            prefs.pinned_collections = store.pinned_collection_ids_from_db();
            prefs.pinned_seeded_from_db = true;
        }

        let valid_ids: HashSet<&str> = store
            .collections
            .iter()
            .map(|col| col.id.as_str())
            .collect();
        let changed = prefs.reconcile_collections(&valid_ids);
        if save_to_new_binding || (changed && self.last_saved_json.contains_key(workspace_id)) {
            self.persist_with(workspace_id, save_local);
        }
    }

    pub(crate) fn workspace_prefs_with_local(
        &mut self,
        workspace_id: &str,
        store: &DesktopDocStore,
        bind_id: usize,
        load_local: impl FnOnce() -> Option<String>,
        save_local: &mut dyn FnMut(&str, &str) -> bool,
    ) -> &mut WorkspaceExplorerPrefs {
        self.sync_workspace_prefs_with_local(workspace_id, store, bind_id, load_local, save_local);
        self.workspace_prefs(workspace_id)
    }

    pub(crate) fn persist_with(
        &mut self,
        workspace_id: &str,
        save_local: &mut dyn FnMut(&str, &str) -> bool,
    ) -> bool {
        let Ok(index) = self.workspace_index(workspace_id) else {
            return false;
        };
        let Ok(json) = serde_json::to_string(&self.workspaces[index].1) else {
            return false;
        };
        if self.last_saved_json.get(workspace_id) == Some(&json) {
            return false;
        }
        if !save_local(workspace_id, &json) {
            self.last_saved_json.remove(workspace_id);
            return false;
        }
        self.storage.set(&Self::storage_key(workspace_id), &json);
        self.last_saved_json.insert(workspace_id.to_owned(), json);
        true
    }
}

/// Batch-loaded `27C` custom property definitions, values, and created dates for explorer grouping/rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExplorerPropertySnapshot {
    pub custom_defs: Vec<DocCustomPropertyInfoRow>,
    pub custom_values: BTreeMap<String, BTreeMap<String, String>>,
    pub created_at_ms: BTreeMap<String, i64>,
}

fn read_property_snapshot(db: &WorkspaceDb, visible_ids: &[String]) -> ExplorerPropertySnapshot {
    let custom_defs: Vec<DocCustomPropertyInfoRow> =
        WorkspaceSession::custom_property_definitions(db)
            .into_iter()
            .filter(|def| {
                def.is_deleted != Some(true)
                    && !super::SYSTEM_PROPERTIES
                        .iter()
                        .any(|(id, _, _)| *id == def.id)
            })
            .collect();
    let mut custom_values: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    if !custom_defs.is_empty()
        && !visible_ids.is_empty()
        && let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties)
    {
        let mut seen = HashSet::with_capacity(visible_ids.len());
        let mut unique_ids = Vec::with_capacity(visible_ids.len());
        for id in visible_ids {
            if seen.insert(id.as_str()) {
                unique_ids.push(id.as_str());
            }
        }
        let custom_def_ids: HashSet<&str> = custom_defs.iter().map(|def| def.id.as_str()).collect();
        let mut cur_pk_buf = String::new();
        let mut has_cur = false;
        let mut per_doc: BTreeMap<String, String> = BTreeMap::new();
        table.for_each_selected_row_field(&unique_ids, |row_pk, field, read_text| {
            if !has_cur || row_pk != cur_pk_buf.as_str() {
                if has_cur && !per_doc.is_empty() {
                    custom_values.insert(cur_pk_buf.clone(), std::mem::take(&mut per_doc));
                }
                cur_pk_buf.clear();
                cur_pk_buf.push_str(row_pk);
                has_cur = true;
            }
            let Some(prop_id) = field.strip_prefix("custom:") else {
                return;
            };
            if !custom_def_ids.contains(prop_id) {
                return;
            }
            let Some(raw) = read_text() else {
                return;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return;
            }
            let value = if trimmed.len() == raw.len() {
                raw
            } else {
                trimmed.to_owned()
            };
            per_doc.insert(prop_id.to_owned(), value);
        });
        if has_cur && !per_doc.is_empty() {
            custom_values.insert(cur_pk_buf, per_doc);
        }
    }
    let mut created_at_ms = BTreeMap::new();
    let _ = db.root().for_each_page(|page| {
        if let Some(ms) = stored_ms(page.create_date_ms) {
            created_at_ms.insert(page.id.clone(), ms);
        }
    });
    ExplorerPropertySnapshot {
        custom_defs,
        custom_values,
        created_at_ms,
    }
}

fn read_pinned_rows_from_db(db: &WorkspaceDb) -> Vec<PinnedCollectionRow> {
    let Some(table) = db.db_table(WorkspaceDbTableName::PinnedCollections) else {
        return Vec::new();
    };
    let mut rows = table.list_rows::<PinnedCollectionRow>().unwrap_or_default();
    affine_client::sort_slice_by(&mut rows, |a, b| {
        (&a.index, &a.collection_id).cmp(&(&b.index, &b.collection_id))
    });
    rows
}

fn pin_collection_in_db(db: &mut WorkspaceDb, col_id: &str) -> Option<Vec<u8>> {
    let rows = read_pinned_rows_from_db(db);
    if rows.iter().any(|row| row.collection_id == col_id) {
        return None;
    }
    let max_idx = rows.last().map(|row| row.index.as_str());
    let index = blocksuite_playground_doc::fractional_index::generate_key_between(max_idx, None)
        .unwrap_or_else(|_| format!("{}V", max_idx.unwrap_or("a0")));
    let diff = db
        .upsert_db_row(
            WorkspaceDbTableName::PinnedCollections,
            &PinnedCollectionRow {
                collection_id: col_id.to_owned(),
                index,
            },
        )
        .ok()?;
    Some(diff)
}

fn unpin_collection_in_db(db: &mut WorkspaceDb, col_id: &str) -> Option<Vec<u8>> {
    db.soft_delete_db_row(WorkspaceDbTableName::PinnedCollections, col_id)
        .ok()
        .flatten()
}

impl DesktopDocStore {
    pub(crate) fn explorer_property_snapshot(&self) -> ExplorerPropertySnapshot {
        let visible_ids = self.views().visible.clone();
        self.read_active_session(|session| {
            let dir = session.directory().lock_directory();
            read_property_snapshot(dir.db(), &visible_ids)
        })
        .unwrap_or_else(|| read_property_snapshot(self.directory.db(), &visible_ids))
    }

    pub(crate) fn has_pinned_collections_table(&self) -> bool {
        self.directory
            .db()
            .db_table(WorkspaceDbTableName::PinnedCollections)
            .is_some()
    }

    pub(crate) fn pinned_collection_ids_from_db(&self) -> Vec<String> {
        read_pinned_rows_from_db(self.directory.db())
            .into_iter()
            .map(|row| row.collection_id)
            .collect()
    }

    fn mutate_pinned_collections(
        &mut self,
        session_op: impl FnOnce(&mut WorkspaceSession, i64) -> affine_client::ClientResult<bool>,
        offline_op: impl FnOnce(&mut WorkspaceDb) -> Option<Vec<u8>>,
    ) -> bool {
        if self.is_readonly_sqlite() {
            return false;
        }
        let now = self.writer_now();
        let mut session_op = Some(session_op);
        let changed = match self.with_session(now, |session| {
            let changed = (session_op.take().expect("session_op"))(session, now)?;
            let mirror = session
                .directory()
                .lock_directory()
                .db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .and_then(|table| table.encode_update_v1().ok());
            Ok((changed, mirror))
        }) {
            Some(Ok((changed, mirror))) => {
                if let Some(bytes) = mirror {
                    let _ = self
                        .directory
                        .db_mut()
                        .load_db_table(WorkspaceDbTableName::PinnedCollections, &bytes);
                }
                changed
            }
            Some(Err(_)) => false,
            None => offline_op(self.directory.db_mut())
                .is_some_and(|bytes| !bytes.is_empty() && bytes != &[0, 0]),
        };
        if changed {
            self.touch_meta();
        }
        changed
    }

    pub(crate) fn pin_collection_in_db(&mut self, col_id: &str) -> bool {
        self.mutate_pinned_collections(
            |session, now| session.pin_collection(col_id, now),
            |db| pin_collection_in_db(db, col_id),
        )
    }

    pub(crate) fn unpin_collection_in_db(&mut self, col_id: &str) -> bool {
        self.mutate_pinned_collections(
            |session, now| session.unpin_collection(col_id, now),
            |db| unpin_collection_in_db(db, col_id),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

    use affine_store::workspace_db::{PinnedCollectionRow, WorkspaceDbTableName};

    use super::*;
    use crate::doc_store::{DesktopCollection, DesktopDocStore};

    #[derive(Clone, Default)]
    struct MemoryStorage {
        data: Rc<RefCell<BTreeMap<String, String>>>,
        writes: Rc<RefCell<usize>>,
    }

    impl PrefsStorageBackend for MemoryStorage {
        fn get(&self, key: &str) -> Option<String> {
            self.data.borrow().get(key).cloned()
        }

        fn set(&mut self, key: &str, value: &str) {
            *self.writes.borrow_mut() += 1;
            self.data
                .borrow_mut()
                .insert(key.to_owned(), value.to_owned());
        }
    }

    #[test]
    fn explorer_custom_fields_exclude_saved_system_properties() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let custom = store
            .create_workspace_custom_property("Status", "text")
            .expect("custom property");
        for id in ["tags", "createdAt", "pageWidth"] {
            assert!(store.edit_workspace_custom_property(id, None, Some("hide-when-empty"), false));
        }
        let snapshot = store.explorer_property_snapshot();
        let ids: Vec<_> = snapshot
            .custom_defs
            .iter()
            .map(|row| row.id.as_str())
            .collect();
        assert_eq!(ids, [custom.as_str()]);
    }

    #[test]
    fn explorer_prefs_persist_per_route_diff_gated_and_reconcile_deleted_collections() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-03");
        let ws = store.active_workspace().id.clone();
        store
            .directory
            .db_mut()
            .upsert_db_row(
                WorkspaceDbTableName::PinnedCollections,
                &PinnedCollectionRow {
                    collection_id: "col-rust-core".into(),
                    index: "a0".into(),
                },
            )
            .unwrap();

        let storage = MemoryStorage::default();
        let mut prefs_store = ExplorerPrefsStore::with_backend(Box::new(storage.clone()));

        {
            let ws_prefs =
                prefs_store.workspace_prefs_with_local(&ws, &store, 0, || None, &mut |_, _| true);
            assert_eq!(ws_prefs.pinned_collections, vec!["col-rust-core"]);
            let default_list = ws_prefs.route_state(ExplorerRouteScope::AllDocs);
            assert_eq!(default_list.list.group_by, Some(ExplorerGroupBy::UpdatedAt));
            assert!(default_list.list.show_doc_preview);
            assert_eq!(default_list.grid.group_by, None);
            assert!(default_list.grid.show_doc_preview);

            ws_prefs.pin_collection("col-whiteboards");
            ws_prefs.active_pinned_collection = Some("col-whiteboards".into());
            let all_docs = ws_prefs.route_state(ExplorerRouteScope::AllDocs);
            all_docs.list.group_by = None;
            all_docs.list.show_doc_preview = false;
            all_docs.view = ExplorerViewMode::Grid;
            all_docs.grid.group_by = Some(ExplorerGroupBy::Tags);
            all_docs.grid.quick_split = true;
            let tag_scope = ws_prefs.route_state(ExplorerRouteScope::Tag);
            tag_scope.list.show_doc_preview = false;
        }
        assert!(store.pin_collection_in_db("col-whiteboards"));
        assert!(!store.pin_collection_in_db("col-whiteboards"));
        assert!(prefs_store.persist_with(&ws, &mut |_, _| true));
        assert_eq!(*storage.writes.borrow(), 1);
        // Repeat save with identical state is diff-gated.
        assert!(!prefs_store.persist_with(&ws, &mut |_, _| true));
        assert_eq!(*storage.writes.borrow(), 1);

        // Reload in a fresh store and verify route scopes + explicit None/false overrides + pinned collections restored.
        let mut reloaded = ExplorerPrefsStore::with_backend(Box::new(storage.clone()));
        {
            let ws_prefs =
                reloaded.workspace_prefs_with_local(&ws, &store, 0, || None, &mut |_, _| true);
            assert_eq!(
                ws_prefs.pinned_collections,
                vec!["col-rust-core", "col-whiteboards"]
            );
            assert_eq!(
                ws_prefs.active_pinned_collection.as_deref(),
                Some("col-whiteboards")
            );
            let all_docs = ws_prefs.route_state(ExplorerRouteScope::AllDocs);
            assert_eq!(all_docs.view, ExplorerViewMode::Grid);
            assert_eq!(all_docs.list.group_by, None);
            assert!(!all_docs.list.show_doc_preview);
            assert_eq!(all_docs.grid.group_by, Some(ExplorerGroupBy::Tags));
            assert!(all_docs.grid.quick_split);
            let tag_scope = ws_prefs.route_state(ExplorerRouteScope::Tag);
            assert_eq!(tag_scope.view, ExplorerViewMode::List);
            assert!(!tag_scope.list.show_doc_preview);
        }

        // Deleting a collection automatically prunes pinned_collections and clears active filter.
        assert!(store.delete_collection("col-whiteboards"));
        assert!(store.unpin_collection_in_db("col-whiteboards"));
        let ws_prefs =
            reloaded.workspace_prefs_with_local(&ws, &store, 0, || None, &mut |_, _| true);
        assert_eq!(ws_prefs.pinned_collections, vec!["col-rust-core"]);
        assert_eq!(ws_prefs.active_pinned_collection, None);
        assert_eq!(*storage.writes.borrow(), 2);

        // Unpinning returns None or previous collection cleanly.
        let mut col_b = DesktopCollection {
            id: "col-extra".into(),
            name: "Extra".into(),
            rules: Vec::new(),
        };
        store.collections.push(col_b.clone());
        col_b.id.clear();
        assert!(store.pin_collection_in_db("col-extra"));
        let ws_prefs =
            reloaded.workspace_prefs_with_local(&ws, &store, 0, || None, &mut |_, _| true);
        assert_eq!(
            ws_prefs.pinned_collections,
            vec!["col-rust-core", "col-extra"]
        );
        ws_prefs.active_pinned_collection = Some("col-extra".into());
        assert!(!ws_prefs.unpin_collection("col-extra", || false));
        assert_eq!(
            ws_prefs.active_pinned_collection.as_deref(),
            Some("col-extra")
        );
        assert!(ws_prefs.unpin_collection("col-extra", || true));
        assert_eq!(
            ws_prefs.active_pinned_collection.as_deref(),
            Some("col-rust-core")
        );
        assert!(ws_prefs.unpin_collection("col-rust-core", || true));
        assert_eq!(ws_prefs.active_pinned_collection, None);
    }

    #[test]
    fn sync_workspace_prefs_with_local_syncs_missing_and_skips_hot_hit() {
        let store = DesktopDocStore::seed_showcase("2026-12-03");
        let ws = store.active_workspace().id.clone();
        let storage = MemoryStorage::default();
        let mut prefs_store = ExplorerPrefsStore::with_backend(Box::new(storage.clone()));

        let mut loads = 0usize;
        let mut saves = 0usize;
        prefs_store.sync_workspace_prefs_with_local(
            &ws,
            &store,
            1,
            || {
                loads += 1;
                None
            },
            &mut |_, _| {
                saves += 1;
                true
            },
        );
        assert_eq!(loads, 1);
        assert!(prefs_store.workspace_index(&ws).is_ok());

        // Hot hit with same bind_id and meta_rev must not call load_local, save_local, or storage.
        let writes_before = *storage.writes.borrow();
        prefs_store.sync_workspace_prefs_with_local(
            &ws,
            &store,
            1,
            || {
                loads += 1;
                None
            },
            &mut |_, _| {
                saves += 1;
                true
            },
        );
        assert_eq!(loads, 1);
        assert_eq!(saves, 0);
        assert_eq!(*storage.writes.borrow(), writes_before);
    }

    fn reference_custom_values(
        db: &WorkspaceDb,
        custom_defs: &[DocCustomPropertyInfoRow],
        visible_ids: &[String],
    ) -> BTreeMap<String, BTreeMap<String, String>> {
        let mut custom_values = BTreeMap::new();
        if !custom_defs.is_empty()
            && let Some(table) = db.db_table(WorkspaceDbTableName::DocProperties)
        {
            for doc_id in visible_ids {
                let Some(raw) = table.get_raw_row(doc_id) else {
                    continue;
                };
                let mut per_doc = BTreeMap::new();
                for def in custom_defs {
                    let field = format!("custom:{}", def.id);
                    if let Some(value) = raw
                        .get(&field)
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        per_doc.insert(def.id.clone(), value.to_owned());
                    }
                }
                if !per_doc.is_empty() {
                    custom_values.insert(doc_id.clone(), per_doc);
                }
            }
        }
        custom_values
    }

    #[test]
    fn read_property_snapshot_trims_empty_filters_invisible_and_matches_reference_1k() {
        let mut db = affine_store::workspace_db::WorkspaceDb::new("ws-snap", "u-snap", 1);
        let prop_ids: Vec<String> = (0..10).map(|i| format!("prop-{i}")).collect();
        for (i, prop_id) in prop_ids.iter().enumerate() {
            db.upsert_db_row(
                WorkspaceDbTableName::DocCustomPropertyInfo,
                &DocCustomPropertyInfoRow {
                    id: prop_id.clone(),
                    name: Some(format!("Prop {i}")),
                    property_type: "text".to_owned(),
                    show: None,
                    index: Some(format!("a{i}")),
                    icon: None,
                    additional_data: None,
                    is_deleted: None,
                },
            )
            .unwrap();
        }

        let mut visible_ids = Vec::with_capacity(800);
        for doc_idx in 0..1000 {
            let doc_id = format!("doc-{doc_idx:04}");
            let mut row = serde_json::Map::new();
            row.insert("id".to_owned(), serde_json::Value::String(doc_id.clone()));
            for (p_idx, prop_id) in prop_ids.iter().enumerate() {
                let key = format!("custom:{prop_id}");
                let val = match (doc_idx + p_idx) % 5 {
                    0 => serde_json::Value::String(String::new()),
                    1 => serde_json::Value::String("   \t\n ".to_owned()),
                    2 => serde_json::Value::String(format!("  val-{doc_idx}-{p_idx}  ")),
                    3 => serde_json::Value::Bool(true),
                    _ => serde_json::Value::String(format!("plain-{doc_idx}-{p_idx}")),
                };
                row.insert(key, val);
            }
            db.upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::Value::Object(row),
            )
            .unwrap();
            if doc_idx < 800 {
                visible_ids.push(doc_id);
            }
        }
        // Extra doc with only whitespace/empty values must not create an outer entry.
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &serde_json::json!({
                "id": "doc-empty-only",
                "custom:prop-0": "   ",
                "custom:prop-1": ""
            }),
        )
        .unwrap();
        visible_ids.push("doc-empty-only".to_owned());

        let snapshot = read_property_snapshot(&db, &visible_ids);
        let expected = reference_custom_values(&db, &snapshot.custom_defs, &visible_ids);
        assert_eq!(snapshot.custom_values, expected);
        assert!(!snapshot.custom_values.contains_key("doc-empty-only"));
        assert!(!snapshot.custom_values.contains_key("doc-0800"));
        assert_eq!(
            snapshot
                .custom_values
                .get("doc-0002")
                .and_then(|m| m.get("prop-0"))
                .map(String::as_str),
            Some("val-2-0")
        );
    }

    #[test]
    fn read_property_snapshot_dedupes_visible_ids_handles_empty_and_full_and_keeps_all_created_dates()
     {
        use affine_store::workspace_db::PageIdSource;

        let mut db = affine_store::workspace_db::WorkspaceDb::new("ws-dup", "u-dup", 1);
        db.initialize_meta().unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &DocCustomPropertyInfoRow {
                id: "prop-a".into(),
                name: Some("Prop A".into()),
                property_type: "text".into(),
                show: None,
                index: Some("a0".into()),
                icon: None,
                additional_data: None,
                is_deleted: None,
            },
        )
        .unwrap();
        db.upsert_db_row(
            WorkspaceDbTableName::DocCustomPropertyInfo,
            &DocCustomPropertyInfoRow {
                id: "prop-b".into(),
                name: Some("Prop B".into()),
                property_type: "text".into(),
                show: None,
                index: Some("a1".into()),
                icon: None,
                additional_data: None,
                is_deleted: None,
            },
        )
        .unwrap();

        let pages = [
            ("d1", "First", 1_700_000_001_000_i64),
            ("d2", "Second", 1_700_000_002_i64),
            ("d3", "Hidden", 1_700_000_003_000_i64),
            ("d4", "ZeroDate", 0_i64),
        ];
        for (id, title, created) in pages {
            db.create_page(PageIdSource::Explicit(id), title, created)
                .unwrap();
            db.upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &serde_json::json!({
                    "id": id,
                    "custom:prop-a": format!("  a-{id}  "),
                    "custom:prop-b": format!("b-{id}"),
                }),
            )
            .unwrap();
        }
        let expected_created: BTreeMap<String, i64> = db
            .root()
            .list_pages()
            .unwrap()
            .into_iter()
            .filter_map(|page| Some((page.id, stored_ms(page.create_date_ms)?)))
            .collect();

        let cases: &[Vec<String>] = &[
            vec![],
            vec![
                "d1".into(),
                "d1".into(),
                "d2".into(),
                "d1".into(),
                "missing".into(),
            ],
            pages.iter().map(|(id, _, _)| (*id).to_owned()).collect(),
        ];
        for visible_ids in cases {
            let snap = read_property_snapshot(&db, visible_ids);
            let expected_values = reference_custom_values(&db, &snap.custom_defs, visible_ids);
            assert_eq!(
                snap.custom_values, expected_values,
                "visible={visible_ids:?}"
            );
            assert_eq!(snap.created_at_ms, expected_created);
            assert!(snap.created_at_ms.contains_key("d3"));
            assert!(!snap.created_at_ms.contains_key("d4"));
        }
    }

    #[test]
    fn default_display_properties_match_js_across_views_and_deserialize_legacy() {
        let expected = [
            "system:createdAt",
            "system:updatedAt",
            "system:createdBy",
            "system:tags",
        ];
        for view in [
            ExplorerViewMode::List,
            ExplorerViewMode::Grid,
            ExplorerViewMode::Masonry,
        ] {
            let prefs = DisplayPreference::default_for(view);
            assert_eq!(prefs.display_properties, expected, "view={view:?}");
        }

        let legacy_json = r#"{
            "groupBy": {"type": "updatedAt"},
            "order": "updated",
            "ascending": false,
            "displayProperties": ["system:updatedAt", "system:tags"],
            "showDocIcon": true,
            "showDocPreview": true,
            "quickFavorite": true,
            "quickSplit": false,
            "quickTab": false,
            "quickTrash": false,
            "quickSelect": false
        }"#;
        let parsed: DisplayPreference =
            serde_json::from_str(legacy_json).expect("legacy display preference");
        assert_eq!(
            parsed.display_properties,
            vec!["system:updatedAt", "system:tags"]
        );
    }

    #[test]
    fn connected_pin_and_unpin_collection_queues_sync_and_avoids_local_crdt_fork() {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, WorkspaceSession};
        use affine_store::{LOCAL_USER_ID, workspace_db::WorkspaceDb};

        use super::{DesktopDocStore, PendingUpdates, SessionWriter};

        const T_INIT: i64 = 1_796_212_800_000;
        let mut store = DesktopDocStore::seed_showcase("2026-12-06");
        let space_id = store.active_workspace().id.clone();

        let mut ws_db = WorkspaceDb::new(&space_id, LOCAL_USER_ID, 71);
        ws_db.initialize_meta().expect("init meta");
        ws_db.drain_pending_updates();
        let ws_session = WorkspaceSession::from_workspace_db(
            ws_db,
            71,
            HostKind::Native,
            "https://app.affine.pro",
            "https://app.affine.pro",
            T_INIT,
        )
        .expect("workspace session");
        let shared = Arc::new(Mutex::new(ws_session));
        let pending = PendingUpdates::default();
        store.bind_writer(SessionWriter::new(
            space_id,
            Arc::clone(&shared),
            Arc::clone(&pending),
            T_INIT,
        ));

        let table_doc_id = WorkspaceDbTableName::PinnedCollections.local_doc_id();
        assert!(store.pin_collection_in_db("col-alpha"));
        assert_eq!(store.pinned_collection_ids_from_db(), vec!["col-alpha"]);
        {
            let mut guard = shared.lock().unwrap();
            assert!(
                guard.has_pending_push(&table_doc_id),
                "pin_collection_in_db must queue remote sync for db$pinnedCollections"
            );
            let persisted = guard.drain_persist_updates();
            assert!(
                persisted.iter().any(|u| u.doc_id == table_doc_id),
                "pin_collection_in_db must persist db$pinnedCollections update"
            );
            let auth_sv = guard
                .directory()
                .lock_directory()
                .db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .expect("auth pinned table")
                .encode_state_vector_v1()
                .expect("auth sv");
            let local_sv = store
                .directory
                .db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .expect("local pinned table")
                .encode_state_vector_v1()
                .expect("local sv");
            assert_eq!(
                local_sv, auth_sv,
                "local mirror must merge authoritative CRDT update without forking a second client_id"
            );
        }

        assert!(store.unpin_collection_in_db("col-alpha"));
        assert!(store.pinned_collection_ids_from_db().is_empty());
        {
            let mut guard = shared.lock().unwrap();
            assert!(
                guard.has_pending_push(&table_doc_id),
                "unpin_collection_in_db must queue remote sync for db$pinnedCollections"
            );
            let persisted = guard.drain_persist_updates();
            assert!(
                persisted.iter().any(|u| u.doc_id == table_doc_id),
                "unpin_collection_in_db must persist db$pinnedCollections tombstone"
            );
            let auth_sv = guard
                .directory()
                .lock_directory()
                .db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .expect("auth pinned table")
                .encode_state_vector_v1()
                .expect("auth sv");
            let local_sv = store
                .directory
                .db()
                .db_table(WorkspaceDbTableName::PinnedCollections)
                .expect("local pinned table")
                .encode_state_vector_v1()
                .expect("local sv");
            assert_eq!(
                local_sv, auth_sv,
                "unpin must keep local and authoritative CRDT state vectors identical"
            );
        }

        // [P1-3] Pre-existing pending update on another table must survive pin, unpin, and repeat
        // unpin (3/3 intact, never dropped by drain_pending_updates).
        let folders_doc_id = WorkspaceDbTableName::Folders.local_doc_id();
        let seed_folder_pending = |shared: &Arc<Mutex<WorkspaceSession>>, id: &str| {
            let guard = shared.lock().unwrap();
            let mut dir = guard.directory().lock_directory();
            dir.db_mut()
                .upsert_db_row(
                    WorkspaceDbTableName::Folders,
                    &affine_store::workspace_db::FolderRow {
                        id: id.to_owned(),
                        index: "a0".into(),
                        parent_id: None,
                        data: format!("Folder {id}"),
                        folder_type: "folder".into(),
                    },
                )
                .expect("seed folder pending update");
        };
        let has_folder_pending = |shared: &Arc<Mutex<WorkspaceSession>>| -> bool {
            let mut guard = shared.lock().unwrap();
            let in_dir = guard
                .directory()
                .lock_directory()
                .db()
                .pending_updates()
                .iter()
                .any(|u| u.doc_id == folders_doc_id);
            let in_session = guard
                .drain_persist_updates()
                .iter()
                .any(|u| u.doc_id == folders_doc_id);
            in_dir || in_session
        };

        seed_folder_pending(&shared, "f-keep-1");
        assert!(store.pin_collection_in_db("col-beta"));
        assert!(
            has_folder_pending(&shared),
            "pin_collection_in_db must preserve pending updates from other tables"
        );
        seed_folder_pending(&shared, "f-keep-2");
        assert!(store.unpin_collection_in_db("col-beta"));
        assert!(
            has_folder_pending(&shared),
            "unpin_collection_in_db must preserve pending updates from other tables"
        );
        seed_folder_pending(&shared, "f-keep-3");
        assert!(!store.unpin_collection_in_db("col-beta"));
        assert!(
            has_folder_pending(&shared),
            "idempotent repeat unpin must preserve pending updates from other tables"
        );

        // [P2-1] Idempotent pin when session already has "col-pre" but local mirror lacks it
        // must refresh the local mirror while enqueueing zero duplicate persist updates.
        {
            let mut guard = shared.lock().unwrap();
            assert!(guard.pin_collection("col-pre", T_INIT + 5_000).unwrap());
            guard.drain_persist_updates();
        }
        assert!(
            !store
                .pinned_collection_ids_from_db()
                .iter()
                .any(|id| id == "col-pre")
        );
        assert!(!store.pin_collection_in_db("col-pre"));
        assert_eq!(store.pinned_collection_ids_from_db(), vec!["col-pre"]);
        assert!(
            shared.lock().unwrap().drain_persist_updates().is_empty(),
            "idempotent mirror refresh must not enqueue duplicate persist updates"
        );
    }
}
