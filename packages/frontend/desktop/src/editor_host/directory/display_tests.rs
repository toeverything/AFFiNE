#![cfg(not(target_family = "wasm"))]

use std::path::PathBuf;

use affine_store::directory::DocMode;
use blocksuite_editor::{
    DocLinkIcon, EditorDocDisplay, EditorDocId, EditorDocMode, JournalDay, WorkspaceDocDirectory,
    rich_text::DecorationKind,
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::audit_frame_snapshot;
use ui_tokens::ThemeMode;
use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

use super::DesktopDirectory;
use crate::{DesktopAppState, doc_store::DesktopDocStore, editor_host::tests::open_test_shell};

pub(super) const TODAY: &str = "2026-12-05";
const YESTERDAY: &str = "2026-12-04";
pub(super) const TOMORROW: &str = "2026-12-06";

pub(super) fn text_op(text: &str) -> TextDeltaOp {
    TextDeltaOp::Insert {
        insert: TextInsert::Text(text.into()),
        format: None,
    }
}

pub(super) fn ref_op(page_id: &str, alias: Option<&str>, block_id: Option<&str>) -> TextDeltaOp {
    let mut entries: Vec<(String, Any)> = vec![
        ("type".into(), Any::String("LinkedPage".into())),
        ("pageId".into(), Any::String(page_id.into())),
    ];
    if let Some(alias) = alias {
        entries.push(("title".into(), Any::String(alias.into())));
    }
    if let Some(block_id) = block_id {
        entries.push((
            "params".into(),
            Any::Object(Box::new(
                [
                    ("mode".into(), Any::String("page".into())),
                    (
                        "blockIds".into(),
                        Any::Array(vec![Any::String(block_id.into())]),
                    ),
                ]
                .into_iter()
                .collect(),
            )),
        ));
    }
    TextDeltaOp::Insert {
        insert: TextInsert::Text(" ".into()),
        format: Some(TextAttributes::from([(
            "reference".into(),
            Any::Object(Box::new(entries.into_iter().collect())),
        )])),
    }
}

fn build_doc_display_fixture(theme: ThemeMode) -> (DesktopAppState, String) {
    let mut state = DesktopAppState::seed_showcase(theme, TODAY);
    let page_doc = "doc-sync".to_string();
    let edgeless_doc = "doc-board".to_string();
    let today_doc = "doc-journal-today".to_string();
    let yesterday_doc = state.store.create_doc(
        format!("Journal {YESTERDAY}"),
        DocMode::Page,
        Some(YESTERDAY.into()),
        1_764_300_400,
    );
    let tomorrow_doc = state.store.create_doc(
        format!("Journal {TOMORROW}"),
        DocMode::Page,
        Some(TOMORROW.into()),
        1_764_300_600,
    );
    let host_doc = state.store.create_doc(
        "Link Icons Verification",
        DocMode::Page,
        None,
        1_764_301_100,
    );
    let note_id = state.store.get_doc(&host_doc).unwrap().note_id.clone();

    let mut page = PageDocSession::new(&host_doc, 901).unwrap();
    let base_bytes = state
        .store
        .get_doc(&host_doc)
        .unwrap()
        .try_session()
        .unwrap()
        .encode_update_v1()
        .unwrap();
    page.apply_remote_update_v1(&base_bytes).unwrap();
    let sv = page.encode_state_vector_v1().unwrap();

    let inline_rows: Vec<(&str, &str, TextDeltaOp)> = vec![
        (
            "row-alias",
            "1. Alias: ",
            ref_op(&edgeless_doc, Some("Custom Reference Alias"), None),
        ),
        (
            "row-yesterday",
            "2. Yesterday: ",
            ref_op(&yesterday_doc, None, None),
        ),
        ("row-today", "3. Today: ", ref_op(&today_doc, None, None)),
        (
            "row-tomorrow",
            "4. Tomorrow: ",
            ref_op(&tomorrow_doc, None, None),
        ),
        (
            "row-block",
            "5. Block link: ",
            ref_op(&page_doc, None, Some("p-sync")),
        ),
        (
            "row-edgeless",
            "6. Edgeless: ",
            ref_op(&edgeless_doc, None, None),
        ),
        ("row-page", "7. Page: ", ref_op(&page_doc, None, None)),
    ];
    for (idx, (id, prefix, op)) in inline_rows.into_iter().enumerate() {
        page.add_block(
            id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some(&note_id),
            None,
            10_000 + idx as u64,
        )
        .unwrap();
        page.apply_text_delta(id, "prop:text", &[text_op(prefix), op], 10_100 + idx as u64)
            .unwrap();
    }

    let card_rows: Vec<(&str, &str, Option<&str>, Option<&str>)> = vec![
        (
            "card-alias",
            &edgeless_doc,
            Some("Aliased Linked Card"),
            None,
        ),
        ("card-yesterday", &yesterday_doc, None, None),
        ("card-today", &today_doc, None, None),
        ("card-tomorrow", &tomorrow_doc, None, None),
        ("card-block", &page_doc, None, Some("p-sync")),
        ("card-edgeless", &edgeless_doc, None, None),
        ("card-page", &page_doc, None, None),
    ];
    for (idx, (id, target, alias, block_id)) in card_rows.into_iter().enumerate() {
        page.add_block(
            id,
            BlockSpec::EmbedLinkedDoc {
                page_id: target.into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
            Some(&note_id),
            None,
            10_200 + idx as u64,
        )
        .unwrap();
        if let Some(alias) = alias {
            page.set_block_prop(
                id,
                "prop:title",
                SessionValue::Any(Any::String(alias.into())),
                10_300 + idx as u64,
            )
            .unwrap();
        }
        if let Some(block_id) = block_id {
            page.set_block_prop(
                id,
                "prop:params",
                SessionValue::Any(Any::Object(Box::new(
                    [
                        ("mode".into(), Any::String("page".into())),
                        (
                            "blockIds".into(),
                            Any::Array(vec![Any::String(block_id.into())]),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ))),
                10_350 + idx as u64,
            )
            .unwrap();
        }
    }

    let diff = page.encode_diff_v1(&sv).unwrap();
    assert!(state.store.apply_remote_doc_update(&host_doc, &diff));
    state.open_doc_in_active_pane(&host_doc);
    (state, host_doc)
}

#[test]
fn desktop_doc_display_renders_all_five_icon_categories_offscreen() {
    let evidence_dir = std::env::var_os("DESKTOP_DOC_DISPLAY_EVIDENCE").map(PathBuf::from);
    let phase = std::env::var("DESKTOP_DOC_DISPLAY_PHASE").unwrap_or_else(|_| "after".into());

    for (theme, tag) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (state, _host_doc) = build_doc_display_fixture(theme);
        let (platform, app, handle, window) = open_test_shell(state, 1280, 1220);
        for _ in 0..3 {
            window.request_frame();
            platform.run_until_parked();
        }
        let (snap, image) = app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let snap = window.frame_snapshot().clone();
                    let img = window.render_to_image().unwrap();
                    (snap, img)
                })
                .unwrap()
        });
        let violations = audit_frame_snapshot(&snap);
        assert!(
            violations.is_empty(),
            "unexpected frame violations ({tag}): {violations:?}"
        );
        if let Some(dir) = &evidence_dir {
            std::fs::create_dir_all(dir).unwrap();
            let path = dir.join(format!("{phase}-{tag}.png"));
            image.save(&path).unwrap();
        }
        drop((platform, app, handle, window));
    }
}

#[test]
fn desktop_directory_doc_display_tracks_mode_journal_today_and_pending_creates() {
    let mut store = DesktopDocStore::seed_showcase(TODAY);
    store.use_system_calendar(TODAY);
    let yesterday_doc = store.create_doc(
        format!("Journal {YESTERDAY}"),
        DocMode::Page,
        Some(YESTERDAY.into()),
        2_000,
    );
    let tomorrow_doc = store.create_doc(
        format!("Journal {TOMORROW}"),
        DocMode::Page,
        Some(TOMORROW.into()),
        3_000,
    );
    let workspace_id = store.active_workspace().id.clone();
    let mut directory = DesktopDirectory::new(workspace_id);
    let (content_changed, display_changed) = directory.refresh_changes(&store);
    assert!(!content_changed.is_empty());
    assert!(display_changed.is_empty());
    let (content_changed, display_changed) = directory.refresh_changes(&store);
    assert!(content_changed.is_empty());
    assert!(display_changed.is_empty());

    assert_eq!(
        directory.doc_display(&EditorDocId::new("doc-sync")),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: None,
        })
    );
    assert_eq!(
        directory.doc_display(&EditorDocId::new("doc-board")),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Edgeless,
            journal: None,
        })
    );
    assert_eq!(
        directory.doc_display(&EditorDocId::new(&yesterday_doc)),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: Some(JournalDay::Past),
        })
    );
    assert_eq!(
        directory.doc_display(&EditorDocId::new("doc-journal-today")),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: Some(JournalDay::Today),
        })
    );
    assert_eq!(
        directory.doc_display(&EditorDocId::new(&tomorrow_doc)),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: Some(JournalDay::Future),
        })
    );
    assert_eq!(
        directory.doc_display(&EditorDocId::new("missing-doc")),
        None
    );

    // Pending linked-doc creates expose doc_display immediately and across rebuilds.
    let pending = directory
        .create_linked_doc("Pending Canvas", EditorDocMode::Edgeless, Some("intent-ed"))
        .unwrap();
    assert_eq!(
        directory.doc_display(&pending.id),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Edgeless,
            journal: None,
        })
    );
    directory
        .rename_doc_title(&pending.id, "Renamed Canvas")
        .unwrap();
    assert_eq!(
        directory.doc_display(&pending.id),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Edgeless,
            journal: None,
        })
    );
    assert!(store.set_doc_default_mode("doc-sync", DocMode::Edgeless));
    let (_, display_changed) = directory.refresh_changes(&store);
    assert!(display_changed.contains("doc-sync"));
    assert_eq!(
        directory.doc_display(&EditorDocId::new("doc-sync")),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Edgeless,
            journal: None,
        })
    );
    assert_eq!(
        directory.doc_display(&pending.id),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Edgeless,
            journal: None,
        })
    );
    assert!(directory.commit_creates(&mut store));
    let _ = directory.refresh_changes(&store);
    assert_eq!(
        directory.doc_display(&pending.id),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Edgeless,
            journal: None,
        })
    );

    // Crossing midnight shifts Today -> Past and Tomorrow -> Today deterministically.
    store.use_system_calendar(TOMORROW);
    let (_, display_changed) = directory.refresh_changes(&store);
    assert!(display_changed.contains("doc-journal-today"));
    assert!(display_changed.contains(&tomorrow_doc));
    assert_eq!(
        directory.doc_display(&EditorDocId::new("doc-journal-today")),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: Some(JournalDay::Past),
        })
    );
    assert_eq!(
        directory.doc_display(&EditorDocId::new(&tomorrow_doc)),
        Some(EditorDocDisplay {
            mode: EditorDocMode::Page,
            journal: Some(JournalDay::Today),
        })
    );
}

#[test]
fn mounted_desktop_editor_refreshes_link_icons_on_mode_and_today_changes_while_reusing_plain_blocks()
 {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
    state.sidebar.open = false;
    let target_doc = state
        .store
        .create_doc("Target Mode Doc", DocMode::Page, None, 2_000);
    let tomorrow_doc = state.store.create_doc(
        format!("Journal {TOMORROW}"),
        DocMode::Page,
        Some(TOMORROW.into()),
        2_100,
    );
    let host_doc = state
        .store
        .create_doc("Host Doc", DocMode::Page, None, 2_200);
    let note_id = state.store.get_doc(&host_doc).unwrap().note_id.clone();

    let mut page = PageDocSession::new(&host_doc, 902).unwrap();
    let base_bytes = state
        .store
        .get_doc(&host_doc)
        .unwrap()
        .try_session()
        .unwrap()
        .encode_update_v1()
        .unwrap();
    page.apply_remote_update_v1(&base_bytes).unwrap();
    let sv = page.encode_state_vector_v1().unwrap();

    page.add_block(
        "plain",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Unrelated body paragraph".into(),
        },
        Some(&note_id),
        None,
        10_000,
    )
    .unwrap();
    for (idx, (id, op)) in [
        ("p-target", ref_op(&target_doc, None, None)),
        ("p-today", ref_op("doc-journal-today", None, None)),
        ("p-tomorrow", ref_op(&tomorrow_doc, None, None)),
        ("p-block", ref_op(&target_doc, None, Some("b-1"))),
        ("p-alias", ref_op(&target_doc, Some("Custom Alias"), None)),
    ]
    .into_iter()
    .enumerate()
    {
        page.add_block(
            id,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some(&note_id),
            None,
            10_010 + idx as u64,
        )
        .unwrap();
        page.apply_text_delta(id, "prop:text", &[text_op("See "), op], 10_100 + idx as u64)
            .unwrap();
    }
    page.add_block(
        "c-target",
        BlockSpec::EmbedLinkedDoc {
            page_id: target_doc.clone(),
            style: "horizontal".into(),
            caption: String::new(),
        },
        Some(&note_id),
        None,
        10_200,
    )
    .unwrap();
    let diff = page.encode_diff_v1(&sv).unwrap();
    assert!(state.store.apply_remote_doc_update(&host_doc, &diff));
    state.open_doc_in_active_pane(&host_doc);

    let (platform, app, handle, window) = open_test_shell(state, 1280, 900);
    let settle = || {
        for _ in 0..2 {
            window.request_frame();
            platform.run_until_parked();
        }
    };
    settle();

    let read_state = || {
        app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    let view = editor.read(cx);
                    let layout = view.flow_layout().unwrap();
                    let glyph = |block_id: &str| {
                        layout
                            .block(block_id)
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
                            .unwrap()
                    };
                    let card = layout.block("c-target").unwrap();
                    let (origin, canvas_size) = view.canvas_rect(window);
                    let card_band = (
                        f32::from(origin.x),
                        f32::from(origin.y) + card.y,
                        f32::from(origin.x) + f32::from(canvas_size.width),
                        f32::from(origin.y) + f32::from(canvas_size.height),
                    );
                    let alias_title = layout
                        .block("p-alias")
                        .unwrap()
                        .body
                        .text
                        .as_ref()
                        .unwrap()
                        .layout
                        .decorations()
                        .iter()
                        .find_map(|d| match &d.kind {
                            DecorationKind::ReferenceChip(reference) => reference.title.clone(),
                            _ => None,
                        });
                    (
                        glyph("p-target"),
                        glyph("p-today"),
                        glyph("p-tomorrow"),
                        glyph("p-block"),
                        glyph("p-alias"),
                        alias_title,
                        layout.stats.laid_out,
                        layout.stats.reused,
                        card_band,
                    )
                })
                .unwrap()
        })
    };

    let (t0, j0, tm0, b0, a0, alias_title, _, _, card_band) = read_state();
    assert_eq!(t0, DocLinkIcon::LinkedPage);
    assert_eq!(j0, DocLinkIcon::Journal(JournalDay::Today));
    assert_eq!(tm0, DocLinkIcon::Journal(JournalDay::Future));
    assert_eq!(b0, DocLinkIcon::BlockLink);
    assert_eq!(a0, DocLinkIcon::Alias);
    assert_eq!(alias_title.as_deref(), Some("Custom Alias"));
    let img_before = app.update(|cx| {
        handle
            .update(cx, |_, w, _| w.render_to_image().unwrap())
            .unwrap()
    });

    // 1. Toggle target_doc primary_mode to Edgeless without remounting or switching pages.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(
                    shell
                        .state
                        .store
                        .set_doc_default_mode(&target_doc, DocMode::Edgeless)
                );
                cx.notify();
            })
            .unwrap();
    });
    settle();
    let (t1, j1, tm1, b1, a1, _, laid_out_1, reused_1, _) = read_state();
    assert_eq!(t1, DocLinkIcon::LinkedEdgeless);
    assert_eq!(j1, DocLinkIcon::Journal(JournalDay::Today));
    assert_eq!(tm1, DocLinkIcon::Journal(JournalDay::Future));
    assert_eq!(b1, DocLinkIcon::BlockLink);
    assert_eq!(a1, DocLinkIcon::Alias);
    // Only blocks referencing `target_doc` (`p-target`, `p-block`, `p-alias`, `c-target`) re-layout;
    // `plain`, `p-today`, `p-tomorrow`, and title remain reused.
    assert_eq!(
        laid_out_1, 4,
        "expected only target_doc-referencing blocks to relayout"
    );
    assert!(
        reused_1 >= 4,
        "expected unrelated blocks to stay reused: {reused_1}"
    );

    let img_after_mode = app.update(|cx| {
        handle
            .update(cx, |_, w, _| w.render_to_image().unwrap())
            .unwrap()
    });
    let x0 = (card_band.0.max(0.0) as u32).min(img_before.width());
    let y0 = (card_band.1.max(0.0) as u32).min(img_before.height());
    let x1 = (card_band.2.max(0.0) as u32).min(img_before.width());
    let y1 = (card_band.3.max(0.0) as u32).min(img_before.height());
    let mut card_icon_changed = false;
    for y in y0..y1 {
        for x in x0..x1 {
            if img_before.get_pixel(x, y) != img_after_mode.get_pixel(x, y) {
                card_icon_changed = true;
                break;
            }
        }
        if card_icon_changed {
            break;
        }
    }
    assert!(
        card_icon_changed,
        "EmbedLinkedDoc card icon pixels must update on mode switch"
    );

    // 2. Roll today_date across midnight without remounting or touching `store`.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.state.today_date = TOMORROW.into();
                cx.notify();
            })
            .unwrap();
    });
    settle();
    let (t2, j2, tm2, b2, a2, _, laid_out_2, reused_2, _) = read_state();
    assert_eq!(t2, DocLinkIcon::LinkedEdgeless);
    assert_eq!(j2, DocLinkIcon::Journal(JournalDay::Past));
    assert_eq!(tm2, DocLinkIcon::Journal(JournalDay::Today));
    assert_eq!(b2, DocLinkIcon::BlockLink);
    assert_eq!(a2, DocLinkIcon::Alias);
    assert_eq!(
        laid_out_2, 2,
        "only the two journal reference blocks should relayout"
    );
    assert!(
        reused_2 >= 6,
        "expected non-journal blocks to stay reused: {reused_2}"
    );

    drop((platform, app, handle, window));
}
