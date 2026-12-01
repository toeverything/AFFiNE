#![cfg(not(target_family = "wasm"))]

use affine_store::directory::DocMode;
use blocksuite_editor::{
    DocLinkIcon, JournalDay, block_flow::block_drawn_link_snapshot, rich_text::DecorationKind,
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui_tokens::ThemeMode;

use super::display_tests::{TODAY, TOMORROW, ref_op, text_op};
use crate::{DesktopAppState, editor_host::tests::open_test_shell};

#[test]
fn mounted_desktop_split_synced_embed_refreshes_nested_table_inline_and_card_icons_while_reusing_plain_blocks()
 {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
    state.sidebar.open = false;

    let target_doc = state
        .store
        .create_doc("Sync Target Page", DocMode::Page, None, 3_000);
    let synced_b = state
        .store
        .create_doc("Embedded Synced Source", DocMode::Page, None, 3_100);
    let synced_d = state
        .store
        .create_doc("Depth Two Synced Doc", DocMode::Page, None, 3_150);
    let direct_doc = state
        .store
        .create_doc("Direct Split Right", DocMode::Page, None, 3_200);
    let host_a = state
        .store
        .create_doc("Host A Split Left", DocMode::Page, None, 3_300);

    let add_content = |state: &mut DesktopAppState,
                       doc_id: &str,
                       client_id: u64,
                       f: &dyn Fn(&mut PageDocSession, &str)| {
        let note_id = state.store.get_doc(doc_id).unwrap().note_id.clone();
        let mut page = PageDocSession::new(doc_id, client_id).unwrap();
        let base_bytes = state
            .store
            .get_doc(doc_id)
            .unwrap()
            .try_session()
            .unwrap()
            .encode_update_v1()
            .unwrap();
        page.apply_remote_update_v1(&base_bytes).unwrap();
        let sv = page.encode_state_vector_v1().unwrap();
        f(&mut page, &note_id);
        let diff = page.encode_diff_v1(&sv).unwrap();
        assert!(state.store.apply_remote_doc_update(doc_id, &diff));
    };

    // Depth-2 child synced doc `D` -> references `@C` and loops back to `host_a` (cycle guard).
    add_content(&mut state, &synced_d, 910, &|page, note_id| {
        page.add_block(
            "d-ref",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some(note_id),
            None,
            10_000,
        )
        .unwrap();
        page.apply_text_delta(
            "d-ref",
            "prop:text",
            &[text_op("Deep: "), ref_op(&target_doc, None, None)],
            10_010,
        )
        .unwrap();
        page.add_block(
            "d-cycle",
            BlockSpec::EmbedSyncedDoc {
                page_id: host_a.clone(),
                caption: String::new(),
            },
            Some(note_id),
            None,
            10_020,
        )
        .unwrap();
    });

    // Embedded doc `B` -> Table cell `@C`, Paragraph `@C` & `@today`, EmbedLinkedDoc(C), EmbedSyncedDoc(D), self-cycle.
    add_content(&mut state, &synced_b, 911, &|page, note_id| {
        page.add_block(
            "b-table",
            BlockSpec::Table {
                rows: vec![vec![String::new(), "Plain Cell".into()]],
            },
            Some(note_id),
            None,
            10_100,
        )
        .unwrap();
        let tbl = page.read_table_block("b-table").unwrap().unwrap();
        page.apply_table_cell_text_delta(
            "b-table",
            &tbl.rows[0].row_id,
            &tbl.columns[0].column_id,
            &[text_op("Cell: "), ref_op(&target_doc, None, None)],
            10_110,
        )
        .unwrap();

        page.add_block(
            "b-para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some(note_id),
            None,
            10_120,
        )
        .unwrap();
        page.apply_text_delta(
            "b-para",
            "prop:text",
            &[
                text_op("Body: "),
                ref_op(&target_doc, None, None),
                text_op(" / "),
                ref_op("doc-journal-today", None, None),
            ],
            10_130,
        )
        .unwrap();

        page.add_block(
            "b-card",
            BlockSpec::EmbedLinkedDoc {
                page_id: target_doc.clone(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            Some(note_id),
            None,
            10_140,
        )
        .unwrap();
        page.add_block(
            "b-deep",
            BlockSpec::EmbedSyncedDoc {
                page_id: synced_d.clone(),
                caption: String::new(),
            },
            Some(note_id),
            None,
            10_150,
        )
        .unwrap();
        page.add_block(
            "b-cycle-self",
            BlockSpec::EmbedSyncedDoc {
                page_id: synced_b.clone(),
                caption: String::new(),
            },
            Some(note_id),
            None,
            10_160,
        )
        .unwrap();
    });

    // Direct split right-pane doc -> inline `@C` to mirror left-pane sync.
    add_content(&mut state, &direct_doc, 912, &|page, note_id| {
        page.add_block(
            "r-ref",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some(note_id),
            None,
            10_200,
        )
        .unwrap();
        page.apply_text_delta(
            "r-ref",
            "prop:text",
            &[text_op("Direct: "), ref_op(&target_doc, None, None)],
            10_210,
        )
        .unwrap();
    });

    // Host `A` -> unrelated plain paragraph + `EmbedSyncedDoc(B)`.
    add_content(&mut state, &host_a, 913, &|page, note_id| {
        page.add_block(
            "plain-a",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Unrelated plain block in host A".into(),
            },
            Some(note_id),
            None,
            10_300,
        )
        .unwrap();
        page.add_block(
            "embed-b",
            BlockSpec::EmbedSyncedDoc {
                page_id: synced_b.clone(),
                caption: String::new(),
            },
            Some(note_id),
            None,
            10_310,
        )
        .unwrap();
    });

    state.open_doc_in_active_pane(&host_a);
    state.open_doc_in_split(&direct_doc);

    let (platform, app, handle, window) = open_test_shell(state, 1280, 900);
    let settle = || {
        for _ in 0..3 {
            window.request_frame();
            platform.run_until_parked();
        }
    };
    settle();

    let read_split = || {
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let left_id = shell.state.split.panes[0].id;
                    let right_id = shell.state.split.panes[1].id;
                    let left_entity = shell.editor_host().pane_entity(left_id).unwrap();
                    let right_entity = shell.editor_host().pane_entity(right_id).unwrap();

                    let left_view = left_entity.read(cx);
                    let left_layout = left_view.flow_layout().unwrap();
                    let embed_block = left_layout.block("embed-b").unwrap();
                    let (embed_icons, embed_texts) = block_drawn_link_snapshot(&embed_block.body);
                    let (origin, canvas_size) = left_view.canvas_rect(window);
                    let left_band = (
                        f32::from(origin.x),
                        f32::from(origin.y) + embed_block.y,
                        f32::from(origin.x) + f32::from(canvas_size.width),
                        f32::from(origin.y) + f32::from(canvas_size.height),
                    );

                    let right_view = right_entity.read(cx);
                    let right_layout = right_view.flow_layout().unwrap();
                    let right_icon = right_layout
                        .block("r-ref")
                        .unwrap()
                        .body
                        .text
                        .as_ref()
                        .unwrap()
                        .layout
                        .decorations()
                        .iter()
                        .find_map(|d| match d.kind {
                            DecorationKind::DocGlyph(icon) => Some(icon),
                            _ => None,
                        })
                        .unwrap();

                    (
                        embed_icons,
                        embed_texts,
                        left_layout.stats.laid_out,
                        left_layout.stats.reused,
                        right_icon,
                        right_layout.stats.laid_out,
                        left_band,
                    )
                })
                .unwrap()
        })
    };

    let (icons0, texts0, _, _, right0, _, left_band) = read_split();
    assert_eq!(right0, DocLinkIcon::LinkedPage);
    assert_eq!(
        icons0
            .iter()
            .filter(|i| **i == DocLinkIcon::LinkedPage)
            .count(),
        4,
        "expected Table cell, Paragraph, EmbedLinkedDoc card, and depth-2 nested Paragraph to render LinkedPage: {icons0:?}"
    );
    assert!(icons0.contains(&DocLinkIcon::Journal(JournalDay::Today)));
    assert!(texts0.iter().any(|t| t.contains("Sync Target Page")));
    let img_before = app.update(|cx| {
        handle
            .update(cx, |_, w, _| w.render_to_image().unwrap())
            .unwrap()
    });

    // 1. Toggle `target_doc` to Edgeless and rename it -> both left EmbedSyncedDoc(B) and right pane refresh.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(
                    shell
                        .state
                        .store
                        .set_doc_default_mode(&target_doc, DocMode::Edgeless)
                );
                assert!(
                    shell
                        .state
                        .store
                        .rename_doc(&target_doc, "Renamed Board C", 4_000)
                );
                cx.notify();
            })
            .unwrap();
    });
    settle();

    let (icons1, texts1, laid_out_1, reused_1, right1, right_laid_1, _) = read_split();
    assert_eq!(right1, DocLinkIcon::LinkedEdgeless);
    assert_eq!(right_laid_1, 1);
    assert_eq!(
        icons1
            .iter()
            .filter(|i| **i == DocLinkIcon::LinkedEdgeless)
            .count(),
        4,
        "all 4 nested references inside EmbedSyncedDoc must switch to LinkedEdgeless: {icons1:?}"
    );
    assert!(
        !icons1.contains(&DocLinkIcon::LinkedPage),
        "stale LinkedPage icons remained inside EmbedSyncedDoc: {icons1:?}"
    );
    assert!(texts1.iter().any(|t| t.contains("Renamed Board C")));
    assert_eq!(
        laid_out_1, 1,
        "only embed-b should relayout in host A; plain-a stays reused"
    );
    assert!(reused_1 >= 1, "expected plain-a reused: {reused_1}");

    let img_after = app.update(|cx| {
        handle
            .update(cx, |_, w, _| w.render_to_image().unwrap())
            .unwrap()
    });
    let x0 = (left_band.0.max(0.0) as u32).min(img_before.width());
    let y0 = (left_band.1.max(0.0) as u32).min(img_before.height());
    let x1 = (left_band.2.max(0.0) as u32).min(img_before.width());
    let y1 = (left_band.3.max(0.0) as u32).min(img_before.height());
    let mut embed_pixels_changed = false;
    for y in y0..y1 {
        for x in x0..x1 {
            if img_before.get_pixel(x, y) != img_after.get_pixel(x, y) {
                embed_pixels_changed = true;
                break;
            }
        }
        if embed_pixels_changed {
            break;
        }
    }
    assert!(
        embed_pixels_changed,
        "rendered EmbedSyncedDoc canvas pixels must update in host A"
    );

    // 2. Roll today_date across midnight -> nested journal icon shifts Today -> Past; plain-a stays reused.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.state.today_date = TOMORROW.into();
                cx.notify();
            })
            .unwrap();
    });
    settle();

    let (icons2, _, laid_out_2, reused_2, _, _, _) = read_split();
    assert!(icons2.contains(&DocLinkIcon::Journal(JournalDay::Past)));
    assert!(!icons2.contains(&DocLinkIcon::Journal(JournalDay::Today)));
    assert_eq!(laid_out_2, 1);
    assert!(reused_2 >= 1, "expected plain-a reused: {reused_2}");

    drop((platform, app, handle, window));
}

#[test]
fn embedded_synced_doc_resolves_host_reference_title_and_refreshes_on_rename() {
    use crate::split_view::DocViewMode;

    for mode in [DocViewMode::Edgeless, DocViewMode::Page] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
        state.sidebar.open = false;

        // Embed `doc-arch` (which links inline to `doc-sync` and `doc-board`) inside `doc-sync`.
        let embed_id = "embed-arch-self-ref";
        {
            let entry = state.store.get_doc("doc-sync").expect("doc-sync");
            let parent_id = match mode {
                DocViewMode::Edgeless => entry
                    .snapshot()
                    .root
                    .as_ref()
                    .and_then(|r| {
                        r.children
                            .iter()
                            .find(|c| c.flavour == "affine:surface")
                            .map(|c| c.id.clone())
                    })
                    .expect("doc-sync surface"),
                DocViewMode::Page => entry.note_id.clone(),
            };
            let mut page = PageDocSession::new("doc-sync", 920).unwrap();
            let base = entry.try_session().unwrap().encode_update_v1().unwrap();
            page.apply_remote_update_v1(&base).unwrap();
            let sv = page.encode_state_vector_v1().unwrap();
            let spec = BlockSpec::EmbedSyncedDoc {
                page_id: "doc-arch".into(),
                caption: String::new(),
            };
            page.add_block(embed_id, spec, Some(&parent_id), None, 3_500)
                .expect("add synced embed");
            if mode == DocViewMode::Edgeless {
                page.set_block_xywh(embed_id, [40.0, 40.0, 640.0, 360.0], 3_500)
                    .expect("set synced embed xywh");
            }
            let diff = page.encode_diff_v1(&sv).unwrap();
            assert!(state.store.apply_remote_doc_update("doc-sync", &diff));
        }

        state.open_doc_in_active_pane_with_mode("doc-sync", Some(mode));
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let settle = || {
            for _ in 0..3 {
                window.request_frame();
                platform.run_until_parked();
            }
        };
        settle();

        let read_embed_text = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let pane = shell.state.split.active().id;
                        let editor = shell.editor_host.pane_entity(pane).expect("editor");
                        let view = editor.read(cx);
                        let layout = match mode {
                            DocViewMode::Edgeless => view
                                .edgeless_surface_block_layout(embed_id)
                                .expect("edgeless synced embed layout"),
                            DocViewMode::Page => view.flow_layout().expect("page flow layout"),
                        };
                        let blk = layout.block(embed_id).expect("embed block");
                        block_drawn_link_snapshot(&blk.body).1.join("\n")
                    })
                    .unwrap()
            })
        };

        let before = read_embed_text();
        assert!(
            before.contains("Offline Sync Protocol v1"),
            "{mode:?}: expected host doc title in embedded doc-arch, got: {before:?}"
        );
        assert!(
            !before.contains("Untitled"),
            "{mode:?}: embedded self-reference must not render as Untitled: {before:?}"
        );

        let arch_rev_before = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell.state.store.get_doc("doc-arch").unwrap().revision
                })
                .unwrap()
        });

        // Rename host doc `doc-sync` and verify embedded `doc-arch` updates with zero CRDT writes
        // to `doc-arch`.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert!(
                        shell
                            .state
                            .store
                            .rename_doc("doc-sync", "Sync Protocol v2", 4_500)
                    );
                    cx.notify();
                })
                .unwrap();
        });
        settle();

        let after = read_embed_text();
        assert!(
            after.contains("Sync Protocol v2"),
            "{mode:?}: expected renamed host doc title in embedded doc-arch, got: {after:?}"
        );
        assert!(
            !after.contains("Offline Sync Protocol v1"),
            "{mode:?}: stale host title remained after rename: {after:?}"
        );
        let arch_rev_after = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell.state.store.get_doc("doc-arch").unwrap().revision
                })
                .unwrap()
        });
        assert_eq!(
            arch_rev_before, arch_rev_after,
            "{mode:?}: renaming host doc must not write to embedded doc-arch CRDT"
        );

        // Clearing the host doc title to empty must show `Untitled` instead of resurrecting any
        // prior title, still with zero CRDT writes to `doc-arch`.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    assert!(shell.state.store.rename_doc("doc-sync", "", 5_000));
                    cx.notify();
                })
                .unwrap();
        });
        settle();

        let cleared = read_embed_text();
        assert!(
            cleared.contains("Untitled"),
            "{mode:?}: expected Untitled after clearing host doc title, got: {cleared:?}"
        );
        assert!(
            !cleared.contains("Sync Protocol v2") && !cleared.contains("Offline Sync Protocol v1"),
            "{mode:?}: stale host title resurrected after clearing title: {cleared:?}"
        );
        let arch_rev_cleared = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell.state.store.get_doc("doc-arch").unwrap().revision
                })
                .unwrap()
        });
        assert_eq!(
            arch_rev_before, arch_rev_cleared,
            "{mode:?}: clearing host doc title must not write to embedded doc-arch CRDT"
        );

        drop((platform, app, handle, window));
    }
}
