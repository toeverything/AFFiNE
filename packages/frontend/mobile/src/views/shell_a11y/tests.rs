#![cfg(not(target_family = "wasm"))]

use std::{cell::RefCell, rc::Rc};

use affine_client::AccessibilityTree;
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
use ui_tokens::ThemeMode;

use crate::{
    Locale, MobileDocBlock,
    a11y::build_accessibility_tree_with_layout,
    register_mobile_fonts, seed_showcase_state,
    state::{MobileRoute, StoredPage},
    validate_accessibility_tree,
    views::MobileShellView,
};

/// Stored content of a page with these paragraphs.
fn stored(id: &str, paragraphs: &[&str]) -> StoredPage {
    let mut page = PageDocSession::new(id, 7).unwrap();
    page.add_block("page", BlockSpec::Page { title: id.into() }, None, None, 1)
        .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("page"),
        None,
        1,
    )
    .unwrap();
    for block in paragraphs {
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "stored".into(),
        };
        page.add_block(*block, spec, Some("note"), None, 1).unwrap();
    }
    StoredPage {
        update: page.encode_update_v1().unwrap(),
        state_vector: page.encode_state_vector_v1().unwrap(),
        blocks: paragraphs
            .iter()
            .map(|block| MobileDocBlock::Paragraph {
                id: (*block).into(),
                text: "stored".into(),
            })
            .collect(),
    }
}

fn block_nodes(tree: &AccessibilityTree) -> Vec<&str> {
    assert!(validate_accessibility_tree(tree).is_empty());
    tree.nodes
        .keys()
        .filter(|id| id.starts_with("mobile.page.block."))
        .map(String::as_str)
        .collect()
}

#[test]
fn stored_page_publishes_block_nodes_only_once_its_editor_shows() {
    for (paragraphs, expected) in [
        (&["p"][..], "mobile.page.block.p"),
        (&[], "mobile.page.block.body"),
    ] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-20");
        let ws = state.active_workspace_mut();
        ws.store_backed = true;
        let id = ws.docs()[0].id.clone();
        ws.remove_doc_crdt_update(&id);
        ws.doc_mut(&id).unwrap().blocks.clear();
        state.route = MobileRoute::Page(id.clone());

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let opened = Rc::new(RefCell::new(None));
        let slot = opened.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let window = cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(state, cx))
            });
            *slot.borrow_mut() = Some(window.unwrap());
        });
        let window = opened.borrow_mut().take().unwrap();
        // The published tree, the tree without a frame, and whether an editor shows the page.
        let frame = || {
            for _ in 0..2 {
                platform.windows()[0].request_frame();
                platform.run_until_parked();
            }
            app.update(|cx| {
                window.update(cx, |shell, _, _| {
                    let ((width, height), safe) = (shell.last_viewport, shell.last_safe_area);
                    let estimated =
                        build_accessibility_tree_with_layout(&mut shell.state, width, height, safe);
                    let published = shell.published_a11y_tree().clone();
                    (published, estimated, shell.page_editor().is_some())
                })
            })
            .unwrap()
        };

        let (published, estimated, has_editor) = frame();
        assert!(!has_editor);
        for tree in [&published, &estimated] {
            assert!(block_nodes(tree).is_empty());
            assert!(tree.nodes.contains_key("mobile.page.title"));
            assert!(tree.nodes.contains_key("mobile.page.back_btn"));
        }

        // Damaged stored content gets no editor, also when the shell still has old blocks.
        let set_content = |update: Option<Vec<u8>>, blocks: Vec<MobileDocBlock>| {
            app.update(|cx| {
                window.update(cx, |shell, _, cx| {
                    let ws = shell.state.active_workspace_mut();
                    ws.doc_mut(&id).unwrap().blocks = blocks;
                    ws.remove_doc_crdt_update(&id);
                    if let Some(update) = update {
                        ws.set_doc_crdt_update(&id, update);
                    }
                    cx.notify();
                })
            })
            .unwrap();
        };
        set_content(Some(vec![2]), stored(&id, &["old"]).blocks);
        let (published, _, has_editor) = frame();
        assert!(!has_editor);
        assert!(block_nodes(&published).is_empty());
        set_content(None, Vec::new());

        app.update(|cx| {
            window.update(cx, |shell, _, cx| {
                let ws = shell.state.active_workspace_mut();
                assert!(ws.show_stored_page(&id, stored(&id, paragraphs)));
                cx.notify();
            })
        })
        .unwrap();
        let (published, estimated, has_editor) = frame();
        assert!(has_editor);
        assert_eq!(block_nodes(&published), [expected]);
        assert_eq!(block_nodes(&estimated), [expected]);
        assert!(published.nodes[expected].bounds.height > 0.0);
    }
}
