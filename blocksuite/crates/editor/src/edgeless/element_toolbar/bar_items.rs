//! Per-type button group builders for `chrome.edgeless_element_toolbar`.

use blocksuite_playground_doc::read::{ConnectorMode, StrokeStyle};
use ui::{BorderStyle, Bounds, Context, Corners, Edges, Hsla, point, prelude::*, px, size};

use crate::theme::Palette;

use super::{
    EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot, ElementSubMenu,
    ElementToolbarSummary, ShapePreset,
    align_and_pickers::inline_line_width_rail,
    connector_endpoint_icon, is_transparent_color,
    media_toolbar::append_media_toolbar_items,
    render::ToolbarRow,
    widgets::{
        BTN_SIZE, ColorDotTokens, align_action_btn, icon_action_btn, paint_color_dot,
        stroke_style_btn, swatch_btn, text_action_btn, text_color_btn,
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
        ShapePreset::Ellipse => "ShapeIcon",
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
    row.push(
        114.0,
        text_action_btn(
            insert_id,
            ui::snap_id!("chrome.edgeless_element_toolbar.insert_page"),
            "Insert into Page",
            114.0,
            false,
            false,
            show_tooltips,
            palette,
            insert_action,
            cx,
        ),
    );
    row.push(
        BTN_SIZE,
        icon_action_btn(
            "el-tb-rename",
            ui::snap_id!("chrome.edgeless_element_toolbar.rename"),
            "Rename",
            ui_tokens::icons::EDIT.name,
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::Rename,
            cx,
        ),
    );
    row.push(
        BTN_SIZE,
        icon_action_btn(
            "el-tb-ungroup",
            ui::snap_id!("chrome.edgeless_element_toolbar.ungroup"),
            "Ungroup",
            ui_tokens::icons::UNGROUP.name,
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
    cx: &mut Context<V>,
) {
    let show_tooltips = open_sub.is_none() && open_color_picker.is_none();
    if summary.has_frame_actions || summary.has_group_actions {
        append_frame_or_group_actions(row, summary.has_frame_actions, show_tooltips, palette, cx);
    }

    if let Some(mm) = &summary.mindmap {
        row.submenu(
            ElementSubMenu::MindmapStyle,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-mm-style",
                ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_style"),
                "Style",
                ui_tokens::icons::PALETTE.name,
                open_sub == Some(ElementSubMenu::MindmapStyle),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MindmapStyle),
                cx,
            ),
        );
        if mm.is_root {
            row.submenu(
                ElementSubMenu::MindmapLayout,
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-mm-layout",
                    ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_layout"),
                    "Layout",
                    ui_tokens::icons::MINDMAP.name,
                    open_sub == Some(ElementSubMenu::MindmapLayout),
                    show_tooltips,
                    palette,
                    EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MindmapLayout),
                    cx,
                ),
            );
        }
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-mm-child",
                ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_child"),
                "Add child",
                ui_tokens::icons::PLUS.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::AddMindmapChild,
                cx,
            ),
        );
        if !mm.is_root {
            row.push(
                BTN_SIZE,
                icon_action_btn(
                    "el-tb-mm-sibling",
                    ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_sibling"),
                    "Add sibling",
                    ui_tokens::icons::PLUS.name,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::AddMindmapSibling,
                    cx,
                ),
            );
        }
        if mm.has_children {
            row.push(
                54.0,
                text_action_btn(
                    "el-tb-mm-fold",
                    ui::snap_id!("chrome.edgeless_element_toolbar.mindmap_collapse"),
                    if mm.collapsed { "Expand" } else { "Fold" },
                    54.0,
                    mm.collapsed,
                    false,
                    show_tooltips,
                    palette,
                    EdgelessElementAction::ToggleMindmapCollapse,
                    cx,
                ),
            );
        }
    }

    if let Some(sb) = &summary.surface_block {
        append_media_toolbar_items(row, sb, open_sub, show_tooltips, palette, cx);
    }

    if summary.has_shape_type {
        row.submenu(
            ElementSubMenu::ShapeType,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-shape-type",
                ui::snap_id!("chrome.edgeless_element_toolbar.shape_type"),
                "Switch shape",
                shape_preset_icon(summary.shape_preset),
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
            BTN_SIZE,
            swatch_btn(
                "el-tb-fill",
                ui::snap_id!("chrome.edgeless_element_toolbar.fill"),
                "Fill color",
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
            "Border color",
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
        row.color(ElementColorSlot::Stroke, BTN_SIZE, button);
    }

    // For connectors, stroke style and line width live inside the Stroke color picker popover
    // (matching BlockSuite `0.27.5` `connector/toolbar/config.ts` `<edgeless-line-styles-panel>`).
    if summary.has_stroke_style && !summary.has_connector_props && !summary.has_shape_type {
        row.push(
            BTN_SIZE,
            stroke_style_btn(
                summary.stroke_style,
                next_stroke_style(summary.stroke_style),
                show_tooltips,
                palette,
                cx,
            ),
        );
    }

    if summary.has_stroke_width
        && !inline_width
        && !summary.has_connector_props
        && !summary.has_shape_type
    {
        row.submenu(
            ElementSubMenu::LineWidth,
            44.0,
            text_action_btn(
                "el-tb-stroke-width",
                ui::snap_id!("chrome.edgeless_element_toolbar.stroke_width"),
                format!("{}px", summary.stroke_width.round() as i32),
                44.0,
                open_sub == Some(ElementSubMenu::LineWidth),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::LineWidth),
                cx,
            ),
        );
    }

    if summary.has_shape_type {
        row.submenu(
            ElementSubMenu::RoughStyle,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-rough",
                ui::snap_id!("chrome.edgeless_element_toolbar.rough_style"),
                "Style",
                if summary.scribbled {
                    ui_tokens::icons::PEN.name
                } else {
                    ui_tokens::icons::SQUARE.name
                },
                open_sub == Some(ElementSubMenu::RoughStyle),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::RoughStyle),
                cx,
            ),
        );
    } else if summary.has_rough_style {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-rough",
                ui::snap_id!("chrome.edgeless_element_toolbar.rough_style"),
                if summary.scribbled {
                    "Scribbled"
                } else {
                    "General"
                },
                if summary.scribbled {
                    "PenIcon"
                } else {
                    "SquareIcon"
                },
                summary.scribbled,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleRoughStyle,
                cx,
            ),
        );
    }

    if summary.has_connector_props {
        row.submenu(
            ElementSubMenu::ConnectorCaps,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-conn-start",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_caps"),
                "Start point style",
                connector_endpoint_icon(summary.front_endpoint, true),
                open_sub == Some(ElementSubMenu::ConnectorCaps),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorCaps),
                cx,
            ),
        );
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-conn-flip",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_flip"),
                "Flip direction",
                ui_tokens::icons::FLIP_DIRECTION.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::FlipConnectorDirection,
                cx,
            ),
        );
        row.submenu(
            ElementSubMenu::ConnectorEnd,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-conn-end",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_end"),
                "End point style",
                connector_endpoint_icon(summary.rear_endpoint, false),
                open_sub == Some(ElementSubMenu::ConnectorEnd),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorEnd),
                cx,
            ),
        );
        row.submenu(
            ElementSubMenu::ConnectorMode,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-conn-mode",
                ui::snap_id!("chrome.edgeless_element_toolbar.connector_mode"),
                "Connector shape",
                connector_mode_icon(summary.connector_mode),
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
            BTN_SIZE,
            icon_action_btn(
                "el-tb-add-text",
                ui::snap_id!("chrome.edgeless_element_toolbar.add_text"),
                "Add text",
                "AddTextIcon",
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::AddText,
                cx,
            ),
        );
    }

    if let Some(style) = &summary.typography {
        row.submenu(
            ElementSubMenu::FontFamily,
            40.0,
            text_action_btn(
                "el-tb-font-family",
                ui::snap_id!("chrome.edgeless_element_toolbar.font_family"),
                "Aa",
                40.0,
                open_sub == Some(ElementSubMenu::FontFamily),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontFamily),
                cx,
            )
            .font_family(style.family),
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
            BTN_SIZE,
            text_color_btn(
                slot,
                open_color_picker == Some(slot),
                color,
                show_tooltips,
                palette,
                cx,
            ),
        );
    }
    if let Some(style) = &summary.typography {
        let label = if style.italic {
            format!("{} Italic", style.weight)
        } else {
            style.weight.into()
        };
        let width = (24.0 + label.chars().count() as f32 * 6.8).ceil().max(64.0);
        row.submenu(
            ElementSubMenu::FontWeight,
            width,
            text_action_btn(
                "el-tb-font-style",
                ui::snap_id!("chrome.edgeless_element_toolbar.font_weight"),
                label,
                width,
                open_sub == Some(ElementSubMenu::FontWeight),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontWeight),
                cx,
            ),
        );
    }

    if summary.has_font_size {
        let label = format!("{}", summary.font_size.round() as i32);
        let width = font_size_button_width(&label);
        row.submenu(
            ElementSubMenu::FontSize,
            width,
            text_action_btn(
                "el-tb-font-size",
                ui::snap_id!("chrome.edgeless_element_toolbar.font_size"),
                label,
                width,
                open_sub == Some(ElementSubMenu::FontSize),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::FontSize),
                cx,
            ),
        );
    }

    if summary.has_text_align {
        row.submenu(
            ElementSubMenu::TextAlign,
            BTN_SIZE,
            align_action_btn(
                summary.text_align,
                open_sub == Some(ElementSubMenu::TextAlign),
                show_tooltips,
                palette,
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
            BTN_SIZE,
            icon_action_btn(
                "el-tb-note-style",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_style"),
                "Style",
                ui_tokens::icons::PALETTE.name,
                style_open,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteStyle),
                cx,
            ),
        );

        row.submenu(
            ElementSubMenu::NoteScale,
            54.0,
            text_action_btn(
                "el-tb-note-scale",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_scale"),
                format!("{}%", (summary.note_scale * 100.0).round() as i32),
                54.0,
                open_sub == Some(ElementSubMenu::NoteScale),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteScale),
                cx,
            ),
        );
    }

    if summary.has_note_display {
        let label = if summary.note_in_page {
            "Displayed in Page"
        } else {
            "Display in Page"
        };
        row.push(
            133.0,
            text_action_btn(
                "el-tb-note-display",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_display"),
                label,
                133.0,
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
            ("Customized height", ui_tokens::icons::CUSTOMIZED_HEIGHT)
        } else {
            ("Auto height", ui_tokens::icons::AUTO_HEIGHT)
        };
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-note-auto-height",
                ui::snap_id!("chrome.edgeless_element_toolbar.note_style.auto_height"),
                label,
                icon.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleNoteAutoHeight,
                cx,
            ),
        );
    }
}

fn font_size_button_width(label: &str) -> f32 {
    (20.0 + label.chars().count() as f32 * 7.5).max(40.0).ceil()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_size_button_width_fits_numeric_labels_and_dropdown_chevron() {
        // `text_action_btn` consumes 20 px for horizontal padding, gap, and chevron.
        const CHROME_OVERHEAD: f32 = 20.0;
        for (size_px, min_text_slot) in [(8, 8.0), (20, 16.0), (100, 22.0), (1000, 30.0)] {
            let label = size_px.to_string();
            let width = font_size_button_width(&label);
            assert!(
                width - CHROME_OVERHEAD >= min_text_slot,
                "{label} width {width} leaves insufficient text slot {}",
                width - CHROME_OVERHEAD
            );
        }
        assert!(font_size_button_width("20") >= 40.0);
        assert!(font_size_button_width("100") > font_size_button_width("20"));
    }
}
