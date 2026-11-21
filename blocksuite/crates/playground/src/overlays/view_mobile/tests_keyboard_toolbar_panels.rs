use std::{cell::Cell, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

use crate::{
    FormFactor, PlaygroundMode, PlaygroundOptions, SelectionEndpointAnchor,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{
        ActiveSelection, KEYBOARD_TOOLBAR_HEIGHT, KeyboardToolbarAction, KeyboardToolbarLevel,
        KeyboardToolbarPanel, OverlayEvent, SlashCommand,
    },
};

use super::{
    tests::MobileSession,
    tests_keyboard_ime::{select_body, setup_caption},
};

pub(super) fn open_phone() -> MobileSession {
    MobileSession::open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    )
}

fn with_view<R>(
    session: &MobileSession,
    f: impl FnOnce(
        &mut crate::PlaygroundView,
        &mut ui::Window,
        &mut ui::Context<crate::PlaygroundView>,
    ) -> R,
) -> R {
    session
        .app
        .update(|cx| session.window.update(cx, f).unwrap())
}

fn set_ime(session: &MobileSession, height: f32) {
    with_view(session, |v, _, cx| {
        v.set_host_ime_bottom(height);
        cx.notify();
    });
}

fn reset_toolbar_with_panel(session: &MobileSession) {
    select_body(session);
    let ready = session.frame();
    session.click_id(&ready, "overlay.keyboard_toolbar.more_panel");
    assert!(!session.view(|v| v.wants_software_keyboard()));
    assert!(session.view(|v| v.overlays().keyboard_toolbar_active_panel().is_some()));
}

pub(super) fn reset_toolbar_dismissed(session: &MobileSession) {
    select_body(session);
    let ready = session.frame();
    session.click_id(&ready, "overlay.keyboard_toolbar.dismiss");
    assert!(!session.view(|v| v.wants_software_keyboard()));
    assert!(session.view(|v| v.keyboard_toolbar_visible()));
}

#[cfg(test)]
mod icon_specs {
    #[test]
    fn mobile_toolbar_specs_resolve_to_generated_icons() {
        use crate::overlays::{
            DEFAULT_KEYBOARD_TOOLBAR_ITEMS, MORE_TOOL_PANEL_GROUPS, TEXT_SUB_TOOLBAR_ITEMS,
            TURN_INTO_PANEL_ITEMS,
        };

        let names = DEFAULT_KEYBOARD_TOOLBAR_ITEMS
            .iter()
            .chain(&TEXT_SUB_TOOLBAR_ITEMS)
            .map(|spec| spec.icon())
            .chain(
                MORE_TOOL_PANEL_GROUPS
                    .iter()
                    .flat_map(|group| group.items)
                    .map(|spec| spec.icon),
            )
            .chain(TURN_INTO_PANEL_ITEMS.iter().map(|spec| spec.icon))
            .chain([
                "TextColorIcon",
                "TextBackgroundDuotoneIcon",
                "CloseIcon",
                "ArrowLeftBigIcon",
            ]);

        for name in names {
            assert!(
                !blocksuite_editor::theme::IconPaint::named(name)
                    .svg_str()
                    .is_empty(),
                "{name}"
            );
        }
    }
}

#[test]
fn panel_replaces_keyboard_slot_clamped_and_hides_software_keyboard() {
    for (width, height, form_factor, kb_height, expected_panel_h) in [
        (390, 844, FormFactor::Desktop, None, 330.0_f32),
        (390, 844, FormFactor::Phone, Some(290.0), 290.0_f32),
        (844, 390, FormFactor::Phone, None, 269.0_f32),
        (844, 390, FormFactor::Phone, Some(290.0), 269.0_f32),
        (844, 390, FormFactor::Phone, Some(210.0), 210.0_f32),
    ] {
        let session = MobileSession::open_with_options(
            width,
            height,
            PlaygroundOptions::for_form_factor(form_factor),
        );
        select_body(&session);
        if let Some(kb) = kb_height {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.set_host_ime_bottom(kb);
                        cx.notify();
                    })
                    .unwrap();
            });
            let _ = session.frame();
        }
        assert!(session.view(|v| v.wants_software_keyboard()));

        // Opening `+` panel hides software keyboard and docks panel at bottom in keyboard area.
        let before_panel = session.frame();
        session.click_id(&before_panel, "overlay.keyboard_toolbar.more_panel");
        assert!(
            !session.view(|v| v.wants_software_keyboard()),
            "{width}x{height} kb={kb_height:?}: opening panel must set wants_software_keyboard == false"
        );
        if kb_height.is_some() {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.set_host_ime_bottom(0.0);
                        cx.notify();
                    })
                    .unwrap();
            });
        }
        let panel_frame = session.frame();
        let panel = panel_frame.elements["overlay.keyboard_toolbar.panel"].bounds;
        let bar = panel_frame.elements["overlay.keyboard_toolbar"].bounds;
        assert_eq!(
            panel.height, expected_panel_h,
            "{width}x{height} kb={kb_height:?}"
        );
        assert_eq!(
            (panel.y + panel.height).round(),
            height as f32,
            "{width}x{height}: panel must dock at window bottom"
        );
        assert_eq!(
            (bar.y + bar.height).round(),
            panel.y.round(),
            "{width}x{height}: toolbar must sit flush above panel"
        );
        assert!(
            bar.y >= crate::TOPBAR_HEIGHT,
            "{width}x{height}: toolbar must never overlap topbar"
        );
        assert_eq!(bar.height, KEYBOARD_TOOLBAR_HEIGHT);

        // Closing panel restores wants_software_keyboard == true.
        session.click_id(&panel_frame, "overlay.keyboard_toolbar.more_panel");
        assert!(
            session.view(|v| v.wants_software_keyboard()),
            "{width}x{height}: closing panel must re-request software keyboard"
        );
    }
}

#[test]
fn dismiss_animation_frames_keep_last_keyboard_height() {
    let session = open_phone();
    select_body(&session);
    set_ime(&session, 290.0);
    let up = session.frame();

    // Opening `+` while system keyboard eases down (290 -> 180 -> 70 -> 12 -> 0):
    // panel height stays locked to 290.0 on every intermediate frame and after zero.
    session.click_id(&up, "overlay.keyboard_toolbar.more_panel");
    for h in [290.0_f32, 180.0, 70.0, 12.0, 0.0] {
        set_ime(&session, h);
        let panel = session.frame().elements["overlay.keyboard_toolbar.panel"].bounds;
        assert_eq!(
            panel.height.round(),
            290.0,
            "panel height shrunk during keyboard dismiss animation frame kb={h}"
        );
    }

    // Re-focus text after dismiss easing completes without a panel open: still keeps 290.0.
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    for h in [290.0_f32, 180.0, 70.0, 12.0, 0.0] {
        set_ime(&session, h);
        let _ = session.frame();
    }
    select_body(&session);
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    let after_easing = session.frame().elements["overlay.keyboard_toolbar.panel"].bounds;
    assert_eq!(
        after_easing.height.round(),
        290.0,
        "remembered height must remain 290px after dismiss easing"
    );

    // Fresh show cycle from 0 updates peak height to the new steady height (210.0).
    for h in [120.0_f32, 210.0] {
        set_ime(&session, h);
        let _ = session.frame();
    }
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    let new_cycle = session.frame().elements["overlay.keyboard_toolbar.panel"].bounds;
    assert_eq!(
        new_cycle.height.round(),
        210.0,
        "fresh show cycle must adapt panel height to new peak 210px"
    );
}

#[test]
fn dismiss_toggles_software_keyboard_only_and_blur_closes_toolbar() {
    let session = MobileSession::open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    select_body(&session);
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, _, cx| {
                v.set_host_ime_bottom(290.0);
                cx.notify();
            })
            .unwrap();
    });
    let up_frame = session.frame();
    assert!(session.view(|v| v.wants_software_keyboard()));
    assert!(up_frame.elements.contains_key("overlay.keyboard_toolbar"));

    // 1st click on keyboard button hides system keyboard ONLY, keeping toolbar mounted.
    session.click_id(&up_frame, "overlay.keyboard_toolbar.dismiss");
    assert!(!session.view(|v| v.wants_software_keyboard()));
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, _, cx| {
                v.set_host_ime_bottom(0.0);
                cx.notify();
            })
            .unwrap();
    });
    let hidden_frame = session.frame();
    let bar = hidden_frame
        .elements
        .get("overlay.keyboard_toolbar")
        .expect("toolbar must remain visible after Dismiss hides keyboard");
    assert_eq!((bar.bounds.y + bar.bounds.height).round(), 844.0);
    assert!(!session.view(|v| v.wants_software_keyboard()));

    // 2nd click on keyboard button raises system keyboard again.
    session.click_id(&hidden_frame, "overlay.keyboard_toolbar.dismiss");
    assert!(session.view(|v| v.wants_software_keyboard()));

    // Clicking non-editable block / clearing selection closes the toolbar completely.
    session.edit(|page| {
        page.add_block(
            "toolbar-div",
            BlockSpec::Divider,
            Some("showcase-note"),
            Some(1),
            7_000_000,
        )
        .unwrap();
    });
    let div_frame = session.frame();
    session.click_id(&div_frame, "page.block.toolbar-div");
    let after_non_editable = session.frame();
    assert!(
        !after_non_editable
            .elements
            .contains_key("overlay.keyboard_toolbar"),
        "clicking outside editable text must close keyboard toolbar"
    );

    // Explicit focus loss (e.g., another FocusHandle) also closes the toolbar.
    select_body(&session);
    assert!(
        session
            .frame()
            .elements
            .contains_key("overlay.keyboard_toolbar")
    );
    let external = session.app.update(|cx| cx.focus_handle());
    session.app.update(|cx| {
        session
            .window
            .update(cx, |_, window, cx| {
                window.focus(&external, cx);
                cx.notify();
            })
            .unwrap();
    });
    assert!(
        !session
            .frame()
            .elements
            .contains_key("overlay.keyboard_toolbar"),
        "losing focus to another control must close keyboard toolbar"
    );
    drop(external);
}

#[test]
fn keyboard_reappearance_closes_panel_and_opening_panel_scrolls_block_into_view() {
    let session = MobileSession::open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    setup_caption(&session);
    session.edit(|page| {
        page.add_block(
            "scroll-target",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Bottom editing target block".into(),
            },
            Some("showcase-note"),
            None,
            7_100_000,
        )
        .unwrap();
    });
    let _ = session.frame();

    // Place target block near y=680 (covered by 330px panel + 52px toolbar = y>=462).
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, _, cx| {
                let layout = v.flow_layout().unwrap();
                let blk = layout.block("scroll-target").unwrap();
                v.scroll_y = (blk.y + v.topbar_height() - 680.0).max(0.0);
                v.editor.selection =
                    Some(DocumentSelection::caret(DocPoint::new("scroll-target", 0)));
                v.editor.reveal = false;
                cx.notify();
            })
            .unwrap();
    });
    let before = session.frame();
    let before_blk = before.elements["page.block.scroll-target"].bounds;
    assert!(
        before_blk.y >= 462.0,
        "fixture block must start below toolbar+panel top"
    );

    // Opening `+` panel scrolls the focused block & caret above toolbar + panel.
    session.click_id(&before, "overlay.keyboard_toolbar.more_panel");
    let opened = session.frame();
    let bar = opened.elements["overlay.keyboard_toolbar"].bounds;
    let caret = opened.elements["page.local_caret"].bounds;
    let blk = opened.elements["page.block.scroll-target"].bounds;
    assert!(
        caret.y + caret.height <= bar.y + 0.5 && blk.y + blk.height <= bar.y + 0.5,
        "focused block ({blk:?}) and caret ({caret:?}) must scroll above bar ({bar:?})"
    );
    assert!(session.view(|v| v.overlays().keyboard_toolbar_active_panel().is_some()));

    // System keyboard reappearing (`ime_bottom` 0 -> 290) auto-closes the open panel.
    session.app.update(|cx| {
        session
            .window
            .update(cx, |v, _, cx| {
                v.set_host_ime_bottom(290.0);
                cx.notify();
            })
            .unwrap();
    });
    let kb_back = session.frame();
    assert_eq!(
        session.view(|v| v.overlays().keyboard_toolbar_active_panel()),
        None,
        "keyboard reappearing must auto-close open tool panel"
    );
    assert!(
        !kb_back
            .elements
            .contains_key("overlay.keyboard_toolbar.panel")
    );
    let bar_above_kb = kb_back.elements["overlay.keyboard_toolbar"].bounds;
    assert_eq!(
        (bar_above_kb.y + bar_above_kb.height).round(),
        844.0 - 290.0
    );
}

#[test]
fn title_focus_shows_keyboard_toolbar_and_safely_gates_invalid_actions() {
    let session = MobileSession::open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    let initial = session.frame();
    session.click_id(&initial, "page.title_block");
    let frame = session.frame();
    assert!(
        frame.elements.contains_key("overlay.keyboard_toolbar"),
        "focusing document title must show KeyboardToolbar"
    );
    assert!(session.view(|v| v.wants_software_keyboard()));

    // Non-collapsed selection inside Title must NOT autoShow `Aa` formatting sub-toolbar.
    session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
        block_id: "showcase-page".into(),
        start_utf16: 0,
        end_utf16: 6,
    })));
    let sel_frame = session.frame();
    assert_eq!(
        session.view(|v| v.overlays().keyboard_toolbar_level()),
        KeyboardToolbarLevel::Main
    );
    assert!(
        sel_frame
            .elements
            .contains_key("overlay.keyboard_toolbar.text_style")
            && session.view(|v| {
                v.overlays()
                    .is_keyboard_toolbar_action_disabled(KeyboardToolbarAction::OpenTextSubToolbar)
            }),
        "Aa formatting sub-toolbar must be disabled on Title"
    );

    // Invalid block/format actions on Title are disabled and safely no-op without panic.
    let before_title = session.text("showcase-page").plain;
    let before_blocks = session.block_count("showcase-note");
    for invalid in [
        KeyboardToolbarAction::OpenTextSubToolbar,
        KeyboardToolbarAction::Bold,
        KeyboardToolbarAction::ToggleTurnIntoPanel,
        KeyboardToolbarAction::ToggleHighlightPanel,
        KeyboardToolbarAction::Indent,
        KeyboardToolbarAction::Outdent,
        KeyboardToolbarAction::Duplicate,
        KeyboardToolbarAction::Delete,
        KeyboardToolbarAction::Slash(SlashCommand::Paragraph(ParagraphType::H1)),
        KeyboardToolbarAction::Slash(SlashCommand::Divider),
        KeyboardToolbarAction::Table,
        KeyboardToolbarAction::InlineMath,
    ] {
        assert!(
            session.view(|v| v.overlays().is_keyboard_toolbar_action_disabled(invalid)),
            "{invalid:?} must be disabled when Title is focused"
        );
        session.overlay(OverlayEvent::KeyboardToolbar(invalid));
    }
    assert_eq!(session.text("showcase-page").plain, before_title);
    assert_eq!(session.block_count("showcase-note"), before_blocks);

    // Valid actions on Title (typing, Undo, Redo, Date, Dismiss) work cleanly.
    session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
        "showcase-page",
        before_title.encode_utf16().count(),
    ))));
    session.type_into_field("!");
    assert_eq!(
        session.text("showcase-page").plain,
        format!("{before_title}!")
    );
    session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Undo));
    assert_eq!(session.text("showcase-page").plain, before_title);
    session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Redo));
    assert_eq!(
        session.text("showcase-page").plain,
        format!("{before_title}!")
    );
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.dismiss");
    assert!(!session.view(|v| v.wants_software_keyboard()));
    assert!(
        session
            .frame()
            .elements
            .contains_key("overlay.keyboard_toolbar")
    );
}

#[test]
fn public_visibility_and_more_panel_action_cleanup() {
    let session = MobileSession::open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    let image_picks = Rc::new(Cell::new(0usize));
    let attachment_picks = Rc::new(Cell::new(0usize));
    {
        let image_picks = image_picks.clone();
        let attachment_picks = attachment_picks.clone();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |v, _, _| {
                    v.set_image_picker(Some(Rc::new(move || {
                        image_picks.set(image_picks.get() + 1);
                    })));
                    v.set_attachment_picker(Some(Rc::new(move || {
                        attachment_picks.set(attachment_picks.get() + 1);
                    })));
                })
                .unwrap();
        });
    }

    assert!(!session.view(|v| v.keyboard_toolbar_visible()));
    select_body(&session);
    let _ = session.frame();
    assert!(session.view(|v| v.keyboard_toolbar_visible()));

    // `More` panel `Copy`, `Duplicate`, and `Delete` collapse the panel cleanly.
    for action in [
        KeyboardToolbarAction::Copy,
        KeyboardToolbarAction::Duplicate,
        KeyboardToolbarAction::Delete,
    ] {
        let f = session.frame();
        session.click_id(&f, "overlay.keyboard_toolbar.more_panel");
        assert!(session.view(|v| v.overlays().keyboard_toolbar_active_panel().is_some()));
        assert!(session.view(|v| v.keyboard_toolbar_visible()));
        session.overlay(OverlayEvent::KeyboardToolbar(action));
        let _ = session.frame();
        assert_eq!(
            session.view(|v| v.overlays().keyboard_toolbar_active_panel()),
            None,
            "{action:?} must close open More panel"
        );
        assert!(session.view(|v| v.keyboard_toolbar_visible()));
    }

    // `Dismiss` keeps toolbar mounted so `keyboard_toolbar_visible()` stays true.
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.dismiss");
    let _ = session.frame();
    assert!(!session.view(|v| v.wants_software_keyboard()));
    assert!(session.view(|v| v.keyboard_toolbar_visible()));

    // `Image` and `Attachment` from `More` close the panel before launching system pickers.
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    assert!(session.view(|v| v.overlays().keyboard_toolbar_active_panel().is_some()));
    session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Image));
    let _ = session.frame();
    assert_eq!(image_picks.get(), 1);
    assert_eq!(
        session.view(|v| v.overlays().keyboard_toolbar_active_panel()),
        None
    );

    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    session.overlay(OverlayEvent::KeyboardToolbar(
        KeyboardToolbarAction::Attachment,
    ));
    let _ = session.frame();
    assert_eq!(attachment_picks.get(), 1);
    assert_eq!(
        session.view(|v| v.overlays().keyboard_toolbar_active_panel()),
        None
    );

    // Clearing selection turns `keyboard_toolbar_visible()` false.
    session.overlay(OverlayEvent::SetSelection(None));
    let _ = session.frame();
    assert!(!session.view(|v| v.keyboard_toolbar_visible()));
}

#[test]
fn keyboard_restore_entrypoints_clear_dismissed_state_and_close_panels() {
    let cases: [(&str, fn(&MobileSession)); 12] = [
        ("focus_collapsed_for_text_hit", |session| {
            reset_toolbar_dismissed(session);
            let b = session.frame().elements["page.block.showcase-intro"].bounds;
            with_view(session, |v, w, cx| {
                let _ = v.focus_collapsed_for_text_hit(b.x + 12.0, b.y + b.height * 0.5, w, cx);
            });
        }),
        ("select_word_at_viewport_point", |session| {
            reset_toolbar_dismissed(session);
            let b = session.frame().elements["page.block.showcase-intro"].bounds;
            with_view(session, |v, w, cx| {
                assert!(v.select_word_at_viewport_point(b.x + 12.0, b.y + b.height * 0.5, w, cx));
            });
        }),
        ("restore_software_keyboard_on_focus", |session| {
            reset_toolbar_dismissed(session);
            with_view(session, |v, _, _| v.restore_software_keyboard_on_focus());
        }),
        ("select_between_anchors", |session| {
            reset_toolbar_dismissed(session);
            with_view(session, |v, w, cx| {
                assert!(v.select_between_anchors(
                    SelectionEndpointAnchor::Doc(DocPoint::new("showcase-intro", 0)),
                    SelectionEndpointAnchor::Doc(DocPoint::new("showcase-intro", 4)),
                    w,
                    cx,
                ));
            });
        }),
        ("focus_caption", |session| {
            setup_caption(session);
            reset_toolbar_dismissed(session);
            with_view(session, |v, w, cx| {
                v.focus_caption("ime-caption".into(), None, 1, false, w, cx);
            });
        }),
        ("focus_iframe_url_prompt", |session| {
            reset_toolbar_dismissed(session);
            with_view(session, |v, w, cx| {
                v.focus_iframe_url_prompt("showcase-intro".into(), w, cx);
            });
        }),
        ("edgeless_begin_inline_edit", |session| {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.edgeless_readonly = false;
                        v.set_mode(PlaygroundMode::Edgeless, w, cx);
                    })
                    .unwrap();
            });
            let _ = session.frame();
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.set_software_keyboard_visible(false, cx);
                        assert!(!v.wants_software_keyboard());
                        assert!(v.edgeless_begin_inline_edit("showcase-frame", w, cx));
                    })
                    .unwrap();
            });
        }),
        ("set_software_keyboard_visible_true", |session| {
            reset_toolbar_dismissed(session);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.set_software_keyboard_visible(true, cx);
                    })
                    .unwrap();
            });
        }),
        ("open_and_back_text_subtoolbar_with_panel", |session| {
            reset_toolbar_with_panel(session);
            session.overlay(OverlayEvent::KeyboardToolbar(
                KeyboardToolbarAction::OpenTextSubToolbar,
            ));
            assert!(session.view(|v| v.wants_software_keyboard()));
            assert_eq!(
                session.view(|v| v.overlays().keyboard_toolbar_active_panel()),
                None
            );

            // Re-open `TurnInto` inside `Aa`, then return via `BackToMainToolbar`.
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, _, cx| {
                        v.overlays
                            .toggle_keyboard_toolbar_panel(KeyboardToolbarPanel::TurnInto);
                        cx.notify();
                    })
                    .unwrap();
            });
            let _ = session.frame();
            assert!(!session.view(|v| v.wants_software_keyboard()));
            session.overlay(OverlayEvent::KeyboardToolbar(
                KeyboardToolbarAction::BackToMainToolbar,
            ));
        }),
        ("pointer_tap_editable_body_while_panel_open", |session| {
            reset_toolbar_with_panel(session);
            let panel_frame = session.frame();
            session.click_id(&panel_frame, "page.block.showcase-intro");
        }),
        ("focus_table_cell_after_dismiss", |session| {
            let tbl = BlockSpec::Table {
                rows: vec![vec!["Cell A".into(), "Cell B".into()]],
            };
            session.edit(|p| {
                p.add_block(
                    "restore-tbl",
                    tbl,
                    Some("showcase-note"),
                    Some(1),
                    7_200_000,
                )
                .unwrap();
            });
            reset_toolbar_dismissed(session);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.focus_table_cell(
                            "restore-tbl".into(),
                            "row-0".into(),
                            "col-0".into(),
                            None,
                            w,
                            cx,
                        );
                    })
                    .unwrap();
            });
        }),
        ("database_input_after_dismiss", |session| {
            reset_toolbar_dismissed(session);
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| {
                        v.database_readonly = false;
                        v.flow.database_state.mobile_readonly = false;
                        v.flow
                            .database_state
                            .authoring_mut("showcase-database")
                            .active_cell = Some(blocksuite_editor::database::ActiveCellEditor {
                            row_id: "showcase-db-row-1".into(),
                            column_id: "title".into(),
                            col_type: "title".into(),
                            draft: "Task Title".into(),
                            error: None,
                            select_filter: String::new(),
                            calendar_day_index: None,
                        });
                        v.sync_database_authoring_input(Some(w), cx);
                    })
                    .unwrap();
            });
        }),
    ];

    for (name, trigger) in cases {
        let session = open_phone();
        trigger(&session);
        let _ = session.frame();
        assert!(
            session.view(|v| v.wants_software_keyboard()),
            "{name}: wants_software_keyboard() must recover to true"
        );
        assert_eq!(
            session.view(|v| v.overlays().keyboard_toolbar_active_panel()),
            None,
            "{name}: docked keyboard tool panel must close"
        );
    }
}

#[test]
#[ignore = "writes headless keyboard toolbar panel PNG evidence to the requested directory"]
fn render_keyboard_toolbar_panel_evidence() {
    let dir = std::path::PathBuf::from(std::env::var_os("KEYBOARD_IME_EVIDENCE_DIR").unwrap());
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Portrait 390x844: keyboard up (290) -> `+` panel replaces keyboard slot -> Dismiss keeps bar.
    let session = open_phone();
    select_body(&session);
    set_ime(&session, 290.0);
    session.save_png(&dir.join("kb-01-kb-290-up.png"), "Keyboard 290 up");

    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    set_ime(&session, 0.0);
    session.save_png(
        &dir.join("kb-02-more-panel-290-slot.png"),
        "More panel in 290px keyboard slot",
    );

    session.click_id(&session.frame(), "overlay.keyboard_toolbar.more_panel");
    session.click_id(&session.frame(), "overlay.keyboard_toolbar.dismiss");
    session.save_png(
        &dir.join("kb-03-dismissed-toolbar-kept.png"),
        "Keyboard dismissed with toolbar kept",
    );

    // 2. Landscape 844x390: `+` panel clamped safely below topbar.
    let landscape = MobileSession::open_with_options(
        844,
        390,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    select_body(&landscape);
    landscape.click_id(&landscape.frame(), "overlay.keyboard_toolbar.more_panel");
    landscape.save_png(
        &dir.join("kb-04-landscape-more-panel.png"),
        "Landscape clamped More panel",
    );

    // 3. Title focused showing KeyboardToolbar with invalid actions disabled.
    let title_session = open_phone();
    let f0 = title_session.frame();
    title_session.click_id(&f0, "page.title_block");
    title_session.save_png(
        &dir.join("kb-05-title-focused-toolbar.png"),
        "Title focused KeyboardToolbar",
    );
}
