//! Per-column footer statistics stored in the live view configuration.

use blocksuite_playground_doc::{DocResult, read::DatabaseView, session::PageDocSession};

/// Persist the footer statistic `calc` (`"none"`, `"count-all"`, `"sum"`, ...) of `column_id`
/// in view `view.id`. The document checks the live entries before it starts a transaction.
pub fn set_database_view_stat_calc(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    column_id: &str,
    calc: &str,
    now_ms: u64,
) -> DocResult<bool> {
    page.set_database_view_column_stat(block_id, &view.id, column_id, calc, now_ms)
        .map(|commit| commit.is_some())
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseData},
        schema::{
            BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec, json_to_session_value,
        },
    };
    use serde_json::Value as JsonValue;
    use serde_json::json;
    use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

    use super::*;

    /// A Kanban database grouped by a select column with options `a`, `b`, and `c`.
    fn kanban_page(client: u64) -> PageDocSession {
        let options = json!({ "options": [
            { "id": "a", "value": "A", "color": "var(--affine-tag-blue)" },
            { "id": "b", "value": "B", "color": "var(--affine-tag-green)" },
            { "id": "c", "value": "C", "color": "var(--affine-tag-red)" }
        ] });
        let db = DatabaseSpec {
            title: "Lanes".into(),
            columns: vec![
                DatabaseColumnSpec {
                    id: "title".into(),
                    column_type: "title".into(),
                    name: "Title".into(),
                    data: json!({}),
                },
                DatabaseColumnSpec {
                    id: "s".into(),
                    column_type: "select".into(),
                    name: "Status".into(),
                    data: options,
                },
            ],
            views: vec![DatabaseViewSpec {
                id: "k".into(),
                name: "Kanban".into(),
                mode: "kanban".into(),
                raw: json!({
                    "groupBy": { "type": "groupBy", "columnId": "s", "name": "select" },
                    "columns": [{ "id": "title", "width": 200 }, { "id": "s", "width": 140 }]
                }),
            }],
            ..Default::default()
        };
        let mut page = PageDocSession::new("lanes", client).unwrap();
        page.add_block("db", BlockSpec::Database(db), None, None, 1)
            .unwrap();
        page.stop_capturing().unwrap();
        page
    }

    fn read(page: &PageDocSession) -> DatabaseData {
        let snapshot = page.read_page_snapshot().unwrap();
        let BlockContent::Database(data) = &snapshot.block("db").unwrap().content else {
            panic!("expected a database");
        };
        data.clone()
    }

    /// Write `value` into `key` of view `k` in one step.
    fn set_view_value(page: &mut PageDocSession, key: &str, value: SessionValue) {
        let key = key.to_string();
        page.structural_edit(2, move |page| {
            let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
            let Some(SessionReadValue::Map(id)) =
                page.inner().read_array(&views)?.into_iter().next()
            else {
                panic!("expected a view map");
            };
            let view = TypeTarget::Identity(id);
            page.inner_mut().map_set(&view, key, value)?;
            Ok(())
        })
        .unwrap();
        page.stop_capturing().unwrap();
    }

    #[test]
    fn legacy_plain_columns_keep_widths_and_write_the_canonical_statistic() {
        let mut page = kanban_page(7);
        let plain = |v: JsonValue| match json_to_session_value(&v) {
            SessionValue::Array(_) => SessionValue::Any(any_from_json(&v)),
            other => other,
        };
        set_view_value(
            &mut page,
            "columns",
            plain(json!([
                { "id": "title", "width": 260 },
                { "id": "s", "width": 90, "statCalcType": "avg" }
            ])),
        );
        let view = read(&page).views[0].clone();
        assert_eq!(view.columns[1].stat_calc_type.as_deref(), Some("avg"));
        assert!(!set_database_view_stat_calc(&mut page, "db", &view, "s", "custom", 6).unwrap());
        assert_eq!(
            read(&page).views[0].columns[1].stat_calc_type.as_deref(),
            Some("avg")
        );
        assert!(set_database_view_stat_calc(&mut page, "db", &view, "s", "avg", 7).unwrap());
        let columns = &read(&page).views[0].columns;
        let widths: Vec<_> = columns.iter().map(|c| (c.id.as_str(), c.width)).collect();
        assert_eq!(widths, [("title", Some(260.0)), ("s", Some(90.0))]);
        assert_eq!(columns[1].stat_calc_type.as_deref(), Some("average"));
    }

    /// The plain (`Any`) form of `value`, as an old client stores a whole array.
    fn any_from_json(value: &JsonValue) -> Any {
        match value {
            JsonValue::Null => Any::Null,
            JsonValue::Bool(b) => {
                if *b {
                    Any::True
                } else {
                    Any::False
                }
            }
            JsonValue::Number(n) => n
                .as_i64()
                .and_then(|i| i32::try_from(i).ok())
                .map_or(Any::Float64(n.as_f64().unwrap_or(0.0).into()), Any::Integer),
            JsonValue::String(s) => Any::String(s.clone()),
            JsonValue::Array(items) => Any::Array(items.iter().map(any_from_json).collect()),
            JsonValue::Object(map) => Any::Object(Box::new(
                map.iter()
                    .map(|(k, v)| (k.clone(), any_from_json(v)))
                    .collect(),
            )),
        }
    }
}
