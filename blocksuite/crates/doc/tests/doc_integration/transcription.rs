use blocksuite_playground_doc::{
    client_id_from_seed,
    read::{
        BlockContent, BlockNode, PageSnapshot, TranscriptionData, TranscriptionQuality,
        TranscriptionSourceAudio,
    },
    schema::BlockSpec,
    session::PageDocSession,
};
use y_octo::{Any, SessionValue, TextAttributes, TextDeltaOp, TextInsert};

fn any_str(value: &str) -> SessionValue {
    SessionValue::Any(Any::String(value.to_string()))
}

fn map(entries: &[(&str, SessionValue)]) -> SessionValue {
    SessionValue::Map(
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.clone()))
            .collect(),
    )
}

fn insert(text: &str, format: Option<TextAttributes>) -> TextDeltaOp {
    TextDeltaOp::Insert {
        insert: TextInsert::Text(text.to_string()),
        format,
    }
}

/// The blocks that AFFiNE `0.27.5` `fillTranscriptionResult` writes under an audio attachment:
/// an `affine:transcription` with a collapsed `Transcript` callout of speaker segments and a
/// `Summary` callout, and a second attachment whose transcription has no children yet.
fn transcription_page() -> PageDocSession {
    let mut page = PageDocSession::new("doc:transcription", client_id_from_seed(31)).unwrap();
    let mut now = 1_000_u64;
    let mut tick = || {
        now += 10;
        now
    };
    let attachment = |name: &str, caption: &str| BlockSpec::Attachment {
        name: name.into(),
        size: 93_286,
        mime_type: "audio/opus".into(),
        source_id: "blob-audio".into(),
        caption: caption.into(),
        embed: true,
    };
    let specs = [
        (
            "page",
            BlockSpec::Page {
                title: "Recording".into(),
            },
            None,
        ),
        ("note", BlockSpec::Note { xywh: None }, Some("page")),
        (
            "audio",
            attachment("System Audio Feb 24, 9:14 PM.opus", "Japanese Song Snippet"),
            Some("note"),
        ),
    ];
    for (id, spec, parent) in specs {
        page.add_block(id, spec, parent, None, tick()).unwrap();
    }
    let transcription = map(&[
        (
            "sourceAudio",
            map(&[
                ("channels", SessionValue::Any(Any::Integer(2))),
                ("durationMs", SessionValue::Any(Any::Integer(61_000))),
                ("mimeType", any_str("audio/opus")),
                ("sampleRate", SessionValue::Any(Any::Integer(48_000))),
            ]),
        ),
        (
            "quality",
            map(&[("degraded", SessionValue::Any(Any::False))]),
        ),
    ]);
    let props = vec![
        ("prop:transcription".to_string(), transcription),
        ("prop:jobId".to_string(), any_str("job-42")),
        ("prop:createdBy".to_string(), any_str("user-7")),
    ];
    page.add_raw_block(
        "tr",
        "affine:transcription",
        1,
        props,
        Some("audio"),
        None,
        tick(),
    )
    .unwrap();

    let paragraph = |kind: &str, delta: Vec<TextDeltaOp>, collapsed: bool| {
        vec![
            ("prop:type".to_string(), any_str(kind)),
            ("prop:text".to_string(), SessionValue::Text(delta)),
            (
                "prop:collapsed".to_string(),
                SessionValue::Any(if collapsed { Any::True } else { Any::False }),
            ),
        ]
    };
    let speaker = |color: &str| {
        let mut format = TextAttributes::new();
        format.insert("color".to_string(), Any::String(color.to_string()));
        format.insert("bold".to_string(), Any::True);
        Some(format)
    };
    let callouts = [
        (
            "transcript",
            "💬",
            vec![
                (
                    "transcript-title",
                    paragraph("h6", vec![insert("Transcript", None)], true),
                ),
                (
                    "seg-1",
                    paragraph(
                        "text",
                        vec![
                            insert(
                                "00:00:01 Speaker 1",
                                speaker("var(--affine-v2-text-highlight-fg-red)"),
                            ),
                            insert(": さくら さくら", None),
                        ],
                        false,
                    ),
                ),
                (
                    "seg-2",
                    paragraph(
                        "text",
                        vec![
                            insert(
                                "00:00:09 Speaker 2",
                                speaker("var(--affine-v2-text-highlight-fg-green)"),
                            ),
                            insert(": やよいの そらは", None),
                        ],
                        false,
                    ),
                ),
            ],
        ),
        (
            "summary",
            "📑",
            vec![
                (
                    "summary-title",
                    paragraph("h6", vec![insert("Summary", None)], false),
                ),
                (
                    "summary-text",
                    paragraph(
                        "text",
                        vec![insert("A short Japanese folk song.", None)],
                        false,
                    ),
                ),
            ],
        ),
    ];
    for (callout, icon, paragraphs) in callouts {
        let spec = BlockSpec::Callout {
            icon: icon.into(),
            background_color: None,
        };
        page.add_block(callout, spec, Some("tr"), None, tick())
            .unwrap();
        for (id, props) in paragraphs {
            page.add_raw_block(
                id,
                "affine:paragraph",
                1,
                props,
                Some(callout),
                None,
                tick(),
            )
            .unwrap();
        }
    }

    page.add_block(
        "audio-2",
        attachment("Pending.opus", ""),
        Some("note"),
        None,
        tick(),
    )
    .unwrap();
    page.add_raw_block(
        "tr-empty",
        "affine:transcription",
        1,
        vec![("prop:transcription".to_string(), map(&[]))],
        Some("audio-2"),
        None,
        tick(),
    )
    .unwrap();
    page
}

fn ids(node: &BlockNode) -> Vec<&str> {
    node.children
        .iter()
        .map(|child| child.id.as_str())
        .collect()
}

fn plain_texts(snapshot: &PageSnapshot) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack: Vec<&BlockNode> = snapshot.root.iter().collect();
    while let Some(node) = stack.pop() {
        stack.extend(node.children.iter().rev());
        if let BlockContent::Paragraph { text, .. } = &node.content {
            out.push((node.id.clone(), text.plain.clone()));
        }
    }
    out
}

#[test]
fn transcription_reads_typed_props_and_keeps_callout_children_after_v1_roundtrip() {
    let page = transcription_page();
    let mut replica = PageDocSession::new("doc:transcription", client_id_from_seed(32)).unwrap();
    replica
        .apply_remote_update_v1(&page.encode_update_v1().unwrap())
        .unwrap();
    let snapshot = replica.read_page_snapshot().unwrap();
    assert_eq!(snapshot, page.read_page_snapshot().unwrap());

    let tr = snapshot.block("tr").expect("transcription block");
    assert_eq!(tr.flavour, "affine:transcription");
    assert_eq!(
        tr.content,
        BlockContent::Transcription(TranscriptionData {
            job_id: Some("job-42".into()),
            created_by: Some("user-7".into()),
            source_audio: Some(TranscriptionSourceAudio {
                channels: Some(2),
                duration_ms: Some(61_000),
                mime_type: Some("audio/opus".into()),
                sample_rate: Some(48_000),
            }),
            quality: Some(TranscriptionQuality {
                degraded: Some(false),
                overflow_count: None,
            }),
        })
    );
    assert_eq!(ids(tr), ["transcript", "summary"]);
    assert_eq!(ids(&tr.children[0]), ["transcript-title", "seg-1", "seg-2"]);
    assert!(matches!(
        snapshot.block("transcript-title").unwrap().content,
        BlockContent::Paragraph {
            collapsed: true,
            ..
        }
    ));

    let empty = snapshot
        .block("tr-empty")
        .expect("empty transcription block");
    assert_eq!(
        empty.content,
        BlockContent::Transcription(TranscriptionData::default())
    );
    assert!(empty.children.is_empty());

    let expected: Vec<(String, String)> = [
        ("transcript-title", "Transcript"),
        ("seg-1", "00:00:01 Speaker 1: さくら さくら"),
        ("seg-2", "00:00:09 Speaker 2: やよいの そらは"),
        ("summary-title", "Summary"),
        ("summary-text", "A short Japanese folk song."),
    ]
    .map(|(id, text)| (id.to_string(), text.to_string()))
    .into();
    assert_eq!(plain_texts(&snapshot), expected);
    // The searchable snapshot walks into the transcription as Page mode does.
    assert_eq!(
        plain_texts(&replica.read_searchable_page_snapshot().unwrap()),
        expected
    );
}

#[test]
fn transcription_reads_plain_object_props_and_drops_wrong_types_after_v1_roundtrip() {
    let object = |entries: Vec<(&str, Any)>| {
        Any::Object(Box::new(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        ))
    };
    let transcription = object(vec![
        (
            "sourceAudio",
            object(vec![
                ("channels", Any::String("2".into())),
                ("durationMs", Any::Float64(1_500.0.into())),
                ("mimeType", Any::Integer(7)),
                ("sampleRate", Any::Float64(9_007_199_254_740_992.0.into())),
            ]),
        ),
        ("quality", Any::String("degraded".into())),
    ]);
    let mut page =
        PageDocSession::new("doc:transcription-object", client_id_from_seed(33)).unwrap();
    page.add_block("page", BlockSpec::Page { title: "T".into() }, None, None, 1)
        .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("page"),
        None,
        2,
    )
    .unwrap();
    let props = vec![
        (
            "prop:transcription".to_string(),
            SessionValue::Any(transcription),
        ),
        (
            "prop:jobId".to_string(),
            SessionValue::Any(Any::Integer(42)),
        ),
    ];
    page.add_raw_block(
        "tr",
        "affine:transcription",
        1,
        props,
        Some("note"),
        None,
        3,
    )
    .unwrap();
    let mut replica =
        PageDocSession::new("doc:transcription-object", client_id_from_seed(34)).unwrap();
    replica
        .apply_remote_update_v1(&page.encode_update_v1().unwrap())
        .unwrap();
    let snapshot = replica.read_page_snapshot().unwrap();
    assert_eq!(
        snapshot.block("tr").unwrap().content,
        BlockContent::Transcription(TranscriptionData {
            job_id: None,
            created_by: None,
            source_audio: Some(TranscriptionSourceAudio {
                duration_ms: Some(1_500),
                ..Default::default()
            }),
            quality: None,
        })
    );
}

#[test]
fn searchable_snapshot_hides_transcription_while_the_attachment_shows_a_card() {
    let mut page = transcription_page();
    let shown = plain_texts(&page.read_page_snapshot().unwrap());
    assert_eq!(shown.len(), 5);
    let mut now = 10_000;
    for embed in [true, false, true] {
        now += 10;
        let value = SessionValue::Any(if embed { Any::True } else { Any::False });
        page.set_block_prop("audio", "prop:embed", value, now)
            .unwrap();
        let want = if embed { shown.clone() } else { Vec::new() };
        let mut cold = PageDocSession::new("doc:transcription", client_id_from_seed(35)).unwrap();
        cold.apply_remote_update_v1(&page.encode_update_v1().unwrap())
            .unwrap();
        let cold_search = cold.read_searchable_page_snapshot().unwrap();
        cold.read_page_snapshot().unwrap();
        let reads = [
            ("cold", cold_search),
            (
                "warm replica",
                cold.read_searchable_page_snapshot().unwrap(),
            ),
            ("edited page", page.read_searchable_page_snapshot().unwrap()),
        ];
        for (name, snapshot) in reads {
            assert_eq!(plain_texts(&snapshot), want, "{name} embed={embed}");
            assert!(snapshot.block("audio").is_some(), "{name} embed={embed}");
        }
        // The full snapshot keeps the transcription in every state.
        assert_eq!(plain_texts(&page.read_page_snapshot().unwrap()), shown);
    }
}
