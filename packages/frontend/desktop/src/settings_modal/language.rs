//! Interactive language selector for `Settings -> Appearance`.

use ui::{
    Anchor, App, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, point, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{
    MODAL_ID,
    controls::{FocusStops, ScrollRegion, focus_stop, scroll_area},
};
use crate::{DesktopFlexExt, DesktopPalette, DesktopShellView};

const TRIGGER_RUNTIME_ID: &str = "settings-lang-trigger";
const MENU_RUNTIME_ID: &str = "settings-lang-menu";
const STATE_RUNTIME_ID: &str = "settings-lang-state";
const SCROLL_RUNTIME_ID: &str = "settings-lang-scroll";
const SCROLL_STATE_RUNTIME_ID: &str = "settings-lang-scroll-state";
const ROW_HEIGHT: f32 = 28.0;
const ROW_GAP: f32 = 2.0;
const LIST_PADDING: f32 = 6.0;
const MENU_HEIGHT: f32 = 240.0;

#[derive(Clone, Debug, Default)]
pub(super) struct LanguageMenuState {
    pub(super) open: bool,
    highlight: usize,
}

impl LanguageMenuState {
    fn show(&mut self, code: &str, scroll: &ScrollRegion) {
        scroll.reset();
        self.open = true;
        self.reveal_highlight(language_index(code), scroll);
    }

    fn reveal_highlight(&mut self, index: usize, scroll: &ScrollRegion) {
        self.highlight = index;
        let top = index as f32 * (ROW_HEIGHT + ROW_GAP);
        scroll.reveal_on_layout(top, ROW_HEIGHT + 2.0 * LIST_PADDING);
    }
}

pub(super) fn menu_state(window: &mut Window, app: &mut App) -> Entity<LanguageMenuState> {
    window.use_keyed_state(STATE_RUNTIME_ID, app, |_, _| LanguageMenuState::default())
}

pub(super) fn supported_languages() -> &'static [Locale] {
    &Locale::ALL
}

/// Row of the language that `code` selects. A stored `zh-Hant` selects `zh-TW`.
fn language_index(code: &str) -> usize {
    let locale = Locale::parse(code);
    supported_languages()
        .iter()
        .position(|&lang| lang == locale)
        .unwrap_or(0)
}

fn select_language(
    shell: &ui::WeakEntity<DesktopShellView>,
    state: &Entity<LanguageMenuState>,
    code: &'static str,
    scroll: &ScrollRegion,
    window: &mut Window,
    app: &mut App,
) {
    let mut highlight = language_index(code);
    let _ = shell.update(app, |view, cx| {
        let saved = view.set_display_language(code, cx);
        view.sync_root_layout_direction(window);
        highlight = language_index(&saved);
    });
    scroll.reset();
    state.update(app, |menu, cx| {
        menu.highlight = highlight;
        menu.open = false;
        cx.notify();
    });
}

pub(super) fn selector(
    shell: &Entity<DesktopShellView>,
    palette: DesktopPalette,
    mode: ui_tokens::ThemeMode,
    stops: &mut FocusStops,
    window: &mut Window,
    app: &mut App,
) -> impl IntoElement + use<> {
    let menu_state = menu_state(window, app);
    let menu_scroll = ScrollRegion::use_state(SCROLL_STATE_RUNTIME_ID, window, app);
    let snapshot_state = menu_state.read(app).clone();
    let current = Locale::parse_exact(&shell.read(app).state().display_language);
    let current_code: &'static str = current.map_or("en", Locale::code);
    let stop = focus_stop(TRIGGER_RUNTIME_ID, stops, window, app);
    let current_label = current.map_or("English", Locale::original_name);
    let focused = stop.handle.is_focused(window);
    let keyboard = window.last_input_was_keyboard();

    let click_state = menu_state.clone();
    let click_scroll = menu_scroll.clone();
    let click_focus = stop.handle.clone();
    let click_code = current_code;
    let key_state = menu_state.clone();
    let key_scroll = menu_scroll.clone();
    let key_shell = shell.downgrade();
    let key_code = current_code;
    let key_stop = stop.clone();

    let languages = supported_languages();
    let lang_count = languages.len();
    let key_languages = languages;

    let mut wrapper = div().relative().w(px(250.0)).flex_shrink(0.0);
    wrapper.style().max_size.width = Some(ui::relative(1.0).into());

    let trigger = div()
        .id(TRIGGER_RUNTIME_ID)
        .snapshot(
            ui::snap_id!("desktop.settings.appearance.language"),
            Some(ui::snap_id!("{MODAL_ID}")),
        )
        .snapshot_focused(focused)
        .track_focus(&stop.handle)
        .relative()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .h(px(32.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .bg(palette.bg_elevated)
        .border_1()
        .border_color(if snapshot_state.open || (focused && keyboard) {
            palette.accent
        } else {
            palette.border
        })
        .hover(move |style| style.bg(palette.hover_overlay))
        .cursor_pointer()
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_primary)
        .on_mouse_down(MouseButton::Left, move |_, window, app| {
            window.focus(&click_focus, app);
        })
        .on_click(move |_, _, app| {
            click_state.update(app, |menu, cx| {
                if menu.open {
                    menu.open = false;
                    click_scroll.reset();
                } else {
                    menu.show(&click_code, &click_scroll);
                }
                cx.notify();
            });
        })
        .on_key_down(move |event, window, app| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let key = event.keystroke.key.as_str();
            let open = key_state.read(app).open;
            match (open, key) {
                (true, "enter" | "space") => {
                    key_stop.reveal(window);
                    let idx = key_state.read(app).highlight;
                    if let Some(lang) = key_languages.get(idx) {
                        select_language(
                            &key_shell,
                            &key_state,
                            lang.code(),
                            &key_scroll,
                            window,
                            app,
                        );
                    }
                }
                (false, "enter" | "space" | "down") => {
                    key_stop.reveal(window);
                    key_state.update(app, |menu, cx| {
                        menu.show(&key_code, &key_scroll);
                        cx.notify();
                    });
                }
                (true, key) => {
                    let current = key_state.read(app).highlight;
                    let last = lang_count.saturating_sub(1);
                    let next = match key {
                        "up" => current.checked_sub(1).unwrap_or(last),
                        "down" => (current + 1) % lang_count.max(1),
                        "home" => 0,
                        "end" => last,
                        _ => return,
                    };
                    key_state.update(app, |menu, cx| {
                        menu.reveal_highlight(next, &key_scroll);
                        cx.notify();
                    });
                }
                _ => return,
            }
            window.prevent_default();
            app.stop_propagation();
        })
        .child(stop.probe())
        .child(div().min_w_0().truncate().child(current_label))
        .child(
            svg()
                .data(icons::ARROW_DOWN_SMALL.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary),
        );

    wrapper = wrapper.child(trigger);
    if snapshot_state.open {
        let bounds = stop.bounds.get();
        let tokens = crate::theme_tokens_for(mode);
        let panel_bg = crate::rgba_to_hsla(tokens.background_overlay_panel);
        let (esc_menu, esc_scroll) = (menu_state.clone(), menu_scroll.clone());
        let close_out = menu_state.clone();
        let out_scroll = menu_scroll.clone();
        let trigger_bounds = stop.bounds.clone();

        let mut list = div()
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(ROW_GAP))
            .p(px(LIST_PADDING));
        for (idx, lang) in languages.iter().enumerate() {
            let selected = lang.code().eq_ignore_ascii_case(current_code);
            let highlighted = idx == snapshot_state.highlight;
            let pick_state = menu_state.clone();
            let pick_shell = shell.downgrade();
            let pick_scroll = menu_scroll.clone();
            let code = lang.code();
            list = list.child(
                div()
                    .id(("settings-lang-opt", idx))
                    .snapshot(
                        ui::snap_id!("desktop.settings.appearance.language.menu.{code}"),
                        None,
                    )
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .h(px(ROW_HEIGHT))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .flex_shrink(0.0)
                    .cursor_pointer()
                    .bg(if highlighted || selected {
                        palette.hover_color
                    } else {
                        ui::transparent_black()
                    })
                    .hover(move |style| style.bg(palette.hover_color))
                    .text_size(px(12.0))
                    .text_color(palette.text_primary)
                    .on_click(move |_, window, app| {
                        select_language(&pick_shell, &pick_state, code, &pick_scroll, window, app);
                    })
                    .child(div().min_w_0().truncate().child(lang.original_name()))
                    .children(selected.then(|| {
                        svg()
                            .data(icons::DONE.svg.as_bytes())
                            .size(px(14.0))
                            .flex_shrink(0.0)
                            .text_color(palette.accent)
                    })),
            );
        }

        let menu_box = div()
            .id(MENU_RUNTIME_ID)
            .snapshot(
                ui::snap_id!("desktop.settings.appearance.language.menu"),
                Some(ui::snap_id!("{MODAL_ID}")),
            )
            .occlude()
            .w(px(250.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .bg(panel_bg)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::theme_shadow(mode, "--affine-popover-shadow"))
            .on_mouse_down_out(move |event, _, app| {
                if !trigger_bounds.get().contains(&event.position) {
                    out_scroll.reset();
                    close_out.update(app, |menu, cx| {
                        if menu.open {
                            menu.open = false;
                            cx.notify();
                        }
                    });
                }
            })
            .child(scroll_area(SCROLL_RUNTIME_ID, &menu_scroll, list).h(px(MENU_HEIGHT)));

        wrapper = wrapper.child(
            deferred(ui_kit::dismiss_layer(
                "settings-language-menu-layer",
                anchored()
                    .attach(bounds, Anchor::BottomLeft)
                    .offset(point(px(0.0), px(4.0)))
                    .child(menu_box),
                move |_, app| {
                    esc_scroll.reset();
                    esc_menu.update(app, |menu, cx| {
                        menu.open = false;
                        cx.notify();
                    });
                },
            ))
            .priority(2),
        );
    }
    wrapper
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use affine_i18n::Key;

    use std::rc::Rc;

    use ui::{
        ApplicationHandle, Context, HeadlessPlatform, HeadlessWindow, Keystroke, WindowHandle,
    };
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{DesktopAppState, DesktopRoute, editor_host::tests::open_test_shell};

    const TRIGGER: &str = "desktop.settings.appearance.language";
    const MENU: &str = "desktop.settings.appearance.language.menu";

    struct Workbench {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        handle: WindowHandle<DesktopShellView>,
        window: HeadlessWindow,
    }

    impl Workbench {
        fn new(code: &str, theme: ThemeMode) -> Self {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.display_language = code.into();
            state.navigate_active_pane(DesktopRoute::Trash);
            let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
            let workbench = Self {
                platform,
                app,
                handle,
                window,
            };
            workbench.frame();
            workbench.click("desktop.sidebar.settings");
            workbench.click("desktop.settings.appearance");
            workbench
        }

        fn inspect<T>(
            &self,
            f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("workbench"))
        }

        fn frame(&self) {
            self.window.request_frame();
            self.platform.run_until_parked();
        }

        fn click(&self, id: &str) {
            let center = self.inspect(|_, window, _| {
                let b = window.frame_snapshot().elements[id].bounds;
                point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
            });
            self.window.simulate_click(center);
            self.frame();
        }

        fn key(&self, key: &'static str) {
            self.app.update(|cx| {
                ui::AnyWindowHandle::from(self.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(Keystroke::parse(key).expect("key"), cx);
                    })
                    .expect("workbench");
            });
            self.frame();
        }

        fn tab_to_trigger(&self) {
            for _ in 0..16 {
                self.key("tab");
                if self.inspect(|_, window, _| window.frame_snapshot().elements[TRIGGER].focused) {
                    return;
                }
            }
            panic!("Tab did not focus the language selector");
        }

        fn assert_visible(&self, code: &str) {
            self.inspect(|_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let option = elements[&format!("{MENU}.{code}")].bounds;
                let popup = elements[MENU].bounds;
                let viewport = elements[SCROLL_RUNTIME_ID].bounds;
                for bounds in [popup, viewport] {
                    assert!(
                        option.y >= bounds.y
                            && option.y + option.height <= bounds.y + bounds.height,
                        "{code} row {option:?} is outside {bounds:?}"
                    );
                }
            });
        }
    }

    #[test]
    fn language_menu_keyboard_navigation_reveals_rows_and_selects_language() {
        let app = Workbench::new("en", ThemeMode::Light);
        let languages = supported_languages();
        let first = languages.first().unwrap().code();
        let last = languages.last().unwrap().code();

        app.click(TRIGGER);
        app.assert_visible(first);
        for (key, code) in [("end", last), ("home", first)] {
            app.key(key);
            app.assert_visible(code);
        }
        for language in languages.iter().skip(1).chain(languages.first()) {
            app.key("down");
            app.assert_visible(language.code());
        }
        app.key("up");
        app.assert_visible(last);
        app.key("enter");
        app.inspect(|shell, window, _| {
            assert_eq!(shell.state().display_language, last);
            assert!(!window.frame_snapshot().elements.contains_key(MENU));
        });

        app.key("space");
        app.assert_visible(last);
        app.key("home");
        app.assert_visible(first);
        app.key("escape");
        app.click(TRIGGER);
        app.assert_visible(last);
    }

    #[test]
    fn a_held_escape_keeps_the_language_menu_and_escape_closes_the_menu_before_the_settings() {
        let app = Workbench::new("en", ThemeMode::Light);
        let open = |app: &Workbench| {
            app.inspect(|shell, window, _| {
                (
                    window.frame_snapshot().elements.contains_key(MENU),
                    shell.state.modal.is_some(),
                )
            })
        };
        app.click(TRIGGER);
        assert_eq!(open(&app), (true, true));
        // A held key repeats an `Escape` that already closed a layer, so it closes nothing.
        app.window
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: Keystroke::parse("escape").expect("key"),
                is_held: true,
                prefer_character_input: false,
            }));
        app.frame();
        assert_eq!(open(&app), (true, true), "a held Escape");
        app.key("escape");
        assert_eq!(open(&app), (false, true), "the first Escape");
        app.key("escape");
        assert_eq!(open(&app), (false, false), "the second Escape");
    }

    #[test]
    fn language_menu_first_frame_reveals_saved_language() {
        let languages = supported_languages();
        let last = languages.last().unwrap().code();
        let penultimate = languages[languages.len() - 2].code();
        for (opener, code) in [
            (None, last),
            (Some("enter"), penultimate),
            (Some("space"), last),
            (Some("down"), last),
        ] {
            let app = Workbench::new(code, ThemeMode::Dark);
            if let Some(key) = opener {
                app.tab_to_trigger();
                app.key(key);
            } else {
                app.click(TRIGGER);
            }
            app.assert_visible(code);
        }
    }

    #[test]
    fn all_workbench_locales_are_selectable_and_switch_copy() {
        let codes = [
            "en", "zh-Hans", "zh-HK", "zh-TW", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl",
            "uk", "it", "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
        ];
        let supported = supported_languages();
        for code in codes {
            assert!(
                supported.iter().any(|lang| lang.code() == code),
                "missing locale {code} from Display Language dropdown"
            );
        }

        let app = Workbench::new("en", ThemeMode::Light);
        app.click(TRIGGER);
        for code in ["ru", "it", "pl"] {
            let index = language_index(code);
            app.inspect(|shell, window, _| {
                assert!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key(&format!("{MENU}.{code}")),
                    "{code} option missing in opened menu"
                );
                assert_ne!(shell.state().display_language, code);
            });
            app.key("home");
            for _ in 0..index {
                app.key("down");
            }
            app.key("enter");
            app.inspect(|shell, _, _| {
                assert_eq!(shell.state().display_language, code);
                assert_eq!(
                    Key::ShellWorkbenchAllDocs.t(shell.state().locale()),
                    Key::ShellWorkbenchAllDocs.t(Locale::parse(code))
                );
            });
            app.click(TRIGGER);
        }
    }

    #[test]
    fn rtl_language_startup_and_dynamic_toggle_sync_window_root_layout_direction() {
        // 1. Startup with persisted RTL locale sets window root direction to RTL on first frame.
        let rtl_app = Workbench::new("ar", ThemeMode::Light);
        rtl_app.inspect(|_, window, _| {
            assert_eq!(
                window.root_layout_direction(),
                ui::Direction::Rtl,
                "starting with Arabic locale must set root layout direction to RTL"
            );
        });

        // 2. Dynamic toggle from LTR -> RTL -> LTR via Settings language selector.
        let app = Workbench::new("en", ThemeMode::Light);
        app.inspect(|_, window, _| {
            assert_eq!(window.root_layout_direction(), ui::Direction::Ltr);
        });
        for (code, expected) in [
            ("ar", ui::Direction::Rtl),
            ("en", ui::Direction::Ltr),
            ("fa", ui::Direction::Rtl),
            ("en", ui::Direction::Ltr),
        ] {
            app.click(TRIGGER);
            let index = language_index(code);
            app.key("home");
            for _ in 0..index {
                app.key("down");
            }
            app.key("enter");
            app.inspect(|shell, window, _| {
                assert_eq!(shell.state().display_language, code);
                assert_eq!(
                    window.root_layout_direction(),
                    expected,
                    "selecting {code} in Settings must update root layout direction to {expected:?}"
                );
            });
        }

        // 3. Programmatic set_display_language (e.g. QuickSearch without window) syncs on render.
        app.app.update(|cx| {
            app.handle
                .update(cx, |view, _, cx| {
                    view.set_display_language("ur", cx);
                })
                .expect("set Urdu");
        });
        app.frame();
        app.inspect(|_, window, _| {
            assert_eq!(window.root_layout_direction(), ui::Direction::Rtl);
        });
        app.app.update(|cx| {
            app.handle
                .update(cx, |view, _, cx| {
                    view.set_display_language("en", cx);
                })
                .expect("restore English");
        });
        app.frame();
        app.inspect(|_, window, _| {
            assert_eq!(window.root_layout_direction(), ui::Direction::Ltr);
        });
    }
}
