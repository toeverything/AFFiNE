//! Table-driven regression tests for the `affine:database` `Number Format >` submenu:
//! all 9 `0.27.5` formats, top decimal-places `-`/`+` bar, CRDT persistence, Undo/Redo,
//! readonly guard, and short/standard viewport bounds in LTR and RTL.

use blocksuite_editor::database::{
    ColumnAction, ColumnMenuState, DatabaseAuthoringHitKind, NumberFormat, format_number_cell,
};
use ui::{Modifiers, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, point, px};

use crate::{PlaygroundOptions, PlaygroundTheme};

use super::tests_inline_and_popovers::{open_authoring_window, seed_authoring_doc};

fn open_column_number_formats(
    app: &ui::ApplicationHandle,
    win: ui::WindowHandle<crate::PlaygroundView>,
    db_id: &str,
) {
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.update_database_authoring(
                db_id,
                |a| {
                    a.dismiss_popovers();
                    a.column_menu = Some(ColumnMenuState {
                        column_id: "col-budget".into(),
                        rename_draft: String::new(),
                        type_submenu_open: false,
                    });
                    a.number_format_open = true;
                },
                cx,
            );
        })
        .unwrap();
    });
}

fn strip_bidi_isolates(s: &str) -> String {
    s.chars()
        .filter(|&c| c != '\u{2066}' && c != '\u{2069}')
        .collect()
}

fn popover_hit_center(
    v: &crate::PlaygroundView,
    w: &ui::Window,
    pred: impl Fn(&DatabaseAuthoringHitKind) -> bool,
    msg: &str,
) -> ui::Point<ui::Pixels> {
    let layout = v.flow_layout().unwrap();
    let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
    let hit = overlay.hits.iter().find(|h| pred(&h.kind)).expect(msg);
    point(
        px(hit.rect.x + hit.rect.w * 0.5),
        px(hit.rect.y + hit.rect.h * 0.5),
    )
}

#[test]
fn number_format_submenu_exposes_all_nine_formats_and_preserves_decimals_on_switch() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    let open_formats = || {
        open_column_number_formats(&app, win, &db_id);
        tick();
    };

    // Set decimal = 2 first so format switches verify decimal preservation.
    open_formats();
    for _ in 0..2 {
        let inc_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                popover_hit_center(
                    v,
                    w,
                    |k| {
                        *k == DatabaseAuthoringHitKind::ColumnAction(
                            ColumnAction::AdjustNumberDecimals { delta: 1 },
                        )
                    },
                    "increase decimals hit",
                )
            })
            .unwrap()
        });
        headless.simulate_click(inc_pt);
        tick();
    }

    let expected = [
        (NumberFormat::Number, "number", "#", "Number"),
        (
            NumberFormat::NumberWithCommas,
            "numberWithCommas",
            "#",
            "Number With Commas",
        ),
        (NumberFormat::Percent, "percent", "%", "Percent"),
        (
            NumberFormat::JapaneseYen,
            "currencyYen",
            "\u{00A5}",
            "Japanese Yen",
        ),
        (
            NumberFormat::ChineseYuan,
            "currencyCNY",
            "\u{00A5}",
            "Chinese Yuan",
        ),
        (
            NumberFormat::IndianRupee,
            "currencyINR",
            "\u{20B9}",
            "Indian Rupee",
        ),
        (NumberFormat::UsDollar, "currencyUSD", "$", "US Dollar"),
        (NumberFormat::Euro, "currencyEUR", "\u{20AC}", "Euro"),
        (
            NumberFormat::BritishPound,
            "currencyGBP",
            "\u{00A3}",
            "British Pound",
        ),
    ];

    app.update(|cx| {
        win.update(cx, |v, w, _| {
            let layout = v.flow_layout().unwrap();
            let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
            let formats: Vec<NumberFormat> = overlay
                .hits
                .iter()
                .filter_map(|h| match h.kind {
                    DatabaseAuthoringHitKind::ColumnAction(ColumnAction::SetNumberFormat(f)) => {
                        Some(f)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(
                formats,
                expected.iter().map(|(f, ..)| *f).collect::<Vec<_>>()
            );
            for (_, wire, sym, label) in expected {
                let suffix = format!("column_menu.number_format_menu.{wire}");
                let snap = overlay
                    .snapshots
                    .iter()
                    .find(|s| s.suffix == suffix)
                    .unwrap_or_else(|| panic!("missing snapshot {suffix}"));
                assert_eq!(
                    snap.text.as_deref(),
                    Some(format!("{sym} {label}").as_str()),
                    "unexpected label for {wire}"
                );
                let want_selected = wire == "currencyUSD";
                assert!(
                    snap.states.iter().any(|(k, v)| *k == "selected"
                        && *v == ui_kit::SnapshotState::Flag(want_selected)),
                    "selected state mismatch for {wire}"
                );
            }
        })
        .unwrap();
    });

    // Click each of the 9 formats in order.
    let mut prev_wire = "currencyUSD";
    for (format, wire, _, _) in expected {
        open_formats();
        let pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                popover_hit_center(
                    v,
                    w,
                    |k| {
                        *k == DatabaseAuthoringHitKind::ColumnAction(ColumnAction::SetNumberFormat(
                            format,
                        ))
                    },
                    wire,
                )
            })
            .unwrap()
        });
        headless.simulate_click(pt);
        tick();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let db = v.database_data(&db_id).unwrap();
                let col = db.columns.iter().find(|c| c.id == "col-budget").unwrap();
                assert_eq!(col.data["format"], wire);
                assert_eq!(
                    col.data["decimal"], 2,
                    "decimal must be preserved on {wire}"
                );
                assert!(
                    !v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .number_format_open
                );
            })
            .unwrap();
        });
        if wire != prev_wire {
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    v.history(false, w, cx).unwrap();
                })
                .unwrap();
            });
            tick();
            app.update(|cx| {
                win.update(cx, |v, w, cx| {
                    let db = v.database_data(&db_id).unwrap();
                    let col = db.columns.iter().find(|c| c.id == "col-budget").unwrap();
                    assert_eq!(col.data["format"], prev_wire);
                    v.history(true, w, cx).unwrap();
                })
                .unwrap();
            });
            tick();
            app.update(|cx| {
                win.update(cx, |v, _, _| {
                    let db = v.database_data(&db_id).unwrap();
                    let col = db.columns.iter().find(|c| c.id == "col-budget").unwrap();
                    assert_eq!(col.data["format"], wire);
                })
                .unwrap();
            });
            prev_wire = wire;
        }
    }
}

#[test]
fn number_format_decimal_bar_clamps_keeps_menu_open_updates_sample_and_respects_readonly() {
    let (state, db_id) = seed_authoring_doc(false);
    let (platform, app, win, headless) = open_authoring_window(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            ..Default::default()
        },
        state,
    );
    let tick = || {
        platform.run_until_parked();
        headless.request_frame();
        platform.run_until_parked();
    };
    open_column_number_formats(&app, win, &db_id);
    tick();

    let btn_pt = |delta: i8| {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                popover_hit_center(
                    v,
                    w,
                    |k| {
                        *k == DatabaseAuthoringHitKind::ColumnAction(
                            ColumnAction::AdjustNumberDecimals { delta },
                        )
                    },
                    "decimal adjust button",
                )
            })
            .unwrap()
        })
    };
    let inspect = |expected_decimals: usize, want_dec_disabled: bool, want_inc_disabled: bool| {
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                let st = v.flow.database_state.state_for(&db_id);
                assert!(
                    st.authoring.number_format_open,
                    "clicking decimal buttons must keep Number Format submenu open"
                );
                let db = v.database_data(&db_id).unwrap();
                let col = db.columns.iter().find(|c| c.id == "col-budget").unwrap();
                let actual = col
                    .data
                    .get("decimal")
                    .and_then(|d| d.as_u64())
                    .unwrap_or(0) as usize;
                assert_eq!(actual, expected_decimals);
                let formatted_cell = strip_bidi_isolates(&format_number_cell(1200.0, &col.data));
                let expected_cell = if expected_decimals == 0 {
                    "$1,200".to_string()
                } else {
                    format!("$1,200.{}", "0".repeat(expected_decimals))
                };
                assert_eq!(
                    formatted_cell, expected_cell,
                    "cell format mismatch for decimals={expected_decimals}"
                );
                let layout = v.flow_layout().unwrap();
                let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
                let expected_sample = if expected_decimals == 0 {
                    "( 1 )".to_string()
                } else {
                    format!("( 1.{} )", "0".repeat(expected_decimals))
                };
                let sample_snap = overlay
                    .snapshots
                    .iter()
                    .find(|s| s.suffix == "column_menu.number_format_menu.sample")
                    .expect("missing number_format_menu.sample snapshot");
                let sample_text =
                    strip_bidi_isolates(sample_snap.text.as_deref().unwrap_or_default());
                assert_eq!(
                    sample_text, expected_sample,
                    "sample mismatch for decimals={expected_decimals}"
                );
                let check_disabled =
                    |suffix: &str, want: bool| {
                        let snap = overlay
                            .snapshots
                            .iter()
                            .find(|s| s.suffix == suffix)
                            .unwrap_or_else(|| panic!("missing {suffix}"));
                        assert!(
                            snap.states.iter().any(|(k, v)| *k == "disabled"
                                && *v == ui_kit::SnapshotState::Flag(want)),
                            "{suffix} disabled expected {want}, got {:?}",
                            snap.states
                        );
                    };
                check_disabled(
                    "column_menu.number_format_menu.decrease_decimals",
                    want_dec_disabled,
                );
                check_disabled(
                    "column_menu.number_format_menu.increase_decimals",
                    want_inc_disabled,
                );
                v.local_commits()
            })
            .unwrap()
        })
    };

    // Lower bound 0 (missing "decimal" key): cell is "$1,200", sample is "( 1 )",
    // decrease is disabled and writes nothing.
    let c0 = inspect(0, true, false);
    headless.simulate_click(btn_pt(-1));
    tick();
    assert_eq!(inspect(0, true, false), c0);

    // Explicit step 0 -> 1 ("$1,200.0") -> 2 ("$1,200.00") -> 1 ("$1,200.0") + Undo/Redo,
    // then climb to upper bound 8 and verify clamping.
    headless.simulate_click(btn_pt(1));
    tick();
    assert_eq!(inspect(1, false, false), c0 + 1);
    headless.simulate_click(btn_pt(1));
    tick();
    assert_eq!(inspect(2, false, false), c0 + 2);
    headless.simulate_click(btn_pt(-1));
    tick();
    assert_eq!(inspect(1, false, false), c0 + 3);
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
            .unwrap();
    });
    tick();
    let _ = inspect(2, false, false);
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(true, w, cx).unwrap())
            .unwrap();
    });
    tick();
    let _ = inspect(1, false, false);

    // Explicit 0 via `-`:
    headless.simulate_click(btn_pt(-1));
    tick();
    let c_zero = inspect(0, true, false);

    // Increase 0 -> 8 one step at a time, then clamp at 8.
    for step in 1..=8 {
        headless.simulate_click(btn_pt(1));
        tick();
        let commits = inspect(step, false, step == 8);
        assert_eq!(commits, c_zero + step as u64);
    }
    let c8 = c_zero + 8;
    headless.simulate_click(btn_pt(1));
    tick();
    assert_eq!(inspect(8, false, true), c8);

    // Decrease 8 -> 7 and verify single-step Undo/Redo.
    headless.simulate_click(btn_pt(-1));
    tick();
    assert_eq!(inspect(7, false, false), c8 + 1);
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(false, w, cx).unwrap())
            .unwrap();
    });
    tick();
    let _ = inspect(8, false, true);
    app.update(|cx| {
        win.update(cx, |v, w, cx| v.history(true, w, cx).unwrap())
            .unwrap();
    });
    tick();
    let _ = inspect(7, false, false);

    // Readonly mode must block decimal adjustments and suppress writable column menu overlay.
    let (ro_state, ro_db_id) = seed_authoring_doc(false);
    let (ro_platform, ro_app, ro_win, ro_headless) = open_authoring_window(
        1280,
        800,
        PlaygroundOptions {
            theme: PlaygroundTheme::Light,
            database_readonly: true,
            ..Default::default()
        },
        ro_state,
    );
    ro_platform.run_until_parked();
    ro_headless.request_frame();
    ro_platform.run_until_parked();
    ro_app.update(|cx| {
        ro_win
            .update(cx, |v, w, cx| {
                v.update_database_authoring(
                    &ro_db_id,
                    |a| {
                        a.column_menu = Some(ColumnMenuState {
                            column_id: "col-budget".into(),
                            rename_draft: String::new(),
                            type_submenu_open: false,
                        });
                        a.number_format_open = true;
                    },
                    cx,
                );
                let layout = v.flow_layout().unwrap();
                assert!(v.database_popover_overlay(&layout, w).is_none());
            })
            .unwrap();
    });
}

#[test]
fn number_format_submenu_fits_short_and_standard_viewports_in_ltr_and_rtl() {
    for (w_px, h_px, direction) in [
        (800_u32, 600_u32, ui::Direction::Ltr),
        (800_u32, 600_u32, ui::Direction::Rtl),
        (1280_u32, 800_u32, ui::Direction::Ltr),
        (1280_u32, 800_u32, ui::Direction::Rtl),
    ] {
        let (state, db_id) = seed_authoring_doc(false);
        let (platform, app, win, headless) = open_authoring_window(
            w_px,
            h_px,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        app.update(|cx| {
            win.update(cx, |_, w, _| w.set_root_layout_direction(direction))
                .unwrap();
        });
        open_column_number_formats(&app, win, &db_id);
        tick();

        let (inc_pt, gbp_pt) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
                let sub = overlay
                    .submenu_bounds
                    .expect("number_format submenu bounds");
                assert!(
                    sub.x >= 0.0
                        && sub.y >= 0.0
                        && sub.right() <= w_px as f32
                        && sub.bottom() <= h_px as f32,
                    "{w_px}x{h_px} {direction:?}: submenu {sub:?} overflows viewport"
                );
                let inc = overlay
                    .hits
                    .iter()
                    .find(|h| {
                        h.kind
                            == DatabaseAuthoringHitKind::ColumnAction(
                                ColumnAction::AdjustNumberDecimals { delta: 1 },
                            )
                    })
                    .expect("increase decimals hit");
                let gbp = overlay
                    .hits
                    .iter()
                    .find(|h| {
                        h.kind
                            == DatabaseAuthoringHitKind::ColumnAction(
                                ColumnAction::SetNumberFormat(NumberFormat::BritishPound),
                            )
                    })
                    .expect("British Pound hit");
                for rect in [inc.rect, gbp.rect] {
                    assert!(
                        rect.x >= sub.x
                            && rect.y >= sub.y
                            && rect.right() <= sub.right()
                            && rect.bottom() <= sub.bottom(),
                        "{w_px}x{h_px} {direction:?}: target {rect:?} outside submenu {sub:?}"
                    );
                }
                (
                    point(
                        px(inc.rect.x + inc.rect.w * 0.5),
                        px(inc.rect.y + inc.rect.h * 0.5),
                    ),
                    point(
                        px(gbp.rect.x + gbp.rect.w * 0.5),
                        px(gbp.rect.y + gbp.rect.h * 0.5),
                    ),
                )
            })
            .unwrap()
        });

        headless.simulate_click(inc_pt);
        tick();
        headless.simulate_click(gbp_pt);
        tick();
        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let db = v.database_data(&db_id).unwrap();
                let col = db.columns.iter().find(|c| c.id == "col-budget").unwrap();
                assert_eq!(col.data["decimal"], 1, "{w_px}x{h_px} {direction:?}");
                assert_eq!(
                    col.data["format"], "currencyGBP",
                    "{w_px}x{h_px} {direction:?}"
                );
                assert_eq!(
                    strip_bidi_isolates(&format_number_cell(1200.0, &col.data)),
                    "\u{00A3}1,200.0",
                    "{w_px}x{h_px} {direction:?}"
                );
            })
            .unwrap();
        });
    }
}

#[test]
fn number_format_submenu_scrolls_independently_on_short_800x240_viewport_ltr_and_rtl() {
    for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
        let (state, db_id) = seed_authoring_doc(false);
        let (platform, app, win, headless) = open_authoring_window(
            800,
            240,
            PlaygroundOptions {
                theme: PlaygroundTheme::Light,
                ..Default::default()
            },
            state,
        );
        let tick = || {
            platform.run_until_parked();
            headless.request_frame();
            platform.run_until_parked();
        };
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                w.set_root_layout_direction(direction);
                if let Some(block) = v.flow_layout().and_then(|l| l.block(&db_id).cloned()) {
                    v.scroll_y = block.y;
                    let vis_x = block.body.code_scroll.map_or(8.0, |cs| cs.area.x);
                    if let Some(hit) = v.flow.database_authoring_hits(&db_id).iter().find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::OpenColumnMenu { column_id }
                                if column_id == "col-budget"
                        )
                    }) {
                        let target_x = (hit.rect.x - vis_x - 20.0).max(0.0);
                        v.scroll_database_x(&db_id, target_x, cx);
                    }
                }
                cx.notify();
            })
            .unwrap();
        });
        tick();

        // Click the `col-budget` header to open the column menu.
        let header_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let hit = v
                    .flow
                    .database_authoring_hits(&db_id)
                    .iter()
                    .find(|h| {
                        matches!(
                            &h.kind,
                            DatabaseAuthoringHitKind::OpenColumnMenu { column_id }
                                if column_id == "col-budget"
                        )
                    })
                    .expect("col-budget header hit");
                let screen = v
                    .database_clipped_local_rect_to_screen(&db_id, hit.rect, hit.scrolls_x, w)
                    .expect("col-budget header on screen");
                point(px(screen.x + screen.w * 0.5), px(screen.y + screen.h * 0.5))
            })
            .unwrap()
        });
        headless.simulate_click(header_pt);
        tick();

        // Click `Number Format >` in the column menu to open the submenu.
        let nf_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                popover_hit_center(
                    v,
                    w,
                    |k| {
                        *k == DatabaseAuthoringHitKind::ColumnAction(
                            ColumnAction::ToggleNumberFormat,
                        )
                    },
                    "Number Format row",
                )
            })
            .unwrap()
        });
        headless.simulate_click(nf_pt);
        tick();

        // Verify submenu fits inside 800x240, has positive scroll limit, keeps top bar visible,
        // and does not initially expose British Pound.
        let (sub_center, inc_y_before) = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let layout = v.flow_layout().unwrap();
                let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
                let sub = overlay.submenu_bounds.expect("submenu bounds");
                assert!(
                    sub.x >= 0.0 && sub.y >= 0.0 && sub.right() <= 800.0 && sub.bottom() <= 240.0,
                    "{direction:?}: submenu {sub:?} overflows 800x240"
                );
                assert!(
                    overlay.submenu_scroll_limit > 0.0,
                    "{direction:?}: expected scrollable submenu on 800x240"
                );
                let inc = overlay
                    .hits
                    .iter()
                    .find(|h| {
                        h.kind
                            == DatabaseAuthoringHitKind::ColumnAction(
                                ColumnAction::AdjustNumberDecimals { delta: 1 },
                            )
                    })
                    .expect("top decimal bar must stay visible");
                assert!(
                    !overlay.hits.iter().any(|h| {
                        h.kind
                            == DatabaseAuthoringHitKind::ColumnAction(
                                ColumnAction::SetNumberFormat(NumberFormat::BritishPound),
                            )
                    }),
                    "{direction:?}: British Pound should start below fold on 800x240"
                );
                (
                    point(px(sub.x + sub.w * 0.5), px(sub.y + sub.h * 0.5)),
                    inc.rect.y,
                )
            })
            .unwrap()
        });

        // Scroll wheel inside the submenu to reach the bottom.
        headless.dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: sub_center,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-240.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }));
        tick();

        // Submenu stays open, parent menu did not scroll, top decimal bar stayed fixed,
        // and British Pound is now visible inside the submenu and clickable.
        let gbp_pt = app.update(|cx| {
            win.update(cx, |v, w, _| {
                let auth = &v.flow.database_state.state_for(&db_id).authoring;
                assert!(
                    auth.number_format_open,
                    "{direction:?}: scrolling submenu must not close it"
                );
                assert_eq!(
                    auth.toolbar_scroll_y, 0.0,
                    "{direction:?}: scrolling submenu must not scroll parent column menu"
                );
                assert!(
                    auth.column_submenu_scroll_y > 0.0,
                    "{direction:?}: submenu scroll offset must advance"
                );
                let layout = v.flow_layout().unwrap();
                let (_, overlay) = v.database_popover_overlay(&layout, w).unwrap();
                let sub = overlay.submenu_bounds.expect("submenu bounds");
                let inc = overlay
                    .hits
                    .iter()
                    .find(|h| {
                        h.kind
                            == DatabaseAuthoringHitKind::ColumnAction(
                                ColumnAction::AdjustNumberDecimals { delta: 1 },
                            )
                    })
                    .expect("top decimal bar must stay fixed after scrolling");
                assert_eq!(inc.rect.y, inc_y_before);
                let gbp = overlay
                    .hits
                    .iter()
                    .find(|h| {
                        h.kind
                            == DatabaseAuthoringHitKind::ColumnAction(
                                ColumnAction::SetNumberFormat(NumberFormat::BritishPound),
                            )
                    })
                    .expect("British Pound must be visible after scrolling");
                assert!(
                    gbp.rect.y >= sub.y && gbp.rect.bottom() <= sub.bottom(),
                    "{direction:?}: British Pound {:?} outside submenu {:?}",
                    gbp.rect,
                    sub
                );
                point(
                    px(gbp.rect.x + gbp.rect.w * 0.5),
                    px(gbp.rect.y + gbp.rect.h * 0.5),
                )
            })
            .unwrap()
        });

        headless.simulate_click(gbp_pt);
        tick();

        app.update(|cx| {
            win.update(cx, |v, _, _| {
                let db = v.database_data(&db_id).unwrap();
                let col = db.columns.iter().find(|c| c.id == "col-budget").unwrap();
                assert_eq!(
                    col.data["format"], "currencyGBP",
                    "{direction:?}: clicking British Pound after scrolling must persist"
                );
                assert!(
                    !v.flow
                        .database_state
                        .state_for(&db_id)
                        .authoring
                        .number_format_open
                );
            })
            .unwrap();
        });
    }
}
