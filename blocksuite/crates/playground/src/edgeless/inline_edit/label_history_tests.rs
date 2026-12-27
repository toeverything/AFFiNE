use std::{cell::RefCell, rc::Rc, time::Duration};

use blocksuite_playground_doc::{
    client_id_from_seed,
    read::{BlockContent, SurfaceElementKind},
    session::{PageDocSession, WorkspaceSession},
    wire::{DocMessage, RoomBinaryFrame, decode_binary_frame},
};
use ui::{EntityInputHandler, Modifiers};
use y_octo::{Any, SessionValue};

use super::{find_surface_element, keystroke, start_edgeless_toolbar_view};
use crate::{
    HOME_PAGE_ID, PlaygroundMode, PlaygroundView, directory,
    room_client::{self, RoomCommand, RoomFrame, RoomProtocol},
    view_room::RoomRuntime,
};

const LINES: &str = "\nOne\nTwo\nThree\nFour\nFive\nSix";

fn stored_shape(view: &PlaygroundView, id: &str) -> ([f64; 4], f64, String) {
    let (_, element) = find_surface_element(view.page_snapshot().unwrap(), id).unwrap();
    let SurfaceElementKind::Shape(shape) = &element.kind else {
        panic!("Expected a shape");
    };
    (shape.xywh, shape.font_size, shape.text.plain.clone())
}

#[test]
fn shape_label_undo_past_edit_start_and_redo_auto_grow_keep_height_floor() {
    let cmd = |shift| Modifiers {
        platform: true,
        control: true,
        shift,
        ..Default::default()
    };
    #[derive(Debug, Clone, Copy)]
    enum Channel {
        Shortcut,
        HistoryApi,
    }
    #[derive(Debug, Clone, Copy)]
    enum Case {
        /// 200 -> manual shrink to 100 -> open edit -> Undo to 200 -> type -> stays >= 200.
        UndoPriorShrink,
        /// 200 -> manual shrink to 100 -> open edit -> Undo to 200 -> Redo to 100 -> type -> stays 100.
        UndoThenRedoPriorShrink,
        /// 100 -> auto-grow to > 100 -> Undo -> Redo -> delete lines -> shrinks back to 100.
        RedoAutoGrowThenDelete,
    }
    for channel in [Channel::Shortcut, Channel::HistoryApi] {
        for case in [
            Case::UndoPriorShrink,
            Case::UndoThenRedoPriorShrink,
            Case::RedoAutoGrowThenDelete,
        ] {
            let tag = format!("{channel:?} {case:?}");
            let (platform, app, win, hw) = start_edgeless_toolbar_view();
            let run_history = |redo: bool| match channel {
                Channel::Shortcut => keystroke(&app, win, &hw, &platform, "z", cmd(redo)),
                Channel::HistoryApi => {
                    app.update(|cx| {
                        win.update(cx, |view, window, cx| {
                            view.history(redo, window, cx).unwrap();
                        })
                    })
                    .unwrap();
                }
            };
            app.update(|cx| {
                win.update(cx, |view, _, cx| {
                    let (xywh, ..) = stored_shape(view, "shape-a");
                    let steps: &[f64] = match case {
                        Case::UndoPriorShrink | Case::UndoThenRedoPriorShrink => &[200.0, 100.0],
                        Case::RedoAutoGrowThenDelete => &[100.0],
                    };
                    for (i, &h) in steps.iter().enumerate() {
                        let page = view.page_mut().unwrap();
                        let xywh_str = PageDocSession::format_xywh([xywh[0], xywh[1], xywh[2], h]);
                        let commit = page
                            .set_surface_element_field(
                                "surf",
                                "shape-a",
                                "xywh",
                                SessionValue::Any(Any::String(xywh_str)),
                                100 + i as u64 * 1000,
                            )
                            .unwrap()
                            .unwrap();
                        page.stop_capturing().unwrap();
                        view.did_edgeless_doc_commit(commit, cx);
                    }
                })
            })
            .unwrap();
            hw.request_frame();
            match case {
                Case::UndoPriorShrink => {
                    app.update(|cx| {
                        win.update(cx, |view, window, cx| {
                            assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                            assert_eq!(
                                view.edgeless
                                    .authoring
                                    .label_editor()
                                    .unwrap()
                                    .min_world_height,
                                100.0,
                                "{tag}"
                            );
                        })
                    })
                    .unwrap();
                    let commits_before = app
                        .update(|cx| win.update(cx, |view, _, _| view.local_commits()))
                        .unwrap();
                    run_history(false);
                    app.update(|cx| {
                        win.update(cx, |view, window, cx| {
                            assert_eq!(view.local_commits(), commits_before + 1, "{tag}");
                            assert!(view.page().unwrap().can_redo(), "{tag}");
                            assert_eq!(stored_shape(view, "shape-a").0[3], 200.0, "{tag}");
                            let ed = view.edgeless.authoring.label_editor().unwrap();
                            assert_eq!(ed.min_world_height, 200.0, "{tag}");
                            view.replace_text_in_range(None, "x", window, cx);
                            let (xywh, _, text) = stored_shape(view, "shape-a");
                            assert!(text.ends_with('x'), "{tag}: {text:?}");
                            assert_eq!(xywh[3], 200.0, "{tag}: typing keeps restored 200 height");
                        })
                    })
                    .unwrap();
                }
                Case::UndoThenRedoPriorShrink => {
                    app.update(|cx| {
                        win.update(cx, |view, window, cx| {
                            assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                        })
                    })
                    .unwrap();
                    run_history(false);
                    run_history(true);
                    app.update(|cx| {
                        win.update(cx, |view, window, cx| {
                            assert_eq!(stored_shape(view, "shape-a").0[3], 100.0, "{tag}");
                            let ed = view.edgeless.authoring.label_editor().unwrap();
                            assert_eq!(ed.min_world_height, 100.0, "{tag}");
                            view.replace_text_in_range(None, "x", window, cx);
                            assert_eq!(stored_shape(view, "shape-a").0[3], 100.0, "{tag}");
                        })
                    })
                    .unwrap();
                }
                Case::RedoAutoGrowThenDelete => {
                    let grown_h = app
                        .update(|cx| {
                            win.update(cx, |view, window, cx| {
                                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
                                view.replace_text_in_range(None, LINES, window, cx);
                                stored_shape(view, "shape-a").0[3]
                            })
                        })
                        .unwrap();
                    assert!(grown_h > 100.0, "{tag}: {grown_h}");
                    platform.advance_clock(Duration::from_millis(600));
                    run_history(false);
                    run_history(true);
                    app.update(|cx| {
                        win.update(cx, |view, window, cx| {
                            assert_eq!(stored_shape(view, "shape-a").0[3], grown_h, "{tag}");
                            let ed = view.edgeless.authoring.label_editor().unwrap();
                            assert_eq!(ed.min_world_height, 100.0, "{tag}");
                            let len = ed.input.text.encode_utf16().count();
                            view.replace_text_in_range(Some(0..len), "x", window, cx);
                            assert_eq!(
                                stored_shape(view, "shape-a").0[3],
                                100.0,
                                "{tag}: deleting lines shrinks back to 100"
                            );
                        })
                    })
                    .unwrap();
                }
            }
        }
    }
}

#[test]
fn shape_label_history_syncs_font_size_before_height_floor_check() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let cmd = |shift| Modifiers {
        platform: true,
        control: true,
        shift,
        ..Default::default()
    };
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            let (xywh, ..) = stored_shape(view, "shape-a");
            for (i, (font_size, h)) in [(36_i32, 160.0_f64), (14_i32, 84.0_f64)]
                .into_iter()
                .enumerate()
            {
                let ts = 100 + i as u64 * 1000;
                let xywh_str = PageDocSession::format_xywh([xywh[0], xywh[1], xywh[2], h]);
                let commit = view
                    .page_mut()
                    .unwrap()
                    .structural_edit(ts, |page| {
                        page.set_surface_element_field(
                            "surf",
                            "shape-a",
                            "fontSize",
                            SessionValue::Any(Any::Integer(font_size)),
                            ts,
                        )?;
                        page.set_surface_element_field(
                            "surf",
                            "shape-a",
                            "xywh",
                            SessionValue::Any(Any::String(xywh_str)),
                            ts,
                        )?;
                        Ok(())
                    })
                    .unwrap()
                    .unwrap();
                view.page_mut().unwrap().stop_capturing().unwrap();
                view.did_edgeless_doc_commit(commit, cx);
            }
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
            let ed = view.edgeless.authoring.label_editor().unwrap();
            assert_eq!(ed.shape_style.as_ref().unwrap().font_size, 14.0);
        })
    })
    .unwrap();
    keystroke(&app, win, &hw, &platform, "z", cmd(false));
    app.update(|cx| {
        win.update(cx, |view, window, cx| {
            let (xywh, fs, _) = stored_shape(view, "shape-a");
            assert_eq!(fs, 36.0);
            assert_eq!(xywh[3], 160.0);
            let ed = view.edgeless.authoring.label_editor().unwrap();
            assert_eq!(ed.shape_style.as_ref().unwrap().font_size, 36.0);
            assert_eq!(ed.min_world_height, 160.0);
            view.replace_text_in_range(None, "x", window, cx);
            assert_eq!(stored_shape(view, "shape-a").0[3], 160.0);
        })
    })
    .unwrap();
}

struct PolicyRejectDirectory {
    inner: directory::InMemoryDocDirectory,
    blocked_title: Rc<RefCell<Option<String>>>,
}

impl directory::WorkspaceDocDirectory for PolicyRejectDirectory {
    fn query_linked_docs(
        &self,
        req: &directory::DocQueryRequest,
    ) -> Result<directory::DocQueryPage, directory::DirectoryError> {
        self.inner.query_linked_docs(req)
    }

    fn rename_doc_title(
        &mut self,
        id: &directory::EditorDocId,
        title: &str,
    ) -> Result<directory::EditorDocSummary, directory::DirectoryError> {
        if self.blocked_title.borrow().as_deref() == Some(title) {
            return Err(directory::DirectoryError::Other(
                "title rejected by policy".into(),
            ));
        }
        self.inner.rename_doc_title(id, title)
    }

    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: directory::EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<directory::EditorDocSummary, directory::DirectoryError> {
        self.inner.create_linked_doc(title, mode, intent_id)
    }

    fn has_create_intent(&self, intent_id: &str) -> bool {
        self.inner.has_create_intent(intent_id)
    }

    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
        self.inner.is_create_intent_linked(intent_id)
    }

    fn mark_create_intent_linked(&mut self, intent_id: &str) {
        self.inner.mark_create_intent_linked(intent_id);
    }

    fn mark_doc_root_registered(&mut self, id: &directory::EditorDocId) {
        self.inner.mark_doc_root_registered(id);
    }
}

fn page_root_and_dir_titles(view: &PlaygroundView) -> (String, String, String) {
    let page_title = view
        .page_snapshot()
        .and_then(|s| s.root.as_ref())
        .and_then(|r| match &r.content {
            BlockContent::Page { title } => Some(title.plain.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let root_title = view
        .document()
        .workspace
        .list_pages()
        .unwrap()
        .into_iter()
        .find(|p| p.id == HOME_PAGE_ID)
        .map(|p| p.title)
        .unwrap_or_default();
    let dir_title = view
        .doc_directory()
        .query_linked_docs(&directory::DocQueryRequest {
            query: String::new(),
            limit: 16,
            cursor: None,
            cancel: directory::DocQueryCancelToken::default(),
        })
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.doc.id.as_str() == HOME_PAGE_ID)
        .map(|item| item.doc.title)
        .unwrap_or_default();
    (page_title, root_title, dir_title)
}

#[test]
fn shape_label_history_syncs_page_title_and_rolls_back_directory_rejection() {
    let cmd = |shift| Modifiers {
        platform: true,
        control: true,
        shift,
        ..Default::default()
    };
    #[derive(Debug, Clone, Copy)]
    enum Channel {
        Shortcut,
        HistoryApi,
    }
    for (channel, reject_undo) in [
        (Channel::Shortcut, false),
        (Channel::HistoryApi, false),
        (Channel::Shortcut, true),
        (Channel::HistoryApi, true),
    ] {
        let tag = format!("{channel:?} reject={reject_undo}");
        let (platform, app, win, hw) = start_edgeless_toolbar_view();
        hw.request_frame();
        let (room_name, initial_root, initial_page, original_title, root_id) = app
            .update(|cx| {
                win.update(cx, |view, _, _| {
                    let ws = &view.document().workspace;
                    let root_u = ws.encode_diff_v1(ws.room(), &[0]).unwrap();
                    let page_u = ws.page(HOME_PAGE_ID).unwrap().encode_update_v1().unwrap();
                    let title = ws
                        .list_pages()
                        .unwrap()
                        .into_iter()
                        .find(|p| p.id == HOME_PAGE_ID)
                        .unwrap()
                        .title;
                    let rid = view
                        .page_snapshot()
                        .and_then(|s| s.root.as_ref())
                        .map(|r| r.id.clone())
                        .unwrap();
                    (ws.room().to_string(), root_u, page_u, title, rid)
                })
            })
            .unwrap();
        let peer_ws = Rc::new(RefCell::new(
            WorkspaceSession::new(&room_name, client_id_from_seed(0xC0DE)).unwrap(),
        ));
        {
            let mut peer = peer_ws.borrow_mut();
            peer.apply_root_update_v1(&initial_root).unwrap();
            peer.ensure_page(HOME_PAGE_ID)
                .unwrap()
                .apply_remote_update_v1(&initial_page)
                .unwrap();
        }
        let outbox: Rc<RefCell<Vec<(String, Vec<u8>)>>> = Rc::new(RefCell::new(Vec::new()));
        let sink = outbox.clone();
        let (_tx, rx) = async_channel::unbounded();
        let capture_link = room_client::RoomLink::from_parts(rx, move |cmd| {
            if let RoomCommand::Send(RoomFrame::Binary(bytes)) = cmd
                && let Ok(RoomBinaryFrame::Doc {
                    doc_id,
                    message: DocMessage::Update(update),
                }) = decode_binary_frame(&bytes)
            {
                sink.borrow_mut().push((doc_id, update));
            }
        });
        let blocked_title = Rc::new(RefCell::new(Option::<String>::None));
        let blocked_for_dir = blocked_title.clone();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.room = Some(RoomRuntime {
                    config: room_client::RoomConfig::new(&room_name, Some("ws://127.0.0.1:1")),
                    link: capture_link,
                    protocol: RoomProtocol::new(&room_name),
                    error: None,
                });
                let inner =
                    directory::InMemoryDocDirectory::with_docs([directory::EditorDocSummary {
                        id: directory::EditorDocId::from(HOME_PAGE_ID),
                        title: original_title.clone(),
                        mode: directory::EditorDocMode::Page,
                        updated_at_ms: 1,
                    }]);
                view.set_doc_directory(Box::new(PolicyRejectDirectory {
                    inner,
                    blocked_title: blocked_for_dir,
                }));
                view.set_mode_immediate(PlaygroundMode::Page, cx);
                let commit = view
                    .page_mut()
                    .unwrap()
                    .splice_block_title_text(
                        &root_id,
                        0,
                        original_title.encode_utf16().count() as u64,
                        "Renamed Title",
                        200,
                    )
                    .unwrap();
                view.page_mut().unwrap().stop_capturing().unwrap();
                view.did_edit(commit, Some(&root_id), window, cx);
                view.set_mode_immediate(PlaygroundMode::Edgeless, cx);
            })
        })
        .unwrap();
        hw.request_frame();
        // Sync the rename to peer and clear outbox before testing Undo inside Shape label editor.
        for (doc_id, update) in outbox.borrow_mut().drain(..) {
            let mut peer = peer_ws.borrow_mut();
            if doc_id == room_name {
                peer.apply_root_update_v1(&update).unwrap();
            } else {
                peer.ensure_page(&doc_id)
                    .unwrap()
                    .apply_remote_update_v1(&update)
                    .unwrap();
            }
        }
        if reject_undo {
            *blocked_title.borrow_mut() = Some(original_title.clone());
        }
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                assert_eq!(
                    page_root_and_dir_titles(view),
                    (
                        "Renamed Title".into(),
                        "Renamed Title".into(),
                        "Renamed Title".into()
                    ),
                    "{tag}: renamed before undo"
                );
                assert!(view.edgeless_begin_inline_edit("shape-a", window, cx));
            })
        })
        .unwrap();
        let run_history = |redo: bool| match channel {
            Channel::Shortcut => keystroke(&app, win, &hw, &platform, "z", cmd(redo)),
            Channel::HistoryApi => {
                app.update(|cx| {
                    win.update(cx, |view, window, cx| {
                        view.history(redo, window, cx).unwrap();
                    })
                })
                .unwrap();
            }
        };
        run_history(false);
        if reject_undo {
            for (doc_id, update) in outbox.borrow_mut().drain(..) {
                let mut peer = peer_ws.borrow_mut();
                if doc_id == room_name {
                    peer.apply_root_update_v1(&update).unwrap();
                } else {
                    peer.ensure_page(&doc_id)
                        .unwrap()
                        .apply_remote_update_v1(&update)
                        .unwrap();
                }
                let peer_page_title = peer
                    .page(HOME_PAGE_ID)
                    .unwrap()
                    .read_page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .and_then(|r| match &r.content {
                        BlockContent::Page { title } => Some(title.plain.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                assert_ne!(
                    peer_page_title, original_title,
                    "{tag}: peer must never observe rejected undo title"
                );
            }
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert_eq!(
                        page_root_and_dir_titles(view),
                        (
                            "Renamed Title".into(),
                            "Renamed Title".into(),
                            "Renamed Title".into()
                        ),
                        "{tag}: rejected undo stays rolled back"
                    );
                })
            })
            .unwrap();
        } else {
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert_eq!(
                        page_root_and_dir_titles(view),
                        (
                            original_title.clone(),
                            original_title.clone(),
                            original_title.clone()
                        ),
                        "{tag}: undo syncs page, root, and directory"
                    );
                })
            })
            .unwrap();
            run_history(true);
            app.update(|cx| {
                win.update(cx, |view, _, _| {
                    assert_eq!(
                        page_root_and_dir_titles(view),
                        (
                            "Renamed Title".into(),
                            "Renamed Title".into(),
                            "Renamed Title".into()
                        ),
                        "{tag}: redo syncs page, root, and directory"
                    );
                })
            })
            .unwrap();
        }
    }
}
