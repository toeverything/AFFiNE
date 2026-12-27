//! Shared single-select radio-list bottom sheet for Mobile Settings `Appearance`, `Font Style`,
//! and `Language` pickers, aligned with JS `0.27.5` `SettingDropdownSelect`.

use ui::{
    Context, Direction, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px, svg,
};
use ui_kit::{LogicalStyled, bidi_isolate};
use ui_tokens::icons;

use crate::a11y::a11y_bounds_probe_clipped;
use crate::state::{MobileAppState, SettingPickerKind};

use super::{A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView, row_dir};

pub(in crate::views) fn render_setting_picker_content(
    state: &MobileAppState,
    kind: SettingPickerKind,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let options = kind.options(&state.settings);
    let mut list = div()
        .w_full()
        .rounded(px(22.0))
        .bg(palette.bg_canvas)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .overflow_hidden();

    for (idx, opt) in options.into_iter().enumerate() {
        let id = opt.a11y_id;
        let display_label = if dir.is_rtl() || kind == SettingPickerKind::Language {
            bidi_isolate(&opt.label)
        } else {
            opt.label
        };
        let mut label = div()
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .text_size(px(15.0))
            .text_color(if opt.selected {
                palette.accent
            } else {
                palette.text_primary
            })
            .align_start_for(dir)
            .child(display_label);
        if opt.selected {
            label = label.font_weight(ui::FontWeight::MEDIUM);
        }
        if let Some(family) = opt.font_family {
            label = label.font_family(family);
        }

        let mut row = row_dir(dir)
            .id(id.clone())
            .snapshot(
                ui::snap_id!("{id}"),
                Some(ui::snap_id!("mobile.sheet.panel")),
            )
            .relative()
            .w_full()
            .h(px(SettingPickerKind::ROW_H))
            .flex_shrink(0.0)
            .ps(px(16.0), dir)
            .pe(px(16.0), dir)
            .gap(px(12.0))
            .justify_between()
            .child(a11y_bounds_probe_clipped(id.clone(), a11y_bounds.clone()))
            .child(label)
            .children(opt.selected.then(|| {
                svg()
                    .data(icons::DONE.svg.as_bytes())
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink(0.0)
                    .text_color(palette.accent)
            }));

        if idx > 0 {
            row = row.border_t(px(1.0)).border_color(palette.border);
        }
        if accepts_input {
            let option_id = id;
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                let now_ms = this.now_ms(cx);
                if this.update_device_preferences(|state| {
                    state.select_setting_picker_option(kind, &option_id, now_ms)
                }) {
                    cx.notify();
                }
            }));
        }
        list = list.child(row);
    }

    list.into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use playground::EditorFontStyle;
    use ui::{
        AppContext, Application, Bounds, HeadlessPlatform, PlatformInput, ScrollDelta, ScrollEvent,
        TouchEvent, TouchId, TouchPhase, WindowBounds, WindowOptions, point, px, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileA11yAction, MobileBackCoordinator, MobileSheet, MobileShellView,
        ThemePreference, seed_showcase_state,
        state::{BackOutcome, SettingPickerKind},
    };

    #[test]
    fn settings_pickers_open_select_dismiss_and_scroll_without_piercing_settings() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-28");
        state.open_settings();
        state.settings_scroll_y = 40.0;
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let handle = Rc::new(Cell::new(None));
        let out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("register fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    move |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open settings window");
            out.set(Some(window));
        });
        let window = handle.take().expect("window");
        let headless = &platform.windows()[0];
        let pump = || {
            headless.request_frame();
            platform.run_until_parked();
        };
        let settle = |t: f64| {
            app.update(|cx| {
                window.update(cx, |view, _, cx| {
                    view.state.settle_animations(t);
                    cx.notify();
                })
            })
            .unwrap();
            pump();
        };
        let click_id = |id: &str| {
            let bounds = app
                .update(|cx| {
                    window.update(cx, |_, win, _| win.frame_snapshot().elements[id].bounds)
                })
                .unwrap();
            headless.simulate_click(point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            ));
            pump();
        };

        pump();

        // 1. Appearance picker: JS order (System, Light, Dark), dismiss preserves original value.
        click_id("mobile.settings.row.appearance");
        settle(1_000.0);
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::AppearancePicker);
                let opts = SettingPickerKind::Appearance.options(&view.state.settings);
                assert_eq!(
                    opts.iter().map(|o| o.a11y_id.as_str()).collect::<Vec<_>>(),
                    [
                        "mobile.sheet.setting.appearance.system",
                        "mobile.sheet.setting.appearance.light",
                        "mobile.sheet.setting.appearance.dark",
                    ]
                );
                let tree = view.published_a11y_tree();
                assert!(
                    tree.nodes["mobile.sheet.setting.appearance.light"]
                        .state
                        .selected
                );
                assert!(
                    !tree.nodes["mobile.sheet.setting.appearance.dark"]
                        .state
                        .selected
                );
                // Dismiss via back gesture leaves theme unchanged.
                assert_eq!(
                    MobileBackCoordinator::handle_back(&mut view.state, 1_100.0),
                    BackOutcome::ClosedSheet(MobileSheet::AppearancePicker)
                );
                assert_eq!(view.state.settings.theme_preference, ThemePreference::Light);
            })
        })
        .unwrap();
        settle(1_600.0);

        // Open again and select Dark via click.
        click_id("mobile.settings.row.appearance");
        settle(2_200.0);
        click_id("mobile.sheet.setting.appearance.dark");
        settle(2_800.0);
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::None);
                assert_eq!(view.state.settings.theme_preference, ThemePreference::Dark);
            })
        })
        .unwrap();

        // 2. Font Style picker: JS order (Sans, Serif, Mono) via a11y activate.
        app.update(|cx| {
            window.update(cx, |view, _, cx| {
                assert!(view.perform_a11y_action(
                    "mobile.settings.row.font_style",
                    MobileA11yAction::Activate,
                    cx,
                ));
            })
        })
        .unwrap();
        settle(3_400.0);
        app.update(|cx| {
            window.update(cx, |view, _, cx| {
                assert_eq!(view.state.active_sheet, MobileSheet::FontStylePicker);
                let tree = view.published_a11y_tree();
                assert!(
                    tree.nodes["mobile.sheet.setting.font_style.sans"]
                        .state
                        .selected
                );
                assert!(view.perform_a11y_action(
                    "mobile.sheet.setting.font_style.mono",
                    MobileA11yAction::Activate,
                    cx,
                ));
                assert_eq!(view.state.settings.editor_font_style, EditorFontStyle::Mono);
                assert_eq!(view.state.active_sheet, MobileSheet::None);
            })
        })
        .unwrap();
        settle(4_000.0);

        // 3. Language picker: all 27 locales, capped at 60dvh, touch/wheel scroll does not
        // pierce underlying Settings list, selecting bottom item (`hu` / Magyar) works.
        click_id("mobile.settings.row.language");
        settle(4_600.0);
        let (viewport_bounds, initial_settings_scroll) = app
            .update(|cx| {
                window.update(cx, |view, win, _| {
                    assert_eq!(view.state.active_sheet, MobileSheet::LanguagePicker);
                    let opts = SettingPickerKind::Language.options(&view.state.settings);
                    assert_eq!(opts.len(), Locale::COUNT);
                    assert_eq!(opts.len(), 27);
                    assert_eq!(opts[0].label, "English");
                    assert_eq!(opts[26].label, "Magyar");
                    let vp = win.frame_snapshot().elements["mobile.sheet.scroll_viewport"].bounds;
                    assert!(
                        vp.height <= 844.0 * 0.6 + 1.0,
                        "expected 60dvh cap, got {}",
                        vp.height
                    );
                    assert!(view.state.sheet_extent.max_scroll() > 500.0);
                    (vp, view.state.settings_scroll_y)
                })
            })
            .unwrap();

        // Touch pan upward inside the language scroll viewport scrolls the sheet, not Settings.
        let cx_pt = viewport_bounds.x + viewport_bounds.width * 0.5;
        let y_start = viewport_bounds.y + viewport_bounds.height - 40.0;
        let y_end = viewport_bounds.y + 40.0;
        for (phase, y) in [
            (TouchPhase::Started, y_start),
            (TouchPhase::Moved, y_end),
            (TouchPhase::Ended, y_end),
        ] {
            headless.dispatch_input(PlatformInput::Touch(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(cx_pt), px(y)),
                ..TouchEvent::default()
            }));
        }
        pump();
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert!(
                    view.state.sheet_scroll_y > 0.0,
                    "touch pan should scroll LanguagePicker"
                );
                assert_eq!(
                    view.state.settings_scroll_y, initial_settings_scroll,
                    "touch pan on LanguagePicker must not pierce Settings scroll"
                );
            })
        })
        .unwrap();

        // Wheel scroll all the way to the bottom and click Magyar (`hu`).
        headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(px(cx_pt), px(viewport_bounds.y + 80.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-2_000.0))),
            touch_phase: TouchPhase::Moved,
            ..ScrollEvent::default()
        }));
        pump();
        click_id("mobile.sheet.setting.language.hu");
        settle(5_200.0);
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::None);
                assert_eq!(view.state.settings.locale, Locale::Hu);
                assert_eq!(view.state.settings_scroll_y, initial_settings_scroll);
            })
        })
        .unwrap();
    }

    #[test]
    fn platform_a11y_owns_setting_picker_options_scroll_persistence_and_stale_refusal() {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "affine-mobile-picker-platform-a11y-{}-{seq}",
            std::process::id(),
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let prefs_path = dir.join("mobile-preferences.json");

        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-28");
        state.open_settings();
        state.settings_scroll_y = 40.0;

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let handle = Rc::new(Cell::new(None));
        let out = handle.clone();
        let path_for_init = prefs_path.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("register fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut view = MobileShellView::new(state, cx);
                            view.set_prefs_path(path_for_init);
                            view
                        })
                    },
                )
                .expect("open settings window");
            out.set(Some(window));
        });
        let window = handle.take().expect("window");
        let headless = &platform.windows()[0];
        let pump = || {
            for _ in 0..2 {
                headless.request_frame();
                platform.run_until_parked();
            }
        };
        let settle = |t: f64| {
            app.update(|cx| {
                window.update(cx, |view, _, cx| {
                    view.state.settle_animations(t);
                    cx.notify();
                })
            })
            .unwrap();
            pump();
        };
        let platform_action = |id: &str, action: MobileA11yAction| -> Option<bool> {
            let res = app
                .update(|cx| {
                    window.update(cx, |view, window, cx| {
                        view.perform_platform_a11y_action(id, action, window, cx)
                    })
                })
                .unwrap();
            pump();
            res
        };

        settle(1_000.0);

        // Stale picker option while no sheet is open must return Some(false), never None.
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.language.hu",
                crate::MobileA11yAction::Activate
            ),
            Some(false)
        );
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.appearance.dark",
                crate::MobileA11yAction::Focus
            ),
            Some(false)
        );

        // 1. LanguagePicker: Focus last item (`hu`) scrolls it fully into view (including 1pt border)
        // without touching Settings scroll; Activate persists and closes.
        assert_eq!(
            platform_action(
                "mobile.settings.row.language",
                crate::MobileA11yAction::Activate
            ),
            Some(true)
        );
        settle(1_600.0);
        let initial_settings_scroll = app
            .update(|cx| {
                window.update(cx, |view, win, _| {
                    let vp = win.frame_snapshot().elements["mobile.sheet.scroll_viewport"].bounds;
                    let tree = view.published_a11y_tree();
                    let done = tree.node("mobile.sheet.done_btn").expect("done btn").bounds;
                    assert_eq!(
                        tree.node("mobile.sheet.setting.language.hu")
                            .expect("off-screen hu row")
                            .bounds
                            .height,
                        0.0,
                        "off-screen language row at scroll_y=0 must clip to zero height"
                    );
                    for (id, node) in &tree.nodes {
                        if id.starts_with("mobile.sheet.setting.language.")
                            && node.bounds.height > 0.0
                        {
                            let b = node.bounds;
                            assert!(
                                b.y >= vp.y - 0.5 && b.y + b.height <= vp.y + vp.height + 0.5,
                                "visible language row {id} escaped viewport: row={b:?}, vp={vp:?}"
                            );
                            assert!(
                                b.y >= done.y + done.height - 0.5,
                                "visible language row {id} overlapped done_btn: row={b:?}, done={done:?}"
                            );
                        }
                    }
                    view.state.settings_scroll_y
                })
            })
            .unwrap();
        assert_eq!(
            platform_action("mobile.sheet.setting.language.hu", MobileA11yAction::Focus),
            Some(true)
        );
        settle(2_200.0);
        app.update(|cx| {
            window.update(cx, |view, win, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::LanguagePicker);
                assert!(view.state.sheet_scroll_y > 0.0);
                assert_eq!(
                    view.state.focused_a11y_id.as_deref(),
                    Some("mobile.sheet.setting.language.hu")
                );
                assert_eq!(view.state.settings_scroll_y, initial_settings_scroll);
                let vp = win.frame_snapshot().elements["mobile.sheet.scroll_viewport"].bounds;
                let tree = view.published_a11y_tree();
                let done = tree.node("mobile.sheet.done_btn").expect("done btn").bounds;
                assert_eq!(
                    tree.node("mobile.sheet.setting.language.en")
                        .expect("scrolled-off top row")
                        .bounds
                        .height,
                    0.0,
                    "top language row scrolled off at max_scroll must clip to zero height"
                );
                let hu = tree
                    .node("mobile.sheet.setting.language.hu")
                    .expect("hu row bounds")
                    .bounds;
                // Rows with `idx > 0` have a 1 pt top divider inside the 46 pt border-box,
                // so an unclipped content probe measures 45 pt (>= 44 pt touch target).
                assert!(
                    hu.height >= SettingPickerKind::ROW_H - 1.5,
                    "focused last language row must be fully unclipped: row={hu:?}"
                );
                assert!(
                    hu.y >= vp.y - 0.5 && hu.y + hu.height <= vp.y + vp.height + 0.5,
                    "focused last language row must fit inside viewport: row={hu:?}, vp={vp:?}"
                );
                for (id, node) in &tree.nodes {
                    if id.starts_with("mobile.sheet.setting.language.") && node.bounds.height > 0.0
                    {
                        let b = node.bounds;
                        assert!(
                            b.y >= vp.y - 0.5 && b.y + b.height <= vp.y + vp.height + 0.5,
                            "visible language row {id} at bottom escaped viewport: row={b:?}, vp={vp:?}"
                        );
                        assert!(
                            b.y >= done.y + done.height - 0.5,
                            "visible language row {id} at bottom overlapped done_btn: row={b:?}, done={done:?}"
                        );
                    }
                }
            })
        })
        .unwrap();

        // Cross-picker option while LanguagePicker is open must be refused with Some(false).
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.appearance.dark",
                crate::MobileA11yAction::Activate
            ),
            Some(false)
        );

        assert_eq!(
            platform_action(
                "mobile.sheet.setting.language.hu",
                crate::MobileA11yAction::Activate
            ),
            Some(true)
        );
        settle(2_800.0);
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::None);
                assert_eq!(view.state.settings.locale, Locale::Hu);
            })
        })
        .unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).unwrap()).unwrap();
        assert_eq!(saved["settings.locale"], "hu");

        // Closed picker option must return Some(false).
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.language.hu",
                crate::MobileA11yAction::Activate
            ),
            Some(false)
        );

        // 2. AppearancePicker: Focus + Activate via platform a11y persists theme.
        assert_eq!(
            platform_action(
                "mobile.settings.row.appearance",
                crate::MobileA11yAction::Activate
            ),
            Some(true)
        );
        settle(3_400.0);
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.appearance.dark",
                crate::MobileA11yAction::Focus
            ),
            Some(true)
        );
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.appearance.dark",
                crate::MobileA11yAction::Activate
            ),
            Some(true)
        );
        settle(4_000.0);
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::None);
                assert_eq!(view.state.settings.theme_preference, ThemePreference::Dark);
            })
        })
        .unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).unwrap()).unwrap();
        assert_eq!(saved["settings.theme"], "dark");

        // 3. FontStylePicker: Focus + Activate via platform a11y persists font style.
        assert_eq!(
            platform_action(
                "mobile.settings.row.font_style",
                crate::MobileA11yAction::Activate
            ),
            Some(true)
        );
        settle(4_600.0);
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.font_style.mono",
                crate::MobileA11yAction::Focus
            ),
            Some(true)
        );
        assert_eq!(
            platform_action(
                "mobile.sheet.setting.font_style.mono",
                crate::MobileA11yAction::Activate
            ),
            Some(true)
        );
        settle(5_200.0);
        app.update(|cx| {
            window.update(cx, |view, _, _| {
                assert_eq!(view.state.active_sheet, MobileSheet::None);
                assert_eq!(view.state.settings.editor_font_style, EditorFontStyle::Mono);
            })
        })
        .unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).unwrap()).unwrap();
        assert_eq!(saved["settings.editor_font_style"], "mono");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
