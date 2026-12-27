//! The `Workspace properties` section of `Doc Info`: one row for each workspace property of a
//! shown type, `+ Add property`, and the hidden ones behind `N more properties`. A writer taps a
//! checkbox, and edits a `text` or `number` value in its row and a `date` value in a calendar.

use affine_client::domain::PropertyKind;
use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, px, relative, svg,
};
use ui_i18n::Locale;
use ui_tokens::{IconDef, icons};

use crate::a11y::a11y_bounds_probe_clipped;
use crate::locale_format;
use crate::state::{
    DocMode, MobileAppState, MobileDocProperty, PropertyEdit, is_addable_property_kind,
    member_display_name, property_wire_interactive, stored_doc_time,
};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    doc_card::tag_pill,
    doc_info_editors::{
        DOC_INFO_DEFINITION_PREFIX, property_wire_name, render_add_property, render_date_picker,
        render_property_definition, render_property_field_row,
    },
    doc_info_sheet::{doc_info_tag_id, group_box, heading, info_row, info_row_frame},
    format_local_ms, row_dir,
};

/// Gap between the sections of `Doc Info`.
pub(crate) const GAP: f32 = 10.0;
/// Height of a section heading of `Doc Info`.
pub(crate) const HEADING_H: f32 = 18.0;
/// Border width of a group of rows of `Doc Info`.
pub(crate) const BORDER: f32 = 1.0;

/// Accessibility ID prefix of the property rows of `Doc Info`, followed by the property ID.
pub(crate) const DOC_INFO_PROPERTY_PREFIX: &str = "mobile.sheet.doc_info.property.";
/// Accessibility ID of the row that shows or hides the hidden properties.
pub(crate) const DOC_INFO_PROPERTIES_TOGGLE: &str = "mobile.sheet.doc_info.properties_toggle";

/// Icon of a `0.27.5` workspace property wire type (`WorkspacePropertyTypes`).
pub(crate) fn property_wire_icon(wire: &str) -> IconDef {
    match wire {
        "tags" => icons::TAG,
        "number" => icons::NUMBER,
        "checkbox" => icons::CHECKBOX_CHECKED_LINEAR,
        "date" | "updatedAt" => icons::DATE_TIME,
        "createdBy" | "updatedBy" => icons::MEMBER,
        "createdAt" => icons::HISTORY,
        "docPrimaryMode" => icons::FILE,
        "journal" => icons::TODAY,
        "edgelessTheme" => icons::EDGELESS,
        "pageWidth" => icons::PAGE_WIDTH,
        "template" => icons::TEMPLATE,
        "text" => icons::TEXT,
        _ => icons::PROPERTY,
    }
}

/// Name of `property`, or the name of its type when it has none.
pub(crate) fn property_name(property: &MobileDocProperty, locale: Locale) -> String {
    if property.name.is_empty() {
        property_wire_name(property.wire_type(), locale).to_string()
    } else {
        property.name.clone()
    }
}

/// Shown value of a property that is no checkbox.
pub(crate) fn property_value(value: &str, locale: Locale) -> String {
    if value.is_empty() {
        Key::MobileShellPropertyEmpty.t(locale).to_string()
    } else {
        value.to_string()
    }
}

/// Resolve a `createdBy` or `updatedBy` user ID into a human-readable display string aligned with
/// `0.27.5` `created-updated-by.tsx`.
fn resolve_doc_user_display(
    state: &MobileAppState,
    doc_id: &str,
    created: bool,
    locale: Locale,
) -> String {
    let ws = state.active_workspace();
    if !ws.summary.is_cloud {
        return Key::DocPageHeaderLocalUser.t(locale).to_string();
    }
    let user_id = if created {
        ws.doc_creators.get(doc_id)
    } else {
        ws.doc_updaters.get(doc_id)
    }
    .map(|id| id.trim())
    .filter(|id| !id.is_empty());
    let Some(user_id) = user_id else {
        return Key::DocPageHeaderNoRecord.t(locale).to_string();
    };
    let account_scope = crate::state::workspace_account_scope(ws);
    if let Some(account_scope) = account_scope.as_ref() {
        if let Some(panel) =
            state.collab.members.as_ref().filter(|panel| {
                panel.workspace_id == ws.summary.id && panel.scope == *account_scope
            })
            && let Some(member) = panel
                .members
                .iter()
                .find(|member| member.user_id.as_deref() == Some(user_id))
        {
            return member_display_name(member, locale).to_string();
        }
        if let Some((_, account)) = state
            .cloud
            .accounts
            .iter()
            .find(|(scope, _)| scope.user_id == user_id && scope.origin == account_scope.origin)
        {
            if !account.display_name.trim().is_empty() {
                return account.display_name.clone();
            }
            if !account.email.trim().is_empty() {
                return account.email.clone();
            }
        }
    }
    Key::CollabDiscussionUnknownUser.t(locale).to_string()
}

/// Shown value of any `0.27.5` workspace property row in `Doc Info`.
pub(crate) fn property_display_value(
    state: &MobileAppState,
    doc_id: &str,
    property: &MobileDocProperty,
    raw_value: &str,
    locale: Locale,
) -> String {
    let ws = state.active_workspace();
    match property.wire_type() {
        "createdBy" => resolve_doc_user_display(state, doc_id, true, locale),
        "updatedBy" => resolve_doc_user_display(state, doc_id, false, locale),
        "tags" => {
            let names: Vec<&str> = state
                .doc_by_id(doc_id)
                .map(|doc| {
                    doc.tags
                        .iter()
                        .filter_map(|id| ws.tags.iter().find(|(tid, _)| tid == id))
                        .map(|(_, name)| name.as_str())
                        .collect()
                })
                .unwrap_or_default();
            if names.is_empty() {
                Key::MobileShellPropertyEmpty.t(locale).to_string()
            } else {
                names.join(", ")
            }
        }
        "createdAt" => ws
            .doc_created_ms
            .get(doc_id)
            .copied()
            .and_then(stored_doc_time)
            .map(|ms| format_local_ms(ms, state.utc_offset_minutes))
            .unwrap_or_else(|| Key::MobileShellPropertyEmpty.t(locale).to_string()),
        "updatedAt" => state
            .doc_by_id(doc_id)
            .and_then(|doc| stored_doc_time(doc.updated_at_ms))
            .map(|ms| format_local_ms(ms, state.utc_offset_minutes))
            .unwrap_or_else(|| Key::MobileShellPropertyEmpty.t(locale).to_string()),
        "docPrimaryMode" => match state.doc_by_id(doc_id).map(|doc| doc.primary_mode) {
            Some(DocMode::Edgeless) => Key::DocPageHeaderEdgeless.t(locale).to_string(),
            Some(DocMode::Page) => Key::DocPageHeaderPage.t(locale).to_string(),
            None => Key::MobileShellPropertyEmpty.t(locale).to_string(),
        },
        "journal" => state
            .doc_by_id(doc_id)
            .and_then(|doc| doc.journal_date.as_deref())
            .filter(|date| !date.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| Key::MobileShellPropertyEmpty.t(locale).to_string()),
        "pageWidth" => match ws.doc_page_widths.get(doc_id).map(String::as_str) {
            Some("fullWidth") => Key::DocPageHeaderFullWidth.t(locale).to_string(),
            _ => Key::DocPageHeaderStandardWidth.t(locale).to_string(),
        },
        "edgelessTheme" => match ws.doc_edgeless_themes.get(doc_id).map(String::as_str) {
            Some("light") => Key::SettingsGeneralThemeLight.t(locale).to_string(),
            Some("dark") => Key::SettingsGeneralThemeDark.t(locale).to_string(),
            _ => Key::SettingsGeneralThemeSystem.t(locale).to_string(),
        },
        "template" => String::new(),
        _ => property_value(raw_value, locale),
    }
}

/// The heading and rows of `Properties`, merging tags and workspace properties into one section.
/// `top` is the content offset of the heading on entry and of the bottom of the card on return.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_doc_properties(
    state: &MobileAppState,
    ws_id: &str,
    doc_id: &str,
    doc_tags: &[String],
    (writable, accepts_input): (bool, bool),
    visible: &dyn Fn(f32) -> bool,
    top: &mut f32,
    text_focus: (&FocusHandle, bool),
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    content_width: f32,
    a11y_bounds: &A11yBoundsMap,
    window: &Window,
    cx: &mut Context<MobileShellView>,
) -> [ui::AnyElement; 2] {
    const ROW_H: f32 = MobileAppState::BACKLINK_ROW_HEIGHT;
    let (rows, hidden) = state.doc_info_properties(doc_id);
    let (tags_def, tags_visible, tags_hides) = state.tags_property_visibility(doc_id);
    let total_hidden = hidden + usize::from(tags_hides);
    let shown = state
        .page_session
        .doc_info
        .as_ref()
        .is_some_and(|info| info.properties_expanded);
    *top += HEADING_H + GAP + BORDER;
    let mut group = group_box(palette);
    let mut has_any_row = false;

    let ws = state.active_workspace();
    if let Some(tags_prop) = tags_def.as_ref().filter(|_| tags_visible) {
        let row_top = *top;
        let id = format!("{DOC_INFO_PROPERTY_PREFIX}tags");
        let definition_id = format!("{DOC_INFO_DEFINITION_PREFIX}tags");
        let name = property_name(tags_prop, locale);
        let shown_value = property_display_value(state, doc_id, tags_prop, "", locale);
        let mut name_button = row_dir(dir)
            .id(definition_id.clone())
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(relative(1.0))
            .gap(px(10.0))
            .when(visible(*top), |row| {
                row.snapshot(
                    ui::snap_id!("{definition_id}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
            })
            .child(a11y_bounds_probe_clipped(
                definition_id,
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(property_wire_icon("tags").svg.as_bytes())
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            )
            .child(
                ui::div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(name),
            );
        if accepts_input {
            name_button = name_button.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.commit_doc_property_field(t);
                this.state.toggle_doc_property_definition("tags");
                cx.notify();
            }));
        }
        let value_region = row_dir(dir)
            .id(id.clone())
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(relative(1.0))
            .justify_end()
            .when(visible(*top), |row| {
                row.snapshot(
                    ui::snap_id!("{id}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
            })
            .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone()))
            .child(
                ui::div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(shown_value),
            );
        let header_row = info_row_frame(
            "mobile.sheet.doc_info.property_row.tags".to_string(),
            dir,
            false,
            None,
        )
        .child(name_button)
        .child(value_region);
        group = group.child(header_row);
        has_any_row = true;
        *top += ROW_H;
        if let Some((open, confirm)) = state.doc_property_definition_open()
            && open == "tags"
        {
            group = group.children(render_property_definition(
                state,
                tags_prop,
                confirm,
                accepts_input,
                visible,
                top,
                text_focus,
                palette,
                dir,
                content_width,
                a11y_bounds,
                window,
                cx,
            ));
            if let Some(info) = &state.page_session.doc_info {
                info.definition_span.set(Some((row_top, *top)));
            }
        }
        for (tag_id, name) in &ws.tags {
            let color = ws.tag_colors.get(tag_id).map(String::as_str);
            let selected = doc_tags.contains(tag_id);
            let mut row = info_row_frame(
                doc_info_tag_id(tag_id),
                dir,
                visible(*top),
                Some(a11y_bounds),
            )
            .child(row_dir(dir).flex_1().min_w(px(0.0)).child(tag_pill(
                name,
                palette.tag_dot_color(color),
                palette,
                dir,
            )))
            .when(selected, |row| {
                row.child(
                    svg()
                        .data(icons::DONE.svg.as_bytes())
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink(0.0)
                        .text_color(palette.accent),
                )
            });
            if has_any_row {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            if writable && accepts_input {
                let (ws_id, doc_id, tag_id) =
                    (ws_id.to_string(), doc_id.to_string(), tag_id.clone());
                row = row.on_click(cx.listener(move |this, _, _, cx| {
                    let t = this.now_ms(cx);
                    if this.state.can_write_doc(&ws_id, &doc_id) {
                        this.toggle_doc_tag_action(&ws_id, &doc_id, &tag_id, t);
                    }
                    cx.notify();
                }));
            }
            group = group.child(row);
            has_any_row = true;
            *top += ROW_H;
        }
    }

    let editing = state
        .page_session
        .doc_info
        .as_ref()
        .and_then(|info| info.editing.as_ref())
        .filter(|_| writable);
    for (property, value) in rows {
        let row_top = *top;
        let id = format!("{DOC_INFO_PROPERTY_PREFIX}{}", property.id);
        let definition_id = format!("{DOC_INFO_DEFINITION_PREFIX}{}", property.id);
        let name = property_name(property, locale);
        let edit = editing.filter(|edit| edit.property_id() == Some(property.id.as_str()));
        if let Some(PropertyEdit::Field(_)) = edit {
            state
                .page_session
                .property_field_span
                .set(Some((*top, *top + ROW_H)));
            let mut row = render_property_field_row(
                state,
                (id, property_wire_icon(property.wire_type()), &name),
                visible(*top),
                text_focus,
                palette,
                dir,
                locale,
                a11y_bounds,
                window,
                cx,
            );
            if has_any_row {
                row = row.border_t(px(BORDER)).border_color(palette.border);
            }
            group = group.child(row);
            has_any_row = true;
            *top += ROW_H;
            continue;
        }
        let wire = property.wire_type();
        let checkbox = property.kind == PropertyKind::Checkbox || wire == "template";
        let checked = if wire == "template" {
            ws.template_docs.contains(doc_id)
        } else {
            value == "true"
        };
        let shown_value = if checkbox {
            String::new()
        } else {
            property_display_value(state, doc_id, property, value, locale)
        };
        let mut name_button = row_dir(dir)
            .id(definition_id.clone())
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(relative(1.0))
            .gap(px(10.0))
            .when(visible(*top), |row| {
                row.snapshot(
                    ui::snap_id!("{definition_id}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
            })
            .child(a11y_bounds_probe_clipped(
                definition_id,
                a11y_bounds.clone(),
            ))
            .child(
                svg()
                    .data(property_wire_icon(wire).svg.as_bytes())
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink(0.0)
                    .text_color(palette.text_secondary),
            )
            .child(
                ui::div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(14.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(name),
            );
        if accepts_input && is_addable_property_kind(wire) {
            let property_id = property.id.clone();
            name_button = name_button.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.commit_doc_property_field(t);
                this.state.toggle_doc_property_definition(&property_id);
                cx.notify();
            }));
        }
        let mut value_button = row_dir(dir)
            .id(id.clone())
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(relative(1.0))
            .justify_end()
            .when(visible(*top), |row| {
                row.snapshot(
                    ui::snap_id!("{id}"),
                    Some(ui::snap_id!("mobile.sheet.panel")),
                )
            })
            .child(a11y_bounds_probe_clipped(id, a11y_bounds.clone()))
            .when(!checkbox, |row| {
                row.child(
                    ui::div()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text_secondary)
                        .child(shown_value),
                )
            })
            .when(checkbox, |row| {
                let icon = if checked {
                    icons::CHECKBOX_CHECKED_SOLID
                } else {
                    icons::CHECKBOX_UNCHECKED
                };
                row.child(
                    svg()
                        .data(icon.svg.as_bytes())
                        .w(px(20.0))
                        .h(px(20.0))
                        .flex_shrink(0.0)
                        .text_color(if checked {
                            palette.checkbox_checked
                        } else {
                            palette.text_secondary
                        }),
                )
            });
        if writable && accepts_input && property_wire_interactive(wire) {
            let property_id = property.id.clone();
            let doc_id = doc_id.to_string();
            value_button = value_button.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.commit_doc_property_field(t);
                let ws_id = this.state.active_workspace_id().to_string();
                this.activate_doc_property_action(&ws_id, &doc_id, &property_id, t);
                cx.notify();
            }));
        }
        let row = info_row_frame(
            format!("mobile.sheet.doc_info.property_row.{}", property.id),
            dir,
            false,
            None,
        )
        .when(has_any_row, |row| {
            row.border_t(px(BORDER)).border_color(palette.border)
        })
        .child(name_button)
        .child(value_button);
        group = group.child(row);
        has_any_row = true;
        *top += ROW_H;
        if let Some((open, confirm)) = state.doc_property_definition_open()
            && open == property.id
        {
            group = group.children(render_property_definition(
                state,
                property,
                confirm,
                accepts_input,
                visible,
                top,
                text_focus,
                palette,
                dir,
                content_width,
                a11y_bounds,
                window,
                cx,
            ));
            if let Some(info) = &state.page_session.doc_info {
                info.definition_span.set(Some((row_top, *top)));
            }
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
            group = group.children(render_date_picker(
                state,
                (month, selected, wire == "journal" && !selected.is_empty()),
                accepts_input,
                visible,
                top,
                palette,
                dir,
                a11y_bounds,
                cx,
            ));
        }
    }
    group = group.children(render_add_property(
        state,
        (accepts_input, has_any_row),
        visible,
        top,
        palette,
        dir,
        locale,
        a11y_bounds,
        cx,
    ));
    if total_hidden > 0 {
        let label = locale_format::property_toggle_label(state.locale(), total_hidden, shown);
        let mut row = info_row(
            DOC_INFO_PROPERTIES_TOGGLE.to_string(),
            (
                if shown {
                    icons::ARROW_UP_SMALL
                } else {
                    icons::ARROW_DOWN_SMALL
                },
                &label,
                String::new(),
            ),
            false,
            palette,
            dir,
            visible(*top),
            Some(a11y_bounds),
        )
        .border_t(px(BORDER))
        .border_color(palette.border);
        if accepts_input {
            row = row.on_click(cx.listener(|this, _, _, cx| {
                let t = this.now_ms(cx);
                this.commit_doc_property_field(t);
                this.state.toggle_doc_info_properties();
                cx.notify();
            }));
        }
        group = group.child(row);
        *top += ROW_H;
    }
    *top += BORDER;
    [
        heading(Key::MobileShellWorkspaceProperties.t(locale), palette, dir).into_any_element(),
        group.into_any_element(),
    ]
}

#[cfg(test)]
mod tests {
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{Locale, seed_showcase_state};

    #[test]
    fn edgeless_theme_value_reads_projected_doc_theme_and_tags_readd_does_not_duplicate() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let ws_id = state.active_workspace_id().to_owned();
        let doc_id = state.active_workspace().docs[0].id.clone();

        let prop = MobileDocProperty {
            id: "edgelessTheme".to_owned(),
            name: "Edgeless theme".to_owned(),
            kind: PropertyKind::Other,
            property_type: "edgelessTheme".to_owned(),
            show: "always-show".to_owned(),
            values: Default::default(),
        };
        assert_eq!(
            property_display_value(&state, &doc_id, &prop, "", Locale::En),
            Key::SettingsGeneralThemeSystem.t(Locale::En)
        );
        state
            .active_workspace_mut()
            .doc_edgeless_themes
            .insert(doc_id.clone(), "dark".to_owned());
        assert_eq!(
            property_display_value(&state, &doc_id, &prop, "", Locale::En),
            Key::SettingsGeneralThemeDark.t(Locale::En)
        );
        state
            .active_workspace_mut()
            .doc_edgeless_themes
            .insert(doc_id.clone(), "light".to_owned());
        assert_eq!(
            property_display_value(&state, &doc_id, &prop, "", Locale::En),
            Key::SettingsGeneralThemeLight.t(Locale::En)
        );

        // Deleting built-in tags hides the built-in tag pills and makes `tags` addable again.
        assert!(state.is_property_kind_added("tags"));
        state.active_workspace_mut().tags_property_deleted = true;
        assert!(!state.is_property_kind_added("tags"));

        // Re-adding `tags` restores `is_property_kind_added("tags")` without emitting a duplicate
        // plain-text `tags` row in `doc_info_properties`.
        assert!(state.insert_doc_property_scoped_wire(&ws_id, "tags", "tags", "Tags"));
        assert!(!state.active_workspace().tags_property_deleted);
        assert!(state.is_property_kind_added("tags"));
        let (rows, _) = state.doc_info_properties(&doc_id);
        assert!(
            rows.iter().all(|(p, _)| p.id != "tags"),
            "re-added tags must not duplicate the built-in tag pills row"
        );
    }

    #[test]
    fn created_and_updated_by_display_handles_local_and_cloud_members_accounts_and_fallbacks() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let doc_id = state.active_workspace().docs[0].id.clone();
        let created_prop = MobileDocProperty {
            id: "createdBy".to_owned(),
            name: String::new(),
            kind: PropertyKind::Other,
            property_type: "createdBy".to_owned(),
            show: "hide-when-empty".to_owned(),
            values: Default::default(),
        };
        let updated_prop = MobileDocProperty {
            id: "updatedBy".to_owned(),
            name: String::new(),
            kind: PropertyKind::Other,
            property_type: "updatedBy".to_owned(),
            show: "hide-when-empty".to_owned(),
            values: Default::default(),
        };

        // Local workspace: always shows "Local user" and counts as populated.
        assert_eq!(
            property_display_value(&state, &doc_id, &created_prop, "", Locale::En),
            Key::DocPageHeaderLocalUser.t(Locale::En)
        );
        assert_eq!(
            property_display_value(&state, &doc_id, &updated_prop, "", Locale::En),
            Key::DocPageHeaderLocalUser.t(Locale::En)
        );
        assert!(state.is_doc_property_populated(&doc_id, &created_prop, ""));
        assert!(state.is_doc_property_populated(&doc_id, &updated_prop, ""));

        // Cloud workspace without records: shows "No record" and counts as empty for hide-when-empty.
        state.active_workspace_mut().summary.is_cloud = true;
        state.active_workspace_mut().scope.account_id = "u-owner".to_owned();
        state.active_workspace_mut().scope.server_endpoint = "https://app.affine.pro".to_owned();
        let ws_id = state.active_workspace().summary.id.clone();
        let account_scope =
            crate::state::workspace_account_scope(state.active_workspace()).unwrap();
        assert_eq!(
            property_display_value(&state, &doc_id, &created_prop, "", Locale::En),
            Key::DocPageHeaderNoRecord.t(Locale::En)
        );
        assert!(!state.is_doc_property_populated(&doc_id, &created_prop, ""));

        // Cloud workspace with known member + unknown user fallback.
        state
            .active_workspace_mut()
            .doc_creators
            .insert(doc_id.clone(), "u-lin".to_owned());
        state
            .active_workspace_mut()
            .doc_updaters
            .insert(doc_id.clone(), "u-missing".to_owned());
        state.collab.members = Some(crate::state::MembersPanel {
            workspace_id: ws_id,
            workspace_name: "Cloud".to_owned(),
            scope: account_scope,
            capabilities: None,
            members: vec![affine_client::remote::WorkspaceMember {
                user_id: Some("u-lin".to_owned()),
                name: Some("Lin".to_owned()),
                email: Some("lin@example.com".to_owned()),
                avatar_url: None,
                role: affine_client::remote::WorkspaceRole::Owner,
                status: affine_client::remote::MemberInviteStatus::Accepted,
                created_at_ms: None,
                has_password: None,
            }],
            total_count: 1,
            has_more: false,
            invite_link: None,
            link_ttl: affine_client::remote::InviteLinkTtl::ThreeDays,
            selected: None,
            confirm: None,
            leave: None,
            message: None,
        });
        assert_eq!(
            property_display_value(&state, &doc_id, &created_prop, "", Locale::En),
            "Lin"
        );
        assert_eq!(
            property_display_value(&state, &doc_id, &updated_prop, "", Locale::En),
            Key::CollabDiscussionUnknownUser.t(Locale::En)
        );
        assert!(state.is_doc_property_populated(&doc_id, &created_prop, ""));
        assert!(state.is_doc_property_populated(&doc_id, &updated_prop, ""));
    }

    #[test]
    fn hide_when_empty_and_tags_unified_definition_lifecycle() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-28");
        let scope = state.active_workspace().scope.clone();
        let ws_id = state.active_workspace_id().to_owned();
        let doc_id = state.active_workspace().docs[0].id.clone();

        // System properties with hide-when-empty: docPrimaryMode / pageWidth / edgelessTheme /
        // template are populated; journal is empty until journal_date is set.
        let make = |id: &str, wire: &str| MobileDocProperty {
            id: id.to_owned(),
            name: String::new(),
            kind: PropertyKind::Other,
            property_type: wire.to_owned(),
            show: "hide-when-empty".to_owned(),
            values: Default::default(),
        };
        state.active_workspace_mut().doc_properties = vec![
            make("p-mode", "docPrimaryMode"),
            make("p-width", "pageWidth"),
            make("p-theme", "edgelessTheme"),
            make("p-tpl", "template"),
            make("p-journal", "journal"),
        ];
        state
            .active_workspace_mut()
            .doc_mut(&doc_id)
            .unwrap()
            .journal_date = None;
        let (rows, hidden) = state.doc_info_properties(&doc_id);
        let ids: Vec<&str> = rows.iter().map(|(p, _)| p.id.as_str()).collect();
        assert_eq!(ids, vec!["p-mode", "p-width", "p-theme", "p-tpl"]);
        assert_eq!(hidden, 1);

        // Implicit singleton `tags` definition exists even when workspace has zero tags,
        // can be deleted, disappears, and can be re-added cleanly without duplication.
        state.active_workspace_mut().tags.clear();
        assert!(state.doc_property_definition_exists("tags"));
        assert!(state.is_property_kind_added("tags"));
        let (def, visible, hides) = state.tags_property_visibility(&doc_id);
        assert!(def.is_some() && visible && !hides);

        assert!(state.edit_doc_property_definition_scoped(
            &scope,
            "tags",
            crate::state::PropertyDefinitionChange::Delete,
        ));
        assert!(state.active_workspace().tags_property_deleted);
        assert!(!state.doc_property_definition_exists("tags"));
        assert!(!state.is_property_kind_added("tags"));
        assert_eq!(
            state.tags_property_visibility(&doc_id),
            (None, false, false)
        );

        assert!(state.insert_doc_property_scoped_wire(&ws_id, "tags", "tags", "Tags"));
        assert!(!state.active_workspace().tags_property_deleted);
        assert!(state.is_property_kind_added("tags"));
        assert!(state.tags_property_visibility(&doc_id).1);
    }
}
