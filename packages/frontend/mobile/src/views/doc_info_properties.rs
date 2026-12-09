//! The `Workspace properties` section of `Doc Info`: one row for each workspace property of a
//! shown type, the hidden ones behind `N more properties`, and a checkbox that a writer can tap.

use affine_client::domain::PropertyKind;
use affine_i18n::Key;
use ui::prelude::FluentBuilder;
use ui::{
    Context, Direction, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px,
    svg,
};
use ui_i18n::Locale;
use ui_tokens::{IconDef, icons};

use crate::locale_format;
use crate::state::{MobileAppState, MobileDocProperty};

use super::{
    A11yBoundsMap, MobilePalette, MobileShellView,
    doc_card::tag_pill,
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
    if !property.name.trim().is_empty() {
        return property.name.clone();
    }
    match property.kind {
        PropertyKind::Number => Key::MobileShellPropertyNumber.t(locale),
        PropertyKind::Checkbox => Key::MobileShellPropertyCheckbox.t(locale),
        PropertyKind::Date => Key::MobileShellPropertyDate.t(locale),
        PropertyKind::Text | PropertyKind::Other => Key::MobileShellPropertyText.t(locale),
    }
    .to_string()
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
    palette: MobilePalette,
    dir: Direction,
    locale: Locale,
    a11y_bounds: &A11yBoundsMap,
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

    for (property, value) in rows {
        let id = format!("{DOC_INFO_PROPERTY_PREFIX}{}", property.id);
        let checkbox = property.kind == PropertyKind::Checkbox;
        let shown_value = if checkbox {
            String::new()
        } else {
            property_value(value, locale)
        };
        let mut row = info_row(
            id,
            (
                property_icon(property.kind),
                &property_name(property, locale),
                shown_value,
            ),
            false,
            palette,
            dir,
            visible(*top),
            Some(a11y_bounds),
        )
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
                        palette.accent
                    } else {
                        palette.text_secondary
                    }),
            )
        });
        if has_any_row {
            row = row.border_t(px(BORDER)).border_color(palette.border);
        }
        if checkbox && writable && accepts_input {
            let property_id = property.id.clone();
            let doc_id = doc_id.to_string();
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let t = this.now_ms(cx);
                let ws_id = this.state.active_workspace_id().to_string();
                if let Some(value) = this.state.toggled_doc_property(&doc_id, &property_id) {
                    this.set_doc_property_action(&ws_id, &doc_id, &property_id, &value, t);
                }
                cx.notify();
            }));
        }
        group = group.child(row);
        has_any_row = true;
        *top += ROW_H;
    }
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
        );
        if has_any_row {
            row = row.border_t(px(BORDER)).border_color(palette.border);
        }
        if accepts_input {
            row = row.on_click(cx.listener(|this, _, _, cx| {
                this.state.toggle_doc_info_properties();
                cx.notify();
            }));
        }
        group = group.child(row);
        has_any_row = true;
        *top += ROW_H;
    }
    if !has_any_row {
        group = group.child(
            div()
                .w_full()
                .h(px(ROW_H))
                .flex()
                .items_center()
                .px(px(14.0))
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(Key::MobileShellEmptyListLabel.t(locale)),
        );
        *top += ROW_H;
    }
    *top += BORDER;
    [
        heading(Key::MobileShellWorkspaceProperties.t(locale), palette, dir).into_any_element(),
        group.into_any_element(),
    ]
}
