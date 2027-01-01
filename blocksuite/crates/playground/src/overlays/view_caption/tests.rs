//! Caption commits refresh one snapshot block, keep a pending full layout pass, and render the
//! same as a full document refresh in Page and Edgeless modes.

use std::rc::Rc;

use blocksuite_editor::{
    EditorDocId, WorkspaceDocDirectory as _, inline_input::utf16_len, overlays::block_caption_text,
};
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, ExternalEmbedKind, PageSnapshot},
    schema::{BlockSpec, ParagraphType},
    wire::{DocMessage, RoomBinaryFrame, encode_binary_frame},
};
use image::RgbaImage;
use ui::{Context, Window};
use y_octo::{Any, SessionValue};

use super::InlineCaptionEditor;
use crate::{
    DocState, PlaygroundMode, PlaygroundTheme, PlaygroundView,
    overlays::{
        InlineTargetEnd, MockAudioPlaybackHost,
        tests::{Session, open},
    },
    room_client::{RoomConfig, RoomEvent, RoomFrame, RoomLink, RoomProtocol},
    view_room::RoomRuntime,
};

const CAPTIONED: [&str; 8] = [
    "cap-img",
    "cap-code",
    "cap-bm",
    "cap-att",
    "cap-linkdoc",
    "cap-syncdoc",
    "cap-ext",
    "cap-sref",
];

fn update<R>(
    session: &Session,
    f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> R,
) -> R {
    session
        .app
        .update(|cx| session.window.update(cx, f).expect("update view"))
}

/// Add the eight captioned flavours and the paragraph `cap-para` at the top of the first note.
fn seed(session: &Session) {
    let specs: Vec<(&str, BlockSpec)> = vec![
        (
            "cap-para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "before".into(),
            },
        ),
        (
            "cap-img",
            BlockSpec::Image {
                source_id: "missing".into(),
                width: 200.0,
                height: 120.0,
                caption: String::new(),
                xywh: None,
            },
        ),
        (
            "cap-code",
            BlockSpec::Code {
                language: Some("rust".into()),
                text: "fn main() {}".into(),
                caption: "cap".into(),
            },
        ),
        (
            "cap-bm",
            BlockSpec::Bookmark {
                url: "https://affine.pro".into(),
                title: Some("AFFiNE".into()),
                description: None,
            },
        ),
        (
            "cap-att",
            BlockSpec::Attachment {
                name: "spec.pdf".into(),
                size: 1024,
                mime_type: "application/pdf".into(),
                source_id: "blob-1".into(),
                embed: false,
                caption: String::new(),
            },
        ),
        (
            "cap-linkdoc",
            BlockSpec::EmbedLinkedDoc {
                page_id: "home".into(),
                style: "horizontal".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-syncdoc",
            BlockSpec::EmbedSyncedDoc {
                page_id: "home".into(),
                caption: String::new(),
            },
        ),
        (
            "cap-ext",
            BlockSpec::ExternalEmbed {
                kind: ExternalEmbedKind::Youtube,
                url: "https://youtube.com/watch?v=123".into(),
                title: Some("Demo".into()),
                description: None,
                html: None,
                caption: String::new(),
            },
        ),
        (
            "cap-sref",
            BlockSpec::SurfaceRef {
                reference: "frame-1".into(),
                ref_flavour: "affine:frame".into(),
                caption: String::new(),
            },
        ),
    ];
    update(session, |v, _, cx| {
        let note_id = v
            .page_snapshot()
            .and_then(|snap| snap.root.as_ref())
            .and_then(|root| {
                root.children
                    .iter()
                    .find(|c| matches!(c.content, BlockContent::Note { .. }))
            })
            .expect("note")
            .id
            .clone();
        let page = v.page_mut().unwrap();
        for (now, (id, spec)) in (100..).step_by(10).zip(specs.into_iter().rev()) {
            page.add_block(id, spec, Some(&note_id), Some(0), now)
                .unwrap();
        }
        v.refresh_document();
        cx.notify();
    });
    session.frame();
}

fn focus_caption(session: &Session, id: &str) {
    update(session, |v, w, cx| {
        v.focus_caption(id.to_string(), None, 1, false, w, cx)
    });
    assert!(
        session.view(|v, _| v
            .active_caption_editor()
            .is_some_and(|ed| ed.block_id == id)),
        "{id}: the caption editor focuses"
    );
}

fn authoritative_snapshot(v: &mut PlaygroundView) -> PageSnapshot {
    v.page_mut().unwrap().read_page_snapshot().unwrap()
}

fn preview_revision(v: &PlaygroundView) -> u64 {
    let page_id = v.page_id.clone().unwrap();
    v.default_doc_directory
        .doc_preview(&EditorDocId::new(&page_id))
        .expect("page preview")
        .revision
}

fn caption_of(v: &PlaygroundView, id: &str) -> String {
    let node = v.page_snapshot().unwrap().block(id).unwrap();
    block_caption_text(&node.content).unwrap().to_string()
}

fn visit(node: &mut BlockNode, f: &mut impl FnMut(&mut BlockNode)) {
    f(node);
    for child in &mut node.children {
        visit(child, f);
    }
}

fn render(session: &Session) -> RgbaImage {
    session.frame();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |_, window, _| window.render_to_image())
            .expect("update view")
            .expect("render frame")
    })
}

#[test]
fn caption_block_refresh_matches_the_document_and_lays_out_one_block() {
    let _global_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let session = open(1280, 1600, PlaygroundTheme::Light);
    seed(&session);

    // The writable slot is the slot that `block_caption_text` reads, for every block.
    session.view(|v, _| {
        let mut snapshot = v.page_snapshot().unwrap().clone();
        let mut captioned = Vec::new();
        visit(snapshot.root.as_mut().unwrap(), &mut |node| {
            let read = block_caption_text(&node.content).map(str::as_ptr);
            let write =
                InlineCaptionEditor::block_caption_text_mut(&mut node.content).map(|s| s.as_ptr());
            assert_eq!(read, write, "{}: one caption slot", node.id);
            if read.is_some() {
                captioned.push(node.id.clone());
            }
        });
        for id in CAPTIONED {
            assert!(
                captioned.iter().any(|c| c == id),
                "{id}: owns a caption slot"
            );
        }
    });

    // (select all first, replacement): append, untrimmed spaces, CJK, empty, untrimmed again.
    let edits = [
        (false, "a"),
        (false, " b "),
        (false, "题注"),
        (true, ""),
        (true, "  x  "),
    ];
    for id in CAPTIONED {
        focus_caption(&session, id);
        session.frame();
        for (select_all, text) in edits {
            let revision = session.view(|v, _| preview_revision(v));
            update(&session, |v, w, cx| {
                v.caption_editor_edit(w, cx, |ed| {
                    if select_all {
                        let len = utf16_len(&ed.input.text);
                        ed.input.select(0..len);
                    }
                    ed.input.replace(None, text)
                })
            });
            session.view(|v, _| {
                let expected = authoritative_snapshot(v);
                assert_eq!(
                    v.page_snapshot(),
                    Some(&expected),
                    "{id} {text:?}: the snapshot equals the document"
                );
                assert_eq!(
                    preview_revision(v),
                    revision,
                    "{id} {text:?}: no full document refresh"
                );
            });
            session.frame();
            let laid_out = session.view(|v, _| v.flow_layout().unwrap().stats.laid_out);
            assert_eq!(laid_out, 1, "{id} {text:?}: only the caption block");
        }

        // Ending the editor commits an IME preedit through the same single-block path.
        update(&session, |v, w, cx| {
            v.caption_editor_input(w, cx, |ed| ed.input.mark(None, "终", None))
        });
        let revision = session.view(|v, _| preview_revision(v));
        update(&session, |v, _, cx| {
            v.finish_caption_editor(InlineTargetEnd::CommitPreedit, Some(cx))
        });
        session.view(|v, _| {
            assert_eq!(caption_of(v, id), "  x  终");
            let expected = authoritative_snapshot(v);
            assert_eq!(v.page_snapshot(), Some(&expected), "{id}: finish");
            assert_eq!(preview_revision(v), revision, "{id}: finish");
        });
        session.frame();
    }
}

#[test]
fn caption_commit_over_a_rich_caption_refreshes_the_whole_document() {
    let session = open(1280, 1600, PlaygroundTheme::Light);
    seed(&session);
    // A caption stored as a delta can carry references, so its edges come from a full refresh.
    let rich = Any::Array(vec![Any::Object(Box::new(
        [("insert".to_string(), Any::String("@target".into()))]
            .into_iter()
            .collect(),
    ))]);
    update(&session, |v, _, cx| {
        v.page_mut()
            .unwrap()
            .set_block_prop("cap-code", "prop:caption", SessionValue::Any(rich), 200)
            .unwrap();
        v.refresh_document();
        cx.notify();
    });
    session.frame();
    assert_eq!(session.view(|v, _| caption_of(v, "cap-code")), "");

    focus_caption(&session, "cap-code");
    let revision = session.view(|v, _| preview_revision(v));
    update(&session, |v, w, cx| {
        v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, "plain"))
    });
    session.view(|v, _| {
        let expected = authoritative_snapshot(v);
        assert_eq!(v.page_snapshot(), Some(&expected));
        assert_eq!(
            v.page_snapshot()
                .unwrap()
                .block("cap-code")
                .unwrap()
                .props
                .get("prop:caption")
                .and_then(|value| value.as_str()),
            Some("plain")
        );
        assert!(preview_revision(v) > revision, "the full refresh ran");
    });
}

#[test]
fn caption_input_and_commit_keep_a_pending_remote_layout_pass() {
    type Step = fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>);
    // (event, whether it changes the caption text)
    let steps: [(&str, bool, Step); 2] = [
        ("caret move", false, |v, w, cx| {
            let _ = v.caption_editor_input(w, cx, |_| {});
        }),
        ("typed text", true, |v, w, cx| {
            let _ = v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, "!"));
        }),
    ];
    for (name, caption_changes, step) in steps {
        let session = open(1280, 1600, PlaygroundTheme::Light);
        seed(&session);
        focus_caption(&session, "cap-code");
        session.frame();

        // A peer that holds the same page, connected through a live room.
        let room = "doc:caption-room";
        let (page_id, mut peer) = update(&session, |v, _, _| {
            let page_id = v.page_id.clone().unwrap();
            let bytes = v.page_mut().unwrap().encode_update_v1().unwrap();
            let mut peer = DocState::new(room, 77).unwrap();
            peer.workspace
                .ensure_page(&page_id)
                .unwrap()
                .apply_remote_update_v1(&bytes)
                .unwrap();
            let (_, events) = async_channel::unbounded();
            v.room = Some(RoomRuntime {
                config: RoomConfig::new(room, Some("ws://127.0.0.1:1")),
                protocol: RoomProtocol::new(room),
                link: RoomLink::from_parts(events, |_| {}),
                error: None,
            });
            (page_id, peer)
        });
        let body = |id: &str| {
            session.view(|v, _| v.flow_layout().unwrap().block(id).unwrap().body.clone())
        };
        let (para_before, code_before) = (body("cap-para"), body("cap-code"));

        let commit = peer
            .workspace
            .page_mut(&page_id)
            .unwrap()
            .insert_text("cap-para", "prop:text", 0, "REMOTE ", 500)
            .unwrap()
            .expect("remote commit");
        let frame = RoomFrame::Binary(
            encode_binary_frame(&RoomBinaryFrame::Doc {
                doc_id: page_id.clone(),
                message: DocMessage::Update(commit.update),
            })
            .unwrap(),
        );
        // The remote update and the caption event land between the same two frames.
        update(&session, |v, w, cx| {
            v.handle_room_event(RoomEvent::Frame(frame), cx);
            step(v, w, cx);
        });
        session.frame();

        let text = session.view(|v, _| {
            match &v
                .page_snapshot()
                .unwrap()
                .block("cap-para")
                .unwrap()
                .content
            {
                BlockContent::Paragraph { text, .. } => text.plain.clone(),
                _ => String::new(),
            }
        });
        assert_eq!(
            text, "REMOTE before",
            "{name}: the snapshot has the remote text"
        );
        assert!(
            !Rc::ptr_eq(&para_before, &body("cap-para")),
            "{name}: the remote paragraph is laid out again in the same frame"
        );
        assert_eq!(
            !Rc::ptr_eq(&code_before, &body("cap-code")),
            caption_changes,
            "{name}: the caption block is laid out again only when its caption changed"
        );
    }
}

#[test]
fn caption_edit_renders_the_same_as_a_full_refresh_in_page_and_edgeless() {
    for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
        let session = open(1280, 1600, PlaygroundTheme::Light);
        seed(&session);
        session.view(|v, cx| v.set_mode_immediate(mode, cx));
        session.frame();
        focus_caption(&session, "cap-code");
        let before = render(&session);

        update(&session, |v, w, cx| {
            v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, " 题注 caption"))
        });
        let incremental = render(&session);
        let incremental_elements = session.frame().elements;
        assert!(
            before != incremental,
            "{mode:?}: the caption edit is visible"
        );

        session.view(|v, cx| {
            v.refresh_document();
            cx.notify();
        });
        let full = render(&session);
        assert!(
            incremental == full,
            "{mode:?}: single-block refresh and full refresh paint the same pixels"
        );
        assert_eq!(incremental_elements, session.frame().elements, "{mode:?}");
    }
}

#[test]
fn audio_host_toggle_does_not_bump_env_rev_or_relayout_whole_non_audio_document() {
    use blocksuite_editor::block_flow::register_audio_playback_host;

    let _global_lock = crate::GLOBAL_PREVIEW_PROVIDER_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    struct ResetAudioHost;
    impl Drop for ResetAudioHost {
        fn drop(&mut self) {
            register_audio_playback_host(None);
        }
    }
    register_audio_playback_host(None);
    let _reset = ResetAudioHost;

    let session = open(1280, 1600, PlaygroundTheme::Light);
    seed(&session);
    focus_caption(&session, "cap-syncdoc");
    session.frame();

    let env_rev_before = session.view(|v, _| v.preview_revisions().0);
    let block_count = session.view(|v, _| v.flow_layout().unwrap().blocks.len());
    assert!(block_count >= 20, "seeded showcase should have many blocks");

    // Simulate a concurrent test registering an audio playback host while this non-audio
    // document edits a caption. Previously `sync_audio_host_env` bumped `env_rev` regardless
    // of `has_audio_blocks()`, invalidating every block on the page (`laid_out == block_count`).
    register_audio_playback_host(Some(MockAudioPlaybackHost::new()));
    update(&session, |v, w, cx| {
        v.caption_editor_edit(w, cx, |ed| ed.input.replace(None, "a"))
    });
    session.frame();
    let env_rev_after = session.view(|v, _| v.preview_revisions().0);
    let laid_out = session.view(|v, _| v.flow_layout().unwrap().stats.laid_out);
    assert_eq!(
        env_rev_after, env_rev_before,
        "non-audio document must not bump env_rev when audio host toggles"
    );
    assert!(
        laid_out < block_count,
        "audio host toggle must not trigger a full-page relayout ({laid_out} vs {block_count})"
    );
}

#[test]
fn edgeless_note_caption_enter_splits_into_sibling_paragraph() {
    let session = open(1280, 1600, PlaygroundTheme::Light);
    seed(&session);
    session.view(|v, cx| v.set_mode_immediate(PlaygroundMode::Edgeless, cx));
    session.frame();

    focus_caption(&session, "cap-code");
    let before_children = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let (parent, _) =
            blocksuite_editor::overlays::find_parent(snap.root.as_ref().unwrap(), "cap-code")
                .unwrap();
        parent.children.len()
    });
    let enter = ui::KeyDownEvent {
        keystroke: ui::Keystroke {
            key: "enter".into(),
            ..Default::default()
        },
        is_held: false,
        prefer_character_input: false,
    };
    let handled = update(&session, |v, w, cx| {
        v.caption_editor_key_down(&enter, w, cx)
    });
    assert!(handled);
    session.frame();

    let after_children = session.view(|v, _| {
        let snap = v.page_snapshot().unwrap();
        let (parent, _) =
            blocksuite_editor::overlays::find_parent(snap.root.as_ref().unwrap(), "cap-code")
                .unwrap();
        parent.children.len()
    });
    assert_eq!(
        after_children,
        before_children + 1,
        "Enter in an Edgeless Note block caption must split into a sibling paragraph"
    );
    assert!(
        session.view(|v, _| v.active_caption_editor().is_none()),
        "splitting caption must close the caption editor"
    );
}
