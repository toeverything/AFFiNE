use std::time::Duration;

use blocksuite_playground_doc::{
    read::{BlockContent, DatabaseViewMode},
    schema::{BlockSpec, ParagraphType, SurfaceElementSpec},
};
use ui::{EntityInputHandler, point, px};

use crate::{
    PlaygroundMode, PlaygroundTheme,
    overlays::{
        ActiveSelection, EquationTarget, KeyboardToolbarAction, OverlayEvent, SlashCommand,
    },
};

use super::{
    tests::MobileSession,
    tests_keyboard_toolbar_panels::{open_phone, reset_toolbar_dismissed},
};

pub(super) fn select_body(session: &MobileSession) {
    session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
        "showcase-intro",
        0,
    ))));
}

fn more_panel(session: &MobileSession) {
    select_body(session);
    let frame = session.frame();
    session.click_id(&frame, "overlay.keyboard_toolbar.more_panel");
}

#[test]
fn mobile_more_panel_inserts_database_and_canvas_refs_in_one_undo() {
    let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
    for (tile, flavour, detail) in [
        (
            "doc_group_frame.frame_showcase-frame",
            "affine:surface-ref",
            "showcase-frame",
        ),
        (
            "doc_group_frame.group_workflow",
            "affine:surface-ref",
            "workflow",
        ),
        ("database.database_table", "affine:database", "table"),
        ("database.database_kanban", "affine:database", "kanban"),
    ] {
        let before = session.block_count("showcase-note");
        more_panel(&session);
        let id = format!("overlay.keyboard_toolbar.panel.{tile}");
        let frame = session.scroll_panel_to(&id);
        session.click_id(&frame, &id);
        assert_eq!(session.block_count("showcase-note"), before + 1, "{tile}");
        session.view(|view| {
            let snapshot = view.page_snapshot().unwrap();
            let siblings = &snapshot.block("showcase-note").unwrap().children;
            let anchor = siblings
                .iter()
                .position(|node| node.id == "showcase-intro")
                .unwrap();
            let inserted = &siblings[anchor + 1];
            assert_eq!(inserted.flavour, flavour, "{tile}");
            match &inserted.content {
                BlockContent::SurfaceRef { reference, .. } => assert_eq!(reference, detail),
                BlockContent::Database(data) => {
                    let mode = if detail == "table" {
                        DatabaseViewMode::Table
                    } else {
                        DatabaseViewMode::Kanban
                    };
                    assert_eq!(data.views[0].mode, mode);
                }
                other => panic!("unexpected inserted block {other:?}"),
            }
        });
        select_body(&session);
        session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Undo));
        assert_eq!(session.block_count("showcase-note"), before, "{tile}");
    }
}

#[test]
fn mobile_embed_inserts_empty_iframe_and_updates_the_same_block() {
    let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
    session.edit(|page| {
        page.add_block(
            "empty-embed-source",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            },
            Some("showcase-note"),
            Some(1),
            5_000_000,
        )
        .unwrap();
    });
    session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
        "empty-embed-source",
        0,
    ))));
    let frame = session.frame();
    session.click_id(&frame, "overlay.keyboard_toolbar.more_panel");
    let id = "overlay.keyboard_toolbar.panel.embeds.embed_iframe";
    session.click_id(&session.scroll_panel_to(id), id);

    let iframe_id = session.view(|view| {
        let snapshot = view.page_snapshot().unwrap();
        assert!(snapshot.block("empty-embed-source").is_none());
        let iframe = &snapshot.block("showcase-note").unwrap().children[1];
        assert_eq!(iframe.flavour, "affine:embed-iframe");
        assert!(
            matches!(&iframe.content, BlockContent::ExternalEmbed { url, .. } if url.is_empty())
        );
        assert_eq!(
            view.overlays().bookmark_prompt().unwrap().block_id,
            iframe.id
        );
        iframe.id.clone()
    });
    assert!(
        session
            .frame()
            .elements
            .contains_key("overlay.bookmark_prompt.input")
    );
    session.type_into_field("https://example.com");
    session.overlay(OverlayEvent::BookmarkApply);
    session.view(|view| {
        let iframe = view.page_snapshot().unwrap().block(&iframe_id).unwrap();
        assert!(matches!(&iframe.content, BlockContent::ExternalEmbed { url, .. } if url == "https://example.com"));
    });

    session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Undo));
    session.view(|view| {
        let snapshot = view.page_snapshot().unwrap();
        let iframe = snapshot.block(&iframe_id).unwrap();
        assert!(
            matches!(&iframe.content, BlockContent::ExternalEmbed { url, .. } if url.is_empty())
        );
        assert!(snapshot.block("empty-embed-source").is_none());
    });
    session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Undo));
    session.view(|view| {
        let snapshot = view.page_snapshot().unwrap();
        assert!(snapshot.block(&iframe_id).is_none());
        assert!(snapshot.block("empty-embed-source").is_some());
    });
}

#[test]
fn mobile_empty_iframe_reopens_after_cancel_and_undo() {
    for undo_url in [false, true] {
        let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
        let count = session.view(|view| view.page_snapshot().unwrap().block_count());
        more_panel(&session);
        let tile = "overlay.keyboard_toolbar.panel.embeds.embed_iframe";
        session.click_id(&session.scroll_panel_to(tile), tile);
        let iframe_id =
            session.view(|view| view.overlays().bookmark_prompt().unwrap().block_id.clone());
        let assert_iframe = |expected_url| {
            session.view(|view| {
                let snapshot = view.page_snapshot().unwrap();
                assert_eq!(snapshot.block_count(), count + 1);
                assert!(matches!(
                    &snapshot.block(&iframe_id).unwrap().content,
                    BlockContent::ExternalEmbed { kind: blocksuite_playground_doc::read::ExternalEmbedKind::Iframe, url, .. }
                        if url == expected_url
                ));
            });
        };
        assert_iframe("");

        if undo_url {
            session.type_into_field("https://example.com/first");
            session.click_id(&session.frame(), "overlay.bookmark_prompt.apply");
            assert_iframe("https://example.com/first");
            session.platform.advance_clock(Duration::from_millis(200));
            session.click_id(&session.frame(), "overlay.keyboard_toolbar.undo");
        } else {
            session.click_id(&session.frame(), "overlay.bookmark_prompt.cancel");
            session.platform.advance_clock(Duration::from_millis(200));
        }
        assert_iframe("");
        assert!(session.view(|view| view.overlays().bookmark_prompt().is_none()));

        let shield = format!("page.block.{iframe_id}.embed_shield");
        if !undo_url {
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, _, cx| view.set_page_readonly(true, cx))
                    .unwrap();
            });
            session.click_id(&session.frame(), &shield);
            assert!(session.view(|view| view.overlays().bookmark_prompt().is_none()));
            assert_iframe("");
            session.app.update(|cx| {
                session
                    .window
                    .update(cx, |view, _, cx| view.set_page_readonly(false, cx))
                    .unwrap();
            });
        }
        session.click_id(&session.frame(), &shield);
        session.view(|view| {
            assert_eq!(
                view.overlays().bookmark_prompt().unwrap().block_id,
                iframe_id
            );
            assert!(view.wants_software_keyboard());
        });
        assert_iframe("");
        session.type_into_field("https://example.com/reopened");
        session.click_id(&session.frame(), "overlay.bookmark_prompt.apply");
        assert_iframe("https://example.com/reopened");
    }
}

#[test]
fn mobile_embed_cards_use_submitted_url_and_undo_in_one_step() {
    let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
    for (entry, url, flavour) in [
        (
            "embed_github",
            "https://github.com/toeverything/AFFiNE",
            "affine:bookmark",
        ),
        (
            "embed_github",
            "https://github.com/toeverything/AFFiNE/issues/42",
            "affine:embed-github",
        ),
        (
            "embed_github",
            "https://www.youtube.com/watch?v=abcdefghijk",
            "affine:embed-youtube",
        ),
        ("embed_youtube", "https://example.com", "affine:bookmark"),
        (
            "embed_figma",
            "https://www.figma.com/file/abcdefghijklmnopqrstuv",
            "affine:embed-figma",
        ),
        (
            "embed_loom",
            "https://www.loom.com/share/example",
            "affine:embed-loom",
        ),
    ] {
        let before = session.block_count("showcase-note");
        more_panel(&session);
        let id = format!("overlay.keyboard_toolbar.panel.embeds.{entry}");
        session.click_id(&session.scroll_panel_to(&id), &id);
        assert_eq!(
            session.block_count("showcase-note"),
            before,
            "{entry}: {url}"
        );
        assert!(session.view(|view| view.overlays().bookmark_prompt().is_some()));
        session.type_into_field(url);
        session.overlay(OverlayEvent::BookmarkApply);
        assert_eq!(
            session.block_count("showcase-note"),
            before + 1,
            "{entry}: {url}"
        );
        session.view(|view| {
            let snapshot = view.page_snapshot().unwrap();
            let inserted = &snapshot.block("showcase-note").unwrap().children[2];
            assert_eq!(inserted.flavour, flavour, "{entry}: {url}");
            match &inserted.content {
                BlockContent::ExternalEmbed { url: submitted, .. }
                | BlockContent::Bookmark { url: submitted, .. } => assert_eq!(submitted, url),
                other => panic!("unexpected inserted block {other:?}"),
            }
        });
        session.overlay(OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Undo));
        assert_eq!(
            session.block_count("showcase-note"),
            before,
            "{entry}: {url}"
        );
    }
}

#[test]
fn canvas_labels_request_keyboard_and_hit_test_utf16() {
    let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
    session.edit(|page| {
        page.add_surface_element(
            "showcase-surface",
            "ime-text",
            "a9",
            SurfaceElementSpec::Text {
                seed: 17,
                text: "A🦀Z".into(),
                xywh: "[340,400,220,90]".into(),
            },
            5_000_000,
        )
        .unwrap();
    });
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                view.set_mode(PlaygroundMode::Edgeless, window, cx);
            })
            .unwrap();
    });
    session.frame();
    for id in ["collect", "handoff", "showcase-frame", "ime-text"] {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.set_software_keyboard_visible(false, cx);
                    assert!(view.edgeless_begin_inline_edit(id, window, cx), "{id}");
                    assert!(view.wants_software_keyboard(), "{id}");
                    assert!(view.text_input_configuration(window, cx).autocorrect);
                    let b = view.edgeless_label_layout_screen_bounds(window).unwrap();
                    let p = point(
                        b.origin.x + b.size.width * 0.5,
                        b.origin.y + b.size.height * 0.5,
                    );
                    let expected = view
                        .hit_label_editor_at(p.x.into(), p.y.into(), window)
                        .unwrap()
                        .0;
                    assert_eq!(
                        view.character_index_for_point(p, window, cx),
                        Some(expected),
                        "{id}"
                    );
                    if id == "ime-text" {
                        let p = point(b.origin.x + b.size.width - px(1.0), b.origin.y + px(8.0));
                        assert_eq!(view.character_index_for_point(p, window, cx), Some(4));
                    }
                })
                .unwrap();
        });
    }
}

pub(super) fn setup_caption(session: &MobileSession) {
    session.edit(|page| {
        for (id, text, slot) in [
            ("ime-spacer-1", "First section", 0),
            ("ime-spacer-2", "Second section", 1),
            ("ime-spacer-3", "Third section", 2),
        ] {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: [text; 7].join("\n"),
                },
                Some("showcase-note"),
                Some(slot),
                5_000_000,
            )
            .unwrap();
        }
        page.add_block(
            "ime-caption",
            BlockSpec::Code {
                text: "const total = subtotal + shipping;".into(),
                language: Some("javascript".into()),
                caption: "Order summary".into(),
            },
            Some("showcase-note"),
            Some(3),
            5_000_000,
        )
        .unwrap();
        page.add_block(
            "ime-equation",
            BlockSpec::Latex {
                latex: "a^2+b^2=c^2".into(),
            },
            Some("showcase-note"),
            Some(4),
            5_000_000,
        )
        .unwrap();
    });
    session.frame();
}

fn position_anchor_near_bottom(session: &MobileSession, id: &str) {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, _, cx| {
                let layout = view.flow_layout().unwrap();
                let block = layout.block(id).unwrap();
                view.scroll_y = (block.y + view.topbar_height() - 630.0).max(0.0);
                view.editor.reveal = false;
                cx.notify();
            })
            .unwrap();
    });
}

fn raise_keyboard(session: &MobileSession) {
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, _, cx| {
                view.set_host_ime_bottom(330.0);
                cx.notify();
            })
            .unwrap();
    });
}

#[test]
fn keyboard_inset_reveals_caption_and_equation_fields() {
    for (id, input) in [
        ("ime-caption", "page.caption_focus"),
        ("ime-equation", "overlay.equation_editor.input"),
    ] {
        let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
        setup_caption(&session);
        if id == "ime-caption" {
            session.overlay(OverlayEvent::EditCaption {
                block_id: id.into(),
            });
        } else {
            session.overlay(OverlayEvent::OpenEquationEditor {
                target: EquationTarget::Block {
                    block_id: id.into(),
                },
                initial: "a^2+b^2=c^2".into(),
            });
        }
        position_anchor_near_bottom(&session, id);
        session.platform.advance_clock(Duration::from_millis(200));
        let before = session.frame().elements[input].bounds;
        assert!(before.y >= 514.0, "fixture starts below the keyboard top");
        raise_keyboard(&session);
        let after = session.frame().elements[input].bounds;
        assert!(after.y + after.height <= 514.0, "{input} bounds: {after:?}");
        assert!(after.y < before.y, "{input} should move up");
    }
}

#[test]
#[ignore = "writes headless PNG evidence to the requested directory"]
fn render_keyboard_and_caption_evidence() {
    let dir = std::path::PathBuf::from(std::env::var_os("KEYBOARD_IME_EVIDENCE_DIR").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    for (theme, name) in [
        (PlaygroundTheme::Light, "light"),
        (PlaygroundTheme::Dark, "dark"),
    ] {
        let session = MobileSession::open(390, 844, theme);
        more_panel(&session);
        session.overlay(OverlayEvent::KeyboardToolbarPanelScroll(-390.0));
        session.save_png(&dir.join(format!("more-{name}.png")), "More panel");
        session.overlay(OverlayEvent::KeyboardToolbarPanelScroll(-1000.0));
        session.save_png(&dir.join(format!("more-end-{name}.png")), "More panel end");

        let session = MobileSession::open(390, 844, theme);
        setup_caption(&session);
        session.overlay(OverlayEvent::EditCaption {
            block_id: "ime-caption".into(),
        });
        position_anchor_near_bottom(&session, "ime-caption");
        session.save_png(
            &dir.join(format!("caption-no-inset-{name}.png")),
            "Caption before inset",
        );
        raise_keyboard(&session);
        session.save_png(
            &dir.join(format!("caption-with-inset-{name}.png")),
            "Caption with inset",
        );
    }
}

#[test]
#[ignore = "writes headless embed PNG evidence to the requested directory"]
fn render_mobile_embed_evidence() {
    let dir = std::path::PathBuf::from(std::env::var_os("KEYBOARD_IME_EVIDENCE_DIR").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    for (entry, url, screenshot) in [
        ("embed_iframe", None, "iframe-before-url.png"),
        (
            "embed_github",
            Some("https://github.com/toeverything/AFFiNE"),
            "github-homepage.png",
        ),
    ] {
        let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
        more_panel(&session);
        let id = format!("overlay.keyboard_toolbar.panel.embeds.{entry}");
        session.click_id(&session.scroll_panel_to(&id), &id);
        if let Some(url) = url {
            session.type_into_field(url);
            session.overlay(OverlayEvent::BookmarkApply);
        }
        session.platform.advance_clock(Duration::from_millis(200));
        session.save_png(&dir.join(screenshot), screenshot);
        if entry == "embed_iframe" {
            let iframe_id =
                session.view(|view| view.overlays().bookmark_prompt().unwrap().block_id.clone());
            session.click_id(&session.frame(), "overlay.bookmark_prompt.cancel");
            session.platform.advance_clock(Duration::from_millis(200));
            session.click_id(
                &session.frame(),
                &format!("page.block.{iframe_id}.embed_shield"),
            );
            session.platform.advance_clock(Duration::from_millis(200));
            session.save_png(
                &dir.join("iframe-after-card-click.png"),
                "iframe after card click",
            );
        }
    }
}

#[test]
fn media_pickers_from_the_more_panel_keep_the_keyboard_down() {
    for action in [
        KeyboardToolbarAction::Image,
        KeyboardToolbarAction::Attachment,
        KeyboardToolbarAction::Slash(SlashCommand::Image),
        KeyboardToolbarAction::Slash(SlashCommand::Pdf),
        KeyboardToolbarAction::Slash(SlashCommand::Attachment),
    ] {
        let session = MobileSession::open(390, 844, PlaygroundTheme::Light);
        more_panel(&session);
        session.overlay(OverlayEvent::KeyboardToolbar(action));
        let panel = session.view(|v| v.overlays().keyboard_toolbar_active_panel());
        assert_eq!(panel, None, "{action:?}");
        assert!(!session.view(|v| v.wants_software_keyboard()), "{action:?}");
    }
}

#[test]
fn toolbar_actions_that_move_the_selection_keep_a_dismissed_keyboard_down() {
    let session = open_phone();
    select_body(&session);
    session.type_into_field("x");
    reset_toolbar_dismissed(&session);
    let keeps_keyboard_down = |action: KeyboardToolbarAction| {
        session.overlay(OverlayEvent::KeyboardToolbar(action));
        let kept = session.view(|v| !v.wants_software_keyboard() && v.keyboard_toolbar_visible());
        assert!(kept, "{action:?}");
    };
    for action in [
        KeyboardToolbarAction::Undo,
        KeyboardToolbarAction::Redo,
        KeyboardToolbarAction::Indent,
        KeyboardToolbarAction::Outdent,
    ] {
        keeps_keyboard_down(action);
    }
    assert!(session.text("showcase-intro").plain.starts_with('x'));
    for action in [
        KeyboardToolbarAction::Copy,
        KeyboardToolbarAction::Duplicate,
        KeyboardToolbarAction::Delete,
    ] {
        keeps_keyboard_down(action);
    }
    select_body(&session);
    assert!(session.view(|v| v.wants_software_keyboard()));
}
