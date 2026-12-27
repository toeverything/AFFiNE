use super::extract::extract_from_html_snapshot;
use blocksuite_playground_doc::read::BlockNode;

#[test]
fn html_snapshot_attribute_preserves_legacy_entity_like_url_parameters() {
    for html in [
        r#"<div data-blocksuite-snapshot='{"url":"https://example.com/?a=1&copy=2&notin=3"}'></div>"#,
        r#"<div data-blocksuite-snapshot="{&quot;url&quot;:&quot;https://example.com/?a=1&amp;copy=2&notin=3&quot;}"></div>"#,
    ] {
        let snapshot = extract_from_html_snapshot(html).expect("HTML snapshot");
        assert_eq!(snapshot["url"], "https://example.com/?a=1&copy=2&notin=3");
    }
}

#[test]
fn edgeless_paste_shows_toast_on_partial_and_total_blob_budget_skips() {
    const MIB: usize = 1024 * 1024;
    let opts = crate::PlaygroundOptions {
        mode: crate::PlaygroundMode::Edgeless,
        ..Default::default()
    };
    let make_att = |block_id: &str, source_id: &str, size: usize| crate::clipboard::SliceBlock {
        kind: "block".into(),
        id: block_id.into(),
        flavour: "affine:attachment".into(),
        version: Some(1),
        props: serde_json::from_value(serde_json::json!({
            "sourceId": source_id,
            "type": "application/octet-stream",
            "name": "big.bin",
            "size": size,
        }))
        .unwrap(),
        children: Vec::new(),
    };

    // Case 1: body text + two valid 18 MiB attachments -> first stored, second skipped, toast shows 1 file.
    let id1 = crate::overlays::sha256_base64url(&vec![b'A'; 18 * MIB]);
    let id2 = crate::overlays::sha256_base64url(&vec![b'B'; 18 * MIB]);
    let mut partial_slice =
        crate::clipboard::Slice::from_html("<p>Edgeless partial body</p>").unwrap();
    partial_slice
        .content
        .push(make_att("att-1", &id1, 18 * MIB));
    partial_slice
        .content
        .push(make_att("att-2", &id2, 18 * MIB));
    let partial_item = ui::ClipboardItem::new_string_with_json_metadata(
        "plain fallback".into(),
        serde_json::json!({
            "blocksuite/x-c+w": serde_json::json!({
                "snapshot": partial_slice,
                "blobs": {
                    (id1.clone()): {"name": "a.bin", "type": "application/octet-stream", "content": "QUFB".repeat(6 * MIB)},
                    (id2.clone()): {"name": "b.bin", "type": "application/octet-stream", "content": "QkJC".repeat(6 * MIB)},
                }
            }).to_string()
        }),
    );
    let session = crate::tests::open(1000, 700, opts.clone());
    session.frame();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |view, window, cx| {
                assert!(view.paste_edgeless_clipboard_item(&partial_item, window, cx));
                let snap = view.page_snapshot().unwrap();
                assert!(snap.root.iter().flat_map(BlockNode::walk).any(|b| {
                    crate::editor_session::text_content(b)
                        .is_some_and(|t| t.contains("Edgeless partial body"))
                }));
                assert!(view.state.blobs.contains_key(&id1));
                assert!(!view.state.blobs.contains_key(&id2));
                assert_eq!(
                    view.overlays.context_toast_message(),
                    Some("Pasted. Skipped 1 file due to clipboard size limits.")
                );
            })
            .unwrap();
    });

    // Case 2: body text + two oversized 33 MiB attachments -> blobs map empty, text preserved, toast shows 2 files.
    let mut all_over_slice =
        crate::clipboard::Slice::from_html("<p>Edgeless overflow body</p>").unwrap();
    all_over_slice
        .content
        .push(make_att("over-1", "big-1", 33 * MIB));
    all_over_slice
        .content
        .push(make_att("over-2", "big-2", 33 * MIB));
    let all_over_item = ui::ClipboardItem::new_string_with_json_metadata(
        "plain fallback".into(),
        serde_json::json!({
            "blocksuite/x-c+w": serde_json::json!({
                "snapshot": all_over_slice,
                "blobs": {
                    "big-1": {"name": "o1.bin", "type": "application/octet-stream", "content": "QUFB".repeat(11 * MIB)},
                    "big-2": {"name": "o2.bin", "type": "application/octet-stream", "content": "QkJC".repeat(11 * MIB)},
                }
            }).to_string()
        }),
    );
    let session2 = crate::tests::open(1000, 700, opts);
    session2.frame();
    session2.app.update(|cx| {
        session2
            .window
            .update(cx, |view, window, cx| {
                assert!(view.paste_edgeless_clipboard_item(&all_over_item, window, cx));
                let snap = view.page_snapshot().unwrap();
                assert!(snap.root.iter().flat_map(BlockNode::walk).any(|b| {
                    crate::editor_session::text_content(b)
                        .is_some_and(|t| t.contains("Edgeless overflow body"))
                }));
                assert!(!view.state.blobs.contains_key("big-1"));
                assert!(!view.state.blobs.contains_key("big-2"));
                assert_eq!(
                    view.overlays.context_toast_message(),
                    Some("Pasted. Skipped 2 files due to clipboard size limits.")
                );
            })
            .unwrap();
    });
}

#[test]
fn edgeless_paste_preserves_audio_transcription_and_rejects_invalid_hierarchy() {
    use blocksuite_playground_doc::read::{
        BlockContent, BlockNode, TranscriptionQuality, TranscriptionSourceAudio,
    };

    let make_audio_attachment = || {
        serde_json::json!({
            "type": "block",
            "id": "att-1",
            "flavour": "affine:attachment",
            "version": 1,
            "props": {
                "name": "Meeting.opus",
                "size": 4096,
                "type": "audio/opus",
                "sourceId": "blob-audio-1",
                "caption": "Recording",
                "embed": true
            },
            "children": [{
                "type": "block",
                "id": "tr-1",
                "flavour": "affine:transcription",
                "version": 1,
                "props": {
                    "jobId": "job-42",
                    "createdBy": "user-1",
                    "transcription": {
                        "sourceAudio": {
                            "channels": 2,
                            "durationMs": 12000,
                            "mimeType": "audio/opus",
                            "sampleRate": 48000
                        },
                        "quality": {
                            "degraded": false,
                            "overflowCount": 0
                        }
                    }
                },
                "children": [{
                    "type": "block",
                    "id": "co-1",
                    "flavour": "affine:callout",
                    "version": 1,
                    "props": {
                        "icon": { "type": "emoji", "unicode": "💬" },
                        "backgroundColorName": "grey"
                    },
                    "children": [
                        {
                            "type": "block",
                            "id": "h6-1",
                            "flavour": "affine:paragraph",
                            "version": 1,
                            "props": { "type": "h6", "text": "Transcript", "collapsed": true },
                            "children": []
                        },
                        {
                            "type": "block",
                            "id": "seg-1",
                            "flavour": "affine:paragraph",
                            "version": 1,
                            "props": { "type": "text", "text": "00:00:01 Speaker 1: hi" },
                            "children": []
                        }
                    ]
                }]
            }]
        })
    };

    let opts = crate::PlaygroundOptions {
        mode: crate::PlaygroundMode::Edgeless,
        ..Default::default()
    };

    // 1. Valid paste paths: inside a pasted Edgeless Note, and as a loose audio attachment.
    let note_payload = serde_json::json!({
        "blocks": [{
            "type": "block",
            "id": "note-1",
            "flavour": "affine:note",
            "version": 1,
            "props": { "xywh": "[100,100,448,160]", "displayMode": "both" },
            "children": [make_audio_attachment()]
        }]
    });
    let loose_payload = serde_json::json!({
        "blocks": [make_audio_attachment()]
    });
    for (label, payload) in [
        ("edgeless note with audio transcription", note_payload),
        ("loose audio attachment with transcription", loose_payload),
    ] {
        let item = ui::ClipboardItem::new_string_with_json_metadata(
            "Recording".into(),
            serde_json::json!({ "BLOCKSUITE/SNAPSHOT": payload }),
        );
        let session = crate::tests::open(1000, 700, opts.clone());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    assert!(
                        view.paste_edgeless_clipboard_item(&item, window, cx),
                        "{label} must paste"
                    );
                    let snap = view.page_snapshot().unwrap();
                    let tr = snap
                        .root
                        .iter()
                        .flat_map(BlockNode::walk)
                        .find(|b| matches!(b.content, BlockContent::Transcription(_)))
                        .expect("pasted transcription block must exist");
                    assert!(
                        !matches!(tr.content, BlockContent::Unknown(_)),
                        "{label} must not degrade to Unknown"
                    );
                    if let BlockContent::Transcription(data) = &tr.content {
                        assert_eq!(data.job_id.as_deref(), Some("job-42"), "{label}");
                        assert_eq!(data.created_by.as_deref(), Some("user-1"), "{label}");
                        assert_eq!(
                            data.source_audio,
                            Some(TranscriptionSourceAudio {
                                channels: Some(2),
                                duration_ms: Some(12_000),
                                mime_type: Some("audio/opus".into()),
                                sample_rate: Some(48_000),
                            }),
                            "{label}"
                        );
                        assert_eq!(
                            data.quality,
                            Some(TranscriptionQuality {
                                degraded: Some(false),
                                overflow_count: Some(0),
                            }),
                            "{label}"
                        );
                    }
                    assert_eq!(tr.children.len(), 1, "{label}");
                    assert_eq!(tr.children[0].flavour, "affine:callout", "{label}");
                    assert_eq!(tr.children[0].children.len(), 2, "{label}");
                })
                .unwrap();
        });
    }

    // 2. Reject invalid hierarchies without changing the document.
    let invalid_cases = [
        (
            "bare transcription directly under note",
            serde_json::json!({
                "blocks": [{
                    "type": "block",
                    "id": "n1",
                    "flavour": "affine:note",
                    "props": { "xywh": "[0,0,448,120]" },
                    "children": [{
                        "type": "block",
                        "id": "tr-bare",
                        "flavour": "affine:transcription",
                        "props": {},
                        "children": []
                    }]
                }]
            }),
        ),
        (
            "paragraph child directly under transcription",
            serde_json::json!({
                "blocks": [{
                    "type": "block",
                    "id": "n2",
                    "flavour": "affine:note",
                    "props": { "xywh": "[0,0,448,120]" },
                    "children": [{
                        "type": "block",
                        "id": "a2",
                        "flavour": "affine:attachment",
                        "props": { "name": "a.opus", "type": "audio/opus", "embed": true },
                        "children": [{
                            "type": "block",
                            "id": "tr2",
                            "flavour": "affine:transcription",
                            "props": {},
                            "children": [{
                                "type": "block",
                                "id": "p2",
                                "flavour": "affine:paragraph",
                                "props": { "type": "text", "text": "illegal" },
                                "children": []
                            }]
                        }]
                    }]
                }]
            }),
        ),
        (
            "paragraph child directly under attachment",
            serde_json::json!({
                "blocks": [{
                    "type": "block",
                    "id": "n3",
                    "flavour": "affine:note",
                    "props": { "xywh": "[0,0,448,120]" },
                    "children": [{
                        "type": "block",
                        "id": "a3",
                        "flavour": "affine:attachment",
                        "props": { "name": "a.opus", "type": "audio/opus", "embed": true },
                        "children": [{
                            "type": "block",
                            "id": "p3",
                            "flavour": "affine:paragraph",
                            "props": { "type": "text", "text": "illegal" },
                            "children": []
                        }]
                    }]
                }]
            }),
        ),
    ];
    for (label, payload) in invalid_cases {
        let item = ui::ClipboardItem::new_string_with_json_metadata(
            String::new(),
            serde_json::json!({ "BLOCKSUITE/SNAPSHOT": payload }),
        );
        let session = crate::tests::open(1000, 700, opts.clone());
        session.frame();
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    assert!(
                        !view.paste_edgeless_clipboard_item(&item, window, cx),
                        "{label} must be rejected"
                    );
                })
                .unwrap();
        });
    }
}
