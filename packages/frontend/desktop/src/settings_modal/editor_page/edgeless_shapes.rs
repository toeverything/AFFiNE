//! Shapes (5 presets) and Connector default property groups for the Edgeless settings section.

use affine_i18n::Key;
use blocksuite_editor::edgeless::{
    EdgelessColor, EdgelessDefaults, ShapePreset,
    defaults::{ConnectorProps, LineWidth, PointStyle, ShapeStyle, StrokeStyle},
    is_transparent_color,
};
use blocksuite_playground_doc::read::ConnectorMode;
use ui::{App, Div, Entity, WeakEntity, Window};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    DateFormatMenuState,
    edgeless_controls::{
        CardFocusAnchor, SHAPE_FILL_PALETTES, SHAPE_FONT_SIZES, SHAPE_TEXT_SHORT_PALETTES,
        STROKE_SHORT_PALETTES, TEXT_FONTS, font_style_opts, font_weight_opts, line_width_slider,
        radio_group, reset_button, setting_group, setting_row_line, shape_tabs_radio_group,
        text_align_opts,
    },
    edgeless_dropdown::{color_dropdown, dropdown_select},
    edgeless_preview::{connector_preview, shape_preview},
    update_editor_setting,
};
use crate::{DesktopPalette, settings_modal::controls::FocusStops, workbench::DesktopShellView};

fn active_shape_state(window: &mut Window, app: &mut App) -> Entity<ShapePreset> {
    window.use_keyed_state("eg-shape-active", app, |_, _| ShapePreset::Rect)
}

#[allow(clippy::too_many_arguments)]
fn shape_preset_tabs(
    active: ShapePreset,
    state: &Entity<ShapePreset>,
    locale: Locale,
    mode: ThemeMode,
    palette: DesktopPalette,
    anchor: &CardFocusAnchor,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let presets = [
        (
            "rect",
            Key::SettingsEdgelessShapeNamesSquare.t(locale),
            ShapePreset::Rect,
        ),
        (
            "ellipse",
            Key::SettingsEdgelessShapeNamesEllipse.t(locale),
            ShapePreset::Ellipse,
        ),
        (
            "diamond",
            Key::SettingsEdgelessShapeNamesDiamond.t(locale),
            ShapePreset::Diamond,
        ),
        (
            "triangle",
            Key::SettingsEdgelessShapeNamesTriangle.t(locale),
            ShapePreset::Triangle,
        ),
        (
            "rounded_rect",
            Key::SettingsEdgelessShapeNamesRoundedRectangle.t(locale),
            ShapePreset::RoundedRect,
        ),
    ];
    let state = state.clone();
    shape_tabs_radio_group(
        "eg-shape-tab",
        ui::snap_id!("desktop.settings.editor.edgeless_shape.tab"),
        &presets,
        active,
        mode,
        palette,
        Some(anchor),
        stops,
        window,
        app,
        move |preset, app| {
            state.update(app, |cur, cx| {
                if *cur != preset {
                    *cur = preset;
                    cx.notify();
                }
            });
        },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_shapes_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    locale: Locale,
    mode: ThemeMode,
    stacked: bool,
    palette: DesktopPalette,
    menu: &Entity<DateFormatMenuState>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let active_entity = active_shape_state(window, app);
    let active = *active_entity.read(app);
    let shape = defaults.shape(active);
    let base_shape = baseline.shape(active);
    let anchor = CardFocusAnchor::default();
    let reset_shell = weak.clone();
    let reset_btn = reset_button(
        "eg-shape-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_shape.reset"),
        Key::SettingsEdgelessReset.t(locale),
        shape != base_shape,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                let default_shape = EdgelessDefaults::default().shape(active).clone();
                *state.editor_settings.edgeless_defaults.shape_mut(active) = default_shape;
            });
        },
    );

    let shape_style_opts = [
        (
            "general",
            Key::SettingsEdgelessStyleGeneral.t(locale),
            ShapeStyle::General,
        ),
        (
            "scribbled",
            Key::SettingsEdgelessStyleScribbled.t(locale),
            ShapeStyle::Scribbled,
        ),
    ];
    let border_style_opts = [
        (
            "solid",
            Key::SettingsEdgelessBorderSolid.t(locale),
            StrokeStyle::Solid,
        ),
        (
            "dash",
            Key::SettingsEdgelessBorderDash.t(locale),
            StrokeStyle::Dash,
        ),
        (
            "none",
            Key::SettingsEdgelessBorderNone.t(locale),
            StrokeStyle::None,
        ),
    ];
    let font_style_opts = font_style_opts(locale);
    let weight_opts = font_weight_opts(locale);
    let align_opts = text_align_opts(locale);
    let current_fill = if shape.filled {
        shape.fill_color.clone()
    } else {
        EdgelessColor::single("transparent")
    };

    let tabs = shape_preset_tabs(
        active,
        &active_entity,
        locale,
        mode,
        palette,
        &anchor,
        stops,
        window,
        app,
    );
    let rows = vec![
        tabs,
        setting_row_line(
            Key::SettingsEdgelessShapeStyle.t(locale),
            radio_group(
                "eg-shape-style",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.style"),
                &shape_style_opts,
                shape.shape_style,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                move |d, v| d.shape_mut(active).shape_style = v,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeFillColor.t(locale),
            color_dropdown(
                "eg-shape-fill",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.fill"),
                &SHAPE_FILL_PALETTES,
                &current_fill,
                false,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, c| {
                    let s = d.shape_mut(active);
                    s.filled = !is_transparent_color(&c.to_color_value());
                    s.fill_color = c;
                },
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeBorderColor.t(locale),
            color_dropdown(
                "eg-shape-stroke",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.stroke"),
                &STROKE_SHORT_PALETTES,
                &shape.stroke_color,
                false,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, c| d.shape_mut(active).stroke_color = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeBorderStyle.t(locale),
            radio_group(
                "eg-shape-border-style",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.border_style"),
                &border_style_opts,
                shape.stroke_style,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                move |d, s| d.shape_mut(active).stroke_style = s,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeBorderThickness.t(locale),
            line_width_slider(
                "eg-shape-border-width",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.border_width"),
                shape.stroke_width,
                shape.stroke_style == StrokeStyle::None,
                mode,
                palette,
                weak,
                stops,
                window,
                app,
                move |d, w| d.shape_mut(active).stroke_width = w,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeTextColor.t(locale),
            color_dropdown(
                "eg-shape-text-color",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.text_color"),
                &SHAPE_TEXT_SHORT_PALETTES,
                &shape.color,
                true,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, c| d.shape_mut(active).color = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontFamily.t(locale),
            dropdown_select(
                "eg-shape-font-family",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.font_family"),
                &TEXT_FONTS,
                shape.font_family,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, f| d.shape_mut(active).font_family = f,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeFontSize.t(locale),
            dropdown_select(
                "eg-shape-font-size",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.font_size"),
                &SHAPE_FONT_SIZES,
                shape.font_size,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, s| d.shape_mut(active).font_size = s,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontStyle.t(locale),
            dropdown_select(
                "eg-shape-font-style",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.font_style"),
                &font_style_opts,
                shape.font_style,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, s| d.shape_mut(active).font_style = s,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontWeight.t(locale),
            dropdown_select(
                "eg-shape-font-weight",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.font_weight"),
                &weight_opts,
                shape.font_weight,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                move |d, w| d.shape_mut(active).font_weight = w,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextAlignment.t(locale),
            radio_group(
                "eg-shape-align",
                ui::snap_id!("desktop.settings.editor.edgeless_shape.align"),
                &align_opts,
                shape.text_align,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                move |d, a| d.shape_mut(active).text_align = a,
            ),
            stacked,
            palette,
        ),
    ];
    let preview = shape_preview(active, shape, mode, palette);
    setting_group(
        Key::SettingsEdgelessShapeTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_shape.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_connector_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    locale: Locale,
    mode: ThemeMode,
    stacked: bool,
    palette: DesktopPalette,
    menu: &Entity<DateFormatMenuState>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let conn = &defaults.connector;
    let anchor = CardFocusAnchor::default();
    let reset_shell = weak.clone();
    let reset_btn = reset_button(
        "eg-conn-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_connector.reset"),
        Key::SettingsEdgelessReset.t(locale),
        defaults.connector != baseline.connector,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                state.editor_settings.edgeless_defaults.connector = ConnectorProps::default();
            });
        },
    );

    let rough_opts = [
        (
            "general",
            Key::SettingsEdgelessStyleGeneral.t(locale),
            false,
        ),
        (
            "scribbled",
            Key::SettingsEdgelessStyleScribbled.t(locale),
            true,
        ),
    ];
    let mode_opts = [
        (
            "elbowed",
            Key::SettingsEdgelessConnectorElbowed.t(locale),
            ConnectorMode::Orthogonal,
        ),
        (
            "curve",
            Key::SettingsEdgelessConnectorCurve.t(locale),
            ConnectorMode::Curve,
        ),
        (
            "straight",
            Key::SettingsEdgelessConnectorStraight.t(locale),
            ConnectorMode::Straight,
        ),
    ];
    let border_opts = [
        (
            "solid",
            Key::SettingsEdgelessBorderSolid.t(locale),
            StrokeStyle::Solid,
        ),
        (
            "dash",
            Key::SettingsEdgelessBorderDash.t(locale),
            StrokeStyle::Dash,
        ),
    ];
    let endpoint_opts = [
        (
            "none",
            Key::SettingsEdgelessEndpointsNone.t(locale),
            PointStyle::None,
        ),
        (
            "arrow",
            Key::SettingsEdgelessEndpointsArrow.t(locale),
            PointStyle::Arrow,
        ),
        (
            "triangle",
            Key::SettingsEdgelessEndpointsTriangle.t(locale),
            PointStyle::Triangle,
        ),
        (
            "circle",
            Key::SettingsEdgelessEndpointsCircle.t(locale),
            PointStyle::Circle,
        ),
        (
            "diamond",
            Key::SettingsEdgelessEndpointsDiamond.t(locale),
            PointStyle::Diamond,
        ),
    ];
    let font_style_opts = font_style_opts(locale);
    let weight_opts = font_weight_opts(locale);
    let align_opts = text_align_opts(locale);

    let rows = vec![
        setting_row_line(
            Key::SettingsEdgelessConnectorColor.t(locale),
            color_dropdown(
                "eg-conn-color",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.color"),
                &STROKE_SHORT_PALETTES,
                &conn.stroke,
                false,
                mode,
                palette,
                weak,
                menu,
                Some(&anchor),
                stops,
                window,
                app,
                |d, c| d.connector.stroke = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeStyle.t(locale),
            radio_group(
                "eg-conn-style",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.style"),
                &rough_opts,
                conn.rough,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, r| d.connector.rough = r,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessConnectorShape.t(locale),
            radio_group(
                "eg-conn-mode",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.mode"),
                &mode_opts,
                conn.mode,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, m| d.connector.mode = m,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeBorderStyle.t(locale),
            radio_group(
                "eg-conn-stroke-style",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.stroke_style"),
                &border_opts,
                conn.stroke_style,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, s| d.connector.stroke_style = s,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeBorderThickness.t(locale),
            line_width_slider(
                "eg-conn-stroke-width",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.stroke_width"),
                conn.stroke_width.get(),
                false,
                mode,
                palette,
                weak,
                stops,
                window,
                app,
                |d, w| {
                    if let Ok(lw) = LineWidth::try_from(w) {
                        d.connector.stroke_width = lw;
                    }
                },
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessConnectorStartEndpoint.t(locale),
            dropdown_select(
                "eg-conn-front-ep",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.front_endpoint"),
                &endpoint_opts,
                conn.front_endpoint_style,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, p| d.connector.front_endpoint_style = p,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessConnectorEndEndpoint.t(locale),
            dropdown_select(
                "eg-conn-rear-ep",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.rear_endpoint"),
                &endpoint_opts,
                conn.rear_endpoint_style,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, p| d.connector.rear_endpoint_style = p,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeTextColor.t(locale),
            color_dropdown(
                "eg-conn-label-color",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.label_color"),
                &STROKE_SHORT_PALETTES,
                &conn.label_style.color,
                false,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, c| d.connector.label_style.color = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontFamily.t(locale),
            dropdown_select(
                "eg-conn-font-family",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.font_family"),
                &TEXT_FONTS,
                conn.label_style.font_family,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, f| d.connector.label_style.font_family = f,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessShapeFontSize.t(locale),
            dropdown_select(
                "eg-conn-font-size",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.font_size"),
                &SHAPE_FONT_SIZES,
                conn.label_style.font_size,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, s| d.connector.label_style.font_size = s,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontStyle.t(locale),
            dropdown_select(
                "eg-conn-font-style",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.font_style"),
                &font_style_opts,
                conn.label_style.font_style,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, s| d.connector.label_style.font_style = s,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontWeight.t(locale),
            dropdown_select(
                "eg-conn-font-weight",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.font_weight"),
                &weight_opts,
                conn.label_style.font_weight,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, w| d.connector.label_style.font_weight = w,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextAlignment.t(locale),
            radio_group(
                "eg-conn-align",
                ui::snap_id!("desktop.settings.editor.edgeless_connector.align"),
                &align_opts,
                conn.label_style.text_align,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, a| d.connector.label_style.text_align = a,
            ),
            stacked,
            palette,
        ),
    ];
    let preview = connector_preview(conn, locale, mode, palette);
    setting_group(
        Key::SettingsEdgelessConnectorTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_connector.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}
