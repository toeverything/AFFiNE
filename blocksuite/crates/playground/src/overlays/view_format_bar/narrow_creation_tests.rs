use crate::{
    DocState, HOME_PAGE_ID, PlaygroundOptions,
    editor_session::{DocPoint, DocumentSelection},
    overlays::{OverlayEvent, tests::open_with_options},
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};

#[test]
fn narrow_cross_paragraph_toolbar_more_executes_both_creation_actions() {
    for (action, linked_doc) in [("create_table", false), ("create_linked_doc", true)] {
        let s = open_with_options(
            380,
            480,
            PlaygroundOptions {
                hide_chrome: true,
                ..Default::default()
            },
        );
        let mut state = DocState::new("narrow-create", 42).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Plan", 1)
            .unwrap();
        let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
        for (id, parent, spec) in [
            (
                "root",
                None,
                BlockSpec::Page {
                    title: "Plan".into(),
                },
            ),
            ("note", Some("root"), BlockSpec::Note { xywh: None }),
            (
                "a",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "First task".into(),
                },
            ),
            (
                "b",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Second task".into(),
                },
            ),
        ] {
            page.add_block(id, spec, parent, None, 2).unwrap();
        }
        s.view(|v, cx| v.set_document(state, cx));
        s.settle();
        s.app.update(|cx| {
            s.window
                .update(cx, |v, w, cx| {
                    v.change_selection(
                        DocumentSelection {
                            anchor: DocPoint::new("a", 0),
                            focus: DocPoint::new("b", 8),
                        },
                        w,
                        cx,
                    )
                })
                .unwrap()
        });
        s.click(&s.settle(), "overlay.format_toolbar.more");
        let menu = s.settle();
        for id in ["create_table", "create_linked_doc"] {
            assert!(
                menu.elements
                    .contains_key(&format!("overlay.format_toolbar.more.{id}"))
            );
        }
        s.click(&menu, &format!("overlay.format_toolbar.more.{action}"));
        if linked_doc {
            assert!(s.view(|v, _| v.overlays.linked_doc_title_prompt().is_some()));
            s.overlay(OverlayEvent::BookmarkApply);
        }
        s.view(|v, _| {
            let note = v.page_snapshot().unwrap().block("note").unwrap();
            assert_eq!(note.children.len(), 1);
            assert!(if linked_doc {
                matches!(
                    note.children[0].content,
                    BlockContent::EmbedLinkedDoc { .. }
                )
            } else {
                matches!(note.children[0].content, BlockContent::Database(_))
            });
        });
        s.undo();
        assert!(s.view(|v, _| {
            v.page_snapshot()
                .unwrap()
                .block("note")
                .unwrap()
                .children
                .len()
                == 2
        }));
    }
}
