//! Calendar title of a journal in the Page editor.

use std::hash::{DefaultHasher, Hash, Hasher};

use affine_client::domain::CivilDate;
use affine_i18n::Key;
use blocksuite_editor::{
    block_flow::{
        InlineAlign, InlineBaseline, InlineLayout, InlineStyle, PAGE_SURFACE_ID, TITLE_SPEC,
        layout_inline,
    },
    database::{days_from_civil, weekday_from_days},
};
use ui::{InteractiveElement, IntoElement, ParentElement, Styled, canvas, div, point, px};
use ui_tokens::{FONT_SANS, TYPOGRAPHY};

use super::KeyedPageSlot;
use crate::{DesktopAppState, locale_format, palette_for, theme_color, theme_tokens_for};

pub(crate) fn slot(
    pane_idx: Option<usize>,
    state: &DesktopAppState,
    date: &str,
    width: f32,
    direction: ui::Direction,
) -> Option<KeyedPageSlot> {
    let (year, month, day) = CivilDate::parse(date)?.ymd();
    let locale = state.locale();
    let today = date == state.today_date;
    let tag = if today {
        Key::ShellJournalToday
    } else {
        let weekday = weekday_from_days(days_from_civil(year, month, day));
        locale_format::CALENDAR_LONG_WEEKDAYS[weekday as usize]
    };
    let snapshot = match pane_idx {
        Some(0) => ui::snap_id!("desktop.page_header.journal_title"),
        Some(_index) => ui::snap_id!("desktop.pane.{_index}.page_header.journal_title"),
        None => ui::snap_id!("desktop.peek.journal_title"),
    };
    let title = locale_format::calendar_date(locale, date)?;
    let tag = tag.t(locale);
    let mut key = DefaultHasher::new();
    (
        pane_idx,
        &title,
        tag,
        today,
        width.to_bits(),
        direction.is_rtl(),
    )
        .hash(&mut key);
    (state.theme == ui_tokens::ThemeMode::Dark).hash(&mut key);
    let label = ui::SharedString::from(format!("{title} {tag}"));
    let palette = palette_for(state.theme);
    let tokens = theme_tokens_for(state.theme);
    let tag_color = if today {
        theme_color(tokens, "--affine-brand-color", tokens.brand)
    } else {
        palette.text_secondary
    };
    Some(KeyedPageSlot::new(
        TITLE_SPEC.line_height,
        key.finish(),
        move |window, _| {
            let rtl = window.layout_direction().is_rtl();
            let align = if rtl {
                InlineAlign::Right
            } else {
                InlineAlign::Left
            };
            let line_height = TITLE_SPEC.line_height;
            let baseline = InlineBaseline::At(TITLE_SPEC.baseline);
            let date_layout = layout_inline(
                &title,
                &InlineStyle::new(
                    FONT_SANS,
                    TITLE_SPEC.font_size,
                    TITLE_SPEC.font_weight,
                    palette.text_primary,
                ),
                width,
                line_height,
                baseline,
                align,
                window,
            );
            let title_utf16_len = title.encode_utf16().count();
            let tag_gap = 8.0;
            let tag_layout = layout_inline(
                tag,
                &InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_h4_px, 600.0, tag_color),
                width,
                line_height,
                baseline,
                align,
                window,
            );
            let (tag_x, tag_line) = place_journal_tag(
                &date_layout,
                &tag_layout,
                title_utf16_len,
                tag,
                width,
                tag_gap,
                rtl,
            );
            let tag_y = tag_line as f32 * line_height;
            let height = date_layout.height().max(tag_y + tag_layout.height());
            div()
                .snapshot(snapshot.clone(), Some(ui::snap_id!("{PAGE_SURFACE_ID}")))
                .snapshot_text(label.clone())
                .w_full()
                .h(px(height))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            date_layout.paint(bounds.origin, window, cx);
                            tag_layout.paint(
                                point(bounds.origin.x + px(tag_x), bounds.origin.y + px(tag_y)),
                                window,
                                cx,
                            );
                        },
                    )
                    .size_full(),
                )
                .into_any_element()
        },
    ))
}

fn place_journal_tag(
    date_layout: &InlineLayout,
    tag_layout: &InlineLayout,
    title_utf16_len: usize,
    tag: &str,
    width: f32,
    tag_gap: f32,
    rtl: bool,
) -> (f32, usize) {
    if !rtl {
        let (date_end, date_line) = date_layout.caret(title_utf16_len);
        return if date_end + tag_gap + tag_layout.content_width() <= width
            && tag_layout.line_count == 1
        {
            (date_end + tag_gap, date_line)
        } else {
            (0.0, date_line + 1)
        };
    }

    let (_, date_line) = date_layout.caret(title_utf16_len);
    let date_last_line_left = (0..=title_utf16_len)
        .filter_map(|offset| {
            let (x, line) = date_layout.caret(offset);
            (line == date_line).then_some(x)
        })
        .fold(width, f32::min);
    let tag_width = if tag.is_empty() {
        0.0
    } else if tag_layout.line_count == 1 {
        let tag_left = (0..=tag.encode_utf16().count())
            .map(|offset| tag_layout.caret(offset).0)
            .fold(width, f32::min);
        (width - tag_left).max(0.0)
    } else {
        width
    };
    if tag_layout.line_count == 1 && tag_width + tag_gap <= date_last_line_left {
        (date_last_line_left - width - tag_gap, date_line)
    } else {
        (0.0, date_line + 1)
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use blocksuite_editor::editor_session::{DocPoint, DocumentSelection};
    use blocksuite_playground_doc::session::PageDocSession;
    use ui::{AppContext as _, KeyDownEvent, Keystroke, PlatformInput, PlatformWindow};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{
        DocViewMode, editor_host::tests::open_test_shell,
        workbench::page_header::set_doc_journal_date,
    };

    #[test]
    fn journal_title_follows_page_state_and_protects_the_stored_title() {
        const DAY: &str = "2026-11-28";
        const DOC: &str = "doc-journal-today";
        const JOURNAL_TITLE: &str = "desktop.page_header.journal_title";
        const TITLE_INPUT: &str = "page.title_block";
        const STORED_TITLE: &str = "Journal 2026-11-28 日記";

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, DAY);
        assert!(set_doc_journal_date(&mut state.store, DOC, None));
        state.open_doc_in_active_pane_with_mode(DOC, Some(DocViewMode::Page));
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let frame = || {
            window.request_frame();
            platform.run_until_parked();
            app.update(|app| {
                handle
                    .update(app, |_, window, _| window.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let click = |id: &str| {
            let bounds = frame().elements[id].bounds;
            window.simulate_click(point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            ));
        };
        let press = |key: &'static str| {
            window.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
        };
        let set_date = |date| {
            app.update(|app| {
                handle
                    .update(app, |shell, _, cx| {
                        assert!(set_doc_journal_date(&mut shell.state.store, DOC, date));
                        cx.notify();
                    })
                    .unwrap()
            });
        };
        let assert_title = |expected: &str| {
            let snapshot = frame();
            assert_eq!(
                snapshot.elements[JOURNAL_TITLE].text.as_deref(),
                Some(expected)
            );
            assert!(!snapshot.elements.contains_key(TITLE_INPUT));
        };
        let input = |text: &str, preedit: bool| {
            frame();
            let mut window = window.clone();
            let mut handler = window.take_input_handler().expect("text input");
            if preedit {
                let end = text.encode_utf16().count();
                handler.replace_and_mark_text_in_range(None, text, Some(end..end));
            } else {
                handler.replace_text_in_range(None, text);
            }
            window.set_input_handler(handler);
        };

        click(TITLE_INPUT);
        press("end");
        input(" 日記", true);
        set_date(Some(DAY));
        assert_title("Nov 28, 2026 Today");
        click(JOURNAL_TITLE);
        press("backspace");
        press("ctrl-f");
        input("Journal 2026-11-28", false);
        let find = frame();
        assert!(find.elements.contains_key("overlay.page_find.query"));
        assert!(
            !find
                .elements
                .keys()
                .any(|id| ui::harness::local_id_of(id).starts_with("page.find.current."))
        );
        press("escape");

        app.update(|app| {
            handle
                .update(app, |shell, window, cx| {
                    let editor = shell
                        .editor_host
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    assert!(editor.read(cx).document_selection().is_none());
                    assert_eq!(
                        editor.read(cx).shared_page_snapshot().unwrap().title(),
                        STORED_TITLE
                    );
                    editor.update(cx, |view, cx| {
                        view.select_document_range(
                            DocumentSelection {
                                anchor: DocPoint::new("h2-j", 6),
                                focus: DocPoint::new("l-j1", 7),
                            },
                            window,
                            cx,
                        );
                    });
                })
                .unwrap()
        });
        press("backspace");
        frame();

        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    let utc_late = days_from_civil(2026, 11, 28) * 86_400_000 + 23 * 3_600_000;
                    assert!(shell.state.follow_local_date(utc_late, &|_| 120));
                    cx.notify();
                })
                .unwrap()
        });
        assert_title("Nov 28, 2026 Saturday");
        let set_language = |language: &str| {
            app.update(|app| {
                handle
                    .update(app, |shell, _, cx| {
                        shell.set_display_language(language, cx);
                    })
                    .unwrap()
            });
        };
        set_language("zh-Hans");
        assert_title("2026年11月28日 星期六");
        set_date(Some("2026-11-29"));
        assert_title("2026年11月29日 今天");
        set_language("en");
        assert_title("Nov 29, 2026 Today");

        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    shell.state.open_app_tab(DocViewMode::Page);
                    shell
                        .state
                        .open_doc_in_active_pane_with_mode("doc-arch", Some(DocViewMode::Page));
                    cx.notify();
                })
                .unwrap()
        });
        assert!(frame().elements.contains_key(TITLE_INPUT));
        assert!(!frame().elements.contains_key(JOURNAL_TITLE));
        app.update(|app| {
            handle
                .update(app, |shell, _, cx| {
                    let pane = shell.state.split.active_mut();
                    let journal = pane
                        .tabs
                        .iter()
                        .position(|tab| tab.route.doc_id() == Some(DOC))
                        .unwrap();
                    pane.select_tab(journal);
                    cx.notify();
                })
                .unwrap()
        });
        assert_title("Nov 29, 2026 Today");

        set_date(None);
        assert!(frame().elements.contains_key(TITLE_INPUT));
        app.update(|app| {
            handle
                .update(app, |shell, _, _| {
                    let entry = shell.state.store.get_doc(DOC).unwrap();
                    let update = entry.try_session().unwrap().encode_update_v1().unwrap();
                    let mut reopened = PageDocSession::new(DOC, 71).unwrap();
                    reopened.apply_remote_update_v1(&update).unwrap();
                    assert_eq!(reopened.read_page_snapshot().unwrap().title(), STORED_TITLE);
                    assert_eq!(entry.meta.title, STORED_TITLE);
                    assert_eq!(entry.meta.journal_date, None);
                    assert_eq!(
                        reopened.read_editable_text("h2-j").unwrap().0.plain,
                        "Daily Split View live Page + Edgeless sync"
                    );
                })
                .unwrap()
        });
    }

    #[test]
    fn journal_title_layout_aligns_and_places_tag_logically_in_ltr_and_rtl() {
        let platform = ui::HeadlessPlatform::new(640, 200, 1.0);
        let app = ui::Application::with_platform(platform).run_embedded(|_| {});
        let _ = app.update(|cx| crate::register_desktop_fonts(cx));
        let window = app
            .update(|cx| {
                cx.open_window(
                    ui::WindowOptions {
                        window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                            point(px(0.0), px(0.0)),
                            ui::size(px(640.0), px(200.0)),
                        ))),
                        ..ui::WindowOptions::default()
                    },
                    |_, cx| cx.new(|_| ui::Empty),
                )
            })
            .unwrap();
        let width = 480.0;
        let line_height = TITLE_SPEC.line_height;
        let baseline = InlineBaseline::At(TITLE_SPEC.baseline);

        for (label, title, tag) in [
            ("latin", "Dec 2, 2026", "Today"),
            ("arabic", "٢ ديسمبر ٢٠٢٦", "اليوم"),
        ] {
            let title_len = title.encode_utf16().count();
            let tag_len = tag.encode_utf16().count();
            let (
                ltr_date_x,
                ltr_tag_x,
                ltr_tag_line,
                rtl_date_left,
                rtl_tag_x,
                rtl_tag_line,
                rtl_tag_left,
            ) = app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let date_style = InlineStyle::new(
                            FONT_SANS,
                            TITLE_SPEC.font_size,
                            TITLE_SPEC.font_weight,
                            ui::black(),
                        );
                        let tag_style =
                            InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_h4_px, 600.0, ui::black());
                        let ltr_date = layout_inline(
                            title,
                            &date_style,
                            width,
                            line_height,
                            baseline,
                            InlineAlign::Left,
                            window,
                        );
                        let ltr_tag = layout_inline(
                            tag,
                            &tag_style,
                            width,
                            line_height,
                            baseline,
                            InlineAlign::Left,
                            window,
                        );
                        let (ltr_tag_x, ltr_tag_line) = place_journal_tag(
                            &ltr_date, &ltr_tag, title_len, tag, width, 8.0, false,
                        );

                        let rtl_date = layout_inline(
                            title,
                            &date_style,
                            width,
                            line_height,
                            baseline,
                            InlineAlign::Right,
                            window,
                        );
                        let rtl_tag = layout_inline(
                            tag,
                            &tag_style,
                            width,
                            line_height,
                            baseline,
                            InlineAlign::Right,
                            window,
                        );
                        let (rtl_tag_x, rtl_tag_line) = place_journal_tag(
                            &rtl_date, &rtl_tag, title_len, tag, width, 8.0, true,
                        );
                        let ltr_date_left = (0..=title_len)
                            .map(|offset| ltr_date.caret(offset).0)
                            .fold(width, f32::min);
                        let rtl_date_left = (0..=title_len)
                            .map(|offset| rtl_date.caret(offset).0)
                            .fold(width, f32::min);
                        let rtl_tag_left = (0..=tag_len)
                            .map(|offset| rtl_tag.caret(offset).0)
                            .fold(width, f32::min);
                        (
                            ltr_date_left,
                            ltr_tag_x,
                            ltr_tag_line,
                            rtl_date_left,
                            rtl_tag_x,
                            rtl_tag_line,
                            rtl_tag_left,
                        )
                    })
                    .unwrap()
            });

            assert_eq!(ltr_tag_line, 0, "{label}: LTR tag stays on line 0");
            assert_eq!(rtl_tag_line, 0, "{label}: RTL tag stays on line 0");
            assert!(
                ltr_date_x < 1.0,
                "{label}: LTR date starts at left edge: {ltr_date_x}"
            );
            assert!(
                ltr_tag_x > ltr_date_x + 8.0,
                "{label}: LTR tag sits to the right of date: {ltr_tag_x}"
            );
            assert!(
                rtl_date_left > width * 0.4,
                "{label}: RTL date is right-aligned: {rtl_date_left}"
            );
            let rtl_tag_painted_right = rtl_tag_x + width;
            assert!(
                (rtl_tag_painted_right - (rtl_date_left - 8.0)).abs() < 0.5,
                "{label}: RTL tag right edge ({rtl_tag_painted_right}) must sit 8 px left of date ({rtl_date_left})"
            );
            assert!(
                rtl_tag_x + rtl_tag_left >= 0.0,
                "{label}: RTL tag stays within container bounds"
            );
        }

        // Narrow RTL width forces a multi-line date title and wraps the tag onto the next line at x=0.
        let (date_line, wrapped_tag_x, wrapped_tag_line) = app.update(|cx| {
            window
                .update(cx, |_, window, _| {
                    let width = 120.0;
                    let line_height = TITLE_SPEC.line_height;
                    let baseline = InlineBaseline::At(TITLE_SPEC.baseline);
                    let title = "December 2, 2026";
                    let tag = "Wednesday";
                    let date_layout = layout_inline(
                        title,
                        &InlineStyle::new(
                            FONT_SANS,
                            TITLE_SPEC.font_size,
                            TITLE_SPEC.font_weight,
                            ui::black(),
                        ),
                        width,
                        line_height,
                        baseline,
                        InlineAlign::Right,
                        window,
                    );
                    let tag_layout = layout_inline(
                        tag,
                        &InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_h4_px, 600.0, ui::black()),
                        width,
                        line_height,
                        baseline,
                        InlineAlign::Right,
                        window,
                    );
                    let title_len = title.encode_utf16().count();
                    let (_, date_line) = date_layout.caret(title_len);
                    let (tag_x, tag_line) = place_journal_tag(
                        &date_layout,
                        &tag_layout,
                        title_len,
                        tag,
                        width,
                        8.0,
                        true,
                    );
                    (date_line, tag_x, tag_line)
                })
                .unwrap()
        });
        assert!(
            date_line >= 1,
            "narrow width should wrap date title to multiple lines: date_line={date_line}"
        );
        assert_eq!(wrapped_tag_line, date_line + 1);
        assert_eq!(wrapped_tag_x, 0.0);
    }

    #[test]
    fn dynamic_layout_direction_flip_invalidates_page_slot_fingerprints() {
        const DAY: &str = "2026-11-28";
        const DOC: &str = "doc-journal-today";

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, DAY);
        assert_eq!(
            state
                .store
                .get_doc(DOC)
                .and_then(|entry| entry.meta.journal_date.as_deref()),
            Some(DAY)
        );
        state.editor_settings.display_doc_info = true;
        state.open_doc_in_active_pane_with_mode(DOC, Some(DocViewMode::Page));
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);

        let flip_and_fp = |dir: ui::Direction| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        window.set_root_layout_direction(dir);
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let pane_id = shell.state.split.active().id;
                        shell
                            .editor_host
                            .last_slots_fingerprint(pane_id)
                            .expect("mounted page editor must record slot fingerprint")
                    })
                    .unwrap()
            })
        };

        let ltr_fp = flip_and_fp(ui::Direction::Ltr);
        let rtl_fp = flip_and_fp(ui::Direction::Rtl);
        let ltr_again_fp = flip_and_fp(ui::Direction::Ltr);

        assert!(!ltr_fp.rtl);
        assert!(rtl_fp.rtl);
        assert!(ltr_fp.title.is_some() && ltr_fp.below_title.is_some());
        assert_ne!(ltr_fp.title, rtl_fp.title);
        assert_ne!(ltr_fp.below_title, rtl_fp.below_title);
        assert_eq!(ltr_again_fp, ltr_fp);
    }
}
