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
use crate::state::{MobileAppState, MobileDocProperty, PropertyEdit};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    doc_card::tag_pill,
    doc_info_editors::{
        DOC_INFO_DEFINITION_PREFIX, property_kind_name, render_add_property, render_date_picker,
        render_property_definition, render_property_field_row,
    },
    doc_info_sheet::{doc_info_tag_id, group_box, heading, info_row, info_row_frame},
    row_dir,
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

/// Icon of a property of `kind` (`0.27.5` `DocPropertyTypes`).
pub(crate) fn property_icon(kind: PropertyKind) -> IconDef {
    match kind {
        PropertyKind::Number => icons::NUMBER,
        PropertyKind::Checkbox => icons::CHECKBOX_CHECKED_LINEAR,
        PropertyKind::Date => icons::DATE_TIME,
        PropertyKind::Text | PropertyKind::Other => icons::TEXT,
    }
}

/// Name of `property`, or the name of its type when it has none.
pub(crate) fn property_name(property: &MobileDocProperty, locale: Locale) -> String {
    if property.name.is_empty() {
        property_kind_name(property.kind, locale).to_string()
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
    let shown = state
        .page_session
        .doc_info
        .as_ref()
        .is_some_and(|info| info.properties_expanded);
    *top += HEADING_H + GAP + BORDER;
    let mut group = group_box(palette);
    let mut has_any_row = false;

    let ws = state.active_workspace();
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
            let (ws_id, doc_id, tag_id) = (ws_id.to_string(), doc_id.to_string(), tag_id.clone());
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
                (id, property_icon(property.kind), &name),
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
        let checkbox = property.kind == PropertyKind::Checkbox;
        let shown_value = if checkbox {
            String::new()
        } else {
            property_value(value, locale)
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
                    .data(property_icon(property.kind).svg.as_bytes())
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
        if accepts_input && property.kind != PropertyKind::Other {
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
                let icon = if value == "true" {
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
                        .text_color(if value == "true" {
                            palette.checkbox_checked
                        } else {
                            palette.text_secondary
                        }),
                )
            });
        if writable && accepts_input && property.kind != PropertyKind::Other {
            let property_id = property.id.clone();
            let doc_id = doc_id.to_string();
            value_button = value_button.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                this.commit_doc_property_field(t);
                let ws_id = this.state.active_workspace_id().to_string();
                if let Some(value) = this.state.toggled_doc_property(&doc_id, &property_id) {
                    this.set_doc_property_action(&ws_id, &doc_id, &property_id, &value, t);
                } else {
                    this.state.toggle_doc_property_edit(&property_id);
                }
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
            group = group.children(render_date_picker(
                state,
                (month, value),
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
    if hidden > 0 {
        let label = locale_format::property_toggle_label(state.locale(), hidden, shown);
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
