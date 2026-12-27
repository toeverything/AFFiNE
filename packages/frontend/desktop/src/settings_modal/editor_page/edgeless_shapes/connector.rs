//! Connector default property group for the Edgeless settings section.

use affine_i18n::Key;
use blocksuite_editor::edgeless::{
    EdgelessDefaults,
    defaults::{ConnectorProps, LineWidth, PointStyle, StrokeStyle},
};
use blocksuite_playground_doc::read::ConnectorMode;
use ui::{App, Div, Entity, WeakEntity, Window};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    CardFocusAnchor, DateFormatMenuState, FocusStops, SHAPE_FONT_SIZES, STROKE_SHORT_PALETTES,
    TEXT_FONTS, color_dropdown, connector_preview, dropdown_select, font_style_opts,
    font_weight_opts, line_width_slider, radio_group, reset_button, setting_group,
    setting_row_line, text_align_opts, update_editor_setting,
};
use crate::{DesktopPalette, workbench::DesktopShellView};

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_connector_group(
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
