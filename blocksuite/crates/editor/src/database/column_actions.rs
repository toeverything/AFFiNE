use blocksuite_playground_doc::{
    DocResult,
    read::{DatabaseColumn, DatabaseData, DatabaseView},
    schema::{DatabaseCellSpec, DatabaseColumnSpec, json_to_session_value},
    session::PageDocSession,
};
use serde_json::{Value, json};
use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

use crate::i18n::{Key, Locale};

use super::{
    ActiveToolbarPanel, AuthoringActionResult, ColumnMenuState, DatabaseFlowState,
    FilterDraftState,
    authoring_id::fresh_database_id,
    column_ops::{
        column_type_label, insert_column_relative, make_new_column_spec, move_column_relative,
        next_column_name, resolve_visible_columns,
    },
    filter_sort_bar::default_operator_for_column_type,
    format::{MAX_NUMBER_DECIMALS, effective_number_column_decimals},
    wire_entries::{copy_value, database_field, field, find_entry, set_entry_field},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberFormat {
    Number,
    NumberWithCommas,
    Percent,
    JapaneseYen,
    ChineseYuan,
    IndianRupee,
    UsDollar,
    Euro,
    BritishPound,
}

impl NumberFormat {
    pub const ALL: [(Self, Key, &str); 9] = [
        (Self::Number, Key::EditorDatabaseNumberFormatNumber, "#"),
        (
            Self::NumberWithCommas,
            Key::EditorDatabaseNumberFormatNumberWithCommas,
            "#",
        ),
        (Self::Percent, Key::EditorDatabaseNumberFormatPercent, "%"),
        (
            Self::JapaneseYen,
            Key::EditorDatabaseNumberFormatJapaneseYen,
            "\u{00A5}",
        ),
        (
            Self::ChineseYuan,
            Key::EditorDatabaseNumberFormatChineseYuan,
            "\u{00A5}",
        ),
        (
            Self::IndianRupee,
            Key::EditorDatabaseNumberFormatIndianRupee,
            "\u{20B9}",
        ),
        (Self::UsDollar, Key::EditorDatabaseNumberFormatUsDollar, "$"),
        (Self::Euro, Key::EditorDatabaseNumberFormatEuro, "\u{20AC}"),
        (
            Self::BritishPound,
            Key::EditorDatabaseNumberFormatBritishPound,
            "\u{00A3}",
        ),
    ];

    pub fn wire(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::NumberWithCommas => "numberWithCommas",
            Self::Percent => "percent",
            Self::JapaneseYen => "currencyYen",
            Self::ChineseYuan => "currencyCNY",
            Self::IndianRupee => "currencyINR",
            Self::UsDollar => "currencyUSD",
            Self::Euro => "currencyEUR",
            Self::BritishPound => "currencyGBP",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnAction {
    ToggleNumberFormat,
    SetNumberFormat(NumberFormat),
    AdjustNumberDecimals { delta: i8 },
    Duplicate,
    Filter,
    Sort { descending: bool },
}

fn set_column_data_field(
    page: &mut PageDocSession,
    block_id: &str,
    column: &DatabaseColumn,
    key: &str,
    wire: Any,
    fallback_json: Value,
    now_ms: u64,
) -> DocResult<bool> {
    page.structural_edit(now_ms, |page| {
        let array = database_field(block_id, "prop:columns");
        let entries = page.inner().read_array(&array)?;
        let Some(i) = find_entry(page, &entries, &column.id)? else {
            return Ok(());
        };
        match field(page, &entries[i], "data")? {
            Some(SessionReadValue::Map(id)) => {
                page.inner_mut().map_set(
                    &TypeTarget::Identity(id),
                    key.to_string(),
                    SessionValue::Any(wire),
                )?;
            }
            Some(SessionReadValue::Any(Any::Object(mut props))) => {
                props.insert(key.to_string(), wire);
                set_entry_field(
                    page,
                    &array,
                    i,
                    &entries[i],
                    "data",
                    SessionValue::Any(Any::Object(props)),
                )?;
            }
            _ => {
                set_entry_field(
                    page,
                    &array,
                    i,
                    &entries[i],
                    "data",
                    json_to_session_value(&fallback_json),
                )?;
            }
        }
        Ok(())
    })
    .map(|commit| commit.is_some())
}

fn set_number_format(
    page: &mut PageDocSession,
    block_id: &str,
    column: &DatabaseColumn,
    format: NumberFormat,
    now_ms: u64,
) -> DocResult<bool> {
    let format = format.wire();
    if column
        .data
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("number")
        == format
    {
        return Ok(false);
    }
    set_column_data_field(
        page,
        block_id,
        column,
        "format",
        Any::String(format.to_string()),
        json!({ "format": format }),
        now_ms,
    )
}

fn adjust_number_decimals(
    page: &mut PageDocSession,
    block_id: &str,
    column: &DatabaseColumn,
    delta: i8,
    now_ms: u64,
) -> DocResult<bool> {
    let current = effective_number_column_decimals(&column.data);
    let next = if delta < 0 {
        current.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        current
            .saturating_add(delta as usize)
            .min(MAX_NUMBER_DECIMALS)
    };
    if next == current {
        return Ok(false);
    }
    set_column_data_field(
        page,
        block_id,
        column,
        "decimal",
        Any::Integer(next as i32),
        json!({ "decimal": next }),
        now_ms,
    )
}

fn duplicate_column(
    page: &mut PageDocSession,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    column: &DatabaseColumn,
    now_ms: u64,
) -> DocResult<bool> {
    let id = fresh_database_id(page, data, "col");
    let mut names = (1..).map(|i| format!("{}({i})", column.name));
    let Some(name) = names.find(|name| data.columns.iter().all(|col| col.name != *name)) else {
        return Ok(false);
    };
    let after = resolve_visible_columns(view, data)
        .iter()
        .position(|col| col.id == column.id)
        .map(|i| i + 1);
    let spec = DatabaseColumnSpec {
        id: id.clone(),
        column_type: column.column_type.clone(),
        name,
        data: column.data.clone(),
    };
    page.structural_edit(now_ms, |page| {
        page.add_database_column(block_id, Some(&view.id), spec, after, now_ms)?;
        let db_target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let Some(cells) = page.inner().get_map_value(&db_target, "prop:cells")? else {
            return Ok(());
        };
        for row in &data.rows {
            let Some(row_cells) = field(page, &cells, &row.row_id)? else {
                continue;
            };
            let Some(cell) = field(page, &row_cells, &column.id)? else {
                continue;
            };
            let mut copy = match copy_value(page, cell)? {
                SessionValue::Map(fields) => fields,
                SessionValue::Any(Any::Object(fields)) => fields
                    .into_iter()
                    .map(|(key, value)| (key, SessionValue::Any(value)))
                    .collect(),
                _ => continue,
            };
            copy.retain(|(key, _)| key != "columnId");
            copy.push((
                "columnId".into(),
                SessionValue::Any(Any::String(id.clone())),
            ));
            let row_target = match row_cells {
                SessionReadValue::Map(identity) => TypeTarget::Identity(identity),
                _ => {
                    page.set_database_cell_value(
                        block_id,
                        &row.row_id,
                        &id,
                        DatabaseCellSpec::Null,
                        now_ms,
                    )?;
                    TypeTarget::Path(
                        TypePath::root("blocks")
                            .key(block_id)
                            .key("prop:cells")
                            .key(&row.row_id),
                    )
                }
            };
            page.inner_mut()
                .map_set(&row_target, id.clone(), SessionValue::Map(copy))?;
        }
        Ok(())
    })
    .map(|commit| commit.is_some())
}

fn set_sort(
    page: &mut PageDocSession,
    block_id: &str,
    view: &DatabaseView,
    column_id: &str,
    descending: bool,
    now_ms: u64,
) -> DocResult<bool> {
    let mut sort = view
        .sort
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut rules = sort
        .remove("sortBy")
        .and_then(|rules| rules.as_array().cloned())
        .unwrap_or_default();
    if let Some(existing) = rules
        .iter_mut()
        .find(|rule| rule["ref"]["name"] == column_id)
        .and_then(Value::as_object_mut)
    {
        if existing
            .get("desc")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            == descending
        {
            return Ok(false);
        }
        existing.insert("desc".into(), json!(descending));
    } else {
        rules.push(json!({ "ref": { "type": "ref", "name": column_id }, "desc": descending }));
    }
    sort.insert("sortBy".into(), Value::Array(rules));
    page.set_database_view_sort(block_id, &view.id, Some(Value::Object(sort)), now_ms)
        .map(|commit| commit.is_some())
}

pub(super) fn handle_column_action(
    page: &mut PageDocSession,
    flow: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    action: &ColumnAction,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let auth = flow.authoring_mut(block_id);
    let Some(menu) = &mut auth.column_menu else {
        return Ok(AuthoringActionResult {
            handled: false,
            doc_mutated: false,
        });
    };
    let column_id = menu.column_id.clone();
    let column = data.columns.iter().find(|col| col.id == column_id);
    let col_type = column.map_or("title", |col| col.column_type.as_str());
    let changed = match *action {
        ColumnAction::ToggleNumberFormat if col_type == "number" => {
            auth.number_format_open = !auth.number_format_open;
            auth.column_submenu_scroll_y = 0.0;
            menu.type_submenu_open = false;
            false
        }
        ColumnAction::SetNumberFormat(format) if col_type == "number" => {
            auth.dismiss_popovers();
            if let Some(column) = column {
                set_number_format(page, block_id, column, format, now_ms)?
            } else {
                false
            }
        }
        ColumnAction::AdjustNumberDecimals { delta } if col_type == "number" => {
            if let Some(column) = column {
                adjust_number_decimals(page, block_id, column, delta, now_ms)?
            } else {
                false
            }
        }
        ColumnAction::Duplicate if col_type != "title" => {
            auth.dismiss_popovers();
            if let Some(column) = column {
                duplicate_column(page, block_id, data, view, column, now_ms)?
            } else {
                false
            }
        }
        ColumnAction::Filter => {
            auth.dismiss_popovers();
            auth.toolbar_panel = Some(ActiveToolbarPanel::Filter);
            let function = default_operator_for_column_type(col_type);
            let condition = serde_json::json!({
                "type": "filter",
                "left": {"type": "ref", "name": column_id},
                "function": function,
                "args": [],
            });
            let filter = super::filter_sort_bar::insert_filter_condition(
                view.filter.as_ref(),
                condition.clone(),
                true,
            );
            let commit = page.set_database_view_filter(block_id, &view.id, Some(filter), now_ms)?;
            auth.pending_filter = Some(condition);
            auth.filter_draft = FilterDraftState {
                column_id,
                function: function.into(),
                value: String::new(),
            };
            commit.is_some()
        }
        ColumnAction::Sort { descending } => {
            auth.dismiss_popovers();
            set_sort(page, block_id, view, &column_id, descending, now_ms)?
        }
        _ => false,
    };
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: changed,
    })
}

pub(super) fn handle_add_or_create_column(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    explicit_type: Option<&str>,
    open_menu_for_new: bool,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let column_type = explicit_type.unwrap_or("multi-select");
    let prefix = if explicit_type.is_some() {
        column_type_label(column_type).t(Locale::En)
    } else {
        "Column"
    };
    let col_id = fresh_database_id(page, data, "col");
    let name = next_column_name(data, prefix);
    let spec = make_new_column_spec(col_id.clone(), name.clone(), column_type);
    let commit = page.add_database_column(block_id, Some(&view.id), spec, None, now_ms)?;
    let auth = flow_state.authoring_mut(block_id);
    auth.dismiss_popovers();
    if open_menu_for_new && commit.is_some() {
        auth.column_menu = Some(ColumnMenuState {
            column_id: col_id,
            rename_draft: name,
            type_submenu_open: false,
        });
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: commit.is_some(),
    })
}

pub(super) fn handle_insert_column_relative(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    column_id: &str,
    right: bool,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let inserted = insert_column_relative(page, block_id, data, view, column_id, right, now_ms)?;
    let auth = flow_state.authoring_mut(block_id);
    auth.dismiss_popovers();
    let mutated = inserted.is_some();
    if let Some((new_col_id, new_name)) = inserted {
        auth.column_menu = Some(ColumnMenuState {
            column_id: new_col_id,
            rename_draft: new_name,
            type_submenu_open: false,
        });
    }
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: mutated,
    })
}

pub(super) fn handle_move_column_relative(
    page: &mut PageDocSession,
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    view: &DatabaseView,
    column_id: &str,
    move_right: bool,
    now_ms: u64,
) -> DocResult<AuthoringActionResult> {
    let mutated = move_column_relative(page, block_id, data, view, column_id, move_right, now_ms)?;
    flow_state.authoring_mut(block_id).column_menu = None;
    Ok(AuthoringActionResult {
        handled: true,
        doc_mutated: mutated,
    })
}

pub(super) fn open_column_menu(
    flow_state: &mut DatabaseFlowState,
    block_id: &str,
    data: &DatabaseData,
    column_id: &str,
) -> AuthoringActionResult {
    let col_name = data
        .columns
        .iter()
        .find(|c| c.id == column_id)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "Title".to_string());
    let auth = flow_state.authoring_mut(block_id);
    let open = auth
        .column_menu
        .as_ref()
        .is_none_or(|menu| menu.column_id != column_id);
    auth.dismiss_popovers();
    if open {
        auth.column_menu = Some(ColumnMenuState {
            column_id: column_id.to_string(),
            rename_draft: col_name,
            type_submenu_open: false,
        });
    }
    AuthoringActionResult {
        handled: true,
        doc_mutated: false,
    }
}
