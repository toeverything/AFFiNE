//! The Mind Map group of the Edgeless default property settings.

use affine_i18n::Key;
use blocksuite_editor::edgeless::{EdgelessDefaults, defaults::MindmapProps};
use blocksuite_playground_doc::read::{MindmapLayoutType, MindmapStyle};
use ui::{App, Div, Entity, WeakEntity, Window};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use super::{
    DateFormatMenuState,
    edgeless_controls::{
        CardFocusAnchor, radio_group, reset_button, setting_group, setting_row_line,
    },
    edgeless_dropdown::dropdown_select,
    edgeless_preview::mindmap_preview,
    update_editor_setting,
};
use crate::{DesktopPalette, settings_modal::controls::FocusStops, workbench::DesktopShellView};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_mindmap_group(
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
        "eg-mm-reset",
        ui::snap_id!("desktop.settings.editor.edgeless_mindmap.reset"),
        Key::SettingsEdgelessReset.t(locale),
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
        (
            "1",
            Key::SettingsEdgelessMindmapStylesStyle1,
            MindmapStyle::One,
        ),
        (
            "2",
            Key::SettingsEdgelessMindmapStylesStyle2,
            MindmapStyle::Two,
        ),
        (
            "3",
            Key::SettingsEdgelessMindmapStylesStyle3,
            MindmapStyle::Three,
        ),
        (
            "4",
            Key::SettingsEdgelessMindmapStylesStyle4,
            MindmapStyle::Four,
        ),
    ]
    .map(|(id, label, value)| (id, label.t(locale), value));
    let layout_opts = [
        (
            "left",
            Key::SettingsEdgelessLayoutLeft,
            MindmapLayoutType::Left,
        ),
        (
            "radial",
            Key::SettingsEdgelessLayoutRadial,
            MindmapLayoutType::Balance,
        ),
        (
            "right",
            Key::SettingsEdgelessLayoutRight,
            MindmapLayoutType::Right,
        ),
    ]
    .map(|(id, label, value)| (id, label.t(locale), value));
    let rows = vec![
        setting_row_line(
            Key::SettingsEdgelessMindmapStyle.t(locale),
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
            Key::SettingsEdgelessMindmapLayout.t(locale),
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
    setting_group(
        Key::SettingsEdgelessMindmapTitle.t(locale),
        ui::snap_id!("desktop.settings.editor.edgeless_mindmap.preview"),
        reset_btn,
        preview,
        rows,
        palette,
    )
}
