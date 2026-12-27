//! Scrolled sheet accessibility row builders for `Doc Info`, `Today's activity`, and
//! setting pickers.

use affine_client::{
    AccessibilityRole, AccessibilityState, BacklinkCompleteness, domain::PropertyKind,
};
use affine_i18n::Key;

use super::{
    Inline, ROW_H, ScrollRows,
    editors::{database_cell_rows, date_picker_rows, field_rows, property_definition_rows},
};
use crate::{
    locale_format,
    state::{
        ADDABLE_PROPERTY_KINDS, MobileAppState, PropertyEdit, is_addable_property_kind,
        property_wire_interactive,
    },
    views::{
        DOC_INFO_BACKLINKS_ID, OUTGOING_LINKS_ID, doc_info_crumb_label,
        doc_info_databases::{doc_info_database_doc_id, doc_info_database_id},
        doc_info_editors::{
            DOC_INFO_ADD_PROPERTY, DOC_INFO_DEFINITION_PREFIX, doc_info_add_kind_id,
            property_wire_name,
        },
        doc_info_outgoing_id,
        doc_info_properties::{
            BORDER, DOC_INFO_PROPERTIES_TOGGLE, DOC_INFO_PROPERTY_PREFIX, GAP, HEADING_H,
            property_display_value, property_name,
        },
        doc_info_tag_id, doc_info_times,
        journal_activity_sheet::{
            self as activity, journal_activity_docs, journal_activity_row_id,
        },
    },
};

/// Rows of `Doc Info`, as `render_doc_info_content` lays them out.
pub(in crate::a11y) fn doc_info_rows(state: &MobileAppState, viewport_h: f32) -> ScrollRows {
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
    let ws = state.active_workspace();
    let (properties, hidden) = state.doc_info_properties(doc_id);
    let (tags_def, tags_visible, tags_hides) = state.tags_property_visibility(doc_id);
    let total_hidden = hidden + usize::from(tags_hides);
    if let Some(tags_prop) = tags_def.as_ref().filter(|_| tags_visible) {
        let tags_name = property_name(tags_prop, locale);
        let definition = state
            .doc_property_definition_open()
            .filter(|(open, _)| *open == "tags");
        rows.push_inline(
            format!("{DOC_INFO_DEFINITION_PREFIX}tags"),
            AccessibilityRole::Button,
            tags_name.clone(),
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
        rows.push_inline(
            format!("{DOC_INFO_PROPERTY_PREFIX}tags"),
            AccessibilityRole::Region,
            format!(
                "{tags_name}: {}",
                property_display_value(state, doc_id, tags_prop, "", locale)
            ),
            AccessibilityState::default(),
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
            property_definition_rows(&mut rows, state, tags_prop, confirming);
        }
        for (tag_id, name) in &ws.tags {
            let checked = doc_tags.contains(tag_id);
            rows.switch(doc_info_tag_id(tag_id), name.clone(), checked, !writable);
        }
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
        let wire = property.wire_type();
        let name_role = if is_addable_property_kind(wire) {
            AccessibilityRole::Button
        } else {
            AccessibilityRole::Region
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
        } else if wire == "template" {
            let checked = state.active_workspace().template_docs.contains(doc_id);
            (
                AccessibilityRole::Button,
                name,
                AccessibilityState {
                    checked: Some(checked),
                    disabled: !writable,
                    ..Default::default()
                },
            )
        } else {
            let role = if writable && property_wire_interactive(wire) {
                AccessibilityRole::Button
            } else {
                AccessibilityRole::Region
            };
            (
                role,
                format!(
                    "{name}: {}",
                    property_display_value(state, doc_id, property, value, locale)
                ),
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
            let selected = if wire == "journal" {
                state
                    .doc_by_id(doc_id)
                    .and_then(|doc| doc.journal_date.as_deref())
                    .unwrap_or("")
            } else {
                value
            };
            date_picker_rows(
                &mut rows,
                state,
                month,
                selected,
                wire == "journal" && !selected.is_empty(),
            );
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
        for wire in ADDABLE_PROPERTY_KINDS {
            let added = state.is_property_kind_added(wire);
            let name = property_wire_name(wire, locale);
            let label = if added {
                format!("{name} ({})", Key::SettingsWorkspaceAdded.t(locale))
            } else {
                name.to_owned()
            };
            rows.button(doc_info_add_kind_id(wire), label, false, added);
        }
    }
    if total_hidden > 0 {
        let shown = info.is_some_and(|info| info.properties_expanded);
        let label = locale_format::property_toggle_label(state.locale(), total_hidden, shown);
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
pub(in crate::a11y) fn journal_activity_rows(state: &MobileAppState) -> ScrollRows {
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

/// Rows of a setting picker sheet (`Appearance`, `Font Style`, `Language`) at their content
/// offsets, including the 1 pt top and bottom borders of the rounded list card.
pub(in crate::a11y) fn setting_picker_rows(
    state: &MobileAppState,
    kind: crate::state::SettingPickerKind,
) -> ScrollRows {
    let mut rows = ScrollRows::default();
    rows.skip(1.0);
    for opt in kind.options(&state.settings) {
        rows.push_sized(
            opt.a11y_id,
            AccessibilityRole::Button,
            opt.label,
            AccessibilityState {
                selected: opt.selected,
                ..AccessibilityState::default()
            },
            crate::state::SettingPickerKind::ROW_H,
        );
    }
    rows.skip(1.0);
    rows
}
