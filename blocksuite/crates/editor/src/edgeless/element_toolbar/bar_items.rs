//! Per-type button group builders for `chrome.edgeless_element_toolbar`.

use blocksuite_playground_doc::read::{ConnectorMode, StrokeStyle};
use ui::{BorderStyle, Bounds, Context, Corners, Edges, Hsla, point, prelude::*, px, size};

use crate::theme::Palette;

use super::{
    EdgelessElementAction, EdgelessElementToolbarHost, ElementColorSlot, ElementSubMenu,
    ElementToolbarSummary, ShapePreset, is_transparent_color,
    media_toolbar::append_media_toolbar_items,
    render::ToolbarRow,
    typography::font_trigger_widths,
    widgets::{
        BTN_SIZE, ColorDotTokens, ICON_SIZE, align_action_btn, custom_icon_btn, icon_action_btn,
        paint_color_dot, paint_group_action_icon, stroke_style_btn, swatch_btn, text_action_btn,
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
            "chrome.edgeless_element_toolbar.insert_page",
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
            "chrome.edgeless_element_toolbar.rename",
            "Rename",
            ui_tokens::icons::EDIT.name,
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::Rename,
            cx,
        ),
    );
    let icon_color = palette.icon;
    row.push(
        BTN_SIZE,
        custom_icon_btn(
            "el-tb-ungroup",
            "chrome.edgeless_element_toolbar.ungroup",
            "Ungroup",
            BTN_SIZE,
            show_tooltips,
            palette,
            EdgelessElementAction::Ungroup,
            ui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_group_action_icon(
                        &EdgelessElementAction::Ungroup,
                        bounds,
                        icon_color,
                        window,
                    );
                },
            )
            .w(px(ICON_SIZE))
            .h(px(ICON_SIZE)),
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
    compact: bool,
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
            62.0,
            text_action_btn(
                "el-tb-mm-style",
                "chrome.edgeless_element_toolbar.mindmap_style",
                format!("Style {}", mm.style as u8),
                62.0,
                open_sub == Some(ElementSubMenu::MindmapStyle),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MindmapStyle),
                cx,
            ),
        );
        row.submenu(
            ElementSubMenu::MindmapLayout,
            62.0,
            text_action_btn(
                "el-tb-mm-layout",
                "chrome.edgeless_element_toolbar.mindmap_layout",
                "Layout",
                62.0,
                open_sub == Some(ElementSubMenu::MindmapLayout),
                true,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::MindmapLayout),
                cx,
            ),
        );
        if mm.has_children {
            row.push(
                54.0,
                text_action_btn(
                    "el-tb-mm-fold",
                    "chrome.edgeless_element_toolbar.mindmap_collapse",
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
                "chrome.edgeless_element_toolbar.shape_type",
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
                "chrome.edgeless_element_toolbar.fill",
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

    if summary.has_stroke {
        let active = open_color_picker == Some(ElementColorSlot::Stroke);
        let stroke = summary.stroke_color;
        let button = if summary.stroke_is_text {
            text_color_btn(
                ElementColorSlot::Stroke,
                active,
                stroke,
                show_tooltips,
                palette,
                cx,
            )
        } else {
            swatch_btn(
                "el-tb-stroke",
                "chrome.edgeless_element_toolbar.stroke",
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
            )
        };
        row.color(ElementColorSlot::Stroke, BTN_SIZE, button);
    }

    // For connectors, stroke style and line width live inside the Stroke color picker popover
    // (matching BlockSuite `0.27.5` `connector/toolbar/config.ts` `<edgeless-line-styles-panel>`).
    if summary.has_stroke_style && !summary.has_connector_props {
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

    if summary.has_stroke_width && !summary.has_connector_props {
        row.submenu(
            ElementSubMenu::LineWidth,
            44.0,
            text_action_btn(
                "el-tb-stroke-width",
                "chrome.edgeless_element_toolbar.stroke_width",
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

    if summary.has_rough_style {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-rough",
                "chrome.edgeless_element_toolbar.rough_style",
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
            ElementSubMenu::ConnectorMode,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-conn-mode",
                "chrome.edgeless_element_toolbar.connector_mode",
                "Connector shape",
                connector_mode_icon(summary.connector_mode),
                open_sub == Some(ElementSubMenu::ConnectorMode),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorMode),
                cx,
            ),
        );

        row.submenu(
            ElementSubMenu::ConnectorCaps,
            BTN_SIZE,
            icon_action_btn(
                "el-tb-conn-caps",
                "chrome.edgeless_element_toolbar.connector_caps",
                "Endpoints",
                "EndPointArrowIcon",
                open_sub == Some(ElementSubMenu::ConnectorCaps),
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::ConnectorCaps),
                cx,
            ),
        );
    }

    if summary.can_add_text {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-add-text",
                "chrome.edgeless_element_toolbar.add_text",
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

    if summary.has_text_color {
        row.color(
            ElementColorSlot::Text,
            BTN_SIZE,
            text_color_btn(
                ElementColorSlot::Text,
                open_color_picker == Some(ElementColorSlot::Text),
                summary.text_color,
                show_tooltips,
                palette,
                cx,
            ),
        );
    }

    if let Some(style) = &summary.typography {
        let compact_typography = compact || summary.has_connector_props;
        let [family_width, weight_width] = font_trigger_widths(compact_typography);
        for (menu, id, label, tooltip, icon, width) in [
            (
                ElementSubMenu::FontFamily,
                "el-tb-font-family",
                style.family,
                "Font family",
                "TextIcon",
                family_width,
            ),
            (
                ElementSubMenu::FontWeight,
                "el-tb-font-weight",
                style.weight,
                "Font weight",
                "BoldIcon",
                weight_width,
            ),
        ] {
            let action = EdgelessElementAction::ToggleSubMenu(menu);
            let active = open_sub == Some(menu);
            row.submenu(
                menu,
                width,
                match (compact_typography, menu) {
                    (true, ElementSubMenu::FontFamily) => icon_action_btn(
                        id,
                        "chrome.edgeless_element_toolbar.font_family",
                        tooltip,
                        icon,
                        active,
                        show_tooltips,
                        palette,
                        action,
                        cx,
                    ),
                    (true, _) => icon_action_btn(
                        id,
                        "chrome.edgeless_element_toolbar.font_weight",
                        tooltip,
                        icon,
                        active,
                        show_tooltips,
                        palette,
                        action,
                        cx,
                    ),
                    (false, ElementSubMenu::FontFamily) => text_action_btn(
                        id,
                        "chrome.edgeless_element_toolbar.font_family",
                        label,
                        width,
                        active,
                        true,
                        show_tooltips,
                        palette,
                        action,
                        cx,
                    ),
                    (false, _) => text_action_btn(
                        id,
                        "chrome.edgeless_element_toolbar.font_weight",
                        label,
                        width,
                        active,
                        true,
                        show_tooltips,
                        palette,
                        action,
                        cx,
                    ),
                },
            );
        }
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-italic",
                "chrome.edgeless_element_toolbar.italic",
                "Italic",
                "ItalicIcon",
                style.italic,
                show_tooltips,
                palette,
                EdgelessElementAction::SetItalic(!style.italic),
                cx,
            ),
        );
    }

    if summary.has_font_size {
        let label = format!("{}px", summary.font_size.round() as i32);
        let width = font_size_button_width(&label);
        row.submenu(
            ElementSubMenu::FontSize,
            width,
            text_action_btn(
                "el-tb-font-size",
                "chrome.edgeless_element_toolbar.font_size",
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
            56.0,
            text_action_btn(
                "el-tb-note-style",
                "chrome.edgeless_element_toolbar.note_style",
                "Style",
                56.0,
                style_open,
                true,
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
                "chrome.edgeless_element_toolbar.note_scale",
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
            96.0,
            text_action_btn(
                "el-tb-note-display",
                "chrome.edgeless_element_toolbar.note_display",
                label,
                96.0,
                summary.note_in_page,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleNoteDisplayMode,
                cx,
            ),
        );
    }
}

fn font_size_button_width(label: &str) -> f32 {
    // `text_action_btn` reserves 8 px padding + 2 px gap + 10 px chevron (20 px chrome);
    // keep >= 56 px for `20px` and widen proportionally for `100px`+ so text never collides.
    (26.0 + label.chars().count() as f32 * 7.5).max(56.0).ceil()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_size_button_width_gives_clearance_for_two_and_three_digit_labels() {
        // `text_action_btn` consumes 20 px for horizontal padding, gap, and chevron.
        const CHROME_OVERHEAD: f32 = 20.0;
        for (size_px, min_text_slot) in [(8, 22.0), (20, 34.0), (100, 42.0), (1000, 48.0)] {
            let label = format!("{size_px}px");
            let width = font_size_button_width(&label);
            assert!(
                width - CHROME_OVERHEAD >= min_text_slot,
                "{label} width {width} leaves insufficient text slot {}",
                width - CHROME_OVERHEAD
            );
        }
        assert!(font_size_button_width("20px") >= 54.0);
        assert!(font_size_button_width("100px") > font_size_button_width("20px"));
    }
}
