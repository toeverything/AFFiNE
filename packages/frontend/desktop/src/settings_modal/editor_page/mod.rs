//! General -> Editor settings page with persisted, genuinely consumed editor controls.

mod edgeless;
mod edgeless_controls;
pub(super) mod edgeless_dropdown;
mod edgeless_mindmap;
mod edgeless_mindmap_preview;
mod edgeless_preview;
mod edgeless_shapes;
#[cfg(test)]
mod edgeless_tests;

use std::rc::Rc;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use playground::EditorFontStyle::{Mono, Sans, Serif};
use ui::{
    App, Div, Entity, FontWeight, InteractiveElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point,
    prelude::FluentBuilder, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{
    MODAL_ID, SettingsModal,
    controls::{FocusStops, control_row, focus_stop, picker, section},
    new_doc_default_mode,
    template_picker::toggle_switch_snap,
};
use crate::{
    DesktopAppState, DesktopFlexExt, DesktopPalette, state::NewDocDateTitleFormat,
    workbench::DesktopShellView,
};

const DATE_FORMAT_TRIGGER_ID: &str = "settings-editor-date-format";

#[derive(Default)]
pub(super) struct DateFormatMenuState {
    pub(super) open: bool,
    /// The item that the keyboard marks while the menu is open.
    highlight: usize,
    trigger_bottom_left: Option<ui::Point<ui::Pixels>>,
    blur_subscription: Option<(ui::ElementId, ui::Subscription)>,
    /// Active Edgeless dropdown identifier (at most one open across the Editor page).
    pub(super) edgeless_open: Option<&'static str>,
    pub(super) edgeless_highlight: usize,
    pub(super) edgeless_blur: Option<(ui::ElementId, ui::Subscription)>,
}

/// What a key on the date format trigger does to the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuKey {
    /// Open the menu on the current format.
    Open,
    /// Mark another item.
    Highlight(usize),
    /// Select the marked item and close the menu.
    Select(usize),
    /// Close the menu without changing the selected format.
    Close,
}

/// The effect of `key` on a menu that is `open` with `highlight` marked, as the language menu
/// reads its keys.
fn date_format_menu_key(key: &str, open: bool, highlight: usize) -> Option<MenuKey> {
    let last = NewDocDateTitleFormat::ALL.len() - 1;
    match (open, key) {
        (false, "enter" | "space" | "down") => Some(MenuKey::Open),
        (true, "escape") => Some(MenuKey::Close),
        (true, "enter" | "space") => Some(MenuKey::Select(highlight.min(last))),
        (true, "down") => Some(MenuKey::Highlight((highlight + 1).min(last))),
        (true, "up") => Some(MenuKey::Highlight(highlight.saturating_sub(1))),
        (true, "home") => Some(MenuKey::Highlight(0)),
        (true, "end") => Some(MenuKey::Highlight(last)),
        _ => None,
    }
}

pub(super) fn date_format_menu_state(
    window: &mut Window,
    app: &mut App,
) -> Entity<DateFormatMenuState> {
    window.use_keyed_state("settings-editor-date-format-menu", app, |_, _| {
        DateFormatMenuState::default()
    })
}

pub(super) fn close_date_format_if_open(menu: &Entity<DateFormatMenuState>, app: &mut App) -> bool {
    let state = menu.read(app);
    if !state.open && state.edgeless_open.is_none() {
        return false;
    }
    menu.update(app, |state, cx| {
        state.open = false;
        state.edgeless_open = None;
        cx.notify();
    });
    true
}

pub(super) use super::controls::update_editor_setting;

fn date_format_label(format: NewDocDateTitleFormat, journal: &'static str) -> &'static str {
    match format {
        NewDocDateTitleFormat::DayMonthYear => "DD-MM-YYYY",
        NewDocDateTitleFormat::MonthDayYear => "MM-DD-YYYY",
        NewDocDateTitleFormat::YearMonthDay => "YYYY-MM-DD",
        NewDocDateTitleFormat::Journal => journal,
    }
}

fn date_format_selector(
    shell: &Entity<DesktopShellView>,
    current: NewDocDateTitleFormat,
    journal: &'static str,
    palette: DesktopPalette,
    mode: ThemeMode,
    menu: &Entity<DateFormatMenuState>,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> Div {
    let stop = focus_stop(DATE_FORMAT_TRIGGER_ID, stops, window, app);
    let focus_key = ui::ElementId::from(&stop.handle);
    if menu
        .read(app)
        .blur_subscription
        .as_ref()
        .is_none_or(|(key, _)| *key != focus_key)
    {
        let blur_menu = menu.clone();
        let sub = window.on_focus_out(&stop.handle, app, move |_, _, app| {
            close_date_format_if_open(&blur_menu, app);
        });
        menu.update(app, |state, _| {
            state.blur_subscription = Some((focus_key, sub));
        });
    }
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();
    let (mut open, highlight, trigger_bottom_left) = {
        let menu_state = menu.read(app);
        (
            menu_state.open,
            menu_state.highlight,
            menu_state.trigger_bottom_left,
        )
    };
    if open && !focused {
        menu.update(app, |state, _| {
            state.open = false;
        });
        open = false;
    }

    let current_index = NewDocDateTitleFormat::ALL
        .iter()
        .position(|format| *format == current)
        .unwrap_or(0);
    let toggle_menu = {
        let menu = menu.clone();
        move |app: &mut App| {
            menu.update(app, |state, cx| {
                state.open = !state.open;
                if state.open {
                    state.edgeless_open = None;
                }
                state.highlight = current_index;
                cx.notify();
            });
        }
    };
    let key_menu = menu.clone();
    let key_shell = shell.downgrade();
    let down_focus = stop.handle.clone();
    let click_focus = stop.handle.clone();
    let probe_menu = menu.clone();
    let trigger = div()
        .id(DATE_FORMAT_TRIGGER_ID)
        .snapshot(
            ui::snap_id!("desktop.settings.editor.date_format"),
            Some(MODAL_ID),
        )
        .snapshot_focused(focused)
        .snapshot_text(date_format_label(current, journal))
        .track_focus(&stop.handle)
        .h(px(32.0))
        .min_w(px(150.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if focused && keyboard {
            palette.accent
        } else {
            palette.border
        })
        .bg(palette.bg_surface)
        .text_size(px(13.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.hover_overlay))
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&down_focus, app);
        })
        .on_click(move |_, window, app| {
            window.focus(&click_focus, app);
            toggle_menu(app);
        })
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let state = key_menu.read(app);
            let Some(effect) =
                date_format_menu_key(event.keystroke.key.as_str(), state.open, state.highlight)
            else {
                return;
            };
            match effect {
                MenuKey::Open | MenuKey::Highlight(_) => key_menu.update(app, |state, cx| {
                    state.open = true;
                    state.edgeless_open = None;
                    state.highlight = match effect {
                        MenuKey::Highlight(index) => index,
                        _ => current_index,
                    };
                    cx.notify();
                }),
                MenuKey::Select(index) => {
                    let format = NewDocDateTitleFormat::ALL[index];
                    update_editor_setting(&key_shell, app, |state| {
                        state.editor_settings.new_doc_date_title_format = format;
                    });
                    close_date_format_if_open(&key_menu, app);
                }
                MenuKey::Close => {
                    close_date_format_if_open(&key_menu, app);
                }
            }
            window.prevent_default();
            app.stop_propagation();
        })
        .child(date_format_label(current, journal))
        .child(
            svg()
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(14.0))
                .text_color(palette.text_secondary),
        )
        .child(stop.probe())
        .child(
            ui::canvas(
                move |bounds, _, app| {
                    let pt = bounds.bottom_left();
                    if probe_menu.read(app).trigger_bottom_left != Some(pt) {
                        probe_menu.update(app, |state, _| state.trigger_bottom_left = Some(pt));
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );

    let mut wrapper = div().relative().child(trigger);
    if open {
        let origin = trigger_bottom_left.unwrap_or(point(px(0.0), px(36.0)));
        let close_backdrop = menu.clone();
        let tokens = crate::theme_tokens_for(mode);
        let bg = crate::rgba_to_hsla(tokens.background_overlay_panel);
        let weak_shell = shell.downgrade();
        let panel =
            div()
                .id("settings-editor-date-format-menu")
                .snapshot(
                    ui::snap_id!("desktop.settings.editor.date_format.menu"),
                    Some(MODAL_ID),
                )
                .occlude()
                .w(px(176.0))
                .p(px(6.0))
                .rounded(px(8.0))
                .bg(bg)
                .border_1()
                .border_color(palette.border)
                .shadow(crate::theme_shadow(mode, "--affine-menu-shadow"))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(NewDocDateTitleFormat::ALL.into_iter().enumerate().map(
                    |(index, format)| {
                        let selected = format == current;
                        let marked = index == highlight;
                        let label = date_format_label(format, journal);
                        let item_shell = weak_shell.clone();
                        let item_menu = menu.clone();
                        div()
                            .id(("editor-date-format-opt", index))
                            .snapshot(
                                ui::snap_id!(
                                    "desktop.settings.editor.date_format.{}",
                                    format.as_str()
                                ),
                                Some(MODAL_ID),
                            )
                            .snapshot_focused(marked)
                            .snapshot_text(label)
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .bg(if marked {
                                palette.hover_overlay
                            } else if selected {
                                palette.hover_color
                            } else {
                                ui::transparent_black()
                            })
                            .hover(move |s| s.bg(palette.hover_overlay))
                            .cursor_pointer()
                            .on_click(move |_, _, app| {
                                update_editor_setting(&item_shell, app, |state| {
                                    state.editor_settings.new_doc_date_title_format = format;
                                });
                                close_date_format_if_open(&item_menu, app);
                            })
                            .child(label)
                            .when(selected, |el| {
                                el.child(
                                    svg()
                                        .data(icons::DONE.svg.as_bytes())
                                        .size(px(14.0))
                                        .text_color(palette.accent),
                                )
                            })
                    },
                ));

        let menu_layer = deferred(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .id("settings-editor-date-format-backdrop")
                        .size_full()
                        .on_mouse_down(MouseButton::Left, move |_, _, app| {
                            close_date_format_if_open(&close_backdrop, app);
                        }),
                )
                .child(
                    anchored()
                        .position(point(origin.x, origin.y + px(4.0)))
                        .child(panel),
                ),
        )
        .priority(10);
        wrapper = wrapper.child(menu_layer);
    }
    wrapper
}

impl SettingsModal {
    pub(super) fn editor_sections(
        &self,
        locale: Locale,
        stacked: bool,
        stops: &mut FocusStops,
        window: &mut Window,
        app: &mut App,
    ) -> Vec<Div> {
        use DocMode::{Edgeless, Page as PageMode};

        #[cfg(not(any(target_family = "wasm", target_os = "ios", target_os = "android")))]
        window.use_keyed_state("settings-editor-serif-font", app, |_, cx| {
            playground::PlaygroundView::register_editor_serif(cx);
        });

        let palette = self.palette;
        let state = self.shell.read(app).state();
        let mode = state.theme;
        let default_mode =
            (!state.editor_settings.ask_new_doc_mode).then(|| new_doc_default_mode(state));
        let display_add_icon = state.editor_settings.display_add_icon;
        let font_style = state.editor_font.style;
        let font_size = state.editor_font.size();
        let full_width = state.full_width_layout();
        let auto_title_new_doc = state.editor_settings.auto_title_new_doc;
        let new_doc_date_title_format = state.editor_settings.new_doc_date_title_format;
        let code_block_line_numbers = state.editor_settings.code_block_line_numbers;
        let display_doc_info = state.editor_settings.display_doc_info;
        let display_bi_directional_link = state.editor_settings.display_bi_directional_link;
        let edgeless_default_theme = state.editor_settings.edgeless_default_theme;
        let edgeless_scroll_zoom = state.editor_settings.edgeless_scroll_zoom;
        let edgeless_defaults = state.editor_settings.edgeless_defaults.clone();
        let weak_shell = self.shell.downgrade();

        let menu = date_format_menu_state(window, app);
        let auto_title_menu = menu.clone();
        let mut general_rows = vec![
            control_row(
                Key::SettingsGeneralFontStyle.t(locale),
                Key::SettingsGeneralFontStyleDesc.t(locale),
                picker(
                    &self.shell,
                    palette,
                    [
                        (
                            "settings-font-sans",
                            ui::snap_id!("desktop.settings.font.sans"),
                            Key::SettingsRowFontSans.t(locale),
                            Sans,
                            Some(Sans.family()),
                        ),
                        (
                            "settings-font-serif",
                            ui::snap_id!("desktop.settings.font.serif"),
                            Key::SettingsRowFontSerif.t(locale),
                            Serif,
                            Some(Serif.family()),
                        ),
                        (
                            "settings-font-mono",
                            ui::snap_id!("desktop.settings.font.mono"),
                            Key::SettingsRowFontMono.t(locale),
                            Mono,
                            Some(Mono.family()),
                        ),
                    ],
                    font_style,
                    |state, style| state.editor_font.style = style,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ),
            control_row(
                Key::SettingsGeneralFontSize.t(locale),
                Key::SettingsGeneralFontSizeDesc.t(locale),
                super::font_size::slider(&self.shell, font_size, palette, stops, window, app),
                stacked,
                palette,
            ),
            control_row(
                Key::SettingsGeneralNewDocDefaultMode.t(locale),
                Key::SettingsGeneralNewDocDefaultModeDesc.t(locale),
                edgeless_dropdown::text_menu(
                    "settings-new-doc-mode",
                    ui::snap_id!("desktop.settings.mode.trigger"),
                    &[
                        (
                            ui::snap_id!("desktop.settings.mode.page"),
                            Key::SettingsGeneralModePage.t(locale),
                            Some(PageMode),
                        ),
                        (
                            ui::snap_id!("desktop.settings.mode.edgeless"),
                            Key::SettingsGeneralModeEdgeless.t(locale),
                            Some(Edgeless),
                        ),
                        (
                            ui::snap_id!("desktop.settings.mode.ask"),
                            Key::DesktopMenuAskNewDocMode.t(locale),
                            None,
                        ),
                    ],
                    default_mode,
                    false,
                    mode,
                    palette,
                    &menu,
                    stops,
                    window,
                    app,
                    {
                        let shell = weak_shell.clone();
                        move |value, app| {
                            let _ = shell.update(app, |view, cx| {
                                let before =
                                    (view.state.default_doc_mode, view.state.theme_preference);
                                view.state.default_doc_mode = value.unwrap_or(PageMode);
                                view.state.editor_settings.ask_new_doc_mode = value.is_none();
                                view.save_preferences(before);
                                crate::workbench::editor_prefs::save_editor_settings_to(
                                    view.state.prefs_path.as_deref(),
                                    &view.state.editor_settings,
                                );
                                cx.notify();
                            });
                        }
                    },
                ),
                stacked,
                palette,
            ),
            control_row(
                Key::SettingsRowAutoTitle.t(locale),
                Key::SettingsRowAutoTitleDesc.t(locale),
                {
                    let auto_title_shell = weak_shell.clone();
                    toggle_switch_snap(
                        "settings-editor-auto-title",
                        ui::snap_id!("desktop.settings.editor.auto_title_new_doc"),
                        auto_title_new_doc,
                        false,
                        palette,
                        stops,
                        window,
                        app,
                        Rc::new(move |enabled, app| {
                            update_editor_setting(&auto_title_shell, app, |state| {
                                state.editor_settings.auto_title_new_doc = enabled;
                            });
                            if !enabled {
                                close_date_format_if_open(&auto_title_menu, app);
                            }
                        }),
                    )
                },
                stacked,
                palette,
            ),
        ];

        if auto_title_new_doc {
            general_rows.push(control_row(
                Key::SettingsRowDateFormat.t(locale),
                Key::SettingsRowDateFormatDesc.t(locale),
                date_format_selector(
                    &self.shell,
                    new_doc_date_title_format,
                    Key::SettingsRowJournal.t(locale),
                    palette,
                    mode,
                    &menu,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ));
        } else if menu.read(app).open {
            menu.update(app, |state, _| {
                state.open = false;
            });
        }

        general_rows.push(control_row(
            Key::DesktopMenuDisplayAddIcon.t(locale),
            Key::DesktopMenuDisplayAddIconDesc.t(locale),
            {
                let shell = weak_shell.clone();
                toggle_switch_snap(
                    "settings-editor-display-add-icon",
                    ui::snap_id!("desktop.settings.editor.display_add_icon"),
                    display_add_icon,
                    false,
                    palette,
                    stops,
                    window,
                    app,
                    Rc::new(move |enabled, app| {
                        update_editor_setting(&shell, app, |state| {
                            state.editor_settings.display_add_icon = enabled;
                        })
                    }),
                )
            },
            stacked,
            palette,
        ));

        general_rows.push(control_row(
            Key::SettingsRowLineNumbers.t(locale),
            Key::SettingsRowLineNumbersDesc.t(locale),
            {
                let line_numbers_shell = weak_shell.clone();
                toggle_switch_snap(
                    "settings-editor-line-numbers",
                    ui::snap_id!("desktop.settings.editor.code_line_numbers"),
                    code_block_line_numbers,
                    false,
                    palette,
                    stops,
                    window,
                    app,
                    Rc::new(move |enabled, app| {
                        update_editor_setting(&line_numbers_shell, app, |state| {
                            state.editor_settings.code_block_line_numbers = enabled;
                        });
                    }),
                )
            },
            stacked,
            palette,
        ));

        let page_rows = vec![
            control_row(
                Key::SettingsGeneralDefaultPageWidth.t(locale),
                Key::SettingsGeneralDefaultPageWidthDesc.t(locale),
                picker(
                    &self.shell,
                    palette,
                    [
                        (
                            "settings-page-width-standard",
                            ui::snap_id!("desktop.settings.page_width.standard"),
                            Key::SettingsGeneralPageWidthStandard.t(locale),
                            false,
                            None,
                        ),
                        (
                            "settings-page-width-full",
                            ui::snap_id!("desktop.settings.page_width.full"),
                            Key::SettingsGeneralPageWidthFull.t(locale),
                            true,
                            None,
                        ),
                    ],
                    full_width,
                    DesktopAppState::set_full_width_layout,
                    stops,
                    window,
                    app,
                ),
                stacked,
                palette,
            ),
            control_row(
                Key::SettingsRowDocInfo.t(locale),
                Key::SettingsRowDocInfoDesc.t(locale),
                {
                    let doc_info_shell = weak_shell.clone();
                    toggle_switch_snap(
                        "settings-editor-doc-info",
                        ui::snap_id!("desktop.settings.editor.display_doc_info"),
                        display_doc_info,
                        false,
                        palette,
                        stops,
                        window,
                        app,
                        Rc::new(move |enabled, app| {
                            update_editor_setting(&doc_info_shell, app, |state| {
                                state.editor_settings.display_doc_info = enabled;
                            });
                        }),
                    )
                },
                stacked,
                palette,
            ),
            control_row(
                Key::SettingsRowBiLinks.t(locale),
                Key::SettingsRowBiLinksDesc.t(locale),
                {
                    let backlinks_shell = weak_shell;
                    toggle_switch_snap(
                        "settings-editor-bi-links",
                        ui::snap_id!("desktop.settings.editor.display_bi_directional_link"),
                        display_bi_directional_link,
                        false,
                        palette,
                        stops,
                        window,
                        app,
                        Rc::new(move |enabled, app| {
                            update_editor_setting(&backlinks_shell, app, |state| {
                                state.editor_settings.display_bi_directional_link = enabled;
                            });
                        }),
                    )
                },
                stacked,
                palette,
            ),
        ];

        let mut sections = vec![
            section(
                Some(Key::SettingsGeneralEditorGeneralSection.t(locale)),
                general_rows,
                palette,
            ),
            section(
                Some(Key::SettingsGeneralPageSection.t(locale)),
                page_rows,
                palette,
            ),
        ];
        sections.push(edgeless::edgeless_section(
            &self.shell,
            edgeless_default_theme,
            edgeless_scroll_zoom,
            &edgeless_defaults,
            locale,
            mode,
            stacked,
            palette,
            &menu,
            stops,
            window,
            app,
        ));
        sections
    }
}

#[cfg(test)]
mod tests {
    use super::{MenuKey, date_format_menu_key};

    #[test]
    fn date_format_menu_keys_open_move_and_select_like_the_language_menu() {
        let last = 3;
        for (key, open, highlight, effect) in [
            ("enter", false, 0, Some(MenuKey::Open)),
            ("space", false, 2, Some(MenuKey::Open)),
            ("down", false, 1, Some(MenuKey::Open)),
            ("escape", false, 0, None),
            ("escape", true, 1, Some(MenuKey::Close)),
            ("up", false, 1, None),
            ("down", true, 0, Some(MenuKey::Highlight(1))),
            ("down", true, last, Some(MenuKey::Highlight(last))),
            ("up", true, 2, Some(MenuKey::Highlight(1))),
            ("up", true, 0, Some(MenuKey::Highlight(0))),
            ("home", true, 2, Some(MenuKey::Highlight(0))),
            ("end", true, 0, Some(MenuKey::Highlight(last))),
            ("enter", true, 2, Some(MenuKey::Select(2))),
            ("space", true, 1, Some(MenuKey::Select(1))),
            ("a", true, 1, None),
        ] {
            assert_eq!(
                date_format_menu_key(key, open, highlight),
                effect,
                "{key} open={open} highlight={highlight}"
            );
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn hiding_date_format_closes_open_menu_and_does_not_swallow_escape() {
        use ui_tokens::ThemeMode;

        use crate::settings_modal::{Page, tests::Session};

        let session = Session::new(1280, 800, ThemeMode::Light);
        session.click(Page::Editor.id());
        session.click("desktop.settings.editor.auto_title_new_doc");
        session.click("desktop.settings.editor.date_format");
        session.shell(|_, window, _| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.editor.date_format.menu")
            );
        });

        // Moving focus off the date format selector closes the open menu immediately.
        assert!(session.press_key("shift-tab"));
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements["desktop.settings.editor.auto_title_new_doc"].focused);
            assert!(!elements.contains_key("desktop.settings.editor.date_format.menu"));
        });

        // Re-open the menu, hide the row via `auto_title_new_doc = false`, and verify `open` resets.
        session.click("desktop.settings.editor.date_format");
        session.shell(|view, window, cx| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.editor.date_format.menu")
            );
            view.state.editor_settings.auto_title_new_doc = false;
            cx.notify();
        });
        session.window.request_frame();
        session.shell(|view, window, cx| {
            let elements = &window.frame_snapshot().elements;
            assert!(!elements.contains_key("desktop.settings.editor.date_format"));
            assert!(!elements.contains_key("desktop.settings.editor.date_format.menu"));
            view.state.editor_settings.auto_title_new_doc = true;
            cx.notify();
        });
        session.window.request_frame();
        session.shell(|_, window, _| {
            let elements = &window.frame_snapshot().elements;
            assert!(elements.contains_key("desktop.settings.editor.date_format"));
            assert!(!elements.contains_key("desktop.settings.editor.date_format.menu"));
        });

        // Re-open, hide again, and verify the first Escape dismisses the modal rather than being swallowed.
        session.click("desktop.settings.editor.date_format");
        session.shell(|view, window, cx| {
            assert!(
                window
                    .frame_snapshot()
                    .elements
                    .contains_key("desktop.settings.editor.date_format.menu")
            );
            view.state.editor_settings.auto_title_new_doc = false;
            cx.notify();
        });
        session.window.request_frame();
        assert!(session.press_key("escape"));
        session.shell(|view, _, _| {
            assert!(view.state.modal.is_none());
        });
    }
}
