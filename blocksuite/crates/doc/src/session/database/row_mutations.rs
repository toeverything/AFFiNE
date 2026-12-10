//! Atomic single-transaction row insertion, deletion, and lossless duplication for
//! `affine:database` (`sys:version = 3`).

use std::collections::HashSet;

use y_octo::{Any, SessionReadValue, SessionValue, TextDeltaOp, TypePath, TypeTarget};

use crate::{
    DocError, DocResult,
    read::BlockContent,
    schema::{BlockSpec, DatabaseCellSpec, ParagraphType},
};

use super::{
    PageCommit, PageDocSession, any_to_session_value, children_target, descendants,
    ensure_database_block_exists, new_cell_map,
};

fn clone_session_read_value(
    page: &PageDocSession,
    val: &SessionReadValue,
) -> DocResult<SessionValue> {
    match val {
        SessionReadValue::Any(any) => Ok(any_to_session_value(any.clone())),
        SessionReadValue::Text(id) => {
            let delta = page
                .inner()
                .read_text_delta(&TypeTarget::Identity(id.clone()))?;
            Ok(SessionValue::Text(delta))
        }
        SessionReadValue::Array(id) => {
            let items = page.inner().read_array(&TypeTarget::Identity(id.clone()))?;
            let mut cloned = Vec::with_capacity(items.len());
            for item in &items {
                cloned.push(clone_session_read_value(page, item)?);
            }
            Ok(SessionValue::Array(cloned))
        }
        SessionReadValue::Map(id) => {
            let entries = page.inner().read_map(&TypeTarget::Identity(id.clone()))?;
            let mut cloned = Vec::with_capacity(entries.len());
            for (k, v) in &entries {
                cloned.push((k.clone(), clone_session_read_value(page, v)?));
            }
            Ok(SessionValue::Map(cloned))
        }
        _ => Ok(SessionValue::Any(Any::Null)),
    }
}

fn read_cloned_row_cells(
    page: &PageDocSession,
    block_id: &str,
    source_row_id: &str,
) -> DocResult<SessionValue> {
    let db_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
    match page.inner().get_map_value(&db_target, "prop:cells")? {
        Some(SessionReadValue::Map(cells_id)) => {
            let cells_target = TypeTarget::Identity(cells_id);
            if let Some(row_val) = page.inner().get_map_value(&cells_target, source_row_id)? {
                return clone_session_read_value(page, &row_val);
            }
        }
        Some(SessionReadValue::Any(Any::Object(mut cells_obj))) => {
            if let Some(row_any) = cells_obj.remove(source_row_id) {
                return Ok(any_to_session_value(row_any));
            }
        }
        None => {}
        Some(_) => {
            return Err(DocError::InvalidState(
                "database prop:cells has unsupported scalar representation".into(),
            ));
        }
    }
    Ok(SessionValue::Map(Vec::new()))
}

fn write_new_row_cells_entry_in_tx(
    page: &mut PageDocSession,
    block_id: &str,
    row_id: &str,
    row_value: SessionValue,
) -> DocResult<()> {
    let db_path = TypePath::root("blocks").key(block_id);
    let db_map_target = TypeTarget::Path(db_path.clone());
    let cells_target = TypeTarget::Path(db_path.key("prop:cells"));
    match page.inner().get_map_value(&db_map_target, "prop:cells")? {
        Some(SessionReadValue::Map(_)) => {
            page.session_mut_in_tx()?
                .map_set(&cells_target, row_id.to_string(), row_value)?;
        }
        Some(SessionReadValue::Any(Any::Object(cells_obj))) => {
            let mut upgraded: Vec<(String, SessionValue)> = cells_obj
                .into_iter()
                .filter(|(r_id, _)| r_id != row_id)
                .map(|(r_id, r_val)| (r_id, any_to_session_value(r_val)))
                .collect();
            upgraded.push((row_id.to_string(), row_value));
            page.session_mut_in_tx()?.map_set(
                &db_map_target,
                "prop:cells".to_string(),
                SessionValue::Map(upgraded),
            )?;
        }
        None => {
            page.session_mut_in_tx()?.map_set(
                &db_map_target,
                "prop:cells".to_string(),
                SessionValue::Map(vec![(row_id.to_string(), row_value)]),
            )?;
        }
        Some(_) => {
            return Err(DocError::InvalidState(
                "database prop:cells has unsupported scalar representation".into(),
            ));
        }
    }
    Ok(())
}

impl PageDocSession {
    /// Insert a new `affine:paragraph` row block with initial title and cell values directly at
    /// `before_row_id` (or appended to the end when `None`) in a single tracked undo transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_database_row_at_with_cells(
        &mut self,
        block_id: &str,
        row_id: &str,
        before_row_id: Option<&str>,
        title: &str,
        mut initial_cells: Vec<(String, DatabaseCellSpec)>,
        close_capture_after: bool,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let db_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let existing_cells = self.inner().get_map_value(&db_target, "prop:cells")?;
        if !matches!(
            existing_cells,
            None | Some(SessionReadValue::Map(_)) | Some(SessionReadValue::Any(Any::Object(_)))
        ) {
            return Err(DocError::InvalidState(
                "database prop:cells has unsupported scalar representation".into(),
            ));
        }
        if let Ok(snap) = self.read_page_snapshot_arc()
            && let Some(BlockContent::Database(db)) = snap.block(block_id).map(|b| &b.content)
        {
            for col in &db.columns {
                if col.column_type == "multi-select"
                    && !initial_cells.iter().any(|(cid, _)| cid == &col.id)
                {
                    initial_cells.push((col.id.clone(), DatabaseCellSpec::MultiSelect(Vec::new())));
                }
            }
        }
        let (dedup_ids, had_dups) = self.unique_children_with_dups(block_id)?;
        let insert_idx = before_row_id
            .and_then(|target| dedup_ids.iter().position(|id| id == target))
            .map(|pos| pos as u64);

        let block_id = block_id.to_string();
        let row_id = row_id.to_string();
        let title = title.to_string();
        let apply = move |page: &mut Self| -> DocResult<()> {
            let row_entries: Vec<(String, SessionValue)> = initial_cells
                .into_iter()
                .map(|(col_id, spec)| {
                    let cell_val = new_cell_map(&col_id, spec.into_session_value());
                    (col_id, cell_val)
                })
                .collect();
            write_new_row_cells_entry_in_tx(
                page,
                &block_id,
                &row_id,
                SessionValue::Map(row_entries),
            )?;
            let entries = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: title,
            }
            .into_yblock_entries(&row_id);
            let blocks_target = TypeTarget::Path(TypePath::root("blocks"));
            page.session_mut_in_tx()?.map_set(
                &blocks_target,
                row_id.clone(),
                SessionValue::Map(entries),
            )?;
            if had_dups {
                page.dedup_children_in_tx(&block_id)?;
            }
            let children = children_target(&block_id);
            let item = vec![SessionValue::Any(Any::String(row_id.clone()))];
            match insert_idx {
                Some(idx) => {
                    page.session_mut_in_tx()?
                        .array_insert(&children, idx, item)?;
                }
                None => {
                    page.session_mut_in_tx()?.array_push(&children, item)?;
                }
            }
            Ok(())
        };
        self.structural_edit_with_capture(now_ms, close_capture_after, apply)
    }

    /// Delete one `affine:database` row block (along with any unshared subtree descendants) AND
    /// remove its `prop:cells[row_id]` entry in one atomic tracked undo transaction.
    pub fn delete_database_row(
        &mut self,
        block_id: &str,
        row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.delete_database_rows(block_id, &[row_id.to_owned()], now_ms)
    }

    /// Delete the `affine:database` rows `row_ids` of `block_id` that exist (along with any
    /// unshared subtree descendants) AND their `prop:cells` entries in one atomic tracked undo
    /// transaction. It reads the block graph once and removes each run of adjacent rows with one
    /// array edit, so the work grows with the page size plus the number of rows, not with their
    /// product. Returns `None` when no row of `row_ids` exists.
    pub fn delete_database_rows(
        &mut self,
        block_id: &str,
        row_ids: &[String],
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        if row_ids.is_empty() {
            return Ok(None);
        }
        let (mut graph, dup_parents) = self.child_graph_with_dups()?;
        let parent_had_dups = dup_parents.contains(block_id);
        let wanted: HashSet<&str> = row_ids.iter().map(String::as_str).collect();
        let Some(children) = graph.get_mut(block_id) else {
            return Ok(None);
        };
        // Index ranges `(start, len)` of the deleted rows in the deduplicated children array.
        let mut runs: Vec<(u64, u64)> = Vec::new();
        let mut rows: Vec<String> = Vec::new();
        let mut kept = Vec::with_capacity(children.len());
        for (index, id) in std::mem::take(children).into_iter().enumerate() {
            if !wanted.contains(id.as_str()) {
                kept.push(id);
                continue;
            }
            let index = index as u64;
            match runs.last_mut() {
                Some((start, len)) if *start + *len == index => *len += 1,
                _ => runs.push((index, 1)),
            }
            rows.push(id);
        }
        *children = kept;
        if rows.is_empty() {
            return Ok(None);
        }
        let candidates = descendants(&graph, rows.iter().cloned());
        let external = graph
            .iter()
            .filter(|(id, _)| !candidates.contains(*id))
            .flat_map(|(_, children)| {
                children
                    .iter()
                    .filter(|id| candidates.contains(*id))
                    .cloned()
            });
        let retained = descendants(&graph, external);
        let remove_ids: Vec<String> = candidates.difference(&retained).cloned().collect();
        let block_id = block_id.to_string();

        self.structural_edit(now_ms, move |page| {
            if parent_had_dups {
                page.dedup_children_in_tx(&block_id)?;
            }
            // Remove the last run first, so the indices of the runs before it stay valid.
            for &(start, len) in runs.iter().rev() {
                page.session_mut_in_tx()?
                    .array_remove(&children_target(&block_id), start, len)?;
            }
            let blocks_target = TypeTarget::Path(TypePath::root("blocks"));
            for id in &remove_ids {
                page.session_mut_in_tx()?.map_remove(&blocks_target, id)?;
            }
            let db_path = TypePath::root("blocks").key(&block_id);
            let db_target = TypeTarget::Path(db_path.clone());
            match page.inner().get_map_value(&db_target, "prop:cells")? {
                Some(SessionReadValue::Map(_)) => {
                    let cells_target = TypeTarget::Path(db_path.key("prop:cells"));
                    for row_id in &rows {
                        if page.inner().get_map_value(&cells_target, row_id)?.is_some() {
                            page.session_mut_in_tx()?
                                .map_remove(&cells_target, row_id)?;
                        }
                    }
                }
                Some(SessionReadValue::Any(Any::Object(mut cells_obj))) => {
                    let before = cells_obj.len();
                    for row_id in &rows {
                        cells_obj.remove(row_id);
                    }
                    if cells_obj.len() != before {
                        let upgraded: Vec<(String, SessionValue)> = cells_obj
                            .into_iter()
                            .map(|(k, v)| (k, any_to_session_value(v)))
                            .collect();
                        page.session_mut_in_tx()?.map_set(
                            &db_target,
                            "prop:cells".to_string(),
                            SessionValue::Map(upgraded),
                        )?;
                    }
                }
                _ => {}
            }
            Ok(())
        })
    }

    /// Losslessly duplicate `source_row_id` (preserving full `Y.Text` deltas with marks, inline
    /// equations, and `@reference` embeds across the row title and all `prop:cells` columns) and
    /// insert `new_row_id` directly below `source_row_id` in one atomic tracked undo transaction.
    pub fn duplicate_database_row(
        &mut self,
        block_id: &str,
        source_row_id: &str,
        new_row_id: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        ensure_database_block_exists(self, block_id)?;
        let (dedup_ids, had_dups) = self.unique_children_with_dups(block_id)?;
        let Some(source_idx) = dedup_ids.iter().position(|id| id == source_row_id) else {
            return Ok(None);
        };
        let title_target =
            TypeTarget::Path(TypePath::root("blocks").key(source_row_id).key("prop:text"));
        let title_delta: Vec<TextDeltaOp> = self
            .inner()
            .read_text_delta(&title_target)
            .unwrap_or_default();
        let cloned_cells = read_cloned_row_cells(self, block_id, source_row_id)?;

        let block_id = block_id.to_string();
        let new_row_id = new_row_id.to_string();
        let insert_idx = (source_idx + 1) as u64;

        self.structural_edit(now_ms, move |page| {
            write_new_row_cells_entry_in_tx(page, &block_id, &new_row_id, cloned_cells)?;
            let mut entries = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            }
            .into_yblock_entries(&new_row_id);
            if let Some((_, val)) = entries.iter_mut().find(|(k, _)| k == "prop:text") {
                *val = SessionValue::Text(title_delta);
            }
            let blocks_target = TypeTarget::Path(TypePath::root("blocks"));
            page.session_mut_in_tx()?.map_set(
                &blocks_target,
                new_row_id.clone(),
                SessionValue::Map(entries),
            )?;
            if had_dups {
                page.dedup_children_in_tx(&block_id)?;
            }
            page.session_mut_in_tx()?.array_insert(
                &children_target(&block_id),
                insert_idx,
                vec![SessionValue::Any(Any::String(new_row_id.clone()))],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;
    use y_octo::{AHashMap, Any, TextDeltaOp, TextInsert, TypePath, TypeTarget};

    use crate::{
        read::{BlockContent, DatabaseCellValue},
        schema::{
            BlockSpec, DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            ParagraphType,
        },
        session::PageDocSession,
    };

    fn seed_db() -> PageDocSession {
        let mut page = PageDocSession::new("page-row-mut", 11).expect("page");
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Row Mutations".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 2)
            .unwrap();
        let mut cells = BTreeMap::new();
        cells.insert(
            "r1".into(),
            BTreeMap::from([
                ("c-status".into(), DatabaseCellSpec::Text("s-todo".into())),
                (
                    "c-tags".into(),
                    DatabaseCellSpec::MultiSelect(vec!["t-1".into()]),
                ),
                ("c-rich".into(), DatabaseCellSpec::RichText("plain".into())),
            ]),
        );
        cells.insert(
            "r2".into(),
            BTreeMap::from([("c-status".into(), DatabaseCellSpec::Text("s-done".into()))]),
        );
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c-status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                { "id": "s-todo", "value": "Todo", "color": "var(--affine-tag-blue)" },
                                { "id": "s-done", "value": "Done", "color": "var(--affine-tag-green)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "c-tags".into(),
                        column_type: "multi-select".into(),
                        name: "Tags".into(),
                        data: json!({
                            "options": [
                                { "id": "t-1", "value": "Core", "color": "var(--affine-tag-purple)" }
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "c-rich".into(),
                        column_type: "rich-text".into(),
                        name: "Notes".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v1".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({ "columns": [] }),
                }],
                cells,
            }),
            Some("n1"),
            None,
            3,
        )
        .unwrap();
        page.add_block(
            "r1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "First".into(),
            },
            Some("db1"),
            None,
            4,
        )
        .unwrap();
        page.add_block(
            "r2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Second".into(),
            },
            Some("db1"),
            None,
            5,
        )
        .unwrap();
        let _ = page.stop_capturing();
        page
    }

    fn row_ids(page: &PageDocSession) -> Vec<String> {
        let snap = page.read_page_snapshot().unwrap();
        let Some(BlockContent::Database(db)) = snap.block("db1").map(|b| &b.content) else {
            panic!("missing db1");
        };
        db.rows.iter().map(|r| r.row_id.clone()).collect()
    }

    #[test]
    fn insert_at_duplicate_lossless_and_delete_all_undo_in_single_step() {
        let mut page = seed_db();

        // Format r1 title with bold + @reference and r1 rich-text cell with bold + @reference.
        let mut ref_obj = AHashMap::default();
        ref_obj.insert("type".to_string(), Any::String("LinkedPage".into()));
        ref_obj.insert("pageId".to_string(), Any::String("target-page-9".into()));
        let bold_attrs = BTreeMap::from([("bold".to_string(), Any::True)]);
        let ref_attrs = BTreeMap::from([("reference".to_string(), Any::Object(Box::new(ref_obj)))]);
        page.structural_edit(100, move |p| {
            let title_target =
                TypeTarget::Path(TypePath::root("blocks").key("r1").key("prop:text"));
            p.inner_mut().text_apply_delta(
                &title_target,
                &[
                    TextDeltaOp::Retain {
                        retain: 5,
                        format: Some(bold_attrs.clone()),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(ref_attrs.clone()),
                    },
                ],
            )?;
            let cell_target = TypeTarget::Path(
                TypePath::root("blocks")
                    .key("db1")
                    .key("prop:cells")
                    .key("r1")
                    .key("c-rich")
                    .key("value"),
            );
            p.inner_mut().text_apply_delta(
                &cell_target,
                &[
                    TextDeltaOp::Retain {
                        retain: 5,
                        format: Some(bold_attrs),
                    },
                    TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(ref_attrs),
                    },
                ],
            )?;
            Ok(())
        })
        .unwrap();

        // 1. Insert above r1 -> single step undo removes row completely.
        page.insert_database_row_at_with_cells(
            "db1",
            "r-above",
            Some("r1"),
            "Above",
            vec![("c-status".into(), DatabaseCellSpec::Text("s-todo".into()))],
            true,
            200,
        )
        .unwrap();
        assert_eq!(row_ids(&page), vec!["r-above", "r1", "r2"]);
        assert!(page.undo().unwrap().is_some());
        assert_eq!(row_ids(&page), vec!["r1", "r2"]);
        assert!(
            page.read_page_snapshot()
                .unwrap()
                .block("r-above")
                .is_none()
        );

        // 2. Duplicate r1 -> lands directly below r1, preserves bold + @reference in title & cell,
        //    and 1 undo removes it completely.
        page.duplicate_database_row("db1", "r1", "r1-dup", 300)
            .unwrap();
        assert_eq!(row_ids(&page), vec!["r1", "r1-dup", "r2"]);
        {
            let snap = page.read_page_snapshot().unwrap();
            let Some(BlockContent::Database(db)) = snap.block("db1").map(|b| &b.content) else {
                panic!("missing db1");
            };
            let dup = db.rows.iter().find(|r| r.row_id == "r1-dup").unwrap();
            assert!(
                dup.title.delta.iter().any(|op| matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(f), .. } if f.get("bold") == Some(&Any::True)
                )),
                "duplicated row title must preserve bold mark"
            );
            assert!(
                dup.title.delta.iter().any(|op| matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(f), .. } if f.contains_key("reference")
                )),
                "duplicated row title must preserve @reference embed"
            );
            let Some(DatabaseCellValue::RichText(rt)) =
                db.cells.get(&("r1-dup".into(), "c-rich".into()))
            else {
                panic!("missing duplicated rich-text cell");
            };
            assert!(
                rt.delta.iter().any(|op| matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(f), .. } if f.get("bold") == Some(&Any::True)
                )),
                "duplicated rich-text cell must preserve bold mark"
            );
            assert!(
                rt.delta.iter().any(|op| matches!(
                    op,
                    TextDeltaOp::Insert { format: Some(f), .. } if f.contains_key("reference")
                )),
                "duplicated rich-text cell must preserve @reference embed"
            );
        }
        assert!(page.undo().unwrap().is_some());
        assert_eq!(row_ids(&page), vec!["r1", "r2"]);

        // 3. Delete r1 -> removes sys:children, blocks[r1], AND prop:cells[r1]; 1 undo restores all.
        page.delete_database_row("db1", "r1", 400).unwrap();
        assert_eq!(row_ids(&page), vec!["r2"]);
        assert!(page.read_page_snapshot().unwrap().block("r1").is_none());
        let cells_target = TypeTarget::Path(TypePath::root("blocks").key("db1").key("prop:cells"));
        assert!(
            page.inner()
                .get_map_value(&cells_target, "r1")
                .unwrap()
                .is_none(),
            "delete_database_row must remove prop:cells[r1] with zero orphan leak"
        );
        assert!(page.undo().unwrap().is_some());
        assert_eq!(row_ids(&page), vec!["r1", "r2"]);
        assert!(
            page.inner()
                .get_map_value(&cells_target, "r1")
                .unwrap()
                .is_some(),
            "1 undo after delete_database_row must restore prop:cells[r1]"
        );
    }

    #[test]
    fn delete_rows_removes_runs_subtrees_and_cells_in_one_undo_step() {
        let mut page = seed_db();
        for (i, id) in ["r3", "r4", "r5"].into_iter().enumerate() {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: id.into(),
                },
                Some("db1"),
                None,
                10 + i as u64,
            )
            .unwrap();
        }
        page.add_block(
            "r2-child",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Nested".into(),
            },
            Some("r2"),
            None,
            20,
        )
        .unwrap();
        let _ = page.stop_capturing();
        let all = ["r1", "r2", "r3", "r4", "r5"];
        assert_eq!(row_ids(&page), all);
        let cells_target = TypeTarget::Path(TypePath::root("blocks").key("db1").key("prop:cells"));
        let has_cells = |page: &PageDocSession, row: &str| {
            page.inner()
                .get_map_value(&cells_target, row)
                .unwrap()
                .is_some()
        };

        // Two runs (`r1, r2` and `r4`), out of order, with a missing id.
        let ids = ["r4", "missing", "r2", "r1"].map(String::from);
        assert!(
            page.delete_database_rows("db1", &ids, 500)
                .unwrap()
                .is_some()
        );
        assert_eq!(row_ids(&page), ["r3", "r5"]);
        let snap = page.read_page_snapshot().unwrap();
        for gone in ["r1", "r2", "r2-child", "r4"] {
            assert!(snap.block(gone).is_none(), "{gone} must be deleted");
        }
        assert!(!has_cells(&page, "r1") && !has_cells(&page, "r2"));

        assert!(page.undo().unwrap().is_some());
        assert_eq!(row_ids(&page), all);
        let snap = page.read_page_snapshot().unwrap();
        assert!(snap.block("r2-child").is_some());
        assert!(has_cells(&page, "r1") && has_cells(&page, "r2"));

        let none = ["missing".to_string()];
        assert!(
            page.delete_database_rows("db1", &none, 600)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn delete_rows_with_empty_ids_writes_nothing() {
        let mut page = seed_db();
        let _ = page.stop_capturing();
        let before = page.encode_state_vector_v1().unwrap();
        assert!(
            page.delete_database_rows("db1", &[], 700)
                .unwrap()
                .is_none()
        );
        assert_eq!(page.encode_state_vector_v1().unwrap(), before);
        assert!(matches!(
            page.delete_database_rows("missing-db", &[], 700),
            Err(crate::DocError::BlockNotFound(_))
        ));
    }
}
