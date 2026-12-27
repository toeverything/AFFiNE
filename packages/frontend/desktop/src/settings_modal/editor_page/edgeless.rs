//! Edgeless default property settings section (Note, Text, Frame, Pen, Mind Map, Shapes, Connector).

use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::edgeless::{
    EdgelessDefaults, NOTE_BACKGROUND_PALETTES,
    defaults::{
        BrushProps, ConnectorProps, EdgelessTextProps, FrameProps, LineWidth, MindmapProps,
        NoteProps, NoteShadow, StrokeStyle,
    },
};
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, ParentElement, Styled, WeakEntity, Window,
    div, px,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    DateFormatMenuState,
    edgeless_controls::{
        CardFocusAnchor, FRAME_FILL_PALETTES, STROKE_SHORT_PALETTES, TEXT_FONTS, font_style_opts,
        font_weight_opts, line_width_slider, radio_group, reset_button, setting_group,
        setting_row_line, text_align_opts,
    },
    edgeless_dropdown::{color_dropdown, dropdown_select, text_menu},
    edgeless_mindmap::build_mindmap_group,
    edgeless_preview::{frame_preview, note_preview, pen_preview, text_preview},
    edgeless_shapes::{build_connector_group, build_shapes_group},
    update_editor_setting,
};
use crate::{
    DesktopFlexExt, DesktopPalette,
    settings_modal::{
        MODAL_ID,
        controls::{FocusStops, control_row},
        template_picker::toggle_switch_snap,
    },
    state::EdgelessDefaultTheme,
    workbench::DesktopShellView,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn edgeless_section(
    shell: &Entity<DesktopShellView>,
    edgeless_default_theme: EdgelessDefaultTheme,
    edgeless_scroll_zoom: bool,
    defaults: &EdgelessDefaults,
    locale: Locale,
    mode: ThemeMode,
    stacked: bool,
    palette: DesktopPalette,
    menu: &Entity<DateFormatMenuState>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let weak = shell.downgrade();
    let baseline = EdgelessDefaults::default();
    let any_dirty = defaults.note != baseline.note
        || defaults.edgeless_text != baseline.edgeless_text
        || defaults.frame != baseline.frame
        || defaults.brush != baseline.brush
        || defaults.mindmap != baseline.mindmap
        || defaults.shape_rect != baseline.shape_rect
        || defaults.shape_ellipse != baseline.shape_ellipse
        || defaults.shape_diamond != baseline.shape_diamond
        || defaults.shape_triangle != baseline.shape_triangle
        || defaults.shape_rounded_rect != baseline.shape_rounded_rect
        || defaults.connector != baseline.connector;

    let note_anchor = CardFocusAnchor::default();
    let reset_all_shell = weak.clone();
    let reset_all_btn = reset_button(
        "eg-reset-all",
        ui::snap_id!("desktop.settings.editor.edgeless_defaults.reset_all"),
        Key::SettingsEdgelessResetAll.t(locale),
        any_dirty,
        note_anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_all_shell, app, |state| {
                let base = EdgelessDefaults::default();
                let d = &mut state.editor_settings.edgeless_defaults;
                d.note = NoteProps::default();
                d.edgeless_text = EdgelessTextProps::default();
                d.frame = FrameProps::default();
                d.brush = BrushProps::default();
                d.mindmap = MindmapProps::default();
                d.shape_rect = base.shape_rect;
                d.shape_ellipse = base.shape_ellipse;
                d.shape_diamond = base.shape_diamond;
                d.shape_triangle = base.shape_triangle;
                d.shape_rounded_rect = base.shape_rounded_rect;
                d.connector = ConnectorProps::default();
            });
        },
    );

    let general_theme_row = control_row(
        Key::SettingsEdgelessDefaultThemeTitle.t(locale),
        Key::SettingsEdgelessDefaultThemeDesc.t(locale),
        text_menu(
            "eg-default-theme",
            ui::snap_id!("desktop.settings.editor.edgeless_default_theme"),
            &[
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.specified"),
                    Key::SettingsEdgelessDefaultThemeSpecified.t(locale),
                    EdgelessDefaultTheme::Specified,
                ),
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.dark"),
                    Key::SettingsEdgelessDefaultThemeDark.t(locale),
                    EdgelessDefaultTheme::Dark,
                ),
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.light"),
                    Key::SettingsEdgelessDefaultThemeLight.t(locale),
                    EdgelessDefaultTheme::Light,
                ),
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.auto"),
                    Key::SettingsEdgelessDefaultThemeAuto.t(locale),
                    EdgelessDefaultTheme::Auto,
                ),
            ],
            edgeless_default_theme,
            false,
            mode,
            palette,
            menu,
            stops,
            window,
            app,
            {
                let theme_shell = weak.clone();
                move |next_theme, app| {
                    update_editor_setting(&theme_shell, app, |state| {
                        state.editor_settings.edgeless_default_theme = next_theme;
                    });
                }
            },
        ),
        stacked,
        palette,
    );
    let scroll_zoom_shell = weak.clone();
    let general_scroll_row = control_row(
        Key::SettingsEdgelessScrollZoomTitle.t(locale),
        Key::SettingsEdgelessScrollZoomDesc.t(locale),
        toggle_switch_snap(
            "eg-scroll-zoom",
            ui::snap_id!("desktop.settings.editor.edgeless_scroll_zoom"),
            edgeless_scroll_zoom,
            false,
            mode,
            stops,
            window,
            app,
            Rc::new(move |enabled, app| {
                update_editor_setting(&scroll_zoom_shell, app, |state| {
                    state.editor_settings.edgeless_scroll_zoom = enabled;
                });
            }),
        ),
        stacked,
        palette,
    );

    let note_group = build_note_group(
        &weak,
        defaults,
        &baseline,
        locale,
        mode,
        stacked,
        palette,
        menu,
        note_anchor,
        stops,
        window,
        app,
    );
    let text_group = build_text_group(
        &weak, defaults, &baseline, locale, mode, stacked, palette, menu, stops, window, app,
    );
    let frame_group = build_frame_group(
        &weak, defaults, &baseline, locale, mode, stacked, palette, menu, stops, window, app,
    );
    let pen_group = build_pen_group(
        &weak, defaults, &baseline, locale, mode, stacked, palette, menu, stops, window, app,
    );
    let mindmap_group = build_mindmap_group(
        &weak, defaults, &baseline, locale, mode, stacked, palette, menu, stops, window, app,
    );
    let shapes_group = build_shapes_group(
        &weak, defaults, &baseline, locale, mode, stacked, palette, menu, stops, window, app,
    );
    let connector_group = build_connector_group(
        &weak, defaults, &baseline, locale, mode, stacked, palette, menu, stops, window, app,
    );

    // A `SettingWrapper`: the page drops the bottom rule when it is the last group.
    div()
        .border_b_1()
        .border_color(palette.border)
        .pb(px(24.0))
        .child(
            div()
                .id("eg-defaults")
                .snapshot(
                    ui::snap_id!("desktop.settings.editor.edgeless_defaults"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .flex()
                .flex_col()
                .gap(px(24.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .min_h(px(24.0))
                        .child(
                            div()
                                .text_size(px(14.0))
                                .line_height(px(22.0))
                                .text_color(palette.text_secondary)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(Key::SettingsEdgelessSectionTitle.t(locale)),
                        )
                        .children(reset_all_btn),
                )
                .child(general_theme_row)
                .child(general_scroll_row)
                .child(note_group)
                .child(text_group)
                .child(frame_group)
                .child(pen_group)
                .child(mindmap_group)
                .child(shapes_group)
                .child(connector_group),
        )
}

#[allow(clippy::too_many_arguments)]
fn build_note_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    locale: Locale,
    mode: ThemeMode,
    stacked: bool,
    palette: DesktopPalette,
    menu: &Entity<DateFormatMenuState>,
    anchor: CardFocusAnchor,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let reset_shell = weak.clone();
    let reset_btn = reset_button(
        "eg-note-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_note.reset"),
        Key::SettingsEdgelessReset.t(locale),
        defaults.note != baseline.note,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                state.editor_settings.edgeless_defaults.note = NoteProps::default();
            });
        },
    );
    let corner_opts = [
        ("0", Key::SettingsEdgelessCornersNone, 0.0),
        ("8", Key::SettingsEdgelessCornersSmall, 8.0),
        ("16", Key::SettingsEdgelessCornersMedium, 16.0),
        ("24", Key::SettingsEdgelessCornersLarge, 24.0),
        ("32", Key::SettingsEdgelessCornersHuge, 32.0),
    ]
    .map(|(id, label, value)| (id, label.t(locale), value));
    let shadow_opts = [
        ("none", Key::SettingsEdgelessShadowsNone, NoteShadow::None),
        ("box", Key::SettingsEdgelessShadowsBox, NoteShadow::Box),
        (
            "sticker",
            Key::SettingsEdgelessShadowsSticker,
            NoteShadow::Sticker,
        ),
        (
            "paper",
            Key::SettingsEdgelessShadowsPaper,
            NoteShadow::Paper,
        ),
        (
            "float",
            Key::SettingsEdgelessShadowsFloat,
            NoteShadow::Float,
        ),
        ("film", Key::SettingsEdgelessShadowsFilm, NoteShadow::Film),
    ]
    .map(|(id, label, value)| (id, label.t(locale), value));
    let border_opts = [
        (
            "solid",
            Key::SettingsEdgelessBorderSolid,
            StrokeStyle::Solid,
        ),
        ("dash", Key::SettingsEdgelessBorderDash, StrokeStyle::Dash),
        ("none", Key::SettingsEdgelessBorderNone, StrokeStyle::None),
    ]
    .map(|(id, label, value)| (id, label.t(locale), value));
    let style = &defaults.note.edgeless.style;
    let rows = vec![
        setting_row_line(
            Key::SettingsEdgelessNoteBackground.t(locale),
            color_dropdown(
                "eg-note-bg",
                ui::snap_id!("desktop.settings.editor.edgeless_note.bg"),
                &NOTE_BACKGROUND_PALETTES,
                &defaults.note.background,
                false,
                mode,
                palette,
                weak,
                menu,
                Some(&anchor),
                stops,
                window,
                app,
                |d, c| d.note.background = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessNoteCorners.t(locale),
            dropdown_select(
                "eg-note-corners",
                ui::snap_id!("desktop.settings.editor.edgeless_note.corners"),
                &corner_opts,
                style.border_radius,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, radius| d.note.edgeless.style.border_radius = radius,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessNoteShadow.t(locale),
            dropdown_select(
                "eg-note-shadow",
                ui::snap_id!("desktop.settings.editor.edgeless_note.shadow"),
                &shadow_opts,
                style.shadow_type,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, shadow| d.note.edgeless.style.shadow_type = shadow,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessNoteBorder.t(locale),
            radio_group(
                "eg-note-border",
                ui::snap_id!("desktop.settings.editor.edgeless_note.border"),
                &border_opts,
                style.border_style,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, border| d.note.edgeless.style.border_style = border,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessNoteBorderThickness.t(locale),
            line_width_slider(
                "eg-note-border-size",
                ui::snap_id!("desktop.settings.editor.edgeless_note.border_size"),
                style.border_size,
                style.border_style == StrokeStyle::None,
                mode,
                palette,
                weak,
                stops,
                window,
                app,
                |d, width| d.note.edgeless.style.border_size = width,
            ),
            stacked,
            palette,
        ),
    ];
    let preview = note_preview(&defaults.note, locale, mode, palette);
    setting_group(
        Key::SettingsEdgelessNoteTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_note.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_text_group(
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
    let anchor = CardFocusAnchor::default();
    let reset_shell = weak.clone();
    let reset_btn = reset_button(
        "eg-text-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_text.reset"),
        Key::SettingsEdgelessReset.t(locale),
        defaults.edgeless_text != baseline.edgeless_text,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                state.editor_settings.edgeless_defaults.edgeless_text =
                    EdgelessTextProps::default();
            });
        },
    );
    let style_opts = font_style_opts(locale);
    let weight_opts = font_weight_opts(locale);
    let align_opts = text_align_opts(locale);
    let et = &defaults.edgeless_text;
    let rows = vec![
        setting_row_line(
            Key::SettingsEdgelessTextColor.t(locale),
            color_dropdown(
                "eg-text-color",
                ui::snap_id!("desktop.settings.editor.edgeless_text.color"),
                &STROKE_SHORT_PALETTES,
                &et.color,
                false,
                mode,
                palette,
                weak,
                menu,
                Some(&anchor),
                stops,
                window,
                app,
                |d, c| d.edgeless_text.color = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontFamily.t(locale),
            dropdown_select(
                "eg-text-font-family",
                ui::snap_id!("desktop.settings.editor.edgeless_text.font_family"),
                &TEXT_FONTS,
                et.font_family,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, family| d.edgeless_text.font_family = family,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontStyle.t(locale),
            dropdown_select(
                "eg-text-font-style",
                ui::snap_id!("desktop.settings.editor.edgeless_text.font_style"),
                &style_opts,
                et.font_style,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, style| d.edgeless_text.font_style = style,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextFontWeight.t(locale),
            dropdown_select(
                "eg-text-font-weight",
                ui::snap_id!("desktop.settings.editor.edgeless_text.font_weight"),
                &weight_opts,
                et.font_weight,
                mode,
                palette,
                weak,
                menu,
                None,
                stops,
                window,
                app,
                |d, weight| d.edgeless_text.font_weight = weight,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessTextAlignment.t(locale),
            radio_group(
                "eg-text-align",
                ui::snap_id!("desktop.settings.editor.edgeless_text.align"),
                &align_opts,
                et.text_align,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, align| d.edgeless_text.text_align = align,
            ),
            stacked,
            palette,
        ),
    ];
    let preview = text_preview(et, locale, mode, palette);
    setting_group(
        Key::SettingsEdgelessTextTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_text.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_frame_group(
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
    let anchor = CardFocusAnchor::default();
    let reset_shell = weak.clone();
    let reset_btn = reset_button(
        "eg-frame-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_frame.reset"),
        Key::SettingsEdgelessReset.t(locale),
        defaults.frame != baseline.frame,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                state.editor_settings.edgeless_defaults.frame = FrameProps::default();
            });
        },
    );
    let rows = vec![setting_row_line(
        Key::SettingsEdgelessFrameBackground.t(locale),
        color_dropdown(
            "eg-frame-bg",
            ui::snap_id!("desktop.settings.editor.edgeless_frame.bg"),
            &FRAME_FILL_PALETTES,
            &defaults.frame.background,
            false,
            mode,
            palette,
            weak,
            menu,
            Some(&anchor),
            stops,
            window,
            app,
            |d, c| d.frame.background = c,
        ),
        stacked,
        palette,
    )];
    let preview = frame_preview(&defaults.frame, locale, mode, palette);
    setting_group(
        Key::SettingsEdgelessFrameTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_frame.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_pen_group(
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
    let anchor = CardFocusAnchor::default();
    let reset_shell = weak.clone();
    let reset_btn = reset_button(
        "eg-pen-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_pen.reset"),
        Key::SettingsEdgelessReset.t(locale),
        defaults.brush != baseline.brush,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                state.editor_settings.edgeless_defaults.brush = BrushProps::default();
            });
        },
    );
    let rows = vec![
        setting_row_line(
            Key::SettingsEdgelessPenColor.t(locale),
            color_dropdown(
                "eg-pen-color",
                ui::snap_id!("desktop.settings.editor.edgeless_pen.color"),
                &STROKE_SHORT_PALETTES,
                &defaults.brush.color,
                false,
                mode,
                palette,
                weak,
                menu,
                Some(&anchor),
                stops,
                window,
                app,
                |d, c| d.brush.color = c,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            Key::SettingsEdgelessPenThickness.t(locale),
            line_width_slider(
                "eg-pen-width",
                ui::snap_id!("desktop.settings.editor.edgeless_pen.width"),
                defaults.brush.line_width.get(),
                false,
                mode,
                palette,
                weak,
                stops,
                window,
                app,
                |d, width| {
                    if let Ok(lw) = LineWidth::try_from(width) {
                        d.brush.line_width = lw;
                    }
                },
            ),
            stacked,
            palette,
        ),
    ];
    let preview = pen_preview(&defaults.brush, mode, palette);
    setting_group(
        Key::SettingsEdgelessPenTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_pen.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}
