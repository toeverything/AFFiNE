//! `More` menu `Turn into linked doc` and `Create linked doc` on the Edgeless canvas: the new
//! document holds the moved items, the source canvas keeps a card, and one undo restores it.

use blocksuite_playground_doc::read::{BlockContent, NoteDisplayMode, PageSnapshot};

use super::{
    EdgelessElementAction, edgeless_toolbar_tests::start_edgeless_toolbar_view,
    find_surface_element,
};
use crate::{
    PlaygroundView,
    directory::{EditorDocId, EditorDocMode},
    overlays::OverlayEvent,
};

fn surface_children(snapshot: &PageSnapshot) -> Vec<(String, BlockContent)> {
    snapshot
        .block("surf")
        .map(|surface| {
            surface
                .children
                .iter()
                .map(|child| (child.id.clone(), child.content.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn dialog_text(view: &PlaygroundView) -> Option<String> {
    view.overlays
        .linked_doc_title_prompt()
        .map(|prompt| prompt.input.text())
}

#[test]
fn turn_into_linked_doc_replaces_the_note_with_a_synced_card_in_one_undo_step() {
    let (_platform, app, win, _hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            view.edgeless_set_selection(["note-main".into()], cx);
            let snapshot = view.page_snapshot().unwrap().clone();
            assert_eq!(
                view.edgeless_linked_doc_conversions(&snapshot),
                (true, false)
            );
            view.apply_edgeless_element_action(EdgelessElementAction::TurnIntoLinkedDoc, cx);
            assert_eq!(dialog_text(view).as_deref(), Some("Sprint Plan"));
            view.dispatch_overlay(OverlayEvent::BookmarkApply, window, cx);

            let source = view.page_snapshot().unwrap().clone();
            assert!(source.block("note-main").is_none());
            let cards: Vec<_> = surface_children(&source)
                .into_iter()
                .filter_map(|(id, content)| match content {
                    BlockContent::EmbedSyncedDoc { page_id, .. } => Some((id, page_id)),
                    _ => None,
                })
                .collect();
            assert_eq!(cards.len(), 1);
            let (card, page_id) = cards[0].clone();
            assert_eq!(
                source.block(&card).unwrap().props["prop:xywh"],
                "[60,120,280,190]"
            );
            assert!(view.edgeless_selection().contains(&card));

            let child = view
                .doc_directory()
                .doc_snapshot(&EditorDocId::new(&page_id))
                .expect("seeded child");
            assert_eq!(child.title(), "Sprint Plan");
            let notes: Vec<_> = child
                .root
                .iter()
                .flat_map(|root| root.children.iter())
                .filter(|block| {
                    matches!(
                        block.content,
                        BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            ..
                        }
                    )
                })
                .collect();
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].children.len(), 3);

            let undo = view.page_mut().unwrap().undo().unwrap().unwrap();
            view.did_edgeless_doc_commit(undo, cx);
            let restored = view.page_snapshot().unwrap();
            assert!(restored.block("note-main").is_some());
            assert!(restored.block(&card).is_none());
        })
    })
    .unwrap();
}

#[test]
fn create_linked_doc_moves_selected_items_after_the_title_dialog_in_one_undo_step() {
    // (selection, dialog confirmed, moved surface elements, moved notes)
    let cases: [(&[&str], bool, usize, usize); 3] = [
        (&["shape-a", "shape-b"], true, 2, 0),
        (&["note-main", "shape-a"], true, 1, 1),
        (&["shape-a", "shape-b"], false, 0, 0),
    ];
    for (picked, confirm, elements, notes) in cases {
        let (_platform, app, win, _hw) = start_edgeless_toolbar_view();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.edgeless_set_selection(picked.iter().map(|id| id.to_string()), cx);
                let snapshot = view.page_snapshot().unwrap().clone();
                assert_eq!(
                    view.edgeless_linked_doc_conversions(&snapshot),
                    (false, true)
                );
                view.apply_edgeless_element_action(EdgelessElementAction::CreateLinkedDoc, cx);
                assert_eq!(dialog_text(view).as_deref(), Some(""));
                let event = if confirm {
                    OverlayEvent::BookmarkApply
                } else {
                    OverlayEvent::CloseBookmarkPrompt
                };
                view.dispatch_overlay(event, window, cx);

                let source = view.page_snapshot().unwrap().clone();
                let cards: Vec<_> = surface_children(&source)
                    .into_iter()
                    .filter_map(|(id, content)| match content {
                        BlockContent::EmbedLinkedDoc { page_id, style, .. } => {
                            Some((id, page_id, style))
                        }
                        _ => None,
                    })
                    .collect();
                if !confirm {
                    assert!(cards.is_empty());
                    assert!(find_surface_element(&source, "shape-a").is_some());
                    return;
                }
                for id in picked {
                    assert!(find_surface_element(&source, id).is_none());
                    assert!(source.block(id).is_none());
                }
                assert!(find_surface_element(&source, "shape-c").is_some());
                assert_eq!(cards.len(), 1);
                let (card, page_id, style) = cards[0].clone();
                assert_eq!(style, "vertical");
                assert_eq!(view.edgeless_selection().len(), 1);

                let id = EditorDocId::new(&page_id);
                assert_eq!(
                    view.default_doc_directory
                        .get(&id)
                        .map(|doc| (doc.mode, doc.title.clone())),
                    Some((EditorDocMode::Edgeless, "Untitled".to_owned()))
                );
                let child = view
                    .doc_directory()
                    .doc_snapshot(&id)
                    .expect("seeded child");
                let moved_elements =
                    child
                        .root
                        .iter()
                        .flat_map(|root| root.walk())
                        .find_map(|block| match &block.content {
                            BlockContent::Surface { elements, .. } => Some(elements.len()),
                            _ => None,
                        });
                assert_eq!(moved_elements, Some(elements));
                let moved_notes = child
                    .root
                    .iter()
                    .flat_map(|root| root.children.iter())
                    .filter(|block| matches!(block.content, BlockContent::Note { .. }))
                    .count();
                assert_eq!(moved_notes, notes);

                let undo = view.page_mut().unwrap().undo().unwrap().unwrap();
                view.did_edgeless_doc_commit(undo, cx);
                let restored = view.page_snapshot().unwrap();
                assert!(find_surface_element(restored, "shape-a").is_some());
                assert!(restored.block("note-main").is_some());
                assert!(restored.block(&card).is_none());
            })
        })
        .unwrap();
    }
}

#[test]
fn create_linked_doc_keeps_the_paint_order_of_overlapping_shapes() {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    use y_octo::{Any, SessionValue};

    fn shape_labels(snapshot: &PageSnapshot) -> Vec<String> {
        snapshot
            .root
            .iter()
            .flat_map(|root| root.walk())
            .filter_map(|block| match &block.content {
                BlockContent::Surface { elements, .. } => Some(elements.iter()),
                _ => None,
            })
            .flatten()
            .filter_map(|element| match &element.kind {
                SurfaceElementKind::Shape(shape) => Some(shape.text.plain.clone()),
                _ => None,
            })
            .collect()
    }

    let (_platform, app, win, _hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            // `shape-a` sorts first by ID but paints above `shape-b`.
            view.page_mut()
                .unwrap()
                .set_surface_element_field(
                    "surf",
                    "shape-a",
                    "index",
                    SessionValue::Any(Any::String("a5".into())),
                    20,
                )
                .unwrap();
            view.refresh_document();
            let source = view.page_snapshot().unwrap().clone();
            let painted: Vec<String> = shape_labels(&source)
                .into_iter()
                .filter(|label| label == "Collect" || label == "Review")
                .collect();
            assert_eq!(painted, ["Review", "Collect"]);

            view.edgeless_set_selection(["shape-a".into(), "shape-b".into()], cx);
            view.apply_edgeless_element_action(EdgelessElementAction::CreateLinkedDoc, cx);
            view.dispatch_overlay(OverlayEvent::BookmarkApply, window, cx);
            let source = view.page_snapshot().unwrap().clone();
            let page_id = surface_children(&source)
                .into_iter()
                .find_map(|(_, content)| match content {
                    BlockContent::EmbedLinkedDoc { page_id, .. } => Some(page_id),
                    _ => None,
                })
                .expect("card");
            let child = view
                .doc_directory()
                .doc_snapshot(&EditorDocId::new(&page_id))
                .expect("seeded child");
            assert_eq!(shape_labels(&child), painted);
        })
    })
    .unwrap();
}
