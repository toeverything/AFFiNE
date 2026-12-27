use std::collections::{BTreeMap, HashMap};

use serde_json::Value as JsonValue;
use y_octo::{AHashMap, Any, SessionReadValue, TypeTarget};

use crate::{DocResult, session::PageDocSession};

use super::any_as_f64;

/// View mode of a database view (`"table" | "kanban" | "calendar"` or unknown).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DatabaseViewMode {
    Table,
    Kanban,
    Calendar,
    Unknown(String),
}

impl DatabaseViewMode {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "table" => Self::Table,
            "kanban" => Self::Kanban,
            "calendar" => Self::Calendar,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Table => "table",
            Self::Kanban => "kanban",
            Self::Calendar => "calendar",
            Self::Unknown(other) => other.as_str(),
        }
    }
}

/// Per-column layout settings inside a Table or Kanban view.
#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseViewColumn {
    pub id: String,
    pub width: Option<f64>,
    pub hide: Option<bool>,
    pub stat_calc_type: Option<String>,
}

fn any_as_bool(any: &Any) -> Option<bool> {
    match any {
        Any::True => Some(true),
        Any::False => Some(false),
        _ => None,
    }
}

fn any_as_str(any: &Any) -> Option<&str> {
    match any {
        Any::String(s) => Some(s.as_str()),
        _ => None,
    }
}

impl DatabaseViewColumn {
    fn merge_fields(
        &mut self,
        width: Option<f64>,
        hide: Option<bool>,
        stat_calc_type: Option<&str>,
    ) {
        self.width = self
            .width
            .or_else(|| width.filter(|width| Self::valid_width(*width)));
        self.hide = self.hide.max(hide);
        if self.stat_calc_type.is_none() {
            self.stat_calc_type = stat_calc_type
                .filter(|text| DatabaseView::nonempty_text(text))
                .map(str::to_string);
        }
    }

    fn merge_into(
        result: &mut Option<Self>,
        column_id: &str,
        width: Option<f64>,
        hide: Option<bool>,
        stat_calc_type: Option<&str>,
    ) {
        match result {
            Some(existing) => existing.merge_fields(width, hide, stat_calc_type),
            None => {
                let mut column = Self {
                    id: column_id.to_string(),
                    width: None,
                    hide: None,
                    stat_calc_type: None,
                };
                column.merge_fields(width, hide, stat_calc_type);
                *result = Some(column);
            }
        }
    }

    fn merge_any_object(result: &mut Option<Self>, column_id: &str, obj: &AHashMap<String, Any>) {
        let Some(Any::String(id)) = obj.get("id") else {
            return;
        };
        if id != column_id {
            return;
        }
        Self::merge_into(
            result,
            column_id,
            obj.get("width").and_then(any_as_f64),
            obj.get("hide").and_then(any_as_bool),
            obj.get("statCalcType").and_then(any_as_str),
        );
    }

    pub(crate) fn project(value: Option<&JsonValue>) -> Vec<Self> {
        // Merge concurrent entries in the order of their first occurrence.
        let Some(entries) = value.and_then(JsonValue::as_array) else {
            return Vec::new();
        };
        let mut columns: Vec<Self> = Vec::with_capacity(entries.len());
        let mut column_indices = HashMap::with_capacity(entries.len());
        for cobj in entries.iter().filter_map(JsonValue::as_object) {
            let Some(cid) = cobj.get("id").and_then(JsonValue::as_str) else {
                continue;
            };
            let width = cobj.get("width").and_then(JsonValue::as_f64);
            let hide = cobj.get("hide").and_then(JsonValue::as_bool);
            let stat_calc_type = cobj.get("statCalcType").and_then(JsonValue::as_str);
            let index = *column_indices.entry(cid).or_insert(columns.len());
            if let Some(existing) = columns.get_mut(index) {
                existing.merge_fields(width, hide, stat_calc_type);
            } else {
                let mut column = Self {
                    id: cid.to_string(),
                    width: None,
                    hide: None,
                    stat_calc_type: None,
                };
                column.merge_fields(width, hide, stat_calc_type);
                columns.push(column);
            }
        }
        columns
    }

    /// Project a single `column_id` directly from raw `view.columns` CRDT values without
    /// materializing the full columns array as JSON.
    pub(crate) fn project_column(
        page: &PageDocSession,
        columns: Option<&SessionReadValue>,
        column_id: &str,
    ) -> DocResult<Option<Self>> {
        let session = page.inner();
        let mut result: Option<Self> = None;
        match columns {
            Some(SessionReadValue::Array(arr_id)) => {
                for item in session.read_array(&TypeTarget::Identity(arr_id.clone()))? {
                    match item {
                        SessionReadValue::Map(map_id) => {
                            let target = TypeTarget::Identity(map_id);
                            let Some(SessionReadValue::Any(Any::String(id))) =
                                session.get_map_value(&target, "id")?
                            else {
                                continue;
                            };
                            if id != column_id {
                                continue;
                            }
                            let width = match session.get_map_value(&target, "width")? {
                                Some(SessionReadValue::Any(ref any)) => any_as_f64(any),
                                _ => None,
                            };
                            let hide = match session.get_map_value(&target, "hide")? {
                                Some(SessionReadValue::Any(ref any)) => any_as_bool(any),
                                _ => None,
                            };
                            let stat = match session.get_map_value(&target, "statCalcType")? {
                                Some(SessionReadValue::Any(Any::String(s))) => Some(s),
                                _ => None,
                            };
                            Self::merge_into(&mut result, column_id, width, hide, stat.as_deref());
                        }
                        SessionReadValue::Any(Any::Object(obj)) => {
                            Self::merge_any_object(&mut result, column_id, &obj);
                        }
                        _ => {}
                    }
                }
            }
            Some(SessionReadValue::Any(Any::Array(items))) => {
                for item in items {
                    if let Any::Object(obj) = item {
                        Self::merge_any_object(&mut result, column_id, obj);
                    }
                }
            }
            _ => {}
        }
        Ok(result)
    }

    pub(crate) fn valid_width(width: f64) -> bool {
        width.is_finite() && width > 0.0
    }
}

/// Group-by configuration inside a Table or Kanban view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseGroupBy {
    pub kind: String,
    pub column_id: String,
    pub name: String,
    pub sort: Option<String>,
    pub hide_empty: Option<bool>,
}

/// Persisted group order, visibility, and manual card order inside a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseGroupProperty {
    pub key: String,
    pub hide: bool,
    pub manually_card_sort: Vec<String>,
}

/// Header property mapping of a Table or Kanban view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseViewHeader {
    pub title_column: Option<String>,
    pub icon_column: Option<String>,
    pub image_column: Option<String>,
    pub cover_column: Option<String>,
}

/// Date column mapping of a Calendar view (`startColumnId` / `endColumnId`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseCalendarDate {
    pub start_column_id: Option<String>,
    pub end_column_id: Option<String>,
}

/// Card display configuration of a Calendar view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseCalendarCard {
    pub title_column_id: Option<String>,
    pub visible_property_ids: Vec<String>,
}

/// One view entry from `prop:views` of an `affine:database` block.
#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseView {
    pub id: String,
    pub name: String,
    pub mode: DatabaseViewMode,
    pub columns: Vec<DatabaseViewColumn>,
    pub filter: Option<JsonValue>,
    pub sort: Option<JsonValue>,
    pub group_by: Option<DatabaseGroupBy>,
    pub group_properties: Vec<DatabaseGroupProperty>,
    pub header: Option<DatabaseViewHeader>,
    pub date: Option<DatabaseCalendarDate>,
    pub card: Option<DatabaseCalendarCard>,
    pub ui: Option<JsonValue>,
    /// Any additional unknown fields preserved losslessly.
    pub extra: BTreeMap<String, JsonValue>,
}

impl DatabaseView {
    pub(crate) fn nonempty_text(text: &str) -> bool {
        !text.is_empty()
    }
}

pub(super) fn parse_views(value: Option<&JsonValue>) -> Vec<DatabaseView> {
    let Some(items) = value.and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let id = obj.get("id")?.as_str()?.to_string();
            let name = obj
                .get("name")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            let mode = DatabaseViewMode::parse(
                obj.get("mode")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("table"),
            );
            let columns = DatabaseViewColumn::project(obj.get("columns"));
            let filter = obj.get("filter").cloned();
            let sort = obj.get("sort").cloned();
            let group_by = obj
                .get("groupBy")
                .and_then(JsonValue::as_object)
                .and_then(|g| {
                    let column_id = g.get("columnId")?.as_str()?.to_string();
                    let name = g
                        .get("name")
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let kind = g
                        .get("type")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("groupBy")
                        .to_string();
                    let sort = g
                        .get("sort")
                        .and_then(|s| {
                            s.as_str().or_else(|| {
                                s.get("desc")
                                    .and_then(JsonValue::as_bool)
                                    .map(|d| if d { "desc" } else { "asc" })
                            })
                        })
                        .map(str::to_string);
                    let hide_empty = g.get("hideEmpty").and_then(JsonValue::as_bool);
                    Some(DatabaseGroupBy {
                        kind,
                        column_id,
                        name,
                        sort,
                        hide_empty,
                    })
                });
            let group_properties = obj
                .get("groupProperties")
                .and_then(JsonValue::as_array)
                .map(|props| {
                    let mut merged: Vec<DatabaseGroupProperty> = Vec::with_capacity(props.len());
                    let mut group_indices: HashMap<&str, usize> =
                        HashMap::with_capacity(props.len());
                    for p in props {
                        let Some(pobj) = p.as_object() else { continue };
                        let Some(key) = pobj.get("key").and_then(JsonValue::as_str) else {
                            continue;
                        };
                        let hide = pobj
                            .get("hide")
                            .and_then(JsonValue::as_bool)
                            .unwrap_or(false);
                        let manually_card_sort: Vec<String> = pobj
                            .get("manuallyCardSort")
                            .and_then(JsonValue::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(JsonValue::as_str)
                                    .filter(|text| DatabaseView::nonempty_text(text))
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(&index) = group_indices.get(key) {
                            let existing = &mut merged[index];
                            existing.hide |= hide;
                            if existing.manually_card_sort.is_empty()
                                && !manually_card_sort.is_empty()
                            {
                                existing.manually_card_sort = manually_card_sort;
                            }
                        } else {
                            group_indices.insert(key, merged.len());
                            merged.push(DatabaseGroupProperty {
                                key: key.to_string(),
                                hide,
                                manually_card_sort,
                            });
                        }
                    }
                    merged
                })
                .unwrap_or_default();
            let header =
                obj.get("header")
                    .and_then(JsonValue::as_object)
                    .map(|h| DatabaseViewHeader {
                        title_column: h
                            .get("titleColumn")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                        icon_column: h
                            .get("iconColumn")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                        image_column: h
                            .get("imageColumn")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                        cover_column: h
                            .get("coverColumn")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                    });
            let date =
                obj.get("date")
                    .and_then(JsonValue::as_object)
                    .map(|d| DatabaseCalendarDate {
                        start_column_id: d
                            .get("startColumnId")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                        end_column_id: d
                            .get("endColumnId")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                    });
            let card =
                obj.get("card")
                    .and_then(JsonValue::as_object)
                    .map(|c| DatabaseCalendarCard {
                        title_column_id: c
                            .get("titleColumnId")
                            .and_then(JsonValue::as_str)
                            .map(str::to_string),
                        visible_property_ids: c
                            .get("visiblePropertyIds")
                            .and_then(JsonValue::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    });
            let ui = obj.get("ui").cloned();
            const KNOWN_VIEW_KEYS: &[&str] = &[
                "id",
                "name",
                "mode",
                "columns",
                "filter",
                "sort",
                "groupBy",
                "groupProperties",
                "header",
                "date",
                "card",
                "ui",
            ];
            let extra: BTreeMap<String, JsonValue> = obj
                .iter()
                .filter(|(k, _)| !KNOWN_VIEW_KEYS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();

            Some(DatabaseView {
                id,
                name,
                mode,
                columns,
                filter,
                sort,
                group_by,
                group_properties,
                header,
                date,
                card,
                ui,
                extra,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use y_octo::{AHashMap, Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

    use super::*;
    use crate::schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec};

    fn seed_db_with_view_raw(raw_view: JsonValue) -> PageDocSession {
        let mut page = PageDocSession::new("page-view-proj", 1).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "View Projection".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 2)
            .unwrap();
        page.add_block(
            "db",
            BlockSpec::Database(DatabaseSpec {
                title: "DB".into(),
                columns: vec![DatabaseColumnSpec {
                    id: "c1".into(),
                    column_type: "number".into(),
                    name: "C1".into(),
                    data: json!({}),
                }],
                views: vec![DatabaseViewSpec {
                    id: "v1".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: raw_view,
                }],
                cells: Default::default(),
            }),
            Some("n1"),
            None,
            3,
        )
        .unwrap();
        page
    }

    fn obj_entry(fields: Vec<(&str, Any)>) -> Any {
        let mut map: AHashMap<String, Any> = AHashMap::default();
        for (k, v) in fields {
            map.insert(k.to_string(), v);
        }
        Any::Object(Box::new(map))
    }

    fn map_entry(fields: Vec<(&str, Any)>) -> SessionValue {
        SessionValue::Map(
            fields
                .into_iter()
                .map(|(k, v)| (k.to_string(), SessionValue::Any(v)))
                .collect(),
        )
    }

    fn assert_column_projection_matches(page: &PageDocSession, probe_ids: &[&str]) {
        let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
        let Some(SessionReadValue::Map(view_id)) = page.inner().read_array_at(&views, 0).unwrap()
        else {
            panic!("expected view map");
        };
        let raw_cols = page
            .inner()
            .get_map_value(&TypeTarget::Identity(view_id), "columns")
            .unwrap();
        let exported = raw_cols
            .as_ref()
            .map(|val| page.export_y_value(val).unwrap());
        let expected_all = DatabaseViewColumn::project(exported.as_ref());

        for &id in probe_ids {
            let direct = DatabaseViewColumn::project_column(page, raw_cols.as_ref(), id).unwrap();
            let expected = expected_all.iter().find(|c| c.id == id).cloned();
            assert_eq!(direct, expected, "mismatch for column id `{id}`");
        }
    }

    #[test]
    fn project_column_matches_full_project_across_y_array_legacy_any_and_duplicates() {
        let probe_ids = [
            "col-split-map",
            "col-split-mixed",
            "col-invalid-then-valid",
            "col-hide-max",
            "col-atomic-only",
            "col-float32",
            "col-missing",
            "",
        ];

        // Case 1: Y.Array containing Y.Map, Any::Object, mixed duplicates, invalid widths, and non-object entries.
        let mut mixed_page = seed_db_with_view_raw(json!({ "columns": [] }));
        let views = TypeTarget::Path(TypePath::root("blocks").key("db").key("prop:views"));
        let Some(SessionReadValue::Map(view_id)) =
            mixed_page.inner().read_array_at(&views, 0).unwrap()
        else {
            panic!("expected view map");
        };
        let Some(SessionReadValue::Array(cols_id)) = mixed_page
            .inner()
            .get_map_value(&TypeTarget::Identity(view_id), "columns")
            .unwrap()
        else {
            panic!("expected Y.Array columns");
        };
        let cols_target = TypeTarget::Identity(cols_id);
        mixed_page
            .structural_edit(10, |p| {
                p.inner_mut().array_push(
                    &cols_target,
                    vec![
                        // Non-object & missing-id entries should be ignored identically.
                        SessionValue::Any(Any::Null),
                        SessionValue::Any(Any::String("bad".into())),
                        map_entry(vec![("width", Any::Integer(120))]),
                        SessionValue::Any(obj_entry(vec![("width", Any::Integer(140))])),
                        // Duplicate Y.Map: first has width, second has hide=true and statCalcType.
                        map_entry(vec![
                            ("id", Any::String("col-split-map".into())),
                            ("width", Any::Float64(245.5.into())),
                        ]),
                        map_entry(vec![
                            ("id", Any::String("col-split-map".into())),
                            ("hide", Any::True),
                            ("statCalcType", Any::String("sum".into())),
                            ("width", Any::Float64(999.0.into())),
                        ]),
                        // Mixed Any::Object then Y.Map duplicate.
                        SessionValue::Any(obj_entry(vec![
                            ("id", Any::String("col-split-mixed".into())),
                            ("width", Any::Integer(310)),
                            ("hide", Any::False),
                        ])),
                        map_entry(vec![
                            ("id", Any::String("col-split-mixed".into())),
                            ("hide", Any::True),
                            ("statCalcType", Any::String("average".into())),
                        ]),
                        // Invalid negative/zero/NaN/Infinity widths and empty statCalcType followed by valid fields.
                        SessionValue::Any(obj_entry(vec![
                            ("id", Any::String("col-invalid-then-valid".into())),
                            ("width", Any::Integer(-25)),
                            ("statCalcType", Any::String(String::new())),
                            ("hide", Any::False),
                        ])),
                        map_entry(vec![
                            ("id", Any::String("col-invalid-then-valid".into())),
                            ("width", Any::Float64(f64::NAN.into())),
                            ("statCalcType", Any::String(String::new())),
                        ]),
                        map_entry(vec![
                            ("id", Any::String("col-invalid-then-valid".into())),
                            ("width", Any::Float64(0.0.into())),
                        ]),
                        map_entry(vec![
                            ("id", Any::String("col-invalid-then-valid".into())),
                            ("width", Any::Float64(f64::INFINITY.into())),
                        ]),
                        map_entry(vec![
                            ("id", Any::String("col-invalid-then-valid".into())),
                            ("width", Any::Integer(190)),
                            ("hide", Any::True),
                            ("statCalcType", Any::String("median".into())),
                        ]),
                        // Hide max: true followed by false must keep true.
                        map_entry(vec![
                            ("id", Any::String("col-hide-max".into())),
                            ("hide", Any::True),
                        ]),
                        map_entry(vec![
                            ("id", Any::String("col-hide-max".into())),
                            ("hide", Any::False),
                        ]),
                        // Pure Any::Object entry + Float32 entry.
                        SessionValue::Any(obj_entry(vec![
                            ("id", Any::String("col-atomic-only".into())),
                            ("width", Any::BigInt64(420)),
                            ("statCalcType", Any::String("count-all".into())),
                        ])),
                        map_entry(vec![
                            ("id", Any::String("col-float32".into())),
                            ("width", Any::Float32(128.25_f32.into())),
                        ]),
                    ],
                )?;
                Ok(())
            })
            .unwrap();
        assert_column_projection_matches(&mixed_page, &probe_ids);

        // Case 2: Legacy Any::Array<Any::Object> stored directly in view.columns.
        let mut legacy_page = seed_db_with_view_raw(json!({}));
        let Some(SessionReadValue::Map(legacy_view_id)) =
            legacy_page.inner().read_array_at(&views, 0).unwrap()
        else {
            panic!("expected view map");
        };
        legacy_page
            .structural_edit(11, |p| {
                p.inner_mut().map_set(
                    &TypeTarget::Identity(legacy_view_id.clone()),
                    "columns".to_string(),
                    SessionValue::Any(Any::Array(vec![
                        Any::Null,
                        obj_entry(vec![("width", Any::Integer(100))]),
                        obj_entry(vec![
                            ("id", Any::String("col-split-mixed".into())),
                            ("width", Any::Integer(-1)),
                            ("statCalcType", Any::String(String::new())),
                        ]),
                        obj_entry(vec![
                            ("id", Any::String("col-split-mixed".into())),
                            ("width", Any::Float64(f64::NAN.into())),
                            ("hide", Any::True),
                            ("statCalcType", Any::String("min".into())),
                        ]),
                        obj_entry(vec![
                            ("id", Any::String("col-split-mixed".into())),
                            ("width", Any::Integer(275)),
                            ("hide", Any::False),
                            ("statCalcType", Any::String("max".into())),
                        ]),
                        obj_entry(vec![
                            ("id", Any::String("col-atomic-only".into())),
                            ("hide", Any::False),
                        ]),
                    ])),
                )?;
                Ok(())
            })
            .unwrap();
        assert_column_projection_matches(&legacy_page, &probe_ids);

        // Case 3: Missing or non-array columns field.
        for non_array in [
            None,
            Some(SessionReadValue::Any(Any::Null)),
            Some(SessionReadValue::Map(legacy_view_id)),
        ] {
            for id in ["col-split-mixed", "col-missing"] {
                assert_eq!(
                    DatabaseViewColumn::project_column(&legacy_page, non_array.as_ref(), id)
                        .unwrap(),
                    None
                );
            }
        }
    }
}
