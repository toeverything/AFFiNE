//! `All Frames Settings` gear button and popover menu (`Fill Screen`, `Dark background`,
//! `Hide toolbar`) wired bidirectionally to `PlaygroundView::edgeless_presentation`.

use affine_i18n::Key;
use playground::PlaygroundView;
use ui::{
    App, Entity, FocusHandle, FontWeight, Global, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use crate::{
    DesktopFlexExt, DesktopPalette,
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds},
    sidebar::popover::{measure_trigger, menu_popover},
};

/// Persisted presentation settings controlled by the `All Frames Settings` menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(super) struct FramePresentationSettings {
    pub(super) fill_screen: bool,
    pub(super) black_background: bool,
    pub(super) hide_toolbar: bool,
}

impl Global for FramePresentationSettings {}

pub(super) struct FrameSettingsMenuState {
    open: bool,
    focus: FocusHandle,
    bounds: TriggerBounds,
}

pub(super) fn menu_state(window: &mut Window, app: &mut App) -> Entity<FrameSettingsMenuState> {
    window.use_keyed_state("desktop.inspector.frame.settings.state", app, |_, cx| {
        FrameSettingsMenuState {
            open: false,
            focus: cx.focus_handle(),
            bounds: TriggerBounds::default(),
        }
    })
}

pub(super) fn read_settings(
    editor: Option<&Entity<PlaygroundView>>,
    app: &App,
) -> FramePresentationSettings {
    if let Some(editor) = editor {
        let (fill_screen, black_background, hide_toolbar) =
            editor.read(app).presentation_settings();
        return FramePresentationSettings {
            fill_screen,
            black_background,
            hide_toolbar,
        };
    }
    if app.has_global::<FramePresentationSettings>() {
        *app.global::<FramePresentationSettings>()
    } else {
        FramePresentationSettings::default()
    }
}

pub(super) fn sync_to_editor(editor: &Entity<PlaygroundView>, app: &mut App) {
    if app.has_global::<FramePresentationSettings>() {
        let settings = *app.global::<FramePresentationSettings>();
        editor.update(app, |view, cx| {
            view.set_presentation_settings(
                settings.fill_screen,
                settings.black_background,
                settings.hide_toolbar,
                cx,
            );
        });
    }
}

pub(super) fn settings_gear_button(
    state: &Entity<FrameSettingsMenuState>,
    label: &'static str,
    palette: DesktopPalette,
    theme: ThemeMode,
    app: &App,
) -> impl IntoElement {
    let menu = state.read(app);
    let open = menu.open;
    let toggle = state.clone();
    let mut button = div()
        .id(("desktop.inspector.frame.settings", usize::from(open)))
        .snapshot(
            ui::snap_id!("desktop.inspector.frame.settings"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .snapshot_text(label)
        .relative()
        .child(measure_trigger(menu.bounds.clone()))
        .tab_stop(true)
        .cursor_pointer()
        .size(px(24.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(if open {
            palette.hover_color
        } else {
            ui::transparent_black()
        })
        .hover(move |s| s.bg(palette.hover_color))
        .child(
            svg()
                .data(icons::SETTINGS.svg.as_bytes())
                .size(px(18.0))
                .text_color(if open {
                    palette.text_primary
                } else {
                    palette.text_secondary
                }),
        )
        .on_click(move |_, window, app| {
            toggle.update(app, |s, cx| {
                s.open = !s.open;
                if s.open {
                    window.focus(&s.focus, cx);
                }
                cx.notify();
            });
        });
    if !open {
        button = crate::peek_view::anchored_tooltip(
            button,
            label,
            theme,
            ui::snap_id!("desktop.inspector.frame.settings.tooltip"),
            Some(ui::snap_id!("desktop.inspector")),
        );
    }
    button
}

pub(super) fn render_settings_popover(
    state: &Entity<FrameSettingsMenuState>,
    editor: Option<Entity<PlaygroundView>>,
    palette: DesktopPalette,
    theme: ThemeMode,
    language: &str,
    app: &App,
) -> Option<impl IntoElement + use<>> {
    let menu = state.read(app);
    if !menu.open {
        return None;
    }
    let locale = Locale::parse(language);
    let settings = read_settings(editor.as_ref(), app);
    let section_label = |label: &'static str| {
        div()
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
            .child(label)
    };
    let toggle_row = |id: &'static str,
                      snap: ui::SnapshotId,
                      label: &'static str,
                      checked: bool,
                      mutate: fn(&mut FramePresentationSettings)| {
        let state = state.clone();
        let editor = editor.clone();
        let track_bg = if checked {
            palette.accent
        } else {
            palette.border_strong
        };
        div()
            .id(id)
            .snapshot(snap, Some(ui::snap_id!("desktop.inspector")))
            .snapshot_text(label)
            .h(px(28.0))
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(move |s| s.bg(palette.hover_overlay))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(label),
            )
            .child(
                div()
                    .w(px(30.0))
                    .h(px(16.0))
                    .rounded(px(8.0))
                    .bg(track_bg)
                    .p(px(2.0))
                    .pl(px(if checked { 16.0 } else { 2.0 }))
                    .flex()
                    .items_center()
                    .child(div().size(px(12.0)).rounded(px(6.0)).bg(ui::white())),
            )
            .on_click(move |_, _, app| {
                let mut next = read_settings(editor.as_ref(), app);
                mutate(&mut next);
                *app.default_global::<FramePresentationSettings>() = next;
                if let Some(ed) = &editor {
                    ed.update(app, |view, cx| {
                        view.set_presentation_settings(
                            next.fill_screen,
                            next.black_background,
                            next.hide_toolbar,
                            cx,
                        );
                    });
                }
                state.update(app, |_, cx| cx.notify());
            })
    };

    let panel = div()
        .id("desktop.inspector.frame.settings_menu")
        .snapshot(
            ui::snap_id!("desktop.inspector.frame.settings_menu"),
            Some(ui::snap_id!("desktop.inspector")),
        )
        .w(px(220.0))
        .p(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(theme, "--affine-shadow-2"))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(section_label(Key::DocPageHeaderPreviewSettings.t(locale)))
        .child(toggle_row(
            "frame-setting-fill-screen",
            ui::snap_id!("desktop.inspector.frame.setting.fill_screen"),
            Key::ShellMenuFillScreen.t(locale),
            settings.fill_screen,
            |s| s.fill_screen = !s.fill_screen,
        ))
        .child(div().w_full().h(px(1.0)).my(px(4.0)).bg(palette.border))
        .child(section_label(Key::ShellMenuPlaybackSettings.t(locale)))
        .child(toggle_row(
            "frame-setting-black-bg",
            ui::snap_id!("desktop.inspector.frame.setting.black_background"),
            Key::ShellMenuDarkBackground.t(locale),
            settings.black_background,
            |s| s.black_background = !s.black_background,
        ))
        .child(toggle_row(
            "frame-setting-hide-toolbar",
            ui::snap_id!("desktop.inspector.frame.setting.hide_toolbar"),
            Key::ShellMenuHideToolbar.t(locale),
            settings.hide_toolbar,
            |s| s.hide_toolbar = !s.hide_toolbar,
        ));
    let state = state.clone();
    Some(menu_popover(
        menu.bounds.clone(),
        OverlayPlacement::End,
        panel,
        menu.focus.clone(),
        move |_, app| {
            state.update(app, |state, cx| {
                state.open = false;
                cx.notify();
            })
        },
    ))
}
