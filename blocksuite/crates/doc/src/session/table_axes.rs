//! Storage keys and logical IDs of imported table rows and columns.

use std::collections::{BTreeMap, HashSet};

use y_octo::{Any, SessionReadValue, SessionTxOrigin, SessionValue, TypePath, TypeTarget};

use super::{PageCommit, PageDocSession, table_cell::flat_axes_are_identity};
use crate::{DocError, DocResult, read::TableData};

type Entries = BTreeMap<String, SessionReadValue>;

#[derive(Default)]
pub(super) struct AxisKeys {
    flat: BTreeMap<String, String>,
    nested: BTreeMap<String, String>,
}

impl AxisKeys {
    pub(super) fn active(&self) -> &BTreeMap<String, String> {
        if self.flat.is_empty() {
            &self.nested
        } else {
            &self.flat
        }
    }
}

fn insert_str(set: &mut HashSet<String>, value: &str) {
    if !set.contains(value) {
        set.insert(value.to_owned());
    }
}

pub(super) fn logical_id(value: Option<&SessionReadValue>) -> Option<&str> {
    match value {
        Some(SessionReadValue::Any(Any::String(id))) if !id.is_empty() => Some(id),
        _ => None,
    }
}

fn nested_target(entries: &Entries, group: &str) -> Option<TypeTarget> {
    match entries.get(group) {
        Some(SessionReadValue::Map(id)) => Some(TypeTarget::Identity(id.clone())),
        _ => None,
    }
}

impl PageDocSession {
    pub(super) fn invalidate_after_inner_mut(&mut self) {
        self.bump_revision();
        self.table_extra_axis_ids.get_mut().clear();
        self.snapshot_cache.get_mut().clear();
        self.mention_index.get_mut().invalidate();
        self.clear_clean_topology();
    }

    pub(super) fn record_revision(
        &self,
        commits: &[y_octo::SessionCommit<super::SelectionSnapshot>],
    ) {
        if commits.is_empty() {
            return;
        }
        self.bump_revision();
        self.record_registration(commits);
        self.snapshot_cache.borrow_mut().invalidate_commits(commits);
        self.mention_index.borrow_mut().record(commits);
        self.invalidate_clean_topology_for_commits(commits);
        let mut cache = self.table_extra_axis_ids.borrow_mut();
        if cache.is_empty() {
            return;
        }
        for change in commits.iter().flat_map(|commit| &commit.changed) {
            if change
                .path
                .as_ref()
                .is_some_and(|path| path.root == "blocks" && path.segments.is_empty())
            {
                for key in &change.keys {
                    cache.remove(key);
                }
            }
        }
    }

    pub(super) fn table_axis_keys(
        &self,
        entries: &Entries,
        row: bool,
        include_shadowed: bool,
    ) -> DocResult<AxisKeys> {
        let (prefix, group, field) = axis_names(row);
        let mut keys = AxisKeys::default();
        for (key, value) in entries.range(prefix.to_owned()..) {
            if !key.starts_with(prefix) {
                break;
            }
            if let Some((physical, attr)) = TableData::parse_flat_axis_key(key, row) {
                let id = keys
                    .flat
                    .entry(physical.to_owned())
                    .or_insert_with(|| physical.to_owned());
                if attr == field
                    && let Some(logical) = logical_id(Some(value))
                {
                    *id = logical.to_owned();
                }
            }
        }
        if (include_shadowed || keys.flat.is_empty())
            && let Some(target) = nested_target(entries, group)
        {
            for (physical, value) in self.session.read_map(&target)? {
                let id = if let SessionReadValue::Map(item) = value {
                    let value = self
                        .session
                        .get_map_value(&TypeTarget::Identity(item), field)?;
                    logical_id(value.as_ref()).unwrap_or(&physical).to_owned()
                } else {
                    // A scalar occupies its key even though the table reader skips it.
                    if !include_shadowed {
                        continue;
                    }
                    physical.clone()
                };
                keys.nested.insert(physical, id);
            }
        }
        Ok(keys)
    }

    /// Write one axis field as one undo step. One write cannot fail halfway, so outside an
    /// open transaction it skips the validation copy of `structural_edit`. When the write
    /// keeps the reserved axis IDs, give `cache_rev`: a cache entry of that revision moves
    /// to the new revision.
    ///
    /// It stops the undo capture before and after the write, as `structural_edit` does, so
    /// that each call is one undo step.
    fn write_table_axis_field(
        &mut self,
        block_id: &str,
        target: TypeTarget,
        key: String,
        value: Option<SessionValue>,
        now_ms: u64,
        cache_rev: Option<u64>,
    ) -> DocResult<PageCommit> {
        let apply = move |page: &mut Self| {
            match value.clone() {
                Some(v) => page.session.map_set(&target, key.clone(), v)?,
                None => page.session.map_remove(&target, &key)?,
            };
            Ok(())
        };
        // In an open transaction, the write joins that transaction.
        if self.session.tx_depth() > 0 {
            return self.structural_edit(now_ms, apply);
        }
        self.stop_capturing()?;
        self.advance_time(now_ms)?;
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        let result = apply(self);
        let commit = self.session.commit_tx();
        let stop = self.stop_capturing();
        if result.is_err() || commit.is_err() || stop.is_err() {
            self.registration_order.get_mut().raw_mutation = true;
            self.invalidate_after_inner_mut();
        }
        stop?;
        result?;
        let commit = self.record_commit(commit?);
        // The write changes no axis key, so the reserved axis IDs of `rev` stay correct.
        if let Some(rev) = cache_rev
            && commit.is_some()
        {
            let new_rev = self.revision();
            if let Some(entry) = self.table_extra_axis_ids.get_mut().get_mut(block_id)
                && entry.0 == rev
            {
                entry.0 = new_rev;
            }
        }
        Ok(commit)
    }

    pub(crate) fn cache_table_extra_axis_ids(
        &self,
        block_id: &str,
        extra_rows: Vec<String>,
        extra_cols: Vec<String>,
    ) {
        if self.session.tx_depth() > 0 {
            return;
        }
        self.table_extra_axis_ids.borrow_mut().insert(
            block_id.to_owned(),
            (self.revision(), extra_rows, extra_cols),
        );
    }

    pub(super) fn set_table_axis_field(
        &mut self,
        block_id: &str,
        row: bool,
        id: &str,
        field: &str,
        value: Option<SessionValue>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        if !self.is_table_block(&block) {
            return Ok(None);
        }
        let (_, group, _) = axis_names(row);
        let rev = self.revision();
        let keeps_axes = matches!(field, "width" | "order" | "backgroundColor");
        // A valid cache with zero extra IDs on this axis proves that every flat key is the
        // logical ID of exactly one row or column, so the key `id` is the one to write.
        let cached_identity = keeps_axes
            && self.session.tx_depth() == 0
            && self
                .table_extra_axis_ids
                .borrow()
                .get(block_id)
                .is_some_and(|(cached, rows, cols)| {
                    *cached == rev && (if row { rows } else { cols }).is_empty()
                });
        if cached_identity && self.flat_axis_has_identity_id(&block, row, id)? {
            let key = format!("{group}.{id}.{field}");
            return self.write_table_axis_field(block_id, block, key, value, now_ms, Some(rev));
        }
        let entries: Entries = self.session.read_map(&block)?.into_iter().collect();
        let keys = self.table_axis_keys(&entries, row, false)?;
        let Some((physical, _)) = keys
            .active()
            .iter()
            .find(|(_, logical)| logical.as_str() == id)
        else {
            return Ok(None);
        };
        // A set on an existing key keeps the reserved axis IDs. A removal can drop the key.
        let keeps_cache = keeps_axes && value.is_some();
        if keeps_cache && !cached_identity && flat_axes_are_identity(&entries) {
            self.cache_table_extra_axis_ids(block_id, Vec::new(), Vec::new());
        }
        let cache_rev = keeps_cache.then_some(rev);
        let (target, key) = if keys.is_flat() {
            (block, format!("{group}.{physical}.{field}"))
        } else {
            (
                TypeTarget::Path(
                    TypePath::root("blocks")
                        .key(block_id)
                        .key(group)
                        .key(physical.as_str()),
                ),
                field.to_owned(),
            )
        };
        self.write_table_axis_field(block_id, target, key, value, now_ms, cache_rev)
    }

    /// Visit every descriptor key, logical ID, and orphan cell axis ID without cloning sets.
    /// Pass the latest decoded `table` for `self.revision()`.
    pub fn visit_reserved_table_axis_ids(
        &self,
        block_id: &str,
        table: &TableData,
        mut visit: impl FnMut(&str),
    ) -> DocResult {
        let rev = self.revision();
        if self.session.tx_depth() == 0
            && let Some((cached_rev, extra_rows, extra_cols)) =
                self.table_extra_axis_ids.borrow().get(block_id)
            && *cached_rev == rev
        {
            for row in &table.rows {
                visit(&row.row_id);
            }
            for id in extra_rows {
                visit(id);
            }
            for col in &table.columns {
                visit(&col.column_id);
            }
            for id in extra_cols {
                visit(id);
            }
            return Ok(());
        }
        let (rows, cols) = self.reserved_table_axis_ids(block_id, table)?;
        for id in rows.iter().chain(&cols) {
            visit(id);
        }
        Ok(())
    }

    /// Collect descriptor keys, logical IDs, and IDs used by cells without a descriptor.
    /// Pass the latest decoded `table` for `self.revision()`.
    pub fn reserved_table_axis_ids(
        &self,
        block_id: &str,
        table: &TableData,
    ) -> DocResult<(HashSet<String>, HashSet<String>)> {
        let rev = self.revision();
        if self.session.tx_depth() == 0
            && let Some((cached_rev, extra_rows, extra_cols)) =
                self.table_extra_axis_ids.borrow().get(block_id)
            && *cached_rev == rev
        {
            let mut rows = HashSet::with_capacity(table.rows.len() + extra_rows.len());
            let mut cols = HashSet::with_capacity(table.columns.len() + extra_cols.len());
            for row in &table.rows {
                insert_str(&mut rows, &row.row_id);
            }
            for id in extra_rows {
                insert_str(&mut rows, id);
            }
            for col in &table.columns {
                insert_str(&mut cols, &col.column_id);
            }
            for id in extra_cols {
                insert_str(&mut cols, id);
            }
            return Ok((rows, cols));
        }
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let mut rows = HashSet::with_capacity(table.rows.len() + 4);
        let mut cols = HashSet::with_capacity(table.columns.len() + 4);
        for row in &table.rows {
            insert_str(&mut rows, &row.row_id);
        }
        for col in &table.columns {
            insert_str(&mut cols, &col.column_id);
        }
        let mut nested_rows = None;
        let mut nested_cols = None;
        let mut nested_cells = None;
        for (key, value) in self.session.read_map(&block)? {
            if let Some(rest) = key.strip_prefix("prop:rows.") {
                if let Some((physical, attr)) = rest.rsplit_once('.')
                    && !physical.is_empty()
                {
                    insert_str(&mut rows, physical);
                    if attr == "rowId"
                        && let Some(logical) = logical_id(Some(&value))
                    {
                        insert_str(&mut rows, logical);
                    }
                }
            } else if let Some(rest) = key.strip_prefix("prop:columns.") {
                if let Some((physical, attr)) = rest.rsplit_once('.')
                    && !physical.is_empty()
                {
                    insert_str(&mut cols, physical);
                    if attr == "columnId"
                        && let Some(logical) = logical_id(Some(&value))
                    {
                        insert_str(&mut cols, logical);
                    }
                }
            } else if let Some(rest) = key.strip_prefix("prop:cells.") {
                if let Some((cell, _)) = rest.rsplit_once('.')
                    && let Some((r, c)) = cell.split_once(':')
                {
                    if !r.is_empty() {
                        insert_str(&mut rows, r);
                    }
                    if !c.is_empty() {
                        insert_str(&mut cols, c);
                    }
                }
            } else if let SessionReadValue::Map(id) = value {
                match key.as_str() {
                    "prop:rows" => nested_rows = Some(TypeTarget::Identity(id)),
                    "prop:columns" => nested_cols = Some(TypeTarget::Identity(id)),
                    "prop:cells" => nested_cells = Some(TypeTarget::Identity(id)),
                    _ => {}
                }
            }
        }
        for (target, field, set) in [
            (nested_rows, "rowId", &mut rows),
            (nested_cols, "columnId", &mut cols),
        ] {
            if let Some(target) = target {
                for (physical, value) in self.session.read_map(&target)? {
                    insert_str(set, &physical);
                    if let SessionReadValue::Map(item) = value {
                        let field_val = self
                            .session
                            .get_map_value(&TypeTarget::Identity(item), field)?;
                        if let Some(logical) = logical_id(field_val.as_ref()) {
                            insert_str(set, logical);
                        }
                    }
                }
            }
        }
        if let Some(cells) = nested_cells {
            for (key, _) in self.session.read_map(&cells)? {
                if let Some((r, c)) = key.split_once(':') {
                    if !r.is_empty() {
                        insert_str(&mut rows, r);
                    }
                    if !c.is_empty() {
                        insert_str(&mut cols, c);
                    }
                }
            }
        }
        if self.session.tx_depth() > 0 {
            return Ok((rows, cols));
        }
        let known_rows: HashSet<&str> = table.rows.iter().map(|r| r.row_id.as_str()).collect();
        let known_cols: HashSet<&str> =
            table.columns.iter().map(|c| c.column_id.as_str()).collect();
        let extra_rows: Vec<String> = rows
            .iter()
            .filter(|id| !known_rows.contains(id.as_str()))
            .cloned()
            .collect();
        let extra_cols: Vec<String> = cols
            .iter()
            .filter(|id| !known_cols.contains(id.as_str()))
            .cloned()
            .collect();
        self.cache_table_extra_axis_ids(block_id, extra_rows, extra_cols);
        Ok((rows, cols))
    }

    pub(super) fn validate_table_axis_id(
        &self,
        block_id: &str,
        table: &TableData,
        row: bool,
        id: &str,
    ) -> DocResult {
        let (rows, cols) = self.reserved_table_axis_ids(block_id, table)?;
        if id.is_empty() || (if row { &rows } else { &cols }).contains(id) {
            let kind = if row { "row" } else { "column" };
            return Err(DocError::InvalidState(format!(
                "duplicate or empty table {kind} id: {id}"
            )));
        }
        Ok(())
    }

    pub(super) fn remove_table_axes(
        &mut self,
        block_id: &str,
        rows: HashSet<&str>,
        cols: HashSet<&str>,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if rows.is_empty() && cols.is_empty() {
            return Ok(None);
        }
        let block = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let entries: Entries = self.session.read_map(&block)?.into_iter().collect();
        let mut removals = Vec::new();
        let mut flat = Vec::new();
        for (group, row, selected) in [("prop:rows", true, &rows), ("prop:columns", false, &cols)] {
            if selected.is_empty() {
                continue;
            }
            let keys = self.table_axis_keys(&entries, row, true)?;
            let prefix = format!("{group}.");
            flat.extend(
                entries
                    .keys()
                    .filter(|k| {
                        k.strip_prefix(&prefix)
                            .and_then(|s| s.rsplit_once('.'))
                            .and_then(|(key, _)| keys.flat.get(key))
                            .is_some_and(|id| selected.contains(id.as_str()))
                    })
                    .cloned(),
            );
            if let Some(target) = nested_target(&entries, group) {
                removals.push((
                    target,
                    keys.nested
                        .into_iter()
                        .filter(|(_, id)| selected.contains(id.as_str()))
                        .map(|(key, _)| key)
                        .collect::<Vec<_>>(),
                ));
            }
        }
        let selected_cell = |cell: &str| {
            cell.split_once(':')
                .is_some_and(|(r, c)| rows.contains(r) || cols.contains(c))
        };
        flat.extend(
            entries
                .keys()
                .filter(|k| {
                    k.strip_prefix("prop:cells.")
                        .and_then(|s| s.rsplit_once('.'))
                        .is_some_and(|(key, _)| selected_cell(key))
                })
                .cloned(),
        );
        if let Some(target) = nested_target(&entries, "prop:cells") {
            let keys = self
                .session
                .read_map(&target)?
                .into_iter()
                .map(|(key, _)| key)
                .filter(|key| selected_cell(key))
                .collect();
            removals.push((target, keys));
        }
        removals.push((block, flat));
        self.structural_edit(now_ms, |page| {
            for (target, keys) in &removals {
                for key in keys {
                    page.session.map_remove(target, key)?;
                }
            }
            Ok(())
        })
    }
}

impl AxisKeys {
    pub(super) fn is_flat(&self) -> bool {
        !self.flat.is_empty()
    }
}

pub(super) fn axis_names(row: bool) -> (&'static str, &'static str, &'static str) {
    if row {
        ("prop:rows.", "prop:rows", "rowId")
    } else {
        ("prop:columns.", "prop:columns", "columnId")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use y_octo::{Any, SessionValue};

    use super::PageDocSession;
    use crate::{DocError, read::BlockContent, schema::BlockSpec};

    fn str_val(s: &str) -> SessionValue {
        SessionValue::Any(Any::String(s.to_owned()))
    }

    fn seed_table_page(props: Vec<(String, SessionValue)>) -> PageDocSession {
        let mut page = PageDocSession::new("doc:axes-cache", 19).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Page".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.add_raw_block("tbl", "affine:table", 1, props, Some("note"), None, 3)
            .unwrap();
        page
    }

    #[test]
    fn cached_reserved_axis_ids_preserve_aliases_orphans_shadowed_and_invalidation() {
        let mut flat = seed_table_page(vec![
            ("prop:rows.phys-r1.order".into(), str_val("a0")),
            ("prop:rows.phys-r1.rowId".into(), str_val("log-r1")),
            ("prop:columns.phys-c1.order".into(), str_val("a0")),
            ("prop:columns.phys-c1.columnId".into(), str_val("log-c1")),
            ("prop:cells.orphan-r1:orphan-c1.text".into(), str_val("x")),
            (
                "prop:cells.orphan-r2:orphan-c2.backgroundColor".into(),
                str_val("blue"),
            ),
        ]);
        let snap = flat.read_page_snapshot().unwrap();
        let BlockContent::Table(table) = &snap.block("tbl").unwrap().content else {
            panic!("expected table");
        };
        assert!(flat.table_extra_axis_ids.borrow().contains_key("tbl"));
        let (rows, cols) = flat.reserved_table_axis_ids("tbl", table).unwrap();
        for expected in ["phys-r1", "log-r1", "orphan-r1", "orphan-r2"] {
            assert!(rows.contains(expected), "missing row {expected}");
        }
        for expected in ["phys-c1", "log-c1", "orphan-c1", "orphan-c2"] {
            assert!(cols.contains(expected), "missing col {expected}");
        }
        let mut visited = HashSet::new();
        flat.visit_reserved_table_axis_ids("tbl", table, |id| {
            visited.insert(id.to_owned());
        })
        .unwrap();
        assert_eq!(visited, rows.union(&cols).cloned().collect());

        // Mutating the page bumps revision and invalidates the cached extras.
        flat.set_block_prop(
            "tbl",
            "prop:cells.orphan-r3:orphan-c3.backgroundColor",
            str_val("red"),
            4,
        )
        .unwrap();
        let (rows_after, cols_after) = flat.reserved_table_axis_ids("tbl", table).unwrap();
        assert!(rows_after.contains("orphan-r3"));
        assert!(cols_after.contains("orphan-c3"));

        // Nested schema with alias, scalar entry, and orphan cell.
        let nested_rows = SessionValue::Map(vec![
            (
                "nphys-r".into(),
                SessionValue::Map(vec![
                    ("rowId".into(), str_val("nlog-r")),
                    ("order".into(), str_val("a0")),
                ]),
            ),
            ("nscalar-r".into(), str_val("bad")),
        ]);
        let nested_cols = SessionValue::Map(vec![(
            "nphys-c".into(),
            SessionValue::Map(vec![
                ("columnId".into(), str_val("nlog-c")),
                ("order".into(), str_val("a0")),
            ]),
        )]);
        let nested_cells = SessionValue::Map(vec![(
            "norphan-r:norphan-c".into(),
            SessionValue::Map(vec![("text".into(), str_val("hi"))]),
        )]);
        let nested = seed_table_page(vec![
            ("prop:rows".into(), nested_rows),
            ("prop:columns".into(), nested_cols),
            ("prop:cells".into(), nested_cells),
        ]);
        let table = nested.read_table_block("tbl").unwrap().unwrap();
        assert!(nested.table_extra_axis_ids.borrow().contains_key("tbl"));
        let (rows, cols) = nested.reserved_table_axis_ids("tbl", &table).unwrap();
        for expected in ["nphys-r", "nlog-r", "nscalar-r", "norphan-r"] {
            assert!(rows.contains(expected), "missing nested row {expected}");
        }
        for expected in ["nphys-c", "nlog-c", "norphan-c"] {
            assert!(cols.contains(expected), "missing nested col {expected}");
        }

        // Mixed flat + shadowed nested skips cache seeding and falls back to full scan.
        let mixed = seed_table_page(vec![
            ("prop:rows.flat-r.order".into(), str_val("a0")),
            ("prop:columns.flat-c.order".into(), str_val("a0")),
            (
                "prop:rows".into(),
                SessionValue::Map(vec![("shadow-r".into(), str_val("x"))]),
            ),
        ]);
        let table = mixed.read_table_block("tbl").unwrap().unwrap();
        assert!(!mixed.table_extra_axis_ids.borrow().contains_key("tbl"));
        let (rows, _) = mixed.reserved_table_axis_ids("tbl", &table).unwrap();
        assert!(rows.contains("flat-r") && rows.contains("shadow-r"));
    }

    #[test]
    fn deleted_tables_release_cached_axes_and_keep_surviving_physical_keys() {
        use y_octo::{SessionReadValue, SessionTxOrigin};

        #[derive(Debug)]
        enum Delete {
            Local,
            Remote,
            OuterTransaction,
        }

        let props = [
            ("prop:rows.phys-r.order".into(), str_val("a0")),
            ("prop:rows.phys-r.rowId".into(), str_val("log-r")),
            ("prop:columns.phys-c.order".into(), str_val("a0")),
            ("prop:columns.phys-c.columnId".into(), str_val("log-c")),
        ];
        for (count, mode) in [
            (1, Delete::Local),
            (10, Delete::Local),
            (25, Delete::Local),
            (25, Delete::Remote),
            (1, Delete::OuterTransaction),
            (10, Delete::OuterTransaction),
            (25, Delete::OuterTransaction),
        ] {
            let mut page = seed_table_page(props.to_vec());
            let mut imported = props.to_vec();
            imported.extend((0..158).map(|i| {
                (
                    format!("prop:cells.orphan-{i}:orphan-col.text"),
                    str_val("x"),
                )
            }));
            let ids: Vec<_> = (0..count).map(|i| format!("imported-{i}")).collect();
            page.structural_edit(4, |page| {
                for id in &ids {
                    page.add_raw_block(
                        id,
                        "affine:table",
                        1,
                        imported.clone(),
                        Some("note"),
                        None,
                        4,
                    )?;
                }
                Ok(())
            })
            .unwrap();
            page.read_page_snapshot().unwrap();
            let cache_size = || {
                let cache = page.table_extra_axis_ids.borrow();
                (
                    cache.len(),
                    cache
                        .values()
                        .map(|(_, rows, cols)| rows.len() + cols.len())
                        .sum::<usize>(),
                )
            };
            let before = cache_size();
            assert_eq!(before, (count + 1, count * 161 + 2));

            let delete = |page: &mut PageDocSession| {
                page.structural_edit(5, |page| {
                    for id in &ids {
                        page.delete_block_subtree("note", id, 5)?;
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap()
            };
            match mode {
                Delete::Remote => {
                    let mut peer = PageDocSession::new(page.guid(), 20).unwrap();
                    peer.apply_remote_update_v1(&page.encode_update_v1().unwrap())
                        .unwrap();
                    let sv = page.encode_state_vector_v1().unwrap();
                    page.apply_remote_update_v1(&delete(&mut peer).update)
                        .unwrap();
                    assert_eq!(page.encode_state_vector_v1().unwrap(), sv);
                }
                Delete::Local => {
                    delete(&mut page);
                }
                Delete::OuterTransaction => {
                    page.inner_mut().begin_tx(SessionTxOrigin::Tracked).unwrap();
                    for id in &ids {
                        assert!(page.delete_block_subtree("note", id, 5).unwrap().is_none());
                    }
                    assert!(page.inner_mut().commit_tx().unwrap().is_some());
                    let snapshot = page.read_page_snapshot().unwrap();
                    assert!(ids.iter().all(|id| snapshot.block(id).is_none()));
                    let BlockContent::Table(table) = &snapshot.block("tbl").unwrap().content else {
                        panic!("expected table");
                    };
                    let _cache = page.table_extra_axis_ids.borrow();
                    for _ in 0..2 {
                        let mut visited = 0;
                        page.visit_reserved_table_axis_ids("tbl", table, |_| visited += 1)
                            .unwrap();
                        assert_eq!(visited, 4);
                    }
                }
            }
            for id in &ids {
                assert!(page.read_table_block(id).unwrap().is_none());
            }
            let cache = page.table_extra_axis_ids.borrow();
            let after = (
                cache.len(),
                cache
                    .values()
                    .map(|(_, rows, cols)| rows.len() + cols.len())
                    .sum::<usize>(),
            );
            println!("count={count} mode={mode:?}: {before:?} -> {after:?} (entries, axis IDs)");
            assert_eq!(after, (1, 2));
            assert!(cache.contains_key("tbl"));
            drop(cache);

            page.set_table_column_width("tbl", "log-c", 120.0, 6)
                .unwrap()
                .unwrap();
            let block = crate::session::block_target("tbl");
            assert_eq!(
                page.session
                    .get_map_value(&block, "prop:columns.phys-c.width")
                    .unwrap(),
                Some(SessionReadValue::Any(Any::Integer(120)))
            );
            assert_eq!(
                page.session
                    .get_map_value(&block, "prop:columns.log-c.width")
                    .unwrap(),
                None
            );
            page.delete_block_subtree("note", "tbl", 7).unwrap();
            assert!(page.table_extra_axis_ids.borrow().is_empty());
        }
    }

    #[test]
    fn reserved_table_axis_cache_tracks_committed_edits_only() {
        let mut page = seed_table_page(vec![
            ("prop:rows.r1.order".into(), str_val("a0")),
            ("prop:columns.c1.order".into(), str_val("a0")),
        ]);
        page.read_table_block("tbl").unwrap().unwrap();
        assert!(page.table_extra_axis_ids.borrow().contains_key("tbl"));
        let rev = page.revision();
        let reserved = ["r_tx_nested", "r_tx_orphan"];

        page.structural_edit(4, |page| {
            assert!(page.session.tx_depth() > 0);
            let rev = page.revision();
            let cached = page.table_extra_axis_ids.borrow().get("tbl").cloned();
            page.read_table_block("tbl")?.unwrap();
            page.set_block_prop(
                "tbl",
                "prop:rows",
                SessionValue::Map(vec![(
                    reserved[0].into(),
                    SessionValue::Map(vec![("order".into(), str_val("a1"))]),
                )]),
                4,
            )?;
            page.set_block_prop(
                "tbl",
                "prop:cells.r_tx_orphan:c1.backgroundColor",
                str_val("blue"),
                4,
            )?;
            assert_eq!(page.revision(), rev);
            for id in reserved {
                let result = page.insert_table_row("tbl", None, id, 4);
                assert!(
                    matches!(result, Err(DocError::InvalidState(ref message))
                        if message == &format!("duplicate or empty table row id: {id}")),
                    "expected a duplicate row error for {id}, got {result:?}"
                );
            }
            let table = page.read_table_block("tbl")?.unwrap();
            let mut visited = HashSet::new();
            page.visit_reserved_table_axis_ids("tbl", &table, |id| {
                visited.insert(id.to_owned());
            })?;
            assert!(reserved.iter().all(|id| visited.contains(*id)));
            assert_eq!(
                page.table_extra_axis_ids.borrow().get("tbl"),
                cached.as_ref()
            );
            Ok(())
        })
        .unwrap()
        .unwrap();

        assert_eq!(page.session.tx_depth(), 0);
        assert_ne!(page.revision(), rev);
        let table = page.read_table_block("tbl").unwrap().unwrap();
        page.reserved_table_axis_ids("tbl", &table).unwrap();
        {
            // A cache miss on this mixed table would try to write the cache.
            let cache = page.table_extra_axis_ids.borrow();
            assert_eq!(cache["tbl"].0, page.revision());
            let mut visited = HashSet::new();
            page.visit_reserved_table_axis_ids("tbl", &table, |id| {
                visited.insert(id.to_owned());
            })
            .unwrap();
            assert!(reserved.iter().all(|id| visited.contains(*id)));
        }
        page.insert_table_row("tbl", None, "r_new", 5)
            .unwrap()
            .unwrap();
    }

    #[test]
    fn set_table_axis_field_writes_the_first_alias_key_and_keeps_the_cache_across_drags() {
        use y_octo::SessionReadValue;

        let alias = || {
            vec![
                ("prop:rows.a_alias.rowId".into(), str_val("r1")),
                ("prop:rows.a_alias.order".into(), str_val("a0")),
                ("prop:rows.r1.rowId".into(), str_val("r1")),
                ("prop:rows.r1.order".into(), str_val("a1")),
                ("prop:columns.c1.order".into(), str_val("a0")),
            ]
        };
        for warm in [false, true] {
            let mut page = seed_table_page(alias());
            if warm {
                page.read_table_block("tbl").unwrap().unwrap();
            }
            page.set_table_axis_background("tbl", true, "r1", Some("blue"), 4)
                .unwrap()
                .unwrap();
            let block = crate::session::block_target("tbl");
            let read = |key: &str| page.session.get_map_value(&block, key).unwrap();
            assert_eq!(
                read("prop:rows.a_alias.backgroundColor"),
                Some(SessionReadValue::Any(Any::String("blue".into()))),
                "warm={warm}"
            );
            assert_eq!(read("prop:rows.r1.backgroundColor"), None, "warm={warm}");
        }

        // Column width drags: the first frame seeds the cache, every next frame keeps it.
        let mut page = seed_table_page(vec![
            ("prop:rows.r1.rowId".into(), str_val("r1")),
            ("prop:rows.r1.order".into(), str_val("a0")),
            ("prop:columns.c.1.order".into(), str_val("a0")),
            ("prop:cells.r1:c.1.text".into(), str_val("x")),
        ]);
        page.stop_capturing().unwrap();
        let before = page.read_table_block("tbl").unwrap().unwrap();
        page.table_extra_axis_ids.borrow_mut().clear();
        for frame in 0..10u32 {
            let width = f64::from(100 + frame * 10);
            page.set_table_column_width("tbl", "c.1", width, 10 + u64::from(frame))
                .unwrap()
                .unwrap();
            let cached = page.table_extra_axis_ids.borrow().get("tbl").cloned();
            assert_eq!(cached, Some((page.revision(), Vec::new(), Vec::new())));
        }
        page.set_table_axis_background("tbl", false, "c.1", Some("red"), 30)
            .unwrap()
            .unwrap();
        let table = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(table.columns[0].width, Some(190.0));
        let cached = page.reserved_table_axis_ids("tbl", &table).unwrap();
        page.table_extra_axis_ids.borrow_mut().clear();
        assert_eq!(page.reserved_table_axis_ids("tbl", &table).unwrap(), cached);
        for _ in 0..11 {
            page.undo().unwrap().unwrap();
        }
        assert_eq!(page.read_table_block("tbl").unwrap().unwrap(), before);
        page.redo().unwrap().unwrap();
        let table = page.read_table_block("tbl").unwrap().unwrap();
        assert_eq!(table.columns[0].width, Some(100.0));
    }
}
