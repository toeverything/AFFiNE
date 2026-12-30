//! Shared lane properties and manual lane order.

use y_octo::{Any, SessionReadValue, SessionValue, TypeTarget};

use crate::{DocError, DocResult, session::PageDocSession};

use super::keyed_entries::{array_items, card_id, entry_key, take_keyed_entry, update_keyed_field};

pub(super) fn read_group_card_sort_in_array_tx(
    page: &PageDocSession,
    arr: &TypeTarget,
    group_key: &str,
) -> DocResult<Option<Vec<String>>> {
    let mut found = None;
    for item in page.inner().read_array(arr)? {
        if entry_key(page, &item, "key")?.as_deref() != Some(group_key) {
            continue;
        }
        let value = match item {
            SessionReadValue::Map(id) => page
                .inner()
                .get_map_value(&TypeTarget::Identity(id), "manuallyCardSort")?,
            SessionReadValue::Any(Any::Object(mut fields)) => {
                fields.remove("manuallyCardSort").map(SessionReadValue::Any)
            }
            _ => unreachable!("Only map entries have a key"),
        };
        if let Some(value) = value
            && let Some(items) = array_items(page, value)?
        {
            let sort: Vec<_> = items.into_iter().filter_map(card_id).collect();
            if !sort.is_empty() {
                return Ok(Some(sort));
            }
        }
        found = Some(Vec::new());
    }
    Ok(found)
}

pub(super) fn upsert_group_card_sort_in_array_tx(
    page: &mut PageDocSession,
    arr: &TypeTarget,
    group_key: &str,
    sort_ids: &[String],
    order_for_new_group: Option<&[String]>,
) -> DocResult<()> {
    let value = SessionValue::Array(
        sort_ids
            .iter()
            .map(|id| SessionValue::Any(Any::String(id.clone())))
            .collect(),
    );
    let key = ("key", group_key);
    let field = "manuallyCardSort";
    if update_keyed_field(page, arr, key, (field, &value))? {
        return Ok(());
    }
    if let Some(ordered_keys) = order_for_new_group {
        let entry = SessionValue::Map(vec![
            (
                "key".into(),
                SessionValue::Any(Any::String(group_key.into())),
            ),
            (field.into(), value),
        ]);
        if let Some(index) = ordered_keys.iter().position(|key| key == group_key) {
            let mut stored = stored_group_keys(page, arr)?;
            let predecessors = &ordered_keys[..index];
            materialize_group_order(page, arr, predecessors, &mut stored)?;
            let at = group_insert_at(&stored, predecessors);
            page.inner_mut().array_insert(arr, at as u64, vec![entry])?;
        } else {
            page.inner_mut().array_push(arr, vec![entry])?;
        }
    }
    Ok(())
}

pub(super) fn group_properties_array(
    page: &mut PageDocSession,
    view: &TypeTarget,
) -> DocResult<TypeTarget> {
    let items = match page.inner().get_map_value(view, "groupProperties")? {
        Some(SessionReadValue::Array(id)) => return Ok(TypeTarget::Identity(id)),
        Some(SessionReadValue::Any(Any::Array(items))) => {
            items.into_iter().map(SessionValue::Any).collect()
        }
        _ => Vec::new(),
    };
    page.inner_mut()
        .map_set(view, "groupProperties".into(), SessionValue::Array(items))?;
    match page.inner().get_map_value(view, "groupProperties")? {
        Some(SessionReadValue::Array(id)) => Ok(TypeTarget::Identity(id)),
        _ => Err(DocError::InvalidState(
            "Database group properties are not an array".into(),
        )),
    }
}

fn stored_group_keys(page: &PageDocSession, arr: &TypeTarget) -> DocResult<Vec<Option<String>>> {
    page.inner()
        .read_array(arr)?
        .iter()
        .map(|item| entry_key(page, item, "key"))
        .collect()
}

fn default_group_property(key: &str) -> SessionValue {
    SessionValue::Map(vec![
        ("key".into(), SessionValue::Any(Any::String(key.into()))),
        ("hide".into(), SessionValue::Any(Any::False)),
        ("manuallyCardSort".into(), SessionValue::Array(Vec::new())),
    ])
}

fn group_insert_at(stored: &[Option<String>], predecessors: &[String]) -> usize {
    predecessors
        .iter()
        .rev()
        .find_map(|prev| {
            stored
                .iter()
                .rposition(|key| key.as_deref() == Some(prev))
                .map(|pos| pos + 1)
        })
        .unwrap_or(0)
}

/// Add missing lane entries in manual order.
fn materialize_group_order(
    page: &mut PageDocSession,
    arr: &TypeTarget,
    ordered_keys: &[String],
    stored: &mut Vec<Option<String>>,
) -> DocResult<()> {
    for (order_idx, key) in ordered_keys.iter().enumerate() {
        if stored
            .iter()
            .any(|existing| existing.as_deref() == Some(key))
        {
            continue;
        }
        let at = group_insert_at(stored, &ordered_keys[..order_idx]);
        page.inner_mut()
            .array_insert(arr, at as u64, vec![default_group_property(key)])?;
        stored.insert(at, Some(key.clone()));
    }
    Ok(())
}

/// Move one lane and merge its entries. Add missing lanes in display order.
fn move_group_property_in_array(
    page: &mut PageDocSession,
    arr: &TypeTarget,
    ordered_keys: &[String],
    source: &str,
    (target, after): (&str, bool),
) -> DocResult<()> {
    let mut stored = stored_group_keys(page, arr)?;
    materialize_group_order(page, arr, ordered_keys, &mut stored)?;
    let Some(moved) = take_keyed_entry(page, arr, ("key", source))? else {
        return Ok(());
    };
    stored.retain(|key| key.as_deref() != Some(source));
    let to = stored
        .iter()
        .position(|key| key.as_deref() == Some(target))
        .map(|index| index + usize::from(after))
        .unwrap_or(stored.len());
    page.inner_mut().array_insert(arr, to as u64, vec![moved])?;
    Ok(())
}

impl PageDocSession {
    /// Move one Kanban lane in the view's manual order. The caller supplies current lane keys
    /// so that lanes without stored properties get the same defaults as the web view.
    /// The target tuple contains the lane key and whether to insert after it.
    pub fn move_database_kanban_lane(
        &mut self,
        block_id: &str,
        view_id: &str,
        ordered_keys: &[String],
        source: &str,
        (target, after): (&str, bool),
        now_ms: u64,
    ) -> DocResult<super::PageCommit> {
        if source == target || source == "Ungroups" || target == "Ungroups" {
            return Ok(None);
        }
        let mut keys: Vec<_> = ordered_keys.iter().map(String::as_str).collect();
        let Some(from) = keys.iter().position(|key| *key == source) else {
            return Ok(None);
        };
        keys.remove(from);
        let Some(over) = keys.iter().position(|key| *key == target) else {
            return Ok(None);
        };
        if from == over + usize::from(after) {
            return Ok(None);
        }

        self.structural_edit(now_ms, move |page| {
            let Some(view) = super::views::find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            if !matches!(
                page.inner().get_map_value(&view, "mode")?,
                Some(SessionReadValue::Any(Any::String(mode))) if mode == "kanban"
            ) {
                return Ok(());
            }
            let lanes = group_properties_array(page, &view)?;
            move_group_property_in_array(page, &lanes, ordered_keys, source, (target, after))
        })
    }

    /// Persist `hide` on one group entry in `prop:views[view_id].groupProperties`, materializing
    /// missing group entries in `ordered_keys` order when needed. Works for both Table and Kanban.
    pub fn set_database_group_hidden(
        &mut self,
        block_id: &str,
        view_id: &str,
        ordered_keys: &[String],
        group_key: &str,
        hidden: bool,
        now_ms: u64,
    ) -> DocResult<super::PageCommit> {
        let hide_val = SessionValue::Any(if hidden { Any::True } else { Any::False });
        self.structural_edit(now_ms, move |page| {
            let Some(view) = super::views::find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            let arr = group_properties_array(page, &view)?;
            if !update_keyed_field(page, &arr, ("key", group_key), ("hide", &hide_val))? {
                let mut stored = stored_group_keys(page, &arr)?;
                materialize_group_order(page, &arr, ordered_keys, &mut stored)?;
                let _ = update_keyed_field(page, &arr, ("key", group_key), ("hide", &hide_val))?;
            }
            Ok(())
        })
    }

    /// Persist `hide` on every group in `target_keys` in one tracked undo step, materializing
    /// missing entries in `ordered_keys` order while leaving out-of-scope groups untouched.
    pub fn set_database_groups_hidden(
        &mut self,
        block_id: &str,
        view_id: &str,
        ordered_keys: &[String],
        target_keys: &[String],
        hidden: bool,
        now_ms: u64,
    ) -> DocResult<super::PageCommit> {
        if target_keys.is_empty() {
            return Ok(None);
        }
        let hide_val = SessionValue::Any(if hidden { Any::True } else { Any::False });
        self.structural_edit(now_ms, move |page| {
            let Some(view) = super::views::find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            let arr = group_properties_array(page, &view)?;
            let mut stored = stored_group_keys(page, &arr)?;
            materialize_group_order(page, &arr, ordered_keys, &mut stored)?;
            for key in target_keys {
                let _ = update_keyed_field(page, &arr, ("key", key.as_str()), ("hide", &hide_val))?;
            }
            Ok(())
        })
    }

    /// Move `group_key` to `to_index` in `prop:views[view_id].groupProperties` for Table or Kanban.
    pub fn reorder_database_group_property(
        &mut self,
        block_id: &str,
        view_id: &str,
        ordered_keys: &[String],
        group_key: &str,
        to_index: usize,
        now_ms: u64,
    ) -> DocResult<super::PageCommit> {
        let Some(from_index) = ordered_keys.iter().position(|k| k == group_key) else {
            return Ok(None);
        };
        let clamped = to_index.min(ordered_keys.len().saturating_sub(1));
        if from_index == clamped {
            return Ok(None);
        }
        let target = ordered_keys[clamped].clone();
        let after = clamped > from_index;
        self.structural_edit(now_ms, move |page| {
            let Some(view) = super::views::find_view_target_in_tx(page, block_id, view_id)? else {
                return Ok(());
            };
            let arr = group_properties_array(page, &view)?;
            move_group_property_in_array(page, &arr, ordered_keys, group_key, (&target, after))
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

    use crate::{
        read::{BlockContent, DatabaseGroupProperty},
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::{DatabaseRowGroupUpdate, PageDocSession},
    };

    use super::update_keyed_field;

    fn seed_board(client_id: u64) -> PageDocSession {
        let mut page = PageDocSession::new("page-lanes", client_id).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Lanes".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 2)
            .unwrap();
        let lane = |key: &str, sort: &[&str]| json!({ "key": key, "hide": false, "manuallyCardSort": sort });
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "Board".into(),
                columns: vec![DatabaseColumnSpec {
                    id: "c-status".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: json!({ "options": [] }),
                }],
                views: vec![DatabaseViewSpec {
                    id: "v-kanban".into(),
                    name: "Board".into(),
                    mode: "kanban".into(),
                    raw: json!({
                        "groupBy": { "type": "groupBy", "columnId": "c-status", "name": "select" },
                        "groupProperties": [
                            lane("todo", &["r1", "r2"]),
                            lane("doing", &["r5"]),
                            lane("done", &["r3", "r4"]),
                        ],
                    }),
                }],
                cells: Default::default(),
            }),
            Some("n1"),
            None,
            3,
        )
        .unwrap();
        page.add_database_row_with_cells("db", "r5", "Card", Vec::new(), 4)
            .unwrap();
        page.stop_capturing().unwrap();
        page
    }

    fn lanes(page: &PageDocSession) -> Vec<DatabaseGroupProperty> {
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
            panic!("expected a database");
        };
        data.views[0].group_properties.clone()
    }

    /// Set `manuallyCardSort` and `hide` on the stored map of `key`, as a peer does.
    fn edit_lane(page: &mut PageDocSession, key: &str, sort: &[&str], now_ms: u64) {
        page.structural_edit(now_ms, |page| {
            let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
            let Some(SessionReadValue::Map(view)) = page.inner().read_array_at(&views, 0)? else {
                panic!("expected a view map");
            };
            let Some(SessionReadValue::Array(arr)) = page
                .inner()
                .get_map_value(&TypeTarget::Identity(view), "groupProperties")?
            else {
                panic!("expected a lane array");
            };
            for item in page.inner().read_array(&TypeTarget::Identity(arr))? {
                let SessionReadValue::Map(id) = item else {
                    continue;
                };
                let lane = TypeTarget::Identity(id);
                if matches!(
                    page.inner().get_map_value(&lane, "key")?,
                    Some(SessionReadValue::Any(Any::String(ref k))) if k == key
                ) {
                    let sort = sort
                        .iter()
                        .map(|id| SessionValue::Any(Any::String((*id).into())))
                        .collect();
                    page.inner_mut().map_set(
                        &lane,
                        "manuallyCardSort".into(),
                        SessionValue::Array(sort),
                    )?;
                    page.inner_mut()
                        .map_set(&lane, "hide".into(), SessionValue::Any(Any::True))?;
                }
            }
            Ok(())
        })
        .unwrap()
        .unwrap();
    }

    #[test]
    fn new_grouped_views_keep_the_first_concurrent_card_orders() {
        for mode in ["kanban", "table"] {
            let mut seed = seed_board(5);
            for (tick, card) in ["a", "b", "c", "d"].into_iter().enumerate() {
                seed.add_database_row_with_cells("db", card, "Card", Vec::new(), 10 + tick as u64)
                    .unwrap();
            }
            let mut view = json!({"id": "added", "name": "Added", "mode": mode, "columns": []});
            if mode == "table" {
                view["groupBy"] =
                    json!({"type": "groupBy", "columnId": "c-status", "name": "select"});
            }
            seed.add_database_view("db", view, 14).unwrap().unwrap();
            let inspect = |page: &PageDocSession| {
                let snapshot = page.read_page_snapshot().unwrap();
                let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
                    panic!("expected a database");
                };
                data.views[1].group_properties.clone()
            };
            assert!(inspect(&seed).is_empty());
            let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
            let Some(SessionReadValue::Map(view)) = seed.inner().read_array_at(&views, 1).unwrap()
            else {
                panic!("expected a view map");
            };
            assert!(matches!(
                seed.inner()
                    .get_map_value(&TypeTarget::Identity(view), "groupProperties")
                    .unwrap(),
                Some(SessionReadValue::Array(_))
            ));

            let update = seed.encode_update_v1().unwrap();
            let keys = ["Ungroups", "todo", "doing", "done"].map(String::from);
            for doing_id in [10, 20] {
                let mut doing = PageDocSession::new("page-lanes", doing_id).unwrap();
                let mut done = PageDocSession::new("page-lanes", 30 - doing_id).unwrap();
                for (page, key, ids) in [
                    (&mut doing, "doing", ["a", "b"]),
                    (&mut done, "done", ["c", "d"]),
                ] {
                    page.apply_remote_update_v1(&update).unwrap();
                    let current = ids.map(String::from);
                    let next = [current[1].clone(), current[0].clone()];
                    page.move_database_grouped_card(
                        "db",
                        "added",
                        ids[0],
                        &keys,
                        Some(key),
                        key,
                        &current,
                        &next,
                        DatabaseRowGroupUpdate::None,
                        15,
                    )
                    .unwrap()
                    .unwrap();
                }
                sync(&mut doing, &mut done);
                let mut reopened = PageDocSession::new("page-lanes", 99).unwrap();
                reopened
                    .apply_remote_update_v1(&doing.encode_update_v1().unwrap())
                    .unwrap();
                for page in [&doing, &done, &reopened] {
                    let groups = inspect(page);
                    for (key, expected) in [("doing", ["b", "a"]), ("done", ["d", "c"])] {
                        let lane = groups.iter().find(|lane| lane.key == key).unwrap();
                        assert_eq!(lane.manually_card_sort, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn kanban_lane_move_merges_with_concurrent_edits_of_unmoved_lanes() {
        let ordered = ["todo", "doing", "done"].map(String::from);
        let lane = |key: &str, hide: bool, sort: &[&str]| DatabaseGroupProperty {
            key: key.into(),
            hide,
            manually_card_sort: sort.iter().map(|s| s.to_string()).collect(),
        };
        let expected = vec![
            lane("doing", false, &["r5"]),
            lane("todo", true, &["r2", "r1"]),
            lane("done", true, &["r4", "r3"]),
        ];
        // (client of the replica that moves the lane, client of the replica that edits lanes)
        for (mover_id, editor_id) in [(10, 20), (20, 10)] {
            let mut mover = seed_board(mover_id);
            let mut editor = PageDocSession::new("page-lanes", editor_id).unwrap();
            editor
                .apply_remote_update_v1(&mover.encode_update_v1().unwrap())
                .unwrap();
            let mover_sv = mover.encode_state_vector_v1().unwrap();
            let editor_sv = editor.encode_state_vector_v1().unwrap();

            mover
                .move_database_kanban_lane("db", "v-kanban", &ordered, "doing", ("todo", false), 10)
                .unwrap()
                .unwrap();
            edit_lane(&mut editor, "todo", &["r2", "r1"], 11);
            edit_lane(&mut editor, "done", &["r4", "r3"], 12);

            let to_editor = mover.encode_diff_v1(&editor_sv).unwrap();
            let to_mover = editor.encode_diff_v1(&mover_sv).unwrap();
            mover.apply_remote_update_v1(&to_mover).unwrap();
            editor.apply_remote_update_v1(&to_editor).unwrap();

            assert_eq!(
                lanes(&mover),
                expected,
                "mover {mover_id}, editor {editor_id}"
            );
            assert_eq!(
                lanes(&editor),
                expected,
                "mover {mover_id}, editor {editor_id}"
            );
        }
    }

    fn stored_lanes(page: &PageDocSession) -> TypeTarget {
        let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
        let Some(SessionReadValue::Map(view)) = page.inner().read_array_at(&views, 0).unwrap()
        else {
            panic!("expected a view map");
        };
        let Some(SessionReadValue::Array(arr)) = page
            .inner()
            .get_map_value(&TypeTarget::Identity(view), "groupProperties")
            .unwrap()
        else {
            panic!("expected a lane array");
        };
        TypeTarget::Identity(arr)
    }

    fn stored_lane_count(page: &PageDocSession) -> usize {
        page.inner().read_array(&stored_lanes(page)).unwrap().len()
    }

    fn sync(a: &mut PageDocSession, b: &mut PageDocSession) {
        let to_a = b
            .encode_diff_v1(&a.encode_state_vector_v1().unwrap())
            .unwrap();
        let to_b = a
            .encode_diff_v1(&b.encode_state_vector_v1().unwrap())
            .unwrap();
        a.apply_remote_update_v1(&to_a).unwrap();
        b.apply_remote_update_v1(&to_b).unwrap();
    }

    #[test]
    fn concurrent_lane_card_order_and_visibility_survive_move_and_merge() {
        let ordered = ["todo", "doing", "done"].map(String::from);
        let done = DatabaseGroupProperty {
            key: "done".into(),
            hide: true,
            manually_card_sort: vec!["r4".into(), "r3".into()],
        };
        for (a_id, b_id) in [(10, 20), (20, 10)] {
            let label = format!("a {a_id}, b {b_id}");
            let mut a = seed_board(a_id);
            let mut b = PageDocSession::new("page-lanes", b_id).unwrap();
            b.apply_remote_update_v1(&a.encode_update_v1().unwrap())
                .unwrap();
            a.move_database_kanban_lane("db", "v-kanban", &ordered, "doing", ("todo", false), 10)
                .unwrap()
                .unwrap();
            b.move_database_kanban_lane("db", "v-kanban", &ordered, "doing", ("done", true), 10)
                .unwrap()
                .unwrap();
            edit_lane(&mut b, "done", &["r4", "r3"], 11);

            sync(&mut a, &mut b);
            assert_eq!(stored_lane_count(&a), 4, "{label}");
            assert_eq!(stored_lane_count(&b), 4, "{label}");
            let merged = lanes(&a);
            assert_eq!(lanes(&b), merged, "{label}");
            let keys: Vec<String> = merged.iter().map(|lane| lane.key.clone()).collect();
            assert_eq!(keys.len(), 3, "{label}: {keys:?}");
            assert!(merged.contains(&done), "{label}");

            let doing = DatabaseGroupProperty {
                key: "doing".into(),
                hide: true,
                manually_card_sort: vec!["r6".into(), "r5".into()],
            };
            a.move_database_grouped_card(
                "db",
                "v-kanban",
                "r5",
                &keys,
                Some("doing"),
                "doing",
                &["r5".into(), "r6".into()],
                &doing.manually_card_sort,
                DatabaseRowGroupUpdate::None,
                20,
            )
            .unwrap()
            .unwrap();
            let arr = stored_lanes(&b);
            b.structural_edit(20, |page| {
                update_keyed_field(
                    page,
                    &arr,
                    ("key", "doing"),
                    ("hide", &SessionValue::Any(Any::True)),
                )?;
                Ok(())
            })
            .unwrap()
            .unwrap();
            sync(&mut a, &mut b);
            for page in [&a, &b] {
                assert_eq!(stored_lane_count(page), 4, "{label}");
                assert!(lanes(page).contains(&doing), "{label}");
            }

            let (target, after) = if keys.last().map(String::as_str) == Some("doing") {
                ("todo", false)
            } else {
                ("done", true)
            };
            a.move_database_kanban_lane("db", "v-kanban", &keys, "doing", (target, after), 30)
                .unwrap()
                .unwrap();
            sync(&mut a, &mut b);
            for page in [&a, &b] {
                assert_eq!(stored_lane_count(page), 3, "{label}");
                let lanes = lanes(page);
                assert_eq!(lanes.len(), 3, "{label}");
                assert!(lanes.contains(&done), "{label}");
                assert!(lanes.contains(&doing), "{label}");
                let position = |key: &str| lanes.iter().position(|lane| lane.key == key);
                if after {
                    assert_eq!(position("doing"), Some(2), "{label}");
                } else {
                    assert_eq!(
                        position("doing"),
                        position("todo").map(|p| p - 1),
                        "{label}"
                    );
                }
            }
        }
    }

    #[test]
    fn moved_lane_uses_valid_card_order_color_and_visibility() {
        let ordered = ["todo", "doing", "done"].map(String::from);
        for atomic_sort in [false, true] {
            let mut page = seed_board(10);
            let arr = stored_lanes(&page);
            let todo = page.inner().read_array_at(&arr, 0).unwrap();
            let done = page.inner().read_array_at(&arr, 2).unwrap();
            let key = Any::String("doing".into());
            let card_order = vec![Any::String("r6".into()), Any::String("r5".into())];
            let valid_sort = if atomic_sort {
                SessionValue::Any(Any::Array(card_order))
            } else {
                SessionValue::Array(card_order.into_iter().map(SessionValue::Any).collect())
            };
            page.structural_edit(10, |page| {
                page.inner_mut().array_remove(&arr, 1, 1)?;
                page.inner_mut().array_insert(
                    &arr,
                    1,
                    vec![SessionValue::Any(Any::Object(Box::new(
                        [
                            ("key".into(), key.clone()),
                            ("hide".into(), Any::False),
                            ("backgroundColor".into(), Any::String(String::new())),
                            (
                                "manuallyCardSort".into(),
                                Any::Array(vec![Any::String(String::new()), Any::Integer(1)]),
                            ),
                        ]
                        .into_iter()
                        .collect(),
                    )))],
                )?;
                page.inner_mut().array_push(
                    &arr,
                    vec![SessionValue::Map(vec![
                        ("key".into(), SessionValue::Any(key)),
                        ("hide".into(), SessionValue::Any(Any::True)),
                        (
                            "backgroundColor".into(),
                            SessionValue::Any(Any::String("blue".into())),
                        ),
                        ("manuallyCardSort".into(), valid_sort),
                    ])],
                )?;
                Ok(())
            })
            .unwrap()
            .unwrap();

            let expected = DatabaseGroupProperty {
                key: "doing".into(),
                hide: true,
                manually_card_sort: vec!["r6".into(), "r5".into()],
            };
            assert_eq!(lanes(&page)[1], expected);
            page.move_database_kanban_lane(
                "db",
                "v-kanban",
                &ordered,
                "doing",
                ("todo", false),
                20,
            )
            .unwrap()
            .unwrap();
            assert_eq!(stored_lane_count(&page), 3);
            assert_eq!(lanes(&page)[0], expected);
            assert_eq!(page.inner().read_array_at(&arr, 1).unwrap(), todo);
            assert_eq!(page.inner().read_array_at(&arr, 2).unwrap(), done);
            let Some(SessionReadValue::Map(moved)) = page.inner().read_array_at(&arr, 0).unwrap()
            else {
                panic!("expected moved lane");
            };
            assert_eq!(
                page.inner()
                    .get_map_value(&TypeTarget::Identity(moved), "backgroundColor")
                    .unwrap(),
                Some(SessionReadValue::Any(Any::String("blue".into())))
            );
        }
    }

    #[test]
    fn card_reorder_keeps_display_order_when_only_some_lanes_are_stored() {
        let ordered = ["todo", "doing", "done"].map(String::from);
        let mut page = seed_board(10);
        let arr = stored_lanes(&page);
        page.structural_edit(10, |page| {
            page.inner_mut().array_remove(&arr, 1, 2)?;
            Ok(())
        })
        .unwrap()
        .unwrap();
        let todo = page.inner().read_array_at(&arr, 0).unwrap();
        let before = ["r5".into(), "r6".into()];
        let after = ["r6".into(), "r5".into()];
        page.move_database_grouped_card(
            "db",
            "v-kanban",
            "r5",
            &ordered,
            Some("todo"),
            "todo",
            &before,
            &after,
            DatabaseRowGroupUpdate::None,
            20,
        )
        .unwrap()
        .unwrap();
        assert_eq!(stored_lane_count(&page), 1);

        page.move_database_grouped_card(
            "db",
            "v-kanban",
            "r5",
            &ordered,
            Some("done"),
            "done",
            &before,
            &after,
            DatabaseRowGroupUpdate::None,
            30,
        )
        .unwrap()
        .unwrap();
        let stored = lanes(&page);
        assert_eq!(stored_lane_count(&page), 3);
        assert_eq!(
            stored
                .iter()
                .map(|lane| lane.key.as_str())
                .collect::<Vec<_>>(),
            ["todo", "doing", "done"]
        );
        assert_eq!(stored[2].manually_card_sort, after);
        assert_eq!(page.inner().read_array_at(&arr, 0).unwrap(), todo);
    }

    #[test]
    fn set_group_by_writes_js_sort_object_and_preserves_atomic_group_properties() {
        let mut page = seed_board(10);
        // Replace groupProperties with an atomic Any::Array (JS initial wire shape).
        let atomic_props = Any::Array(vec![
            Any::Object(Box::new(
                [
                    ("key".to_string(), Any::String("done".into())),
                    ("hide".to_string(), Any::True),
                    ("manuallyCardSort".to_string(), Any::Array(vec![])),
                ]
                .into_iter()
                .collect(),
            )),
            Any::Object(Box::new(
                [
                    ("key".to_string(), Any::String("todo".into())),
                    ("hide".to_string(), Any::False),
                    ("manuallyCardSort".to_string(), Any::Array(vec![])),
                ]
                .into_iter()
                .collect(),
            )),
        ]);
        page.structural_edit(15, |page| {
            let view = super::super::views::find_view_target_in_tx(page, "db", "v-kanban")?
                .expect("kanban view");
            page.inner_mut().map_set(
                &view,
                "groupProperties".into(),
                SessionValue::Any(atomic_props),
            )?;
            Ok(())
        })
        .unwrap()
        .unwrap();

        let gb_desc = crate::read::DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "status".into(),
            name: "select".into(),
            sort: Some("desc".into()),
            hide_empty: Some(true),
        };
        page.set_database_view_group_by("db", "v-kanban", Some(gb_desc), 20)
            .unwrap()
            .unwrap();

        // Inspect raw exported Yjs JSON for JS `trait.ts` `{ desc: true }` shape.
        let view_target = super::super::views::find_view_target_in_tx(&mut page, "db", "v-kanban")
            .unwrap()
            .unwrap();
        let raw_gb = page
            .export_y_value(
                &page
                    .inner()
                    .get_map_value(&view_target, "groupBy")
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(raw_gb["sort"], serde_json::json!({ "desc": true }));
        assert_eq!(raw_gb["hideEmpty"], serde_json::json!(true));

        // Verify atomic groupProperties order & hidden state survived losslessly.
        let snap = page.read_page_snapshot().unwrap();
        let crate::read::BlockContent::Database(db) = &snap.block("db").unwrap().content else {
            panic!("expected database");
        };
        let v = &db.views[0];
        assert_eq!(v.group_by.as_ref().unwrap().sort.as_deref(), Some("desc"));
        assert_eq!(v.group_properties.len(), 2);
        assert_eq!(v.group_properties[0].key, "done");
        assert!(v.group_properties[0].hide);
        assert_eq!(v.group_properties[1].key, "todo");
        assert!(!v.group_properties[1].hide);

        // Toggle sort to asc -> `{ desc: false }` and verify preservation again.
        let gb_asc = crate::read::DatabaseGroupBy {
            kind: "groupBy".into(),
            column_id: "status".into(),
            name: "select".into(),
            sort: Some("asc".into()),
            hide_empty: Some(false),
        };
        page.set_database_view_group_by("db", "v-kanban", Some(gb_asc), 30)
            .unwrap()
            .unwrap();
        let raw_gb_asc = page
            .export_y_value(
                &page
                    .inner()
                    .get_map_value(&view_target, "groupBy")
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(raw_gb_asc["sort"], serde_json::json!({ "desc": false }));
        let lanes_after = lanes(&page);
        assert_eq!(lanes_after[0].key, "done");
        assert!(lanes_after[0].hide);
    }
}
