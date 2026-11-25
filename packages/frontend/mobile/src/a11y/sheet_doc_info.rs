//! Accessibility rows of the scrolled `Doc Info` and `Today's activity` sheets.
//!
//! One layout cursor walks the sections in the order and the sizes that the views lay them out,
//! so each row gets the content offset of its view row, spacers of the clipped lists included.

use std::collections::BTreeMap;

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
    BacklinkCompleteness, domain::PropertyKind,
};
use affine_i18n::Key;

use crate::locale_format;
use crate::{
    state::{ADDABLE_PROPERTY_KINDS, CellEditor, MobileAppState, MobileDocProperty, PropertyEdit},
    views::{
        DOC_INFO_BACKLINKS_ID, OUTGOING_LINKS_ID, doc_info_crumb_label,
        doc_info_databases::{
            CellShown, database_cell_shown, database_column_name, doc_info_database_cell_id,
            doc_info_database_doc_id, doc_info_database_id, doc_info_database_option_id,
        },
        doc_info_editors::{
            DOC_INFO_ADD_PROPERTY, DOC_INFO_DATE_MONTH, DOC_INFO_DATE_NEXT, DOC_INFO_DATE_PREV,
            DOC_INFO_DEFINITION_NAME, DOC_INFO_DEFINITION_PREFIX, DOC_INFO_PROPERTY_DONE,
            DOC_INFO_PROPERTY_FIELD, WEEKDAY_H, doc_info_add_kind_id, doc_info_day_id,
            property_definition_items, property_kind_name,
        },
        doc_info_outgoing_id,
        doc_info_properties::{
            BORDER, DOC_INFO_PROPERTIES_TOGGLE, DOC_INFO_PROPERTY_PREFIX, GAP, HEADING_H,
            property_name, property_value,
        },
        doc_info_tag_id, doc_info_times,
        journal_activity_sheet::{
            self as activity, journal_activity_docs, journal_activity_row_id,
        },
    },
};

const ROW_H: f32 = MobileAppState::BACKLINK_ROW_HEIGHT;

struct ScrollRow {
    id: String,
    role: AccessibilityRole,
    name: String,
    state: AccessibilityState,
    top: f32,
    height: f32,
    inline: Inline,
}

/// The part of the width of a row that a node takes, from the start edge of the locale.
#[derive(Clone, Copy)]
enum Inline {
    Full,
    /// `span` of `of` equal columns from column `start`.
    Columns {
        start: usize,
        span: usize,
        of: usize,
    },
    /// All but `end` pixels at the end edge.
    Before(f32),
    /// The last `end` pixels at the end edge.
    End(f32),
}

/// Rows of a scrolled sheet at their content offsets. `top` is the layout cursor, and at the
/// end the content height.
#[derive(Default)]
pub(super) struct ScrollRows {
    rows: Vec<ScrollRow>,
    top: f32,
}

impl ScrollRows {
    pub(super) fn content_height(&self) -> f32 {
        self.top
    }

    fn skip(&mut self, height: f32) {
        self.top += height;
    }

    fn push(
        &mut self,
        id: String,
        role: AccessibilityRole,
        name: String,
        state: AccessibilityState,
    ) {
        self.push_sized(id, role, name, state, ROW_H);
    }

    fn push_sized(
        &mut self,
        id: String,
        role: AccessibilityRole,
        name: String,
        state: AccessibilityState,
        height: f32,
    ) {
        self.push_inline(id, role, name, state, (height, Inline::Full));
        self.top += height;
    }

    /// A node at the layout cursor that leaves the cursor in place, so the next node shares its
    /// line.
    fn push_inline(
        &mut self,
        id: String,
        role: AccessibilityRole,
        name: String,
        state: AccessibilityState,
        (height, inline): (f32, Inline),
    ) {
        let top = self.top;
        self.rows.push(ScrollRow {
            id,
            role,
            name,
            state,
            top,
            height,
            inline,
        });
    }

    fn button(&mut self, id: String, name: String, selected: bool, disabled: bool) {
        let state = AccessibilityState {
            selected,
            disabled,
            ..AccessibilityState::default()
        };
        self.push(id, AccessibilityRole::Button, name, state);
    }

    fn switch(&mut self, id: String, name: String, checked: bool, disabled: bool) {
        let state = AccessibilityState {
            checked: Some(checked),
            disabled,
            ..AccessibilityState::default()
        };
        self.push(id, AccessibilityRole::Button, name, state);
    }

    fn region(&mut self, id: String, name: String) {
        let state = AccessibilityState::default();
        self.push(id, AccessibilityRole::Region, name, state);
    }

    /// The `Backlinks` or `Outgoing links` row: a button that expands and collapses its links,
    /// or a plain region without links.
    fn links_header(&mut self, id: &str, label: &str, count: usize, expanded: bool) {
        let name = format!("{label}: {count}");
        if count > 0 {
            self.button(id.to_string(), name, expanded, false);
        } else {
            self.region(id.to_string(), name);
        }
    }
}

/// Screen geometry of the scroll viewport of the sheet.
pub(super) struct ScrollFrame {
    /// Start edge and width of a row inside the border of its group.
    pub(super) x: f32,
    pub(super) width: f32,
    /// Screen offset and height of the viewport.
    pub(super) top: f32,
    pub(super) height: f32,
    pub(super) scroll_y: f32,
    pub(super) rtl: bool,
}

/// Insert `rows` as nodes clipped to the viewport, as the clipped bounds probes measure them.
pub(super) fn insert_scroll_rows(
    rows: ScrollRows,
    frame: &ScrollFrame,
    nodes: &mut BTreeMap<String, AccessibilityNode>,
    children: &mut Vec<String>,
) {
    for row in rows.rows {
        let start = row.top - frame.scroll_y;
        let clipped_start = start.clamp(0.0, frame.height);
        let clipped_end = (start + row.height).clamp(0.0, frame.height);
        // `(offset from the start edge, width)` of the node.
        let (offset, width) = match row.inline {
            Inline::Full => (0.0, frame.width),
            Inline::Columns { start, span, of } => {
                let column = frame.width / of.max(1) as f32;
                (column * start as f32, column * span as f32)
            }
            Inline::Before(end) => (0.0, (frame.width - end).max(0.0)),
            Inline::End(end) => ((frame.width - end).max(0.0), end.min(frame.width)),
        };
        let x = if frame.rtl {
            frame.x + frame.width - offset - width
        } else {
            frame.x + offset
        };
        nodes.insert(
            row.id.clone(),
            AccessibilityNode {
                id: row.id.clone(),
                role: row.role,
                name: row.name,
                value: None,
                state: row.state,
                focused: false,
                bounds: AccessibilityBounds {
                    x,
                    y: frame.top + clipped_start,
                    width,
                    height: clipped_end - clipped_start,
                },
                children: Vec::new(),
            },
        );
        children.push(row.id);
    }
}

/// The field of the edited value and its `Done` button, on the row of the value.
fn field_rows(rows: &mut ScrollRows, state: &MobileAppState, name: &str) {
    let text = &state.page_session.property_field.text;
    let role = AccessibilityRole::TextField;
    let line = (ROW_H, Inline::Before(ROW_H));
    let a11y = AccessibilityState::default();
    let field = DOC_INFO_PROPERTY_FIELD.to_owned();
    rows.push_inline(field, role, format!("{name}: {text}"), a11y, line);
    let done = Key::ShellLabelsDone.t(state.locale()).to_owned();
    let (role, line) = (AccessibilityRole::Button, (ROW_H, Inline::End(ROW_H)));
    let a11y = AccessibilityState::default();
    rows.push_inline(DOC_INFO_PROPERTY_DONE.into(), role, done, a11y, line);
    rows.skip(ROW_H);
}

fn property_definition_rows(
    rows: &mut ScrollRows,
    state: &MobileAppState,
    property: &MobileDocProperty,
    confirming: bool,
) {
    for item in property_definition_items(state, property, confirming) {
        if item.id == DOC_INFO_DEFINITION_NAME && state.doc_property_name_field_shown() {
            field_rows(rows, state, &item.label);
        } else if item.wraps_label() {
            let height = state
                .page_session
                .doc_info
                .as_ref()
                .map_or(ROW_H, |info| info.definition_label_height.get());
            rows.push_sized(
                item.id.into(),
                if item.control == Some(true) {
                    AccessibilityRole::Button
                } else {
                    AccessibilityRole::Region
                },
                item.label,
                AccessibilityState::default(),
                height,
            );
        } else if let Some(enabled) = item.control {
            rows.button(item.id.into(), item.label, item.selected, !enabled);
        } else {
            let name = if item.detail.is_empty() {
                item.label
            } else {
                format!("{}: {}", item.label, item.detail)
            };
            rows.region(item.id.into(), name);
        }
    }
}

/// The cells of the expanded database row `index`, with the editor of the edited one: a cell
/// that takes an edit is a button (a checkbox a switch), and a `progress` cell, which takes its
/// value from the point of a tap, is a region.
fn database_cell_rows(
    rows: &mut ScrollRows,
    state: &MobileAppState,
    index: usize,
    row: &affine_client::doc_backlinks::DatabaseBacklinkRow,
) {
    let locale = state.locale();
    let writable = state.can_edit_database_row(row);
    let key = row.key();
    let editing = state
        .page_session
        .doc_info
        .as_ref()
        .and_then(|info| info.editing.as_ref());
    for (column, value) in &row.cells {
        let id = doc_info_database_cell_id(index, &column.id);
        let name = database_column_name(column, locale);
        let editor = match editing {
            Some(PropertyEdit::Cell { cell, editor })
                if writable && cell.row == key && cell.column == column.id =>
            {
                Some(editor)
            }
            _ => None,
        };
        if editor == Some(&CellEditor::Field) {
            field_rows(rows, state, &name);
            continue;
        }
        let shown = match database_cell_shown(column, value, state.utc_offset_minutes) {
            CellShown::Text(text) => text,
            CellShown::Checkbox(checked) => {
                rows.switch(id, name, checked, !writable);
                continue;
            }
            CellShown::Options(options) => {
                let names: Vec<_> = options.into_iter().map(|(name, _)| name).collect();
                names.join(", ")
            }
            CellShown::Empty => Key::MobileShellPropertyEmpty.t(locale).to_owned(),
        };
        let label = format!("{name}: {shown}");
        if writable && column.column_type != "progress" {
            rows.button(id, label, editor.is_some(), false);
        } else {
            rows.region(id, label);
        }
        match editor {
            Some(CellEditor::Date { month }) => {
                let selected = value
                    .as_f64()
                    .map(|ms| crate::views::format_local_ms(ms as i64, state.utc_offset_minutes))
                    .and_then(|local| local.get(..10).map(str::to_owned))
                    .unwrap_or_default();
                date_picker_rows(rows, state, month, &selected);
            }
            Some(CellEditor::Options) => {
                let selected = value.as_string_list();
                for option in column.select_options() {
                    let checked = selected.contains(&option.id);
                    let id = doc_info_database_option_id(index, &column.id, &option.id);
                    rows.switch(id, option.value, checked, false);
                }
            }
            _ => {}
        }
    }
}

/// Rows of the calendar of an edited `date` value, as `render_date_picker` lays them out.
fn date_picker_rows(rows: &mut ScrollRows, state: &MobileAppState, month: &str, value: &str) {
    let locale = state.locale();
    let button = |start| AccessibilityState {
        selected: start,
        ..AccessibilityState::default()
    };
    let column = |start, span| (ROW_H, Inline::Columns { start, span, of: 7 });
    let title = locale_format::journal_month_title(locale, month);
    let (prev, next) = (
        Key::MobileShellPrevMonth.t(locale),
        Key::MobileShellNextMonth.t(locale),
    );
    let role = AccessibilityRole::Button;
    rows.push_inline(
        DOC_INFO_DATE_PREV.into(),
        role,
        prev.into(),
        button(false),
        column(0, 1),
    );
    let region = AccessibilityRole::Region;
    rows.push_inline(
        DOC_INFO_DATE_MONTH.into(),
        region,
        title,
        button(false),
        column(1, 5),
    );
    rows.push_inline(
        DOC_INFO_DATE_NEXT.into(),
        role,
        next.into(),
        button(false),
        column(6, 1),
    );
    rows.skip(ROW_H + WEEKDAY_H);
    for week in crate::views::month_weeks(month) {
        for (start, (_, _, date)) in week.into_iter().enumerate() {
            let name = locale_format::journal_day_title(locale, &date);
            let state = button(date == value);
            rows.push_inline(doc_info_day_id(&date), role, name, state, column(start, 1));
        }
        rows.skip(ROW_H);
    }
}

/// Rows of `Doc Info`, as `render_doc_info_content` lays them out.
pub(super) fn doc_info_rows(state: &MobileAppState, viewport_h: f32) -> ScrollRows {
    let locale = state.locale();
    let doc_id = state.page_doc_id().unwrap_or_default();
    let writable = state.can_edit_doc_properties(state.active_workspace_id(), doc_id);
    let info = state.page_session.doc_info.as_ref();
    let mut rows = ScrollRows::default();
    if let Some(info) = info {
        rows.skip(HEADING_H + GAP + BORDER);
        for crumb in &info.breadcrumb.crumbs {
            rows.button(
                format!("mobile.sheet.doc_info.crumb.{}", crumb.id),
                doc_info_crumb_label(state, crumb),
                crumb.is_current,
                crumb.action == affine_client::BreadcrumbAction::None,
            );
        }
        if !info.breadcrumb.crumbs.iter().any(|crumb| crumb.is_switcher) {
            rows.button(
                "mobile.sheet.doc_info.location_trail".to_string(),
                Key::MobileShellLocationTrailTitle.t(locale).to_string(),
                false,
                false,
            );
        }
        rows.skip(BORDER + GAP);
    }

    let times = doc_info_times(state, doc_id);
    if !times.is_empty() {
        rows.skip(BORDER);
        for (id, _, label, value) in times {
            rows.region(id.to_string(), format!("{label}: {value}"));
        }
        rows.skip(BORDER + GAP);
    }

    rows.skip(HEADING_H + GAP + BORDER);
    let doc_tags = state
        .doc_by_id(doc_id)
        .map(|doc| doc.tags.as_slice())
        .unwrap_or_default();
    let tags = &state.active_workspace().tags;
    let (properties, hidden) = state.doc_info_properties(doc_id);
    for (tag_id, name) in tags {
        let checked = doc_tags.contains(tag_id);
        rows.switch(doc_info_tag_id(tag_id), name.clone(), checked, !writable);
    }
    let editing = info
        .and_then(|info| info.editing.as_ref())
        .filter(|_| writable);
    for (property, value) in &properties {
        let id = format!("{DOC_INFO_PROPERTY_PREFIX}{}", property.id);
        let name = property_name(property, locale);
        let edit = editing.filter(|edit| edit.property_id() == Some(property.id.as_str()));
        if matches!(edit, Some(PropertyEdit::Field(_))) {
            field_rows(&mut rows, state, &name);
            continue;
        }
        let definition = state
            .doc_property_definition_open()
            .filter(|(open, _)| *open == property.id);
        let name_role = if property.kind == PropertyKind::Other {
            AccessibilityRole::Region
        } else {
            AccessibilityRole::Button
        };
        rows.push_inline(
            format!("{DOC_INFO_DEFINITION_PREFIX}{}", property.id),
            name_role,
            name.clone(),
            AccessibilityState {
                selected: definition.is_some(),
                ..AccessibilityState::default()
            },
            (
                ROW_H,
                Inline::Columns {
                    start: 0,
                    span: 1,
                    of: 2,
                },
            ),
        );
        let (role, label, access) = if property.kind == PropertyKind::Checkbox {
            (
                AccessibilityRole::Button,
                name,
                AccessibilityState {
                    checked: Some(*value == "true"),
                    disabled: !writable,
                    ..Default::default()
                },
            )
        } else {
            let role = if writable && property.kind != PropertyKind::Other {
                AccessibilityRole::Button
            } else {
                AccessibilityRole::Region
            };
            (
                role,
                format!("{name}: {}", property_value(value, locale)),
                AccessibilityState {
                    selected: matches!(edit, Some(PropertyEdit::Date { .. })),
                    ..AccessibilityState::default()
                },
            )
        };
        rows.push_inline(
            id,
            role,
            label,
            access,
            (
                ROW_H,
                Inline::Columns {
                    start: 1,
                    span: 1,
                    of: 2,
                },
            ),
        );
        rows.skip(ROW_H);
        if let Some((_, confirming)) = definition {
            property_definition_rows(&mut rows, state, property, confirming);
        }
        if let Some(PropertyEdit::Date { month, .. }) = edit {
            date_picker_rows(&mut rows, state, month, value);
        }
    }
    let can_add = state.can_create_workspace_property();
    rows.button(
        DOC_INFO_ADD_PROPERTY.into(),
        Key::DocPageHeaderAddProperty.t(locale).into(),
        false,
        !can_add,
    );
    if can_add && info.is_some_and(|info| info.add_property_open) {
        for kind in ADDABLE_PROPERTY_KINDS {
            let name = property_kind_name(kind, locale).to_owned();
            rows.button(doc_info_add_kind_id(kind), name, false, false);
        }
    }
    if hidden > 0 {
        let shown = info.is_some_and(|info| info.properties_expanded);
        let label = locale_format::property_toggle_label(state.locale(), hidden, shown);
        rows.button(DOC_INFO_PROPERTIES_TOGGLE.to_string(), label, false, false);
    }
    rows.skip(BORDER);

    for (index, row) in info
        .map_or(&[][..], |info| &info.database_rows)
        .iter()
        .enumerate()
    {
        let open = info.is_some_and(|info| info.database_open.contains(&row.key()));
        rows.skip(GAP + BORDER);
        let title = locale_format::database_backlink_title(locale, &row.database_name);
        rows.button(doc_info_database_id(index), title, open, false);
        let doc = state
            .doc_by_id(&row.doc_id)
            .map_or_else(|| row.doc_id.clone(), |doc| doc.display_title(locale));
        rows.button(doc_info_database_doc_id(index), doc, false, false);
        if open {
            database_cell_rows(&mut rows, state, index, row);
        }
        rows.skip(BORDER);
    }

    let targets = state.outgoing_link_targets(doc_id);
    let has_backlinks = info.is_some_and(|info| !info.backlinks.items.is_empty());
    let has_outgoing = !targets.is_empty();
    if has_backlinks || has_outgoing {
        rows.skip(GAP);
    }

    if let Some(info) = info
        && !info.backlinks.items.is_empty()
    {
        let backlinks = &info.backlinks.items;
        rows.skip(BORDER);
        rows.links_header(
            DOC_INFO_BACKLINKS_ID,
            Key::MobileShellBacklinksLabel.t(locale),
            backlinks.len(),
            !info.backlinks_collapsed,
        );
        let window = state.doc_info_backlink_window_at(rows.top, viewport_h);
        rows.skip(window.leading_spacer);
        for index in window.visible_range {
            let item = &backlinks[index];
            let title = state.doc_by_id(&item.source_doc_id).map_or_else(
                || item.source_doc_id.clone(),
                |doc| doc.display_title(state.locale()),
            );
            rows.button(
                format!("mobile.sheet.backlink.{index}"),
                title,
                false,
                false,
            );
        }
        rows.skip(window.trailing_spacer);
        if info.backlinks.completeness != BacklinkCompleteness::Ready {
            rows.skip(ROW_H);
        }
        rows.skip(BORDER);
        if has_outgoing {
            rows.skip(GAP);
        }
    }

    if !targets.is_empty() {
        let expanded = info.is_some_and(|info| !info.outgoing_collapsed);
        rows.skip(BORDER);
        rows.links_header(
            OUTGOING_LINKS_ID,
            Key::MobileShellOutgoingLinks.t(locale),
            targets.len(),
            expanded,
        );
        let shown = if expanded { targets.len() } else { 0 };
        let window = state.sheet_list_window(rows.top, shown, ROW_H, viewport_h);
        rows.skip(window.leading_spacer);
        for index in window.visible_range {
            let title = targets[index].display_title(state.locale());
            rows.button(doc_info_outgoing_id(index), title, false, false);
        }
        rows.skip(window.trailing_spacer);
        rows.skip(BORDER);
    }
    rows
}

/// Rows of `Today's activity`, as `render_journal_activity_content` lays them out. Every
/// untrashed document of the lists gets a row, because no action scrolls this sheet.
pub(super) fn journal_activity_rows(state: &MobileAppState) -> ScrollRows {
    let mut rows = ScrollRows::default();
    let Some(listed) = state.listed_journal_activity() else {
        return rows;
    };
    for (updated, ids) in [(false, &listed.created), (true, &listed.updated)] {
        if updated {
            rows.skip(activity::GAP);
        }
        rows.skip(activity::TITLE_H + activity::GAP + activity::BORDER);
        let docs = journal_activity_docs(state, ids);
        for doc in &docs {
            let id = journal_activity_row_id(updated, &doc.id);
            let name = doc.display_title(state.locale());
            let state = AccessibilityState::default();
            rows.push_sized(id, AccessibilityRole::Button, name, state, activity::ROW_H);
        }
        if docs.is_empty() {
            rows.skip(activity::ROW_H);
        }
        rows.skip(activity::BORDER);
    }
    rows
}

#[cfg(test)]
mod tests {
    use affine_client::{DirectKind, Origin};
    use ui_tokens::ThemeMode;

    use super::{ROW_H, ScrollRows, doc_info_rows, journal_activity_rows};
    use crate::{
        Locale,
        a11y::build_accessibility_tree,
        showcase::seed_showcase_state,
        state::{JournalActivity, MobileAppState, MobileSheet, SheetScrollExtent},
        views::{
            OUTGOING_LINKS_ID,
            doc_info_properties::{BORDER, GAP},
            journal_activity_sheet::{self as activity, journal_activity_docs},
        },
    };

    const VIEWPORT: f32 = 400.0;

    #[test]
    fn values_of_a_trashed_document_publish_as_read_only_rows() {
        use affine_client::{AccessibilityRole, domain::PropertyKind};

        use crate::state::MobileDocProperty;

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let property = |id: &str, kind| MobileDocProperty {
            id: id.into(),
            name: id.into(),
            kind,
            show: "always-show".into(),
            values: Default::default(),
        };
        state.active_workspace_mut().doc_properties = vec![
            property("status", PropertyKind::Text),
            property("done", PropertyKind::Checkbox),
        ];
        assert!(state.doc_by_id("doc-trash").unwrap().trashed);
        state.open_document("doc-trash", 0.0);
        state.open_sheet(MobileSheet::DocInfo, 0.0);
        assert!(!state.toggle_doc_property_edit("status"));
        let rows = doc_info_rows(&state, 844.0);
        let row = |id: &str| rows.rows.iter().find(|row| row.id == id).unwrap();
        let status = row("mobile.sheet.doc_info.property.status");
        assert_eq!(status.role, AccessibilityRole::Region);
        let done = row("mobile.sheet.doc_info.property.done");
        assert!(done.state.disabled);
    }

    fn top_of(rows: &ScrollRows, id: &str) -> f32 {
        rows.rows
            .iter()
            .find(|row| row.id == id)
            .map(|row| row.top)
            .unwrap()
    }

    fn ids_with<'a>(rows: &'a ScrollRows, prefix: &str) -> Vec<&'a str> {
        rows.rows
            .iter()
            .map(|row| row.id.as_str())
            .filter(|id| id.starts_with(prefix))
            .collect()
    }

    /// `doc-arch` with `backlinks` backlinks and outgoing links to `outgoing` new documents,
    /// in an open `Doc Info` with a measured viewport.
    fn doc_info_state(backlinks: usize, outgoing: usize) -> MobileAppState {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let template = state.doc_by_id("doc-sync").unwrap().clone();
        let edge = template.outgoing_edges[0].clone();
        let workspace = state.active_workspace_mut();
        let mut edges = Vec::new();
        for index in 0..outgoing {
            let mut doc = template.clone();
            doc.id = format!("target-{index:04}");
            doc.title = format!("Target {index:04}");
            doc.outgoing_edges.clear();
            let mut edge = edge.clone();
            edge.source_doc_id = "doc-arch".into();
            edge.target_doc_id.clone_from(&doc.id);
            edges.push(edge);
            workspace.docs_mut().push(doc);
        }
        workspace.doc_mut("doc-arch").unwrap().outgoing_edges = edges;
        workspace
            .doc_created_ms
            .insert("doc-arch".into(), 1_763_712_000_000);
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        state.open_sheet(MobileSheet::DocInfo, 0.0);
        state.sheet_extent = SheetScrollExtent {
            viewport: VIEWPORT,
            content: 1.0e6,
        };
        let info = state.page_session.doc_info.as_mut().unwrap();
        let item = info.backlinks.items[0].clone();
        info.backlinks.items = vec![item; backlinks];
        state
    }

    #[test]
    fn doc_info_rows_scroll_with_the_sheet_and_count_the_backlink_spacers() {
        const CREATED: &str = "mobile.sheet.doc_info.created";
        let backlinks = 40;
        let mut state = doc_info_state(backlinks, 3);
        let rows = doc_info_rows(&state, 844.0);
        let header = top_of(&rows, crate::views::DOC_INFO_BACKLINKS_ID);
        let pill = if state
            .page_session
            .doc_info
            .as_ref()
            .unwrap()
            .backlinks
            .completeness
            == affine_client::BacklinkCompleteness::Ready
        {
            0.0
        } else {
            ROW_H
        };
        let outgoing = header + ROW_H + backlinks as f32 * ROW_H + pill + BORDER + GAP + BORDER;
        let created = top_of(&rows, CREATED);

        let mut created_y = Vec::new();
        for scroll in [
            0.0,
            60.0,
            header + 7.0 * ROW_H,
            header + 30.0 * ROW_H - 13.0,
        ] {
            state.sheet_scroll_y = scroll;
            let rows = doc_info_rows(&state, 844.0);
            assert_eq!(
                top_of(&rows, OUTGOING_LINKS_ID),
                outgoing,
                "scroll {scroll}"
            );
            assert_eq!(top_of(&rows, CREATED), created, "scroll {scroll}");
            let shown = ids_with(&rows, "mobile.sheet.backlink.");
            // The backlink rows that meet the viewport, and no other row.
            let rows_top = header + ROW_H;
            let first = ((scroll - rows_top) / ROW_H)
                .floor()
                .clamp(0.0, backlinks as f32);
            let end = ((scroll + VIEWPORT - rows_top) / ROW_H)
                .ceil()
                .clamp(0.0, backlinks as f32);
            let expected: Vec<String> = (first as usize..end as usize)
                .map(|index| format!("mobile.sheet.backlink.{index}"))
                .collect();
            assert_eq!(shown, expected, "scroll {scroll}");
            for id in shown {
                let index: f32 = id.rsplit('.').next().unwrap().parse().unwrap();
                assert_eq!(top_of(&rows, id), header + ROW_H + index * ROW_H, "{id}");
            }
            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            let bounds = tree.nodes[CREATED].bounds;
            assert!(bounds.height >= 0.0 && bounds.height <= ROW_H);
            created_y.push((scroll, bounds));
        }
        // `Created` is fully inside the viewport at 0 and 60: it moves up by the scroll.
        let (at_0, at_60) = (created_y[0].1, created_y[1].1);
        assert_eq!(at_0.height, ROW_H);
        assert_eq!(at_60.height, ROW_H);
        assert_eq!(at_0.y - at_60.y, 60.0);
        // Far down the sheet, `Created` is above the viewport: no height at its top edge.
        assert_eq!(created_y[3].1.height, 0.0);
    }

    #[test]
    fn outgoing_links_drop_repeats_in_link_order_and_clip_a_long_list_to_the_viewport() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let edge = state.doc_by_id("doc-sync").unwrap().outgoing_edges[0].clone();
        let workspace = state.active_workspace_mut();
        workspace.doc_mut("doc-trash").unwrap().trashed = true;
        // (linked documents in edge order, expected targets)
        let cases: [(&[&str], &[&str]); 3] = [
            (
                &[
                    "doc-sync",
                    "doc-journal",
                    "doc-sync",
                    "doc-arch",
                    "doc-journal",
                ],
                &["doc-sync", "doc-journal"],
            ),
            (&["doc-trash", "missing", "doc-trash"], &[]),
            (
                &["doc-journal", "doc-trash", "doc-sync", "doc-journal"],
                &["doc-journal", "doc-sync"],
            ),
        ];
        for (linked, expected) in cases {
            let edges = linked
                .iter()
                .map(|target| {
                    let mut edge = edge.clone();
                    edge.target_doc_id = (*target).into();
                    edge
                })
                .collect();
            let workspace = state.active_workspace_mut();
            workspace.doc_mut("doc-arch").unwrap().outgoing_edges = edges;
            let targets: Vec<&str> = state
                .outgoing_link_targets("doc-arch")
                .iter()
                .map(|doc| doc.id.as_str())
                .collect();
            assert_eq!(targets, expected, "{linked:?}");
        }

        let count = 600;
        let mut state = doc_info_state(0, count);
        assert_eq!(state.outgoing_link_targets("doc-arch").len(), count);
        let header = top_of(&doc_info_rows(&state, 844.0), OUTGOING_LINKS_ID);
        for first in [0usize, 250, count - 3] {
            state.sheet_scroll_y = header + ROW_H + first as f32 * ROW_H;
            let rows = doc_info_rows(&state, 844.0);
            let shown = ids_with(&rows, "mobile.sheet.doc_info.outgoing.");
            let last = (first + (VIEWPORT / ROW_H).ceil() as usize).min(count);
            let expected: Vec<String> = (first..last)
                .map(crate::views::doc_info_outgoing_id)
                .collect();
            assert_eq!(shown, expected, "first {first}");
            assert_eq!(top_of(&rows, &expected[0]), state.sheet_scroll_y);
            // The trailing spacer keeps the content height of the whole list.
            let height = header + ROW_H + count as f32 * ROW_H + BORDER;
            assert_eq!(rows.content_height(), height, "first {first}");
        }
    }

    #[test]
    fn journal_activity_rows_leave_out_trashed_documents_and_keep_the_empty_rows() {
        const LIST: f32 = activity::TITLE_H + activity::GAP + activity::BORDER;
        // (trashed documents, published created rows, published updated rows)
        let cases: [(&[&str], &[&str], &[&str]); 3] = [
            (&[], &["doc-arch", "doc-sync"], &["doc-sync"]),
            (&["doc-sync"], &["doc-arch"], &[]),
            (&["doc-arch", "doc-sync"], &[], &[]),
        ];
        for (trashed, created, updated) in cases {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            let workspace = state.active_workspace_mut();
            for id in trashed {
                workspace.doc_mut(id).unwrap().trashed = true;
            }
            let listed = JournalActivity {
                created: vec!["doc-arch".into(), "doc-sync".into()],
                updated: vec!["doc-sync".into()],
            };
            let docs = |ids: &[String]| -> Vec<String> {
                journal_activity_docs(&state, ids)
                    .iter()
                    .map(|doc| doc.id.clone())
                    .collect()
            };
            assert_eq!(docs(&listed.created), created, "{trashed:?}");
            assert_eq!(docs(&listed.updated), updated, "{trashed:?}");
            state.page_session.journal_activity = Some(listed);
            let rows = journal_activity_rows(&state);
            let ids: Vec<String> = created
                .iter()
                .map(|id| format!("mobile.sheet.journal_activity.created.{id}"))
                .chain(
                    updated
                        .iter()
                        .map(|id| format!("mobile.sheet.journal_activity.updated.{id}")),
                )
                .collect();
            assert_eq!(ids_with(&rows, "mobile.sheet.journal_activity."), ids);
            // An empty list keeps one row for its empty text.
            let list_h = |n: usize| LIST + n.max(1) as f32 * activity::ROW_H + activity::BORDER;
            let height = list_h(created.len()) + activity::GAP + list_h(updated.len());
            assert_eq!(rows.content_height(), height, "{trashed:?}");
            if let Some(id) = ids.iter().find(|id| id.contains(".updated.")) {
                let expected = list_h(created.len()) + activity::GAP + LIST;
                assert_eq!(top_of(&rows, id), expected);
            }
        }
    }
}
