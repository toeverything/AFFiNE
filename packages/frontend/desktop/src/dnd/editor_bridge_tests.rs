//! Drags between the session and the editors of the panes.

use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::{PlaygroundView, overlays::OverlayEvent};
use ui::{Entity, Modifiers, MouseMoveEvent, Pixels, PlatformInput, Point, point, px};

use super::tests::{Ui, list};
use crate::split_view::{DesktopRoute, DocViewMode, PaneId, SplitEdge};

/// The linked and synced cards of `snapshot` with the documents that they show, in document
/// order.
fn cards_with_ids(snapshot: Option<&PageSnapshot>) -> Vec<(String, String)> {
    snapshot
        .and_then(|snapshot| snapshot.root.as_ref())
        .into_iter()
        .flat_map(|root| root.walk())
        .filter_map(|node| match &node.content {
            BlockContent::EmbedLinkedDoc { page_id, .. }
            | BlockContent::EmbedSyncedDoc { page_id, .. } => {
                Some((node.id.clone(), page_id.clone()))
            }
            _ => None,
        })
        .collect()
}

/// The documents that the linked and synced cards of `snapshot` show, in document order.
fn cards(snapshot: Option<&PageSnapshot>) -> Vec<String> {
    cards_with_ids(snapshot)
        .into_iter()
        .map(|(_, doc)| doc)
        .collect()
}

impl Ui {
    /// Show `doc` in `mode` in a second pane, keep the first pane active, and return the
    /// second pane and its editor.
    fn open_editor_pane(&self, doc: &str, mode: DocViewMode) -> (PaneId, Entity<PlaygroundView>) {
        self.shell(|shell, _, cx| {
            shell.state.open_doc_in_split_with_mode(doc.into(), mode);
            shell.state.split.focus_pane(0);
            cx.notify();
        });
        self.frame();
        self.frame();
        self.shell(|shell, _, _| {
            let pane = shell.state.split.panes[1].id;
            let editor = shell.editor_host.pane_entity(pane).expect("pane editor");
            (pane, editor)
        })
    }

    /// The window point `dy` below the top of the canvas of `editor`, at its center line.
    fn editor_point(&self, editor: &Entity<PlaygroundView>, dy: f32) -> Point<Pixels> {
        self.shell(|_, window, cx| {
            let (origin, size) = editor.read(cx).canvas_rect(window);
            point(origin.x + size.width / 2.0, origin.y + px(dy))
        })
    }

    fn editor_cards(&self, editor: &Entity<PlaygroundView>) -> Vec<String> {
        self.app.update(|cx| cards(editor.read(cx).page_snapshot()))
    }

    /// The pane whose editor takes the drop, and whether the preview holds its indicator.
    fn editor_target(&self) -> (Option<PaneId>, bool) {
        self.shell(|shell, _, cx| {
            let pane = shell.dnd.session.as_ref().and_then(|s| s.editor);
            (pane, shell.dnd.preview.read(cx).editor_drop.is_some())
        })
    }

    /// Whether a frame draws `id` of the preview. The preview draws on its own, so a frame
    /// of the whole shell reuses it unless the preview draws again too.
    fn preview_has(&self, id: &str) -> bool {
        self.shell(|shell, _, cx| shell.dnd.preview.update(cx, |_, cx| cx.notify()));
        self.has(id)
    }

    /// The bounds of element `id` that `editor` draws. The editor draws on its own, so a
    /// frame of the whole shell reuses it unless the editor draws again too.
    fn editor_bounds(&self, editor: &Entity<PlaygroundView>, id: &str) -> ui::Bounds<Pixels> {
        self.shell(|_, _, cx| editor.update(cx, |_, cx| cx.notify()));
        self.bounds(id)
    }

    /// Start a block drag on `block` in `editor` and move it to `inside`.
    fn start_block_drag(
        &self,
        editor: &Entity<PlaygroundView>,
        block: &str,
        inside: Point<Pixels>,
    ) {
        self.shell(|_, window, cx| {
            editor.update(cx, |view, cx| {
                view.dispatch_overlay(OverlayEvent::DragStart(block.into()), window, cx);
            });
        });
        self.mv(inside);
        let dragged = self.app.update(|cx| {
            editor
                .read(cx)
                .overlays()
                .dragged_block()
                .map(str::to_owned)
        });
        assert_eq!(dragged.as_deref(), Some(block));
    }
}

#[test]
fn a_document_drag_writes_one_card_into_an_inactive_page_pane_and_survives_a_cold_open() {
    let ui = Ui::new();
    let (pane, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Page);
    let before = ui.editor_cards(&editor);
    let source = ui.shell(|shell, _, _| {
        shell
            .state
            .store
            .get_doc("doc-sync")
            .map(|e| e.snapshot().clone())
    });
    // A point between the body blocks, below the title and the closed properties table.
    let at = ui.editor_point(&editor, 320.0);
    ui.hover_drag(&list("doc-sync"), at);
    assert_eq!(ui.editor_target(), (Some(pane), true));
    assert!(ui.preview_has("desktop.dnd.editor_drop.indicator"));
    ui.shell(|shell, _, cx| shell.dnd.preview.update(cx, |_, cx| cx.notify()));
    let line = ui.bounds("desktop.dnd.editor_drop.indicator");
    assert_eq!(f32::from(line.size.height), 2.0);
    assert!((f32::from(line.top() - at.y)).abs() < 40.0);
    // The right edge of the pane opens a split view: the editor shows no indicator there.
    let edge = ui.bounds("desktop.pane.1");
    ui.mv(point(edge.right() - px(10.0), at.y));
    assert_eq!(ui.editor_target(), (None, false));
    assert!(ui.has("desktop.dnd.split_indicator"));
    ui.mv(at);
    assert_eq!(ui.editor_target(), (Some(pane), true));
    ui.up(at);
    assert_eq!(ui.writes(), 1);
    assert_eq!(ui.editor_target(), (None, false));
    assert!(!ui.preview_has("desktop.dnd.editor_drop"));
    let mut expected = before.clone();
    expected.push("doc-sync".into());
    let mut after = ui.editor_cards(&editor);
    after.sort();
    expected.sort();
    assert_eq!(after, expected);
    ui.shell(|shell, _, _| {
        assert_eq!(shell.state.split.active_pane, 0);
        let entry = shell
            .state
            .store
            .get_doc("doc-sync")
            .map(|e| e.snapshot().clone());
        assert_eq!(entry, source, "the dragged document stays as it was");
    });

    let reopened = ui.reopen();
    let entry = reopened.store.get_doc("doc-arch").expect("doc-arch");
    let snapshot = entry
        .try_session()
        .expect("session")
        .read_page_snapshot()
        .expect("snapshot");
    let mut stored = cards(Some(&snapshot));
    stored.sort();
    assert_eq!(stored, expected);
}

#[test]
fn a_document_drag_onto_an_edgeless_pane_writes_one_canvas_card() {
    let ui = Ui::new();
    let (pane, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Edgeless);
    let before = ui.editor_cards(&editor).len();
    let at = ui.editor_point(&editor, 60.0);
    ui.hover_drag(&list("doc-sync"), at);
    assert_eq!(ui.editor_target(), (Some(pane), true));
    ui.up(at);
    assert_eq!(ui.writes(), 1);
    let after = ui.editor_cards(&editor);
    assert_eq!(after.len(), before + 1);
    assert_eq!(after.iter().filter(|doc| *doc == "doc-sync").count(), 1);
}

#[test]
fn a_canvas_view_switch_sets_the_card_of_the_next_document_drag_onto_an_edgeless_pane() {
    use playground::{DocCanvasView, edgeless::EdgelessElementAction};

    let ui = Ui::new();
    let (_, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Edgeless);
    let at = ui.editor_point(&editor, 60.0);
    let dropped = |ui: &Ui| {
        ui.drag(&list("doc-sync"), at);
        ui.app.update(|cx| {
            let view = editor.read(cx);
            let id = view
                .edgeless_selection()
                .iter()
                .next()
                .cloned()
                .expect("new card");
            let snapshot = view.page_snapshot().expect("snapshot");
            let node = snapshot.block(&id).expect("card");
            let kind = match node.content {
                BlockContent::EmbedLinkedDoc { .. } => "linked",
                BlockContent::EmbedSyncedDoc { .. } => "synced",
                _ => "other",
            };
            let style = node.props["prop:style"].as_str().map(str::to_owned);
            let frame: [f64; 4] =
                serde_json::from_str(node.props["prop:xywh"].as_str().unwrap()).unwrap();
            (id, kind, style, (frame[2], frame[3]))
        })
    };
    let (synced, kind, style, size) = dropped(&ui);
    assert_eq!(
        (kind, style.as_deref(), size),
        ("synced", Some("syncedDoc"), (800.0, 455.0))
    );
    ui.app.update(|cx| {
        editor.update(cx, |view, cx| {
            view.edgeless_set_selection([synced], cx);
        })
    });
    ui.frame();
    ui.app.update(|cx| {
        editor.update(cx, |view, cx| {
            view.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
        })
    });
    ui.frame();
    ui.shell(|shell, _, _| {
        assert_eq!(
            shell.state.editor_settings.doc_canvas_view,
            DocCanvasView::Linked
        );
    });
    let (_, kind, style, size) = dropped(&ui);
    assert_eq!(
        (kind, style.as_deref(), size),
        ("linked", Some("vertical"), (364.0, 390.0))
    );
}

#[test]
fn every_cancel_path_clears_the_editor_indicator_and_writes_nothing() {
    #[derive(Debug, Clone, Copy)]
    enum Cancel {
        Escape,
        LostFocus,
        Modal,
        PaneClosed,
    }
    for cancel in [
        Cancel::Escape,
        Cancel::LostFocus,
        Cancel::Modal,
        Cancel::PaneClosed,
    ] {
        let ui = Ui::new();
        let (pane, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Page);
        let before = ui.editor_cards(&editor);
        let at = ui.editor_point(&editor, 160.0);
        ui.hover_drag(&list("doc-sync"), at);
        assert_eq!(ui.editor_target(), (Some(pane), true), "{cancel:?}");
        match cancel {
            Cancel::Escape => ui.key("escape"),
            Cancel::LostFocus => ui.shell(|shell, _, cx| shell.refresh_drag_target(false, cx)),
            Cancel::Modal => ui.shell(|shell, window, cx| {
                assert!(shell.confirm_move_to_trash("doc-board", window, cx));
            }),
            Cancel::PaneClosed => ui.shell(|shell, _, cx| {
                shell.state.split.close_pane(1);
                cx.notify();
            }),
        }
        ui.frame();
        ui.mv(at);
        assert_eq!(ui.editor_target(), (None, false), "{cancel:?}");
        assert!(!ui.preview_has("desktop.dnd.editor_drop"), "{cancel:?}");
        ui.up(at);
        assert_eq!(ui.writes(), 0, "{cancel:?}");
        assert_eq!(ui.editor_cards(&editor), before, "{cancel:?}");
        ui.shell(|shell, _, _| assert!(shell.dnd.session.is_none(), "{cancel:?}"));
    }
}

#[test]
fn editor_block_handle_routes_the_release_and_keeps_trashed_cards_in_the_editor() {
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Pointer {
        Middle,
        Edge,
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Outcome {
        Split,
        Reorder,
        Cancel,
        ParagraphAtEdge,
        TrashedTarget,
    }

    use Pointer::{Edge, Middle};
    const TO_EDGE: &[Pointer] = &[Edge];
    const BACK_TO_MIDDLE: &[Pointer] = &[Edge, Middle];
    for (synced, side, moves, release, outcome) in [
        (false, SplitEdge::Left, TO_EDGE, Edge, Outcome::Split),
        (false, SplitEdge::Right, TO_EDGE, Edge, Outcome::Split),
        (true, SplitEdge::Left, TO_EDGE, Edge, Outcome::Split),
        (true, SplitEdge::Right, TO_EDGE, Edge, Outcome::Split),
        (false, SplitEdge::Right, &[], Edge, Outcome::Split),
        (false, SplitEdge::Left, BACK_TO_MIDDLE, Edge, Outcome::Split),
        (false, SplitEdge::Right, &[], Middle, Outcome::Reorder),
        (
            false,
            SplitEdge::Right,
            BACK_TO_MIDDLE,
            Middle,
            Outcome::Reorder,
        ),
        (false, SplitEdge::Right, TO_EDGE, Middle, Outcome::Reorder),
        (false, SplitEdge::Right, TO_EDGE, Edge, Outcome::Cancel),
        (
            false,
            SplitEdge::Right,
            TO_EDGE,
            Edge,
            Outcome::ParagraphAtEdge,
        ),
        (
            false,
            SplitEdge::Right,
            BACK_TO_MIDDLE,
            Middle,
            Outcome::TrashedTarget,
        ),
    ] {
        let gesture = (synced, side, moves, release, outcome);
        let ui = Ui::new();
        let pane = ui.shell(|shell, _, cx| {
            shell
                .state
                .navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
            cx.notify();
            shell.state.split.active().id
        });
        ui.frame();
        let editor = ui.shell(|shell, _, _| shell.editor_host.pane_entity(pane).unwrap());
        let note = ui.shell(|shell, _, cx| {
            let note = editor
                .read(cx)
                .page_snapshot()
                .and_then(|s| s.root.as_ref())
                .and_then(|root| root.children.iter().find(|n| n.flavour == "affine:note"))
                .expect("page note")
                .id
                .clone();
            editor.update(cx, |view, cx| {
                let card = if synced {
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "doc-board".into(),
                        caption: String::new(),
                    }
                } else {
                    BlockSpec::EmbedLinkedDoc {
                        page_id: "doc-board".into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    }
                };
                view.edit_page(cx, |page| {
                    for (index, (id, spec)) in [
                        (
                            "first",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "First paragraph".into(),
                            },
                        ),
                        (
                            "second",
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: "Second paragraph".into(),
                            },
                        ),
                        ("card", card),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        page.add_block(id, spec, Some(&note), Some(index as u64), 0)?;
                    }
                    Ok(())
                })
                .expect("drag fixture");
            });
            if outcome == Outcome::TrashedTarget {
                assert!(shell.state.trash_doc("doc-board"));
            }
            shell.sync_editors(cx);
            note
        });
        ui.frame();
        let read = || {
            ui.app.update(|cx| {
                let view = editor.read(cx);
                let snapshot = view.page_snapshot().unwrap();
                let blocks = snapshot
                    .block(&note)
                    .unwrap()
                    .children
                    .iter()
                    .map(|block| block.id.clone())
                    .collect::<Vec<_>>();
                (blocks, view.local_commits())
            })
        };
        let (before, commits) = read();
        let dragged = if outcome == Outcome::ParagraphAtEdge {
            "second"
        } else {
            "card"
        };
        let block = ui.editor_bounds(&editor, &format!("page.block.{dragged}"));
        ui.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(block.left() + px(12.0), block.top() + px(10.0)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        ui.frame();
        let handle = ui.editor_bounds(&editor, "overlay.drag_handle").center();
        ui.down(handle);
        let first = ui.editor_bounds(&editor, "page.block.first");
        let middle = point(first.left() + px(6.0), first.top() + px(2.0));
        ui.mv(middle);
        assert!(
            ui.app
                .update(|cx| { editor.read(cx).overlays().dragged_block() == Some(dragged) })
        );

        let bounds = ui.bounds("desktop.pane.0");
        let x = if side == SplitEdge::Left {
            bounds.left() + px(10.0)
        } else {
            bounds.right() - px(10.0)
        };
        let edge = point(x, middle.y);
        let (origin, size) = ui.shell(|_, window, cx| editor.read(cx).canvas_rect(window));
        assert!(ui::Bounds::new(origin, size).contains(&edge));
        let position = |pointer| match pointer {
            Middle => middle,
            Edge => edge,
        };
        for &pointer in moves {
            ui.mv(position(pointer));
            let shell_owns_drag = pointer == Edge
                && !matches!(outcome, Outcome::ParagraphAtEdge | Outcome::TrashedTarget);
            assert_eq!(
                ui.preview_has("desktop.dnd.split_indicator"),
                shell_owns_drag,
                "split indicator at {pointer:?} for {gesture:?}"
            );
            if shell_owns_drag || outcome == Outcome::TrashedTarget {
                assert_eq!(
                    ui.app
                        .update(|cx| editor.read(cx).overlays().tree_drop_target().is_none()),
                    shell_owns_drag,
                    "editor drop slot at {pointer:?} for {gesture:?}"
                );
            }
        }
        if outcome == Outcome::Cancel {
            ui.key("escape");
        }
        ui.up(position(release));
        let (after, after_commits) = read();
        ui.shell(|shell, _, cx| {
            assert!(shell.dnd.session.is_none());
            assert!(editor.read(cx).overlays().dragged_block().is_none());
            let split = &shell.state.split;
            if outcome == Outcome::Split {
                let index = usize::from(side == SplitEdge::Right);
                assert_eq!(split.panes.len(), 2, "pane count for {gesture:?}");
                assert_eq!(split.active_pane, index);
                assert_eq!(
                    split.panes[index].active_route().doc_id(),
                    Some("doc-board")
                );
                assert_eq!(
                    split.panes[1 - index].active_route().doc_id(),
                    Some("doc-arch")
                );
            } else {
                assert_eq!(split.panes.len(), 1);
            }
        });
        match outcome {
            Outcome::Reorder | Outcome::TrashedTarget => {
                assert_eq!(after[0], "card", "block order for {gesture:?}");
                assert_eq!(after_commits, commits + 1, "commits for {gesture:?}");
            }
            Outcome::ParagraphAtEdge => assert!(after.iter().any(|id| id == "second")),
            Outcome::Split | Outcome::Cancel => {
                assert_eq!((after, after_commits), (before, commits), "{gesture:?}");
            }
        }
    }
}

#[test]
fn a_card_dragged_out_of_an_editor_drops_its_document_and_plain_blocks_write_nothing() {
    let ui = Ui::new();
    let (pane, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Page);
    let inside = ui.editor_point(&editor, 160.0);
    let written = ui.shell(|shell, window, cx| {
        let written = editor.update(cx, |view, cx| {
            view.drop_external_doc("doc-board", inside, window, cx)
        });
        shell.sync_editors(cx);
        written
    });
    assert!(written);
    ui.frame();
    let blocks = |ui: &Ui| {
        ui.app.update(|cx| {
            let view = editor.read(cx);
            let snapshot = view.page_snapshot().expect("snapshot");
            let card = snapshot
                .root
                .iter()
                .flat_map(|root| root.walk())
                .find(|node| matches!(node.content, BlockContent::EmbedLinkedDoc { .. }))
                .map(|node| node.id.clone())
                .expect("card");
            let text = snapshot
                .root
                .iter()
                .flat_map(|root| root.walk())
                .find(|node| matches!(node.content, BlockContent::Paragraph { .. }))
                .map(|node| node.id.clone())
                .expect("paragraph");
            (card, text, view.doc_rev())
        })
    };
    let (card, text, rev) = blocks(&ui);
    let favorites = ui.bounds("desktop.sidebar.sec.favorites");
    let empty = point(favorites.center().x, favorites.bottom() + px(40.0));
    let favorite = FavoriteRef::new(FavoriteKind::Doc, "doc-board");

    // A plain block leaves the editor: the editor drops the drag and the release writes nothing.
    ui.start_block_drag(&editor, &text, inside);
    ui.mv(empty);
    ui.shell(|shell, _, _| assert!(shell.dnd.session.is_none()));
    ui.up(empty);
    assert_eq!(ui.writes(), 0);
    ui.shell(|shell, _, _| assert!(!shell.state.store.is_favorite(&favorite)));
    assert_eq!(blocks(&ui).2, rev);

    // The card leaves the editor: the session drags its document, and the release adds the
    // favorite once while the editor document stays as it was.
    ui.start_block_drag(&editor, &card, inside);
    ui.mv(empty);
    let source = ui.shell(|shell, _, _| shell.dnd.session.as_ref().map(|s| s.source.clone()));
    assert_eq!(
        source.map(|s| (s.doc_id().map(str::to_owned), s.origin)),
        Some((
            Some("doc-board".into()),
            super::DragOrigin::Editor {
                pane,
                source_doc: "doc-arch".into(),
                block_id: card.clone(),
            }
        ))
    );
    assert!(
        ui.app
            .update(|cx| editor.read(cx).overlays().dragged_block().is_none())
    );
    ui.up(empty);
    assert_eq!(ui.writes(), 1);
    ui.shell(|shell, _, _| assert!(shell.state.store.is_favorite(&favorite)));
    assert_eq!(blocks(&ui).2, rev);

    // Back over its own editor the card is a new drop there, not the old reorder.
    let count = ui.editor_cards(&editor).len();
    ui.start_block_drag(&editor, &card, inside);
    ui.mv(empty);
    ui.mv(inside);
    assert_eq!(ui.editor_target(), (Some(pane), true));
    assert!(
        ui.app
            .update(|cx| editor.read(cx).overlays().tree_drop_target().is_none())
    );
    ui.up(inside);
    assert_eq!(ui.writes(), 2);
    assert_eq!(ui.editor_cards(&editor).len(), count + 1);
    assert!(
        ui.app
            .update(|cx| editor
                .read(cx)
                .page_snapshot()
                .and_then(|s| s.block(&card).cloned()))
            .is_some()
    );
}

#[test]
fn a_card_drag_out_writes_once_only_while_its_pane_still_shows_the_card() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Source {
        Kept,
        PaneClosed,
        PaneRerouted,
        CardDeleted,
    }
    for source in [
        Source::Kept,
        Source::PaneClosed,
        Source::PaneRerouted,
        Source::CardDeleted,
    ] {
        let ui = Ui::new();
        let (pane, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Page);
        let inside = ui.editor_point(&editor, 160.0);
        let card = ui.shell(|shell, window, cx| {
            editor.update(cx, |view, cx| {
                assert!(view.drop_external_doc("doc-board", inside, window, cx));
            });
            shell.sync_editors(cx);
            cards_with_ids(editor.read(cx).page_snapshot())
                .into_iter()
                .find(|(_, doc)| doc == "doc-board")
                .map(|(id, _)| id)
                .expect("card")
        });
        ui.frame();
        let favorites = ui.bounds("desktop.sidebar.sec.favorites");
        let empty = point(favorites.center().x, favorites.bottom() + px(40.0));
        // A press on the drag handle whose first move already leaves the editor.
        ui.shell(|_, window, cx| {
            editor.update(cx, |view, cx| {
                let event = OverlayEvent::DragHandlePress {
                    block_id: card.clone(),
                    anchor: (f32::from(inside.x), f32::from(inside.y)),
                };
                view.dispatch_overlay(event, window, cx);
            });
        });
        ui.mv(empty);
        let origin =
            ui.shell(|shell, _, _| shell.dnd.session.as_ref().map(|s| s.source.origin.clone()));
        let expected = super::DragOrigin::Editor {
            pane,
            source_doc: "doc-arch".into(),
            block_id: card.clone(),
        };
        assert_eq!(origin, Some(expected), "{source:?}");
        ui.shell(|shell, _, cx| {
            match source {
                Source::Kept => {}
                Source::PaneClosed => {
                    shell.state.split.close_pane(1);
                }
                Source::PaneRerouted => {
                    shell.state.split.focus_pane(1);
                    shell
                        .state
                        .navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
                    shell.state.split.focus_pane(0);
                }
                Source::CardDeleted => editor.update(cx, |view, cx| {
                    view.edit_document(cx, |doc| {
                        let page = doc.workspace.ensure_page("doc-arch").expect("page");
                        page.delete_blocks_and_elements_with_connectors(
                            &[card.as_str()],
                            &[],
                            9_000_000,
                        )
                        .expect("delete card");
                    });
                }),
            }
            cx.notify();
        });
        // The release comes late, with the pointer where it was.
        ui.up(empty);
        let kept = source == Source::Kept;
        assert_eq!(ui.writes(), u64::from(kept), "{source:?}");
        let favorite = FavoriteRef::new(FavoriteKind::Doc, "doc-board");
        ui.shell(|shell, _, _| {
            assert_eq!(shell.state.store.is_favorite(&favorite), kept, "{source:?}");
            assert!(shell.dnd.session.is_none(), "{source:?}");
        });
        assert_eq!(ui.reopen().store.is_favorite(&favorite), kept, "{source:?}");
    }
}

#[test]
fn a_click_on_the_drag_handle_of_a_right_pane_selects_the_card_within_the_threshold() {
    let ui = Ui::new();
    let (_, editor) = ui.open_editor_pane("doc-arch", DocViewMode::Page);
    let inside = ui.editor_point(&editor, 160.0);
    let card = ui.shell(|shell, window, cx| {
        editor.update(cx, |view, cx| {
            assert!(view.drop_external_doc("doc-board", inside, window, cx));
        });
        shell.sync_editors(cx);
        cards_with_ids(editor.read(cx).page_snapshot())
            .into_iter()
            .find(|(_, doc)| doc == "doc-board")
            .map(|(id, _)| id)
            .expect("card")
    });
    ui.frame();
    let origin = ui.shell(|_, _, cx| editor.read(cx).canvas_origin());
    assert!(
        f32::from(origin.x) > 400.0,
        "the editor is in the right pane"
    );
    let snapshot = || {
        ui.app
            .update(|cx| editor.read(cx).page_snapshot().cloned().expect("snapshot"))
    };
    let before = snapshot();
    for dx in [0.0, 1.0] {
        let block = ui.editor_bounds(&editor, &format!("page.block.{card}"));
        ui.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(block.left() + px(30.0), block.top() + px(14.0)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
        ui.frame();
        let handle = ui.editor_bounds(&editor, "overlay.drag_handle").center();
        ui.down(handle);
        let release = point(handle.x + px(dx), handle.y);
        ui.mv(release);
        ui.up(release);
        let selection = ui
            .app
            .update(|cx| editor.read(cx).block_selection().to_vec());
        assert_eq!(selection, std::slice::from_ref(&card), "dx {dx}");
        assert!(
            ui.shell(|shell, _, _| shell.dnd.session.is_none()),
            "dx {dx}"
        );
        // Clear the selection, so the next click selects the card again.
        ui.shell(|_, window, cx| {
            editor.update(cx, |view, cx| {
                view.dispatch_overlay(OverlayEvent::SetSelection(None), window, cx);
            });
        });
    }
    assert_eq!(ui.writes(), 0);
    assert_eq!(snapshot(), before);
}
