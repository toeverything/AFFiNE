//! Per-type button group builders for `chrome.edgeless_element_toolbar`.

use blocksuite_playground_doc::read::{ConnectorMode, MindmapLayoutType, StrokeStyle};
use ui::{
    BorderStyle, Bounds, Context, Corners, Edges, Hsla, Window, canvas, point, prelude::*, px, size,
};

use crate::{
    i18n::{Key, Locale},
    theme::{IconPaint, Palette},
};

use super::{
    EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot, ElementSubMenu,
    ElementToolbarSummary, ShapePreset,
    align_and_pickers::inline_line_width_rail,
    connector_endpoint_icon, is_transparent_color,
    media_toolbar::append_media_toolbar_items,
    render::ToolbarRow,
    rough_style_icon,
    widgets::{
        ColorDotTokens, ICON_SIZE, align_action_btn, custom_icon_btn, fit_text_btn_width,
        icon_action_btn, paint_color_dot, stroke_style_btn, swatch_btn, text_action_btn,
        text_color_btn,
    },
};

fn next_stroke_style(current: StrokeStyle) -> StrokeStyle {
    match current {
        StrokeStyle::Solid => StrokeStyle::Dash,
        StrokeStyle::Dash => StrokeStyle::None,
        StrokeStyle::None => StrokeStyle::Solid,
    }
}

fn shape_preset_icon(preset: ShapePreset) -> &'static str {
    match preset {
        ShapePreset::Rect => "SquareIcon",
        ShapePreset::Ellipse => ui_tokens::icons::ELLIPSE.name,
        ShapePreset::Diamond => "DiamondIcon",
        ShapePreset::Triangle => "TriangleIcon",
        ShapePreset::RoundedRect => "RoundedRectangleIcon",
    }
}

fn connector_mode_icon(mode: ConnectorMode) -> &'static str {
    match mode {
        ConnectorMode::Straight => "ConnectorLIcon",
        ConnectorMode::Orthogonal => "ConnectorEIcon",
        ConnectorMode::Curve => "ConnectorCIcon",
    }
}

fn append_frame_or_group_actions<V: EdgelessElementToolbarHost>(
    row: &mut ToolbarRow,
    frame: bool,
    show_tooltips: bool,
    palette: &Palette,
    locale: Locale,
    window: &Window,
    cx: &mut Context<V>,
) {
    let (insert_id, insert_action) = if frame {
        (
            "el-tb-insert-page",
            EdgelessElementAction::InsertFrameIntoPage,
        )
    } else {
        (
            "el-tb-insert-group-page",
            EdgelessElementAction::InsertGroupIntoPage,
        )
    };
    let btn_size = row.btn_size;
    let insert_label = Key::EditorElementToolbarInsertIntoPage.t(locale);
    let insert_w = fit_text_btn_width(window, &insert_label, &insert_action, false, 114.0);
    row.push(
        insert_w,
        text_action_btn(
            window,
            None,
            insert_id,
            ui::snap_id!("chrome.edgeless_element_toolbar.insert_page"),
            insert_label,
            insert_w,
            btn_size,
            false,
            false,
            show_tooltips,
            palette,
            insert_action,
            cx,
        ),
    );
    row.push(
        btn_size,
        icon_action_btn(
            "el-tb-rename",
            ui::snap_id!("chrome.edgeless_element_toolbar.rename"),
            Key::EditorCommonRename.t(locale),
            ui_tokens::icons::EDIT.name,
            btn_size,
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::Rename,
            cx,
        ),
    );
    row.push(
        btn_size,
        icon_action_btn(
            "el-tb-ungroup",
            ui::snap_id!("chrome.edgeless_element_toolbar.ungroup"),
            Key::EditorElementToolbarUngroup.t(locale),
            ui_tokens::icons::UNGROUP.name,
            btn_size,
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::Ungroup,
            cx,
        ),
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append_per_type_items<V: EdgelessElementToolbarHost>(
    row: &mut ToolbarRow,
    summary: &ElementToolbarSummary,
    open_color_picker: Option<ElementColorSlot>,
    open_sub: Option<ElementSubMenu>,
    palette: &Palette,
    panel_bg: Hsla,
    can_pick_attachments: bool,
    locale: Locale,
    window: &Window,
    cx: &mut Context<V>,
) {
    let btn_size = row.btn_size;
    let show_tooltips = open_sub.is_none() && open_color_picker.is_none();
    if summary.has_frame_actions || summary.has_group_actions {
        let frame = summary.has_frame_actions;
        append_frame_or_group_actions(row, frame, show_tooltips, palette, locale, window, cx);
    } else if summary.can_ungroup_frames {
        row.push(
            btn_size,
            icon_action_btn(
                "el-tb-ungroup",
                ui::snap_id!("chrome.edgeless_element_toolbar.ungroup"),
                Key::EditorElementToolbarUngroup.t(locale),
                ui_tokens::icons::UNGROUP.name,
                btn_size,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::Ungroup,
                cx,
            ),
        );
    }

    if let Some(mm) = &summary.mindmap {
        row.submenu(
            ElementSubMenu::MindmapStyle,
            btn_size,
            icon_action_btn(
                "el-tb-mm-style",
                ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_style"),
                Key::EditorElementToolbarStyle.t(locale),
                ui_tokens::icons::STYLE.name,
                btn_size,
                open_sub == Some(ElementSubMenu::MindmapStyle),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MindmapStyle),
                cx,
            ),
        );
        if mm.is_root {
            let layout_icon = match mm.layout_type {
                MindmapLayoutType::Left => IconPaint::from_def(&ui_tokens::icons::RIGHT_LAYOUT)
                    .rotated(std::f32::consts::PI),
                MindmapLayoutType::Balance => IconPaint::from_def(&ui_tokens::icons::RADIANT),
                MindmapLayoutType::Right => IconPaint::from_def(&ui_tokens::icons::RIGHT_LAYOUT),
            };
            let color = if open_sub == Some(ElementSubMenu::MindmapLayout) {
                palette.brand
            } else {
                palette.icon
            };
            row.submenu(
                ElementSubMenu::MindmapLayout,
                btn_size,
                custom_icon_btn(
                    "el-tb-mm-layout",
                    ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_layout"),
                    Key::EditorElementToolbarLayout.t(locale),
                    btn_size,
                    btn_size,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MindmapLayout),
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| layout_icon.paint(bounds, color, window, cx),
                    )
                    .w(px(ICON_SIZE))
                    .h(px(ICON_SIZE)),
                    cx,
                ),
            );
        }
    }

    if let Some(sb) = &summary.surface_block {
        append_media_toolbar_items(
            row,
            sb,
            can_pick_attachments,
            open_sub,
            show_tooltips,
            palette,
            locale,
            window,
            cx,
        );
    }

    if summary.has_shape_type {
        row.submenu(
            ElementSubMenu::ShapeType,
            btn_size,
            icon_action_btn(
                "el-tb-shape-type",
                ui::snap_id!("chrome.edgeless_element_toolbar.shape_type"),
                Key::EditorElementToolbarSwitchShape.t(locale),
                shape_preset_icon(summary.shape_preset),
                btn_size,
                open_sub == Some(ElementSubMenu::ShapeType),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ShapeType),
                cx,
            ),
        );
    }

    if summary.has_fill {
        let active = open_color_picker == Some(ElementColorSlot::Fill);
        let fill = summary.fill_color;
        let fill_transparent = is_transparent_color(&summary.fill_color_value);
        let dot_tokens = ColorDotTokens::new(palette, palette.theme);
        row.color(
            ElementColorSlot::Fill,
            btn_size,
            swatch_btn(
                "el-tb-fill",
                ui::snap_id!("chrome.edgeless_element_toolbar.fill"),
                Key::EditorElementToolbarFillColor.t(locale),
                btn_size,
                active,
                show_tooltips,
                palette,
                ElementColorSlot::Fill,
                move |bounds, window| {
                    paint_color_dot(bounds, 16.0, fill, fill_transparent, dot_tokens, window);
                },
                cx,
            ),
        );
    }

    let inline_width = summary.has_stroke_width && !summary.has_stroke_style;
    if inline_width {
        let (width, rail) = inline_line_width_rail(summary, palette, cx);
        row.push(width, rail);
    }

    if summary.has_stroke && !summary.has_shape_type && !summary.stroke_is_text {
        let active = open_color_picker == Some(ElementColorSlot::Stroke);
        let stroke = summary.stroke_color;
        let button = swatch_btn(
            "el-tb-stroke",
            ui::snap_id!("chrome.edgeless_element_toolbar.stroke"),
            Key::EditorElementToolbarBorderColor.t(locale),
            btn_size,
            active,
            show_tooltips,
            palette,
            ElementColorSlot::Stroke,
            move |bounds, window| {
                let inset = 3.0;
                let side = (f32::from(bounds.size.width) - 2.0 * inset).max(10.0);
                window.paint_quad(ui::quad(
                    Bounds::new(
                        point(bounds.origin.x + px(inset), bounds.origin.y + px(inset)),
                        size(px(side), px(side)),
                    ),
                    Corners::all(px(side * 0.5)),
                    panel_bg,
                    Edges::all(px(2.5)),
                    stroke,
                    BorderStyle::Solid,
                ));
            },
            cx,
        );
        row.color(ElementColorSlot::Stroke, btn_size, button);
    }

    // For connectors, stroke style and line width live inside the Stroke color picker popover
    // (matching BlockSuite `0.27.5` `connector/toolbar/config.ts` `<edgeless-line-styles-panel>`).
    if summary.has_stroke_style && !summary.has_connector_props && !summary.has_shape_type {
        row.push(
            btn_size,
            stroke_style_btn(
                summary.stroke_style,
                next_stroke_style(summary.stroke_style),
                btn_size,
                show_tooltips,
                palette,
                locale,
                cx,
            ),
        );
    }

    if summary.has_stroke_width
        && !inline_width
        && !summary.has_connector_props
        && !summary.has_shape_type
    {
        let label = format!("{}px", summary.stroke_width.round() as i32);
        let action = EdgelessElementAction::ToggleSubMenu(ElementSubMenu::LineWidth);
        let width = fit_text_btn_width(window, &label, &action, true, 44.0_f32.max(btn_size));
        row.submenu(
            ElementSubMenu::LineWidth,
            width,
            text_action_btn(
                window,
                None,
                "el-tb-stroke-width",
                ui::snap_id!("chrome.edgeless_element_toolbar.stroke_width"),
                label,
                width,
                btn_size,
                open_sub == Some(ElementSubMenu::LineWidth),
                true,
                show_tooltips,
                palette,
                action,
                cx,
            ),
        );
    }

    if summary.has_shape_type || summary.has_rough_style {
        row.submenu(
            ElementSubMenu::RoughStyle,
            btn_size,
            icon_action_btn(
                "el-tb-rough",
                ui::snap_id!("chrome.edgeless_element_toolbar.rough_style"),
                Key::EditorElementToolbarStyle.t(locale),
                rough_style_icon(summary.scribbled),
                btn_size,
                open_sub == Some(ElementSubMenu::RoughStyle),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::RoughStyle),
                cx,
            ),
        );
    }

    if summary.has_connector_props {
        row.submenu(
            ElementSubMenu::ConnectorCaps,
            btn_size,
            icon_action_btn(
                "el-tb-conn-start",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_caps"),
                Key::EditorElementToolbarStartPointStyle.t(locale),
                connector_endpoint_icon(summary.front_endpoint, true),
                btn_size,
                open_sub == Some(ElementSubMenu::ConnectorCaps),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorCaps),
                cx,
            ),
        );
        row.push(
            btn_size,
            icon_action_btn(
                "el-tb-conn-flip",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_flip"),
                Key::EditorElementToolbarFlipDirection.t(locale),
                ui_tokens::icons::FLIP_DIRECTION.name,
                btn_size,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::FlipConnectorDirection,
                cx,
            ),
        );
        row.submenu(
            ElementSubMenu::ConnectorEnd,
            btn_size,
            icon_action_btn(
                "el-tb-conn-end",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_end"),
                Key::EditorElementToolbarEndPointStyle.t(locale),
                connector_endpoint_icon(summary.rear_endpoint, false),
                btn_size,
                open_sub == Some(ElementSubMenu::ConnectorEnd),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorEnd),
                cx,
            ),
        );
        row.submenu(
            ElementSubMenu::ConnectorMode,
            btn_size,
            icon_action_btn(
                "el-tb-conn-mode",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_mode"),
                Key::EditorElementToolbarConnectorShape.t(locale),
                connector_mode_icon(summary.connector_mode),
                btn_size,
                open_sub == Some(ElementSubMenu::ConnectorMode),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorMode),
                cx,
            ),
        );
    }

    if summary.can_add_text {
        row.push(
            btn_size,
            icon_action_btn(
                "el-tb-add-text",
                ui::snap_id!("chrome.edgeless_element_toolbar.add_text"),
                Key::EditorElementToolbarAddText.t(locale),
                "AddTextIcon",
                btn_size,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::AddText,
                cx,
            ),
        );
    }

    if let Some(style) = &summary.typography {
        let font_w = 40.0_f32.max(btn_size);
        row.submenu(
            ElementSubMenu::FontFamily,
            font_w,
            text_action_btn(
                window,
                Some(style.family),
                "el-tb-font-family",
                ui::snap_id!("chrome.edgeless_element_toolbar.font_family"),
                "Aa",
                font_w,
                btn_size,
                open_sub == Some(ElementSubMenu::FontFamily),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontFamily),
                cx,
            ),
        );
    }
    if summary.has_text_color || summary.stroke_is_text {
        let (slot, color) = if summary.has_text_color {
            (ElementColorSlot::Text, summary.text_color)
        } else {
            (ElementColorSlot::Stroke, summary.stroke_color)
        };
        row.color(
            slot,
            btn_size,
            text_color_btn(
                slot,
                btn_size,
                open_color_picker == Some(slot),
                color,
                show_tooltips,
                palette,
                locale,
                cx,
            ),
        );
    }
    if let Some(style) = &summary.typography {
        let label = super::typography::weight_style_label(style.weight, style.italic, locale);
        let disabled = super::typography::is_font_weight_style_disabled(style);
        let action = EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontWeight);
        let width = fit_text_btn_width(window, &label, &action, true, 64.0_f32.max(btn_size));
        if disabled {
            row.push(
                width,
                ui::div()
                    .id("el-tb-font-style")
                    .flex_none()
                    .w(px(width))
                    .h(px(btn_size))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .text_size(px(crate::theme::TYPOGRAPHY.font_xs_px))
                    .font_weight(ui::FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .opacity(0.45)
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_element_toolbar.font_weight"),
                        Some(ui::snap_id!("chrome.edgeless_element_toolbar")),
                    )
                    .snapshot_text(label.clone())
                    .child(ui::div().min_w(px(0.0)).truncate().child(label))
                    .child(super::widgets::chevron_down_glyph(palette.icon)),
            );
        } else {
            row.submenu(
                ElementSubMenu::FontWeight,
                width,
                text_action_btn(
                    window,
                    None,
                    "el-tb-font-style",
                    ui::snap_id!("chrome.edgeless_element_toolbar.font_weight"),
                    label,
                    width,
                    btn_size,
                    open_sub == Some(ElementSubMenu::FontWeight),
                    true,
                    show_tooltips,
                    palette,
                    action,
                    cx,
                ),
            );
        }
    }

    if summary.has_font_size {
        let label = format!("{}", summary.font_size.round() as i32);
        let action = EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontSize);
        let width = fit_text_btn_width(window, &label, &action, true, 40.0_f32.max(btn_size));
        row.submenu(
            ElementSubMenu::FontSize,
            width,
            text_action_btn(
                window,
                None,
                "el-tb-font-size",
                ui::snap_id!("chrome.edgeless_element_toolbar.font_size"),
                label,
                width,
                btn_size,
                open_sub == Some(ElementSubMenu::FontSize),
                true,
                show_tooltips,
                palette,
                action,
                cx,
            ),
        );
    }

    if summary.has_text_align {
        row.submenu(
            ElementSubMenu::TextAlign,
            btn_size,
            align_action_btn(
                summary.text_align,
                btn_size,
                open_sub == Some(ElementSubMenu::TextAlign),
                show_tooltips,
                palette,
                locale,
                cx,
            ),
        );
    }

    if summary.has_note_shadow {
        let style_open = matches!(
            open_sub,
            Some(ElementSubMenu::NoteStyle | ElementSubMenu::NoteShadow)
        );
        row.submenu(
            ElementSubMenu::NoteStyle,
            btn_size,
            icon_action_btn(
                "el-tb-note-style",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_style"),
                Key::EditorElementToolbarStyle.t(locale),
                ui_tokens::icons::PALETTE.name,
                btn_size,
                style_open,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteStyle),
                cx,
            ),
        );

        let label = format!("{}%", (summary.note_scale * 100.0).round() as i32);
        let action = EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteScale);
        let width = fit_text_btn_width(window, &label, &action, true, 54.0_f32.max(btn_size));
        row.submenu(
            ElementSubMenu::NoteScale,
            width,
            text_action_btn(
                window,
                None,
                "el-tb-note-scale",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_scale"),
                label,
                width,
                btn_size,
                open_sub == Some(ElementSubMenu::NoteScale),
                true,
                show_tooltips,
                palette,
                action,
                cx,
            ),
        );
    }

    if summary.has_note_display {
        let label = if summary.note_in_page {
            Key::EditorElementToolbarDisplayedInPage.t(locale)
        } else {
            Key::EditorElementToolbarDisplayInPage.t(locale)
        };
        let width = fit_text_btn_width(
            window,
            &label,
            &EdgelessElementAction::ToggleNoteDisplayMode,
            false,
            133.0,
        );
        row.push(
            width,
            text_action_btn(
                window,
                None,
                "el-tb-note-display",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_display"),
                label,
                width,
                btn_size,
                summary.note_in_page,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleNoteDisplayMode,
                cx,
            ),
        );
    }
    if summary.has_note_shadow && !summary.note_is_page_root {
        let (label, icon) = if summary.note_auto_height {
            (
                Key::EditorElementToolbarCustomizedHeight,
                ui_tokens::icons::CUSTOMIZED_HEIGHT,
            )
        } else {
            (
                Key::EditorElementToolbarAutoHeight,
                ui_tokens::icons::AUTO_HEIGHT,
            )
        };
        row.push(
            btn_size,
            icon_action_btn(
                "el-tb-note-auto-height",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_style.auto_height"),
                label.t(locale),
                icon.name,
                btn_size,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleNoteAutoHeight,
                cx,
            ),
        );
    }
}
