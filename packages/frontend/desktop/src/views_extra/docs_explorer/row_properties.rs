//! Stack and inline property rendering for `docs_explorer` List, Grid, and Masonry items,
//! aligned with JS `0.27.5` `explorer/docs-view/properties.tsx`.

use affine_client::domain::{BuiltinPropertySnapshot, EdgelessThemeValue};
use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    Div, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{PageWidth, cache::CachedRowDisplay, max_width};
use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocMeta, DisplayPreference, ExplorerPropertySnapshot},
};

/// Render stack-mode properties (`edgelessTheme`, `pageWidth`, `template`, `docPrimaryMode`,
/// `journal`, custom properties, and `tags`) in JS `0.27.5` `StackProperty` pill order.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_display_badges(
    doc: &DesktopDocMeta,
    prefs: &DisplayPreference,
    props: &ExplorerPropertySnapshot,
    builtin_props: &BuiltinPropertySnapshot,
    tag_chips: &[(SharedString, u32)],
    locale: Locale,
    palette: DesktopPalette,
    card: bool,
) -> Option<Div> {
    let mut wrap = div()
        .flex()
        .when(card, |badges| badges.flex_wrap())
        .when(!card, |badges| badges.flex_shrink(4.0).overflow_hidden())
        .items_center()
        .gap(px(4.0))
        .min_w_0();
    let mut count = 0usize;
    let builtin = builtin_props.doc(&doc.id);

    let stack_pill = |icon: Option<icons::IconDef>, label: String| {
        let mut pill = max_width(div(), px(128.0))
            .h(px(22.0))
            .px(px(7.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .text_size(px(11.0))
            .text_color(palette.text_secondary);
        if let Some(icon) = icon {
            pill = pill.child(
                svg()
                    .data(icon.svg.as_bytes())
                    .size(px(12.0))
                    .flex_shrink(0.0)
                    .text_color(palette.icon_secondary),
            );
        }
        pill.child(div().min_w_0().truncate().child(label))
    };

    if prefs.has_property("system:edgelessTheme") {
        let label = match builtin.edgeless_theme {
            EdgelessThemeValue::Light => Key::SettingsEdgelessDefaultThemeLight.t(locale),
            EdgelessThemeValue::Dark => Key::SettingsEdgelessDefaultThemeDark.t(locale),
            EdgelessThemeValue::System => Key::SettingsEdgelessDefaultThemeAuto.t(locale),
        };
        let doc_id = &doc.id;
        wrap = wrap.child(
            stack_pill(Some(icons::EDGELESS), label.to_owned())
                .snapshot(
                    ui::snap_id!("desktop.list.doc.{doc_id}.badge.edgeless_theme"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(label),
        );
        count += 1;
    }

    if prefs.has_property("system:pageWidth") {
        let label = match doc.page_width.unwrap_or(PageWidth::Standard) {
            PageWidth::Standard => Key::ShellWorkbenchStandardWidth.t(locale),
            PageWidth::Full => Key::ShellWorkbenchFullWidth.t(locale),
        };
        wrap = wrap.child(stack_pill(Some(icons::PAGE_WIDTH), label.to_owned()));
        count += 1;
    }

    if prefs.has_property("system:template") && builtin.is_template {
        let label = Key::ShellWorkbenchTemplate.t(locale);
        let doc_id = &doc.id;
        wrap = wrap.child(
            stack_pill(Some(icons::TEMPLATE), label.to_owned())
                .snapshot(
                    ui::snap_id!("desktop.list.doc.{doc_id}.badge.template"),
                    Some(ui::snap_id!("desktop.workbench")),
                )
                .snapshot_text(label),
        );
        count += 1;
    }

    if prefs.has_property("system:docPrimaryMode") {
        let (icon, label) = match doc.default_mode {
            DocMode::Page => (icons::PAGE, Key::ShellWorkbenchPage.t(locale)),
            DocMode::Edgeless => (icons::EDGELESS, Key::ShellWorkbenchEdgeless.t(locale)),
        };
        wrap = wrap.child(stack_pill(Some(icon), label.to_owned()));
        count += 1;
    }

    if prefs.has_property("system:journal")
        && let Some(ref date) = doc.journal_date
    {
        wrap = wrap.child(stack_pill(Some(icons::TODAY), date.clone()));
        count += 1;
    }

    for def in &props.custom_defs {
        if !prefs.has_custom_property(&def.id) {
            continue;
        }
        let name = def
            .name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(Key::ShellWorkbenchProperty.t(locale));
        let val = props
            .custom_values
            .get(&doc.id)
            .and_then(|map| map.get(&def.id))
            .map(String::as_str)
            .unwrap_or("");
        if def.property_type == "checkbox" && !val.is_empty() {
            let checked = val == "true";
            let glyph = if checked {
                icons::CHECKBOX_CHECKED_LINEAR
            } else {
                icons::CHECKBOX_UNCHECKED
            };
            wrap = wrap.child(
                max_width(div(), px(140.0))
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(11.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_canvas)
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .min_w_0()
                    .text_size(px(11.0))
                    .text_color(palette.text_secondary)
                    .child(
                        svg()
                            .data(glyph.svg.as_bytes())
                            .size(px(12.0))
                            .flex_shrink(0.0)
                            .text_color(if checked {
                                palette.accent
                            } else {
                                palette.text_muted
                            }),
                    )
                    .child(div().min_w_0().truncate().child(name.to_owned())),
            );
            count += 1;
        } else if !val.is_empty() {
            wrap = wrap.child(stack_pill(None, format!("{name}: {val}")));
            count += 1;
        }
    }

    if prefs.has_property("system:tags") {
        for (label, color) in tag_chips {
            wrap = wrap.child(tag_chip(label.clone(), *color, palette));
            count += 1;
        }
    }

    (count > 0).then_some(wrap)
}

fn tag_chip(tag: SharedString, color: u32, palette: DesktopPalette) -> Div {
    let dot = ui::rgb(color & 0x00ff_ffff);
    max_width(div(), ui::relative(1.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .min_w_0()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .bg(palette.bg_pill)
        .text_size(px(11.0))
        .text_color(palette.text_secondary)
        .child(
            div()
                .size(px(6.0))
                .flex_shrink(0.0)
                .rounded(px(3.0))
                .bg(dot),
        )
        .child(div().min_w_0().truncate().child(tag))
}

/// Render inline-mode properties (`createdAt`, `updatedAt`, `createdBy`, `updatedBy`).
/// List order matches `listInlinePropertyOrder` (`createdAt`, `updatedAt`, `createdBy`, `updatedBy`).
/// Card order matches `cardInlinePropertyOrder` (`createdBy`, `updatedBy`, `createdAt`, `updatedAt`).
pub(super) fn render_inline_properties(
    display: &CachedRowDisplay,
    prefs: &DisplayPreference,
    card: bool,
    palette: DesktopPalette,
    theme: ThemeMode,
) -> Option<(Div, f32)> {
    const GAP: f32 = 8.0;
    // Leave room for the full date and time in the list font.
    const DATE_BUDGET: f32 = 110.0;
    const AVATAR_SIZE: f32 = 20.0;
    let order: [&str; 4] = if card {
        [
            "system:createdBy",
            "system:updatedBy",
            "system:createdAt",
            "system:updatedAt",
        ]
    } else {
        [
            "system:createdAt",
            "system:updatedAt",
            "system:createdBy",
            "system:updatedBy",
        ]
    };

    let is_dark = matches!(theme, ThemeMode::Dark);
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(GAP))
        .when(card, |row| row.flex_wrap().min_w_0())
        .when(!card, |row| {
            let id = &display.doc_id;
            row.min_w_0().overflow_hidden().snapshot(
                ui::snap_id!("desktop.explorer.inline_properties.{id}"),
                Some(ui::snap_id!("desktop.workbench")),
            )
        })
        .text_size(px(12.0))
        .text_color(palette.text_muted);
    let mut width = 0.0;

    let date = |label: &SharedString| {
        let label = label.clone();
        if card {
            label.into_any_element()
        } else {
            div()
                .min_w_0()
                .truncate()
                .line_height(px(20.0))
                .child(label)
                .into_any_element()
        }
    };

    for key in order {
        if !prefs.has_property(key) {
            continue;
        }
        match key {
            "system:createdAt" => {
                if let Some(ref label) = display.created_label {
                    row = row.child(date(label));
                    width += DATE_BUDGET + GAP;
                }
            }
            "system:updatedAt" => {
                if let Some(ref label) = display.updated_label {
                    row = row.child(date(label));
                    width += DATE_BUDGET + GAP;
                }
            }
            "system:createdBy" => {
                if let Some(ref name) = display.created_by {
                    row = row.child(ui_kit::render_colorful_avatar(
                        name,
                        AVATAR_SIZE,
                        10.0,
                        is_dark,
                        palette.hover_overlay,
                    ));
                    width += AVATAR_SIZE + GAP;
                }
            }
            "system:updatedBy" => {
                if let Some(ref name) = display.updated_by {
                    row = row.child(ui_kit::render_colorful_avatar(
                        name,
                        AVATAR_SIZE,
                        10.0,
                        is_dark,
                        palette.hover_overlay,
                    ));
                    width += AVATAR_SIZE + GAP;
                }
            }
            _ => {}
        }
    }

    (width > 0.0).then_some((row, width - GAP))
}
