//! Typed access to the `userdata$<uid>$favorite` table, matching `0.27.5` `FavoriteStore` and
//! `FavoriteList` (`packages/frontend/core/src/modules/favorite/`).
//!
//! Each row has the key `<type>:<id>` and a fractional `index`. Adding a favorite creates the
//! row, reordering patches `index`, and removing soft-deletes the row.

use blocksuite_playground_doc::fractional_index::{generate_key_between, generate_n_keys_between};
use serde_json::Value as JsonValue;

use super::{FavoriteRow, UserdataTableName, WorkspaceDb, WorkspaceDbTableName, YjsTableDoc};
use crate::error::{StoreError, StoreResult};

const TABLE: UserdataTableName = UserdataTableName::Favorite;

/// The entity types that `0.27.5` `FavoriteSupportType` accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum FavoriteKind {
    Doc,
    Folder,
    Collection,
    Tag,
}

impl FavoriteKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Doc => "doc",
            Self::Folder => "folder",
            Self::Collection => "collection",
            Self::Tag => "tag",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "doc" => Some(Self::Doc),
            "folder" => Some(Self::Folder),
            "collection" => Some(Self::Collection),
            "tag" => Some(Self::Tag),
            _ => None,
        }
    }
}

/// A favorite entity: its type and its ID.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FavoriteRef {
    pub kind: FavoriteKind,
    pub id: String,
}

impl FavoriteRef {
    pub fn new(kind: FavoriteKind, id: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
        }
    }

    /// The row key `<type>:<id>`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.id)
    }

    /// Parse a row key, preserving colons inside the entity ID.
    pub fn parse_key(key: &str) -> Option<Self> {
        let (kind, id) = key.split_once(':')?;
        let kind = FavoriteKind::parse(kind)?;
        (!id.is_empty()).then(|| Self::new(kind, id))
    }
}

/// A live favorite row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FavoriteRecord {
    pub target: FavoriteRef,
    pub index: String,
}

/// The position of a favorite relative to the list or to one favorite, as in `0.27.5`
/// `FavoriteList.indexAt`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FavoritePosition<'a> {
    First,
    Last,
    Before(&'a FavoriteRef),
    After(&'a FavoriteRef),
}

impl WorkspaceDb {
    /// Load the selected stored favorite document. If it belongs to another user, the first
    /// edit must write a complete snapshot under this user's document ID.
    pub fn load_favorite_table(&mut self, source_doc_id: &str, update: &[u8]) -> StoreResult<()> {
        self.load_userdata_table_from(TABLE, source_doc_id, update)
    }

    /// Merge an update from the current user's favorite document and return a snapshot
    /// if this is the first write after loading a fallback document.
    pub fn merge_remote_favorites(&mut self, update: &[u8]) -> StoreResult<Option<Vec<u8>>> {
        self.merge_remote_userdata_table(TABLE, update)
    }

    /// True when this database holds a `userdata$<uid>$favorite` table.
    pub fn has_favorite_table(&self) -> bool {
        self.userdata_table(TABLE).is_some()
    }

    /// The live favorites in display order: ascending `index`, then key.
    ///
    /// A workspace without a favorite table shows the documents that earlier native clients
    /// flagged with `favorite: true` in `db$docProperties`. The first favorite write copies
    /// them into the table.
    pub fn favorites(&self) -> Vec<FavoriteRecord> {
        let mut records = match self.userdata_table(TABLE) {
            Some(table) => table_records(table),
            None => self.legacy_favorites(),
        };
        blocksuite_playground_doc::wasm_sort::sort_by(&mut records, |a, b| {
            a.index.cmp(&b.index).then_with(|| a.target.cmp(&b.target))
        });
        records
    }

    /// Check a live favorite by its primary key, with the same legacy fallback as `favorites`.
    pub fn has_favorite(&self, target: &FavoriteRef) -> StoreResult<bool> {
        if let Some(table) = self.userdata_table(TABLE) {
            let key = target.key();
            return Ok(!target.id.is_empty()
                && table
                    .get_row::<FavoriteRow>(&key)?
                    .is_some_and(|row| row.key == key));
        }
        if target.kind != FavoriteKind::Doc {
            return Ok(false);
        }
        let Some(table) = self.db_table(WorkspaceDbTableName::DocProperties) else {
            return Ok(false);
        };
        Ok(table
            .get_row::<LegacyDocFavoriteProbe>(&target.id)?
            .is_some_and(|row| row.id == target.id && row.favorite == Some(JsonValue::Bool(true))))
    }

    /// The index for a new favorite at `position`. Equal neighbour indices get new indices
    /// first, so the returned `Vec` holds the reindexed favorites to write before it.
    pub fn favorite_index_at(
        &self,
        position: FavoritePosition<'_>,
    ) -> StoreResult<(String, Vec<FavoriteRecord>)> {
        let list = self.favorites();
        let gap = favorite_gap(&list, position)?;
        index_in_gap(list, gap)
    }

    /// Add `target` at `position`, or move it there when it is a favorite already. Returns the
    /// table update, or `None` when nothing changed.
    pub fn place_favorite(
        &mut self,
        target: &FavoriteRef,
        position: FavoritePosition<'_>,
    ) -> StoreResult<Option<Vec<u8>>> {
        if matches!(position, FavoritePosition::Before(t) | FavoritePosition::After(t) if t == target)
        {
            return Ok(None);
        }
        let mut list = self.favorites();
        let mut gap = favorite_gap(&list, position)?;
        let source = list.iter().position(|record| &record.target == target);
        if source.is_some_and(|at| gap == at || gap == at + 1) {
            return Ok(None);
        }
        let legacy = (!self.has_favorite_table()).then(|| list.clone());
        if let Some(at) = source {
            list.remove(at);
            if at < gap {
                gap -= 1;
            }
        }
        let (index, reindexed) = index_in_gap(list, gap)?;
        self.write_favorites(legacy, |table| {
            let key = target.key();
            if reindexed.is_empty() {
                return if source.is_some() {
                    table.patch_row_fields(&key, &[("index", Some(index.into()))])
                } else {
                    table.upsert_row(&FavoriteRow { key, index }).map(Some)
                };
            }
            let mut patches: Vec<_> = reindexed
                .into_iter()
                .map(|record| (record.target.key(), [("index", Some(record.index.into()))]))
                .collect();
            if source.is_some() {
                patches.push((key, [("index", Some(index.into()))]));
                return table.patch_rows_fields(
                    patches
                        .iter()
                        .map(|(key, fields)| (key.as_str(), fields.as_slice())),
                );
            }
            let reindex = table.patch_rows_fields(
                patches
                    .iter()
                    .map(|(key, fields)| (key.as_str(), fields.as_slice())),
            )?;
            let added = table.upsert_row(&FavoriteRow { key, index })?;
            match reindex {
                None => Ok(Some(added)),
                Some(reindex) => y_octo::merge_updates_v1([reindex.as_slice(), added.as_slice()])
                    .and_then(|update| update.encode_v1())
                    .map(Some)
                    .map_err(|err| StoreError::YOcto(err.to_string())),
            }
        })
    }

    /// Soft-delete the favorite row of `target`. Returns `None` when it is no favorite.
    pub fn remove_favorite(&mut self, target: &FavoriteRef) -> StoreResult<Option<Vec<u8>>> {
        if !self.has_favorite(target).unwrap_or(false) {
            return Ok(None);
        }
        let legacy = (!self.has_favorite_table()).then(|| self.legacy_favorites());
        self.write_favorites(legacy, |table| table.soft_delete(&target.key()))
    }

    /// Record one update for the edit. The first write from a fallback publishes a snapshot.
    fn write_favorites(
        &mut self,
        legacy: Option<Vec<FavoriteRecord>>,
        edit: impl FnOnce(&mut YjsTableDoc) -> StoreResult<Option<Vec<u8>>>,
    ) -> StoreResult<Option<Vec<u8>>> {
        if legacy.is_some() {
            self.userdata_needs_snapshot.insert(TABLE);
        }
        let doc_id = TABLE.local_doc_id(self.user_id());
        let table = self.userdata_table_mut(TABLE);
        for record in legacy.into_iter().flatten() {
            table.upsert_row(&FavoriteRow {
                key: record.target.key(),
                index: record.index,
            })?;
        }
        let Some(diff) = edit(table)? else {
            return Ok(None);
        };
        let update = self.take_userdata_snapshot(TABLE)?.unwrap_or(diff);
        self.enqueue_pending_update(super::PendingDocUpdate {
            doc_id,
            update: update.clone(),
        });
        Ok(Some(update))
    }

    fn legacy_favorites(&self) -> Vec<FavoriteRecord> {
        let Some(table) = self.db_table(WorkspaceDbTableName::DocProperties) else {
            return Vec::new();
        };
        let mut candidate_pks = Vec::new();
        table.for_each_row_field(|pk, field, _| {
            if field == "favorite" {
                candidate_pks.push(pk.to_owned());
            }
        });
        if candidate_pks.is_empty() {
            return Vec::new();
        }
        blocksuite_playground_doc::wasm_sort::sort(&mut candidate_pks);
        let mut true_pks = Vec::new();
        table.for_each_selected_row_bool(&candidate_pks, "favorite", |pk, fav| {
            if fav {
                true_pks.push(pk.to_owned());
            }
        });
        let mut ids = Vec::with_capacity(true_pks.len());
        for pk in true_pks {
            if let Ok(Some(probe)) = table.get_row::<LegacyDocFavoriteProbe>(&pk) {
                ids.push(probe.id);
            }
        }
        let keys = generate_n_keys_between(None, None, ids.len()).unwrap_or_default();
        ids.into_iter()
            .zip(keys)
            .map(|(id, index)| FavoriteRecord {
                target: FavoriteRef::new(FavoriteKind::Doc, id),
                index,
            })
            .collect()
    }
}

fn favorite_gap(list: &[FavoriteRecord], position: FavoritePosition<'_>) -> StoreResult<usize> {
    let target = match position {
        FavoritePosition::First => return Ok(0),
        FavoritePosition::Last => return Ok(list.len()),
        FavoritePosition::Before(target) | FavoritePosition::After(target) => target,
    };
    let Some(at) = list.iter().position(|record| &record.target == target) else {
        return Err(StoreError::InvalidProtocol(format!(
            "favorite `{}` not found",
            target.key()
        )));
    };
    Ok(at + usize::from(matches!(position, FavoritePosition::After(_))))
}

fn index_in_gap(
    mut list: Vec<FavoriteRecord>,
    gap: usize,
) -> StoreResult<(String, Vec<FavoriteRecord>)> {
    let lower_at = gap.checked_sub(1);
    let lower = lower_at.and_then(|i| list.get(i));
    let upper = list.get(gap);
    let tied = matches!((lower, upper), (Some(lower), Some(upper)) if lower.index >= upper.index);
    if tied {
        let keys = generate_n_keys_between(None, None, list.len()).map_err(key_error)?;
        for (record, key) in list.iter_mut().zip(keys) {
            record.index = key;
        }
    }
    let lower = lower_at.and_then(|i| list.get(i));
    let upper = list.get(gap);
    let index = generate_key_between(
        lower.map(|record| record.index.as_str()),
        upper.map(|record| record.index.as_str()),
    )
    .map_err(key_error)?;
    Ok((index, if tied { list } else { Vec::new() }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
struct LegacyDocFavoriteProbe {
    id: String,
    primary_mode: Option<String>,
    edgeless_color_theme: Option<String>,
    journal: Option<String>,
    page_width: Option<String>,
    is_template: Option<bool>,
    integration_type: Option<String>,
    created_by: Option<String>,
    updated_by: Option<String>,
    #[serde(default)]
    favorite: Option<JsonValue>,
}

fn table_records(table: &YjsTableDoc) -> Vec<FavoriteRecord> {
    table
        .list_rows::<FavoriteRow>()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            Some(FavoriteRecord {
                target: FavoriteRef::parse_key(&row.key)?,
                index: row.index,
            })
        })
        .collect()
}

fn key_error(err: String) -> StoreError {
    StoreError::InvalidProtocol(format!("favorite index: {err}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn r(kind: FavoriteKind, id: &str) -> FavoriteRef {
        FavoriteRef::new(kind, id)
    }

    fn order(db: &WorkspaceDb) -> Vec<String> {
        db.favorites().into_iter().map(|f| f.target.key()).collect()
    }

    #[test]
    fn favorite_keys_round_trip_entity_ids() {
        for (key, expected) in [
            ("doc:a", Some(r(FavoriteKind::Doc, "a"))),
            ("folder:f1", Some(r(FavoriteKind::Folder, "f1"))),
            ("collection:c", Some(r(FavoriteKind::Collection, "c"))),
            ("tag:t:extra", Some(r(FavoriteKind::Tag, "t:extra"))),
            ("doc:doc:home", Some(r(FavoriteKind::Doc, "doc:home"))),
            ("tag:", None),
            ("page:a", None),
            ("doc", None),
        ] {
            assert_eq!(FavoriteRef::parse_key(key), expected, "{key}");
            if let Some(target) = expected {
                assert_eq!(target.key(), key);
            }
        }
    }

    #[test]
    fn has_favorite_reads_live_typed_rows_and_legacy_flags() {
        let mut db = WorkspaceDb::new("ws", "u", 7);
        let doc = r(FavoriteKind::Doc, "doc:home");
        let tag = r(FavoriteKind::Tag, "real");
        let absent = r(FavoriteKind::Tag, "missing");
        db.upsert_db_row(
            WorkspaceDbTableName::DocProperties,
            &json!({"id": &doc.id, "favorite": true}),
        )
        .unwrap();
        assert!(db.has_favorite(&doc).unwrap());
        assert!(!db.has_favorite(&tag).unwrap());
        db.place_favorite(&tag, FavoritePosition::Last).unwrap();
        for (target, expected) in [(&doc, true), (&tag, true), (&absent, false)] {
            assert_eq!(db.has_favorite(target).unwrap(), expected);
        }
        db.remove_favorite(&doc).unwrap();
        assert!(!db.has_favorite(&doc).unwrap());
        assert_eq!(order(&db), ["tag:real"]);

        db.upsert_userdata_row(TABLE, &json!({"key": "tag:malformed", "index": 100}))
            .unwrap();
        assert!(db.has_favorite(&r(FavoriteKind::Tag, "malformed")).is_err());
    }

    #[test]
    fn same_position_preserves_vector_update_and_pending_writes() {
        use FavoritePosition::{After, Before, First, Last};

        let mut db = WorkspaceDb::new("ws", "u", 7);
        let (a, b, c) = (
            r(FavoriteKind::Doc, "a"),
            r(FavoriteKind::Doc, "b"),
            r(FavoriteKind::Doc, "c"),
        );
        db.place_favorite(&a, First).unwrap();
        db.drain_pending_updates();
        assert_no_writes(&mut db, &[(&a, First), (&a, Last)]);
        for target in [&b, &c] {
            db.place_favorite(target, Last).unwrap();
        }
        db.drain_pending_updates();
        assert_no_writes(
            &mut db,
            &[
                (&a, First),
                (&c, Last),
                (&b, Before(&c)),
                (&b, After(&a)),
                (&b, Before(&b)),
                (&b, After(&b)),
            ],
        );

        // Concurrent equal indices can still describe an unchanged display order.
        db.userdata_table_mut(TABLE)
            .patch_row_fields(&b.key(), &[("index", Some("a0".into()))])
            .unwrap();
        assert_no_writes(&mut db, &[(&b, After(&a)), (&a, Before(&b))]);
    }

    fn assert_no_writes(db: &mut WorkspaceDb, cases: &[(&FavoriteRef, FavoritePosition<'_>)]) {
        let table = db.userdata_table(TABLE).unwrap();
        let vector = table.encode_state_vector_v1().unwrap();
        let update = table.encode_update_v1().unwrap();
        let revision = table.revision();
        for &(source, position) in cases {
            assert_eq!(
                db.place_favorite(source, position).unwrap(),
                None,
                "{position:?}"
            );
            let table = db.userdata_table(TABLE).unwrap();
            assert_eq!(table.encode_state_vector_v1().unwrap(), vector);
            assert_eq!(table.encode_update_v1().unwrap(), update);
            assert_eq!(table.revision(), revision);
            assert!(db.drain_pending_updates().is_empty());
        }
    }

    #[test]
    fn favorites_add_reorder_remove_and_reload_from_one_table_update_each() {
        let mut db = WorkspaceDb::new("ws", "__local__", 7);
        let (doc, folder, col, tag) = (
            r(FavoriteKind::Doc, "doc:home"),
            r(FavoriteKind::Folder, "f1"),
            r(FavoriteKind::Collection, "c1"),
            r(FavoriteKind::Tag, "t1"),
        );
        for target in [&doc, &folder, &col] {
            assert!(
                db.place_favorite(target, FavoritePosition::First)
                    .unwrap()
                    .is_some()
            );
        }
        assert!(
            db.place_favorite(&tag, FavoritePosition::Last)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            order(&db),
            ["collection:c1", "folder:f1", "doc:doc:home", "tag:t1"]
        );

        assert!(
            db.place_favorite(&tag, FavoritePosition::Before(&folder))
                .unwrap()
                .is_some()
        );
        assert!(
            db.place_favorite(&col, FavoritePosition::After(&doc))
                .unwrap()
                .is_some()
        );
        assert_eq!(
            order(&db),
            ["tag:t1", "folder:f1", "doc:doc:home", "collection:c1"]
        );
        assert_eq!(
            db.place_favorite(&doc, FavoritePosition::Before(&doc))
                .unwrap(),
            None
        );

        assert!(db.remove_favorite(&folder).unwrap().is_some());
        assert_eq!(db.remove_favorite(&folder).unwrap(), None);
        let table = db.userdata_table(TABLE).unwrap();
        assert!(table.is_soft_deleted("folder:f1").unwrap());

        let pending = db.drain_pending_updates();
        assert_eq!(pending.len(), 7);
        assert!(
            pending
                .iter()
                .all(|u| u.doc_id == "userdata$__local__$favorite")
        );
        let mut reopened = WorkspaceDb::new("ws", "__local__", 8);
        for update in &pending {
            reopened.load_userdata_table(TABLE, &update.update).unwrap();
        }
        assert_eq!(
            order(&reopened),
            ["tag:t1", "doc:doc:home", "collection:c1"]
        );

        // Removing and adding again revives the row with a new index.
        assert!(
            reopened
                .place_favorite(&folder, FavoritePosition::First)
                .unwrap()
                .is_some()
        );
        assert_eq!(order(&reopened)[0], "folder:f1");
    }

    #[test]
    fn equal_neighbour_indices_reindex_the_list_before_a_drop_between_them() {
        let mut db = WorkspaceDb::new("ws", "u", 7);
        for id in ["a", "b", "c"] {
            db.upsert_userdata_row(
                TABLE,
                &FavoriteRow {
                    key: format!("doc:{id}"),
                    index: "a0".into(),
                },
            )
            .unwrap();
        }
        let moved = r(FavoriteKind::Doc, "c");
        let before = r(FavoriteKind::Doc, "b");
        assert!(
            db.place_favorite(&moved, FavoritePosition::Before(&before))
                .unwrap()
                .is_some()
        );
        assert_eq!(order(&db), ["doc:a", "doc:c", "doc:b"]);
        let indices: Vec<String> = db.favorites().into_iter().map(|f| f.index).collect();
        assert!(indices.windows(2).all(|w| w[0] < w[1]), "{indices:?}");
    }

    #[test]
    fn inserting_into_equal_indices_replays_one_update_with_the_new_order() {
        let mut db = WorkspaceDb::new("ws", "u", 7);
        let [a, b, c] = ["a", "b", "c"].map(|id| r(FavoriteKind::Doc, id));
        for target in [&a, &b] {
            db.upsert_userdata_row(
                TABLE,
                &FavoriteRow {
                    key: target.key(),
                    index: "a0".into(),
                },
            )
            .unwrap();
        }
        let base = db
            .userdata_table(TABLE)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        db.drain_pending_updates();
        let delta = db
            .place_favorite(&c, FavoritePosition::Before(&b))
            .unwrap()
            .unwrap();
        let updates = db.drain_pending_updates();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].update, delta);
        let mut peer = WorkspaceDb::new("ws", "u", 8);
        peer.load_userdata_table(TABLE, &base).unwrap();
        peer.load_userdata_table(TABLE, &delta).unwrap();
        assert_eq!(order(&peer), ["doc:a", "doc:c", "doc:b"]);
        assert_eq!(peer.favorites(), db.favorites());
    }

    #[test]
    fn legacy_doc_property_flags_show_until_the_first_write_copies_them() {
        let mut db = WorkspaceDb::new("ws", "u", 7);
        for (id, favorite) in [("a", true), ("b", false), ("c", true)] {
            db.upsert_db_row(
                WorkspaceDbTableName::DocProperties,
                &json!({"id": id, "favorite": favorite}),
            )
            .unwrap();
        }
        assert!(!db.has_favorite_table());
        assert_eq!(order(&db), ["doc:a", "doc:c"]);
        db.drain_pending_updates();
        assert_eq!(
            db.place_favorite(&r(FavoriteKind::Doc, "a"), FavoritePosition::First)
                .unwrap(),
            None
        );
        assert!(!db.has_favorite_table());
        assert!(db.drain_pending_updates().is_empty());

        let tag = r(FavoriteKind::Tag, "t");
        assert!(
            db.place_favorite(&tag, FavoritePosition::Last)
                .unwrap()
                .is_some()
        );
        assert!(db.has_favorite_table());
        assert_eq!(order(&db), ["doc:a", "doc:c", "tag:t"]);
        let update = db
            .drain_pending_updates()
            .into_iter()
            .find(|update| update.doc_id == TABLE.local_doc_id("u"))
            .unwrap();
        let mut cold = WorkspaceDb::new("ws", "u", 8);
        cold.load_favorite_table(&update.doc_id, &update.update)
            .unwrap();
        assert_eq!(order(&cold), ["doc:a", "doc:c", "tag:t"]);

        assert!(
            db.remove_favorite(&r(FavoriteKind::Doc, "a"))
                .unwrap()
                .is_some()
        );
        assert_eq!(order(&db), ["doc:c", "tag:t"]);
    }

    #[test]
    fn legacy_probe_and_table_records_match_typed_serde_contracts() {
        let mut db = WorkspaceDb::new("ws", "u", 7);
        let raw_props = y_octo::DocOptions::from_identity(11, "db$docProperties".into()).build();
        let bystander = "x".repeat(3_200_000);
        {
            let mut m = raw_props.get_or_create_map("z-fav").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("z-fav".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::True))
                .unwrap();
            m.insert(
                "custom:big".into(),
                y_octo::Value::Any(y_octo::Any::String(bystander.clone())),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("a-fav").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("a-fav".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::True))
                .unwrap();

            let mut m = raw_props.get_or_create_map("m-nonfav").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("m-nonfav".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::False))
                .unwrap();
            m.insert(
                "custom:big".into(),
                y_octo::Value::Any(y_octo::Any::String(bystander)),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("b-bad-fav").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("b-bad-fav".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::True))
                .unwrap();
            m.insert(
                "isTemplate".into(),
                y_octo::Value::Any(y_octo::Any::Integer(123)),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("b-bad-nonfav").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("b-bad-nonfav".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::False))
                .unwrap();
            m.insert(
                "isTemplate".into(),
                y_octo::Value::Any(y_octo::Any::Integer(123)),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("b-missing-id").unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::False))
                .unwrap();

            let mut m = raw_props.get_or_create_map("c-nonbool").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("c-nonbool".into())),
            )
            .unwrap();
            m.insert(
                "favorite".into(),
                y_octo::Value::Any(y_octo::Any::String("yes".into())),
            )
            .unwrap();

            let mut m = raw_props.get_or_create_map("d-pk-differs").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("inner-d".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::True))
                .unwrap();

            let mut m = raw_props.get_or_create_map("e-deleted").unwrap();
            m.insert(
                "id".into(),
                y_octo::Value::Any(y_octo::Any::String("e-deleted".into())),
            )
            .unwrap();
            m.insert("favorite".into(), y_octo::Value::Any(y_octo::Any::True))
                .unwrap();
            m.insert(
                super::super::DELETED_FLAG_KEY.into(),
                y_octo::Value::Any(y_octo::Any::True),
            )
            .unwrap();
        }
        db.load_db_table(
            WorkspaceDbTableName::DocProperties,
            &raw_props.encode_update_v1().unwrap(),
        )
        .unwrap();

        assert!(db.has_favorite(&r(FavoriteKind::Doc, "z-fav")).unwrap());
        assert!(!db.has_favorite(&r(FavoriteKind::Doc, "m-nonfav")).unwrap());
        assert!(!db.has_favorite(&r(FavoriteKind::Doc, "c-nonbool")).unwrap());
        assert!(
            !db.has_favorite(&r(FavoriteKind::Doc, "d-pk-differs"))
                .unwrap()
        );
        assert!(!db.has_favorite(&r(FavoriteKind::Doc, "inner-d")).unwrap());
        assert!(!db.has_favorite(&r(FavoriteKind::Doc, "e-deleted")).unwrap());
        assert!(db.has_favorite(&r(FavoriteKind::Doc, "b-bad-fav")).is_err());
        assert!(
            db.has_favorite(&r(FavoriteKind::Doc, "b-bad-nonfav"))
                .is_err()
        );
        assert!(
            db.has_favorite(&r(FavoriteKind::Doc, "b-missing-id"))
                .is_err()
        );

        let expected_keys = generate_n_keys_between(None, None, 3).unwrap();
        assert_eq!(
            db.favorites(),
            vec![
                FavoriteRecord {
                    target: r(FavoriteKind::Doc, "a-fav"),
                    index: expected_keys[0].clone(),
                },
                FavoriteRecord {
                    target: r(FavoriteKind::Doc, "inner-d"),
                    index: expected_keys[1].clone(),
                },
                FavoriteRecord {
                    target: r(FavoriteKind::Doc, "z-fav"),
                    index: expected_keys[2].clone(),
                },
            ]
        );

        let raw_fav = y_octo::DocOptions::from_identity(12, TABLE.local_doc_id("u")).build();
        {
            let mut m = raw_fav.get_or_create_map("pk-good").unwrap();
            m.insert(
                "key".into(),
                y_octo::Value::Any(y_octo::Any::String("doc:a".into())),
            )
            .unwrap();
            m.insert(
                "index".into(),
                y_octo::Value::Any(y_octo::Any::String("a1".into())),
            )
            .unwrap();
            m.insert(
                "custom:extra".into(),
                y_octo::Value::Any(y_octo::Any::Integer(7)),
            )
            .unwrap();

            let mut m = raw_fav.get_or_create_map("pk-differs").unwrap();
            m.insert(
                "key".into(),
                y_octo::Value::Any(y_octo::Any::String("tag:inner".into())),
            )
            .unwrap();
            m.insert(
                "index".into(),
                y_octo::Value::Any(y_octo::Any::String("a0".into())),
            )
            .unwrap();

            let mut m = raw_fav.get_or_create_map("pk-bad-index").unwrap();
            m.insert(
                "key".into(),
                y_octo::Value::Any(y_octo::Any::String("doc:bad1".into())),
            )
            .unwrap();
            m.insert(
                "index".into(),
                y_octo::Value::Any(y_octo::Any::Integer(100)),
            )
            .unwrap();

            let mut m = raw_fav.get_or_create_map("pk-bad-key").unwrap();
            m.insert("key".into(), y_octo::Value::Any(y_octo::Any::Integer(100)))
                .unwrap();
            m.insert(
                "index".into(),
                y_octo::Value::Any(y_octo::Any::String("a2".into())),
            )
            .unwrap();

            let mut m = raw_fav.get_or_create_map("pk-missing-index").unwrap();
            m.insert(
                "key".into(),
                y_octo::Value::Any(y_octo::Any::String("doc:bad2".into())),
            )
            .unwrap();

            let mut m = raw_fav.get_or_create_map("pk-deleted").unwrap();
            m.insert(
                "key".into(),
                y_octo::Value::Any(y_octo::Any::String("doc:gone".into())),
            )
            .unwrap();
            m.insert(
                "index".into(),
                y_octo::Value::Any(y_octo::Any::String("a00".into())),
            )
            .unwrap();
            m.insert(
                super::super::DELETED_FLAG_KEY.into(),
                y_octo::Value::Any(y_octo::Any::True),
            )
            .unwrap();
        }
        db.load_userdata_table(TABLE, &raw_fav.encode_update_v1().unwrap())
            .unwrap();
        assert_eq!(
            db.favorites(),
            vec![
                FavoriteRecord {
                    target: r(FavoriteKind::Tag, "inner"),
                    index: "a0".into(),
                },
                FavoriteRecord {
                    target: r(FavoriteKind::Doc, "a"),
                    index: "a1".into(),
                },
            ]
        );
    }
}
