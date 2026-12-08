//! Edgeless default property settings section (Note, Text, Frame, Pen, Mind Map, Shapes, Connector).

use std::rc::Rc;

use blocksuite_editor::edgeless::{
    EdgelessDefaults, NOTE_BACKGROUND_PALETTES,
    defaults::{
        BrushProps, ConnectorProps, EdgelessTextProps, FrameProps, LineWidth, MindmapProps,
        NoteProps, NoteShadow, StrokeStyle,
    },
};
use blocksuite_playground_doc::read::{MindmapLayoutType, MindmapStyle};
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, ParentElement, Styled, WeakEntity, Window,
    div, px,
};
use ui_tokens::ThemeMode;

use super::{
    DateFormatMenuState,
    edgeless_controls::{
        CardFocusAnchor, FRAME_FILL_PALETTES, STROKE_SHORT_PALETTES, TEXT_FONTS, font_style_opts,
        font_weight_opts, line_width_slider, radio_group, reset_button, setting_group,
        setting_row_line, text_align_opts,
    },
    edgeless_dropdown::{color_dropdown, dropdown_select, text_menu},
    edgeless_i18n::EdgelessStrings,
    edgeless_preview::{frame_preview, mindmap_preview, note_preview, pen_preview, text_preview},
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
    t: &EdgelessStrings,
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
        t.reset_all,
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
        t.default_theme_title,
        t.default_theme_desc,
        text_menu(
            "eg-default-theme",
            ui::snap_id!("desktop.settings.editor.edgeless_default_theme"),
            &[
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.specified"),
                    t.default_theme_specified,
                    EdgelessDefaultTheme::Specified,
                ),
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.dark"),
                    t.default_theme_dark,
                    EdgelessDefaultTheme::Dark,
                ),
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.light"),
                    t.default_theme_light,
                    EdgelessDefaultTheme::Light,
                ),
                (
                    ui::snap_id!("desktop.settings.editor.edgeless_default_theme.auto"),
                    t.default_theme_auto,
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
        t.scroll_zoom_title,
        t.scroll_zoom_desc,
        toggle_switch_snap(
            "eg-scroll-zoom",
            ui::snap_id!("desktop.settings.editor.edgeless_scroll_zoom"),
            edgeless_scroll_zoom,
            false,
            palette,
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
        t,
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
        &weak, defaults, &baseline, t, mode, stacked, palette, menu, stops, window, app,
    );
    let frame_group = build_frame_group(
        &weak, defaults, &baseline, t, mode, stacked, palette, menu, stops, window, app,
    );
    let pen_group = build_pen_group(
        &weak, defaults, &baseline, t, mode, stacked, palette, menu, stops, window, app,
    );
    let mindmap_group = build_mindmap_group(
        &weak, defaults, &baseline, t, mode, stacked, palette, menu, stops, window, app,
    );
    let shapes_group = build_shapes_group(
        &weak, defaults, &baseline, t, mode, stacked, palette, menu, stops, window, app,
    );
    let connector_group = build_connector_group(
        &weak, defaults, &baseline, t, mode, stacked, palette, menu, stops, window, app,
    );

    div().child(
        div()
            .id("eg-defaults")
            .snapshot(
                ui::snap_id!("desktop.settings.editor.edgeless_defaults"),
                Some(MODAL_ID),
            )
            .flex()
            .flex_col()
            .gap(px(12.0))
            .border_t_1()
            .border_color(palette.border)
            .pt(px(20.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .line_height(px(22.0))
                            .text_color(palette.text_secondary)
                            .font_weight(FontWeight::MEDIUM)
                            .child(t.section_title),
                    )
                    .child(reset_all_btn),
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
    t: &EdgelessStrings,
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
        t.reset,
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
        ("0", t.corners[0], 0.0),
        ("8", t.corners[1], 8.0),
        ("16", t.corners[2], 16.0),
        ("24", t.corners[3], 24.0),
        ("32", t.corners[4], 32.0),
    ];
    let shadow_opts = [
        ("none", t.shadows[0], NoteShadow::None),
        ("box", t.shadows[1], NoteShadow::Box),
        ("sticker", t.shadows[2], NoteShadow::Sticker),
        ("paper", t.shadows[3], NoteShadow::Paper),
        ("float", t.shadows[4], NoteShadow::Float),
        ("film", t.shadows[5], NoteShadow::Film),
    ];
    let border_opts = [
        ("solid", t.border_solid, StrokeStyle::Solid),
        ("dash", t.border_dash, StrokeStyle::Dash),
        ("none", t.border_none, StrokeStyle::None),
    ];
    let style = &defaults.note.edgeless.style;
    let rows = vec![
        setting_row_line(
            t.note_background,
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
            t.note_corners,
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
            t.note_shadow,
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
            t.note_border,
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
            t.note_border_thickness,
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
    let preview = note_preview(&defaults.note, t, mode, palette);
    setting_group(t.note_title, reset_btn, preview, rows, true, palette)
}

#[allow(clippy::too_many_arguments)]
fn build_text_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    t: &EdgelessStrings,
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
        t.reset,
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
    let style_opts = font_style_opts(t);
    let weight_opts = font_weight_opts(t);
    let align_opts = text_align_opts(t);
    let et = &defaults.edgeless_text;
    let rows = vec![
        setting_row_line(
            t.text_color,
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
            t.text_font_family,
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
            t.text_font_style,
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
            t.text_font_weight,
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
            t.text_alignment,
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
    let preview = text_preview(et, t, mode, palette);
    setting_group(t.text_title, reset_btn, preview, rows, false, palette)
}

#[allow(clippy::too_many_arguments)]
fn build_frame_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    t: &EdgelessStrings,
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
        t.reset,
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
        t.frame_background,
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
    let preview = frame_preview(&defaults.frame, t, mode, palette);
    setting_group(t.frame_title, reset_btn, preview, rows, false, palette)
}

#[allow(clippy::too_many_arguments)]
fn build_pen_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    t: &EdgelessStrings,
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
        t.reset,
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
            t.pen_color,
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
            t.pen_thickness,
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
    setting_group(t.pen_title, reset_btn, preview, rows, false, palette)
}

#[allow(clippy::too_many_arguments)]
fn build_mindmap_group(
    weak: &WeakEntity<DesktopShellView>,
    defaults: &EdgelessDefaults,
    baseline: &EdgelessDefaults,
    t: &EdgelessStrings,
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
        "eg-mm-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_mindmap.reset"),
        t.reset,
        defaults.mindmap != baseline.mindmap,
        anchor.clone(),
        palette,
        stops,
        window,
        app,
        move |app| {
            update_editor_setting(&reset_shell, app, |state| {
                state.editor_settings.edgeless_defaults.mindmap = MindmapProps::default();
            });
        },
    );
    let style_opts = [
        ("1", t.mindmap_styles[0], MindmapStyle::One),
        ("2", t.mindmap_styles[1], MindmapStyle::Two),
        ("3", t.mindmap_styles[2], MindmapStyle::Three),
        ("4", t.mindmap_styles[3], MindmapStyle::Four),
    ];
    let layout_opts = [
        ("left", t.layout_left, MindmapLayoutType::Left),
        ("radial", t.layout_radial, MindmapLayoutType::Balance),
        ("right", t.layout_right, MindmapLayoutType::Right),
    ];
    let rows = vec![
        setting_row_line(
            t.mindmap_style,
            dropdown_select(
                "eg-mm-style",
                ui::snap_id!("desktop.settings.editor.edgeless_mindmap.style"),
                &style_opts,
                defaults.mindmap.style,
                mode,
                palette,
                weak,
                menu,
                Some(&anchor),
                stops,
                window,
                app,
                |d, style| d.mindmap.style = style,
            ),
            stacked,
            palette,
        ),
        setting_row_line(
            t.mindmap_layout,
            radio_group(
                "eg-mm-layout",
                ui::snap_id!("desktop.settings.editor.edgeless_mindmap.layout"),
                &layout_opts,
                defaults.mindmap.layout_type,
                mode,
                palette,
                weak,
                None,
                stops,
                window,
                app,
                |d, layout| d.mindmap.layout_type = layout,
            ),
            stacked,
            palette,
        ),
    ];
    let preview = mindmap_preview(&defaults.mindmap, mode, palette);
    setting_group(t.mindmap_title, reset_btn, preview, rows, false, palette)
}
