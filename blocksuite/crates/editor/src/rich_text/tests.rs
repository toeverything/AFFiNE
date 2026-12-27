use std::borrow::Cow;

use super::style::CodeBoxMetrics;
use super::*;
use crate::directory::{EditorDocDisplay, MentionUserState};
use crate::i18n::Locale;
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use y_octo::{TextDeltaOp, TextInsert};

fn insert(text: &str, format: Option<TextAttributes>) -> TextDeltaOp {
    TextDeltaOp::Insert {
        insert: TextInsert::Text(text.into()),
        format,
    }
}

fn prepare(delta: &[TextDeltaOp]) -> anyhow::Result<PreparedRichParagraph<'_>> {
    RichParagraph::prepare_from_delta(
        delta,
        Locale::En,
        |_| ReferenceResolution::Unknown,
        |_| MentionUserState::Unknown,
    )
}

#[test]
fn prepared_empty_and_single_text_use_inline_storage() {
    let empty_embed = TextDeltaOp::Insert {
        insert: TextInsert::Embed(Vec::new()),
        format: None,
    };
    for delta in [vec![], vec![insert("", None), empty_embed.clone()]] {
        let prepared = prepare(&delta).unwrap();
        assert!(matches!(prepared.source, Cow::Borrowed("")));
        assert!(matches!(prepared.spans, PreparedSpans::Empty));
        assert_eq!(prepared.index().utf16_len(), 0);
    }
    for (text, format) in [
        ("plain text", None),
        (
            "中😀",
            Some([("bold".into(), Any::True)].into_iter().collect()),
        ),
    ] {
        let is_bold = format.is_some();
        let delta = [insert("", None), insert(text, format), empty_embed.clone()];
        let TextDeltaOp::Insert {
            insert: TextInsert::Text(source),
            ..
        } = &delta[1]
        else {
            unreachable!()
        };
        let prepared = prepare(&delta).unwrap();
        let Cow::Borrowed(borrowed) = prepared.source else {
            panic!("single text should borrow the source")
        };
        assert_eq!(borrowed.as_ptr(), source.as_ptr());
        let PreparedSpans::One(span) = prepared.spans else {
            panic!("single text should have one inline span")
        };
        assert_eq!(span.source_utf16, 0..text.encode_utf16().count() as u64);
        assert_eq!(span.source_bytes, 0..text.len());
        assert_eq!(span.display_bytes, span.source_bytes);
        assert_eq!(span.marks.bold, is_bold);
        assert!(!span.chip);
        assert!(prepared.display.is_none());
    }
}

#[test]
fn prepared_single_marked_text_creates_chips_for_space_placeholders() {
    let reference = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("doc".into())),
        ]
        .into_iter()
        .collect(),
    ));
    let mention = Any::Object(Box::new(
        [("member".into(), Any::String("member-1".into()))]
            .into_iter()
            .collect(),
    ));
    for (key, value) in [
        ("reference", reference),
        ("mention", mention),
        ("latex", Any::String("x^2".into())),
    ] {
        for (text, chip) in [(" ", true), ("  ", true), (" x ", false), ("\t", false)] {
            let delta = [insert(text, Some([(key.into(), value.clone())].into()))];
            let prepared = prepare(&delta).unwrap();
            let view = prepared.view();
            assert_eq!(view.display.is_some(), chip, "{key} {text:?}");
            assert_eq!(view.spans.len(), if chip { text.len() } else { 1 });
            assert!(view.spans.iter().all(|span| span.chip == chip));
            assert_eq!(matches!(prepared.source, Cow::Borrowed(_)), !chip);
        }
    }
}

#[test]
fn prepared_rejects_edit_operations_throughout_delta() {
    for edit in [
        TextDeltaOp::Retain {
            retain: 1,
            format: None,
        },
        TextDeltaOp::Delete { delete: 1 },
    ] {
        for mut delta in [vec![], vec![insert("", None)], vec![insert("one", None)]] {
            delta.push(edit.clone());
            let error = prepare(&delta).err().expect("edit must be rejected");
            assert!(error.to_string().contains("requires a document snapshot"));
        }
    }
}

#[test]
fn document_delta_preserves_marks_and_atomic_reference_offsets() {
    let mut page = PageDocSession::new("test:rich", 17).unwrap();
    page.add_block(
        "p",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        },
        None,
        None,
        0,
    )
    .unwrap();
    let mut attrs: TextAttributes = ["bold", "italic", "underline", "strike", "code"]
        .into_iter()
        .map(|key| (key.into(), Any::True))
        .collect();
    attrs.insert("link".into(), Any::String("https://example.org".into()));
    attrs.insert("custom".into(), Any::Integer(42));
    let reference = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("page-x".into())),
            ("title".into(), Any::String("Reference title".into())),
        ]
        .into_iter()
        .collect(),
    ));
    page.apply_text_delta(
        "p",
        "prop:text",
        &[
            insert("😀", Some(attrs)),
            insert(" ", Some([("reference".into(), reference)].into())),
            insert("中", None),
        ],
        1,
    )
    .unwrap();
    let delta = page
        .inner()
        .read_text_delta(&y_octo::TypeTarget::Path(
            y_octo::TypePath::root("blocks").key("p").key("prop:text"),
        ))
        .unwrap();
    let para = RichParagraph::from_delta(delta.clone()).unwrap();
    assert_eq!(para.delta(), delta.as_slice());
    assert_eq!(para.source_text(), "😀 中");
    assert_eq!(para.display_text(), "😀▤ Reference title中");
    let marks = &para.spans()[0].marks;
    assert!(marks.bold && marks.italic && marks.underline && marks.strike && marks.code);
    assert_eq!(marks.link.as_deref(), Some("https://example.org"));
    let chip = &para.spans()[1];
    assert_eq!(chip.marks.reference.as_ref().unwrap().kind, "LinkedPage");
    assert_eq!(chip.source_utf16, 2..3);
    assert_eq!(para.display_byte_for_utf16(2), 4);
    assert_eq!(para.display_byte_for_utf16(3), 23);
    for i in 4..23 {
        assert_eq!(para.utf16_for_display_byte(i), 2);
    }
    assert_eq!(para.utf16_for_display_byte(23), 3);
}

#[test]
fn code_box_constants_match_the_browser_oracle() {
    let oracle: serde_json::Value =
        serde_json::from_str(include_str!("../../../oracle/style-oracle.json")).unwrap();
    for (mode, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let node = &oracle["themes"][name]["inline_formats"]["inline_code"];
        let css = |property: &str| -> f32 {
            node["computed"][property]
                .as_str()
                .and_then(|s| s.strip_suffix("px"))
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("{name} inline code {property} is a pixel measure"))
        };
        let baseline = node["baseline_offset_px"].as_f64().unwrap() as f32;
        let height = node["rect"]["height"].as_f64().unwrap() as f32;
        let border = css("border_top_width");
        let padding_bottom = css("padding_bottom");
        assert_eq!(
            CodeBoxMetrics::for_theme(mode),
            CodeBoxMetrics {
                baseline,
                descent: height - baseline - padding_bottom - border,
                border,
                radius: css("border_radius"),
                padding_x: css("padding_left"),
                padding_bottom,
            },
            "{name} inline code box"
        );
    }
}

#[test]
fn reference_title_resolution_preserves_document_identity() {
    let reference = |title: Option<&str>| {
        let mut attrs = vec![
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("doc:abc".into())),
        ];
        if let Some(s) = title {
            attrs.push(("title".into(), Any::String(s.into())));
        }
        vec![insert(
            " ",
            Some(
                [(
                    "reference".into(),
                    Any::Object(Box::new(attrs.into_iter().collect())),
                )]
                .into(),
            ),
        )]
    };
    for (stored, resolved, expected) in [
        (None, Some("Initial Title"), "Initial Title"),
        (Some("Alias"), Some("Renamed Page"), "Alias"),
        (Some("Alias"), Some(""), "Alias"),
        (None, Some(""), "Untitled"),
        (Some(""), None, "Untitled"),
        (None, None, "Untitled"),
    ] {
        let delta = reference(stored);
        let p = RichParagraph::from_delta_with_resolver(delta.clone(), Locale::En, |id| {
            assert_eq!(id, "doc:abc");
            resolved.map(str::to_owned)
        })
        .unwrap();
        assert_eq!(p.display_text(), format!("{PAGE_PREFIX}{expected}"));
        assert_eq!(p.spans()[0].source_utf16, 0..1);
        assert_eq!(p.delta(), delta);
    }
}

#[test]
fn reference_doc_mode_icon_and_deleted_page_strikethrough() {
    let edgeless_ref = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("doc:board".into())),
            (
                "params".into(),
                Any::Object(Box::new(
                    [("mode".into(), Any::String("edgeless".into()))]
                        .into_iter()
                        .collect(),
                )),
            ),
        ]
        .into_iter()
        .collect(),
    ));
    let deleted_ref = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("doc:gone".into())),
        ]
        .into_iter()
        .collect(),
    ));
    let delta = vec![
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some([("reference".into(), edgeless_ref)].into()),
        },
        TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some([("reference".into(), deleted_ref)].into()),
        },
    ];
    let p = RichParagraph::from_delta_with_reference_resolver(delta, Locale::En, |id| match id {
        "doc:board" => ReferenceResolution::Found(
            "Architecture Board".into(),
            EditorDocDisplay {
                mode: crate::EditorDocMode::Edgeless,
                journal: None,
            },
        ),
        _ => ReferenceResolution::Deleted,
    })
    .unwrap();
    assert!(!p.spans()[0].deleted_reference);
    assert!(p.spans()[1].deleted_reference);
    assert!(p.display_text().contains("Architecture Board"));
    assert!(p.display_text().contains("Deleted page"));

    let platform = ui::HeadlessPlatform::new(400, 80, 1.0);
    let _ = ui::Application::with_platform(platform).run_embedded(move |cx| {
        crate::register_bundled_fonts(cx).unwrap();
        let ts = ui::WindowTextSystem::new(cx.text_system().clone());
        let layout = p.layout(&ts, &RichParagraphStyle::default(), 400.0);
        let decos = layout.inline_decorations();
        assert!(
            decos
                .iter()
                .any(|d| d.kind == DecorationKind::DocGlyph(DocLinkIcon::LinkedEdgeless))
        );
        assert!(
            decos
                .iter()
                .any(|d| d.kind == DecorationKind::Strikethrough)
        );
    });
}

#[test]
fn lazy_display_buffer_allocates_only_on_chip_and_keeps_trailing_text() {
    let plain =
        RichParagraph::from_delta(vec![insert("hello ", None), insert("world", None)]).unwrap();
    assert!(plain.display.is_none());
    assert_eq!(plain.display_text(), "hello world");

    let reference = Any::Object(Box::new(
        [
            ("type".into(), Any::String("LinkedPage".into())),
            ("pageId".into(), Any::String("doc:1".into())),
            ("title".into(), Any::String("Spec".into())),
        ]
        .into_iter()
        .collect(),
    ));
    let leading_chip = RichParagraph::from_delta(vec![
        insert(" ", Some([("reference".into(), reference)].into())),
        insert(" after", None),
    ])
    .unwrap();
    assert!(leading_chip.display.is_some());
    assert_eq!(leading_chip.display_text(), "▤ Spec after");
    assert_eq!(leading_chip.display_byte_for_utf16(0), 0);
    assert_eq!(leading_chip.display_byte_for_utf16(1), "▤ Spec".len());
    assert_eq!(leading_chip.utf16_for_display_byte("▤ Spec ".len()), 2);
}
