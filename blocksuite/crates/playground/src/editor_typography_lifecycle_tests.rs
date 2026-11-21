use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use image::{RgbaImage, imageops};
use ui::{AppContext, EntityInputHandler};
use ui_i18n::Locale;

use crate::{
    DocState, EditorFontStyle, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
    PlaygroundView,
    block_flow::EditorTypography,
    editor_session::{DocPoint, DocumentSelection},
    tests::{Session, open},
};

const SECOND_PAGE: &str = "second-page";
const FONT_SIZE: f32 = 16.0;

fn document(workspace: &str, client_id: u64) -> DocState {
    let mut state = DocState::new(workspace, client_id).unwrap();
    for id in [HOME_PAGE_ID, SECOND_PAGE] {
        state.workspace.create_page(id, "Field notes", 1).unwrap();
        let page = state.workspace.ensure_page(id).unwrap();
        for (id, parent, block) in [
            (
                "root",
                None,
                BlockSpec::Page {
                    title: "Field notes".into(),
                },
            ),
            (
                "note",
                Some("root"),
                BlockSpec::Note {
                    xywh: Some("[50,80,480,200]".into()),
                },
            ),
            (
                "body",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Wide hills, little trails, and field notes".into(),
                },
            ),
            (
                "empty-text",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: String::new(),
                },
            ),
            (
                "empty-heading",
                Some("note"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H2,
                    text: String::new(),
                },
            ),
        ] {
            page.add_block(id, block, parent, None, 2).unwrap();
        }
    }
    state
}

fn open_font_sample(mode: PlaygroundMode) -> Session {
    let session = open(
        800,
        600,
        PlaygroundOptions {
            mode,
            locale: Locale::En,
            theme: PlaygroundTheme::Light,
            native_suppresses_gpu_caret_and_selection: true,
            ..Default::default()
        },
    );
    session.view(|view, cx| {
        view.set_calendar_clock(Some(std::rc::Rc::new(|| (0, 0))));
        view.set_document(document("font-sample", 43), cx);
        view.set_active_page_id(HOME_PAGE_ID, cx);
    });
    session
}

fn typography(style: EditorFontStyle, family: Option<EditorFontStyle>) -> EditorTypography {
    EditorTypography::new(style, FONT_SIZE)
        .with_custom_family(family.map(|font| font.family().into()))
}

fn save_evidence(name: &str, image: &RgbaImage) {
    if let Some(path) = std::env::var_os("EDITOR_FONT_EVIDENCE_DIR") {
        image.save(std::path::Path::new(&path).join(name)).unwrap();
    }
}

fn changed_pixels(a: &RgbaImage, b: &RgbaImage) -> usize {
    assert_eq!(a.dimensions(), b.dimensions());
    a.pixels().zip(b.pixels()).filter(|(a, b)| a != b).count()
}

#[test]
fn page_placeholders_use_the_editor_font_and_hide_during_preedit() {
    use EditorFontStyle::{Custom, Mono, Sans};

    let session = open_font_sample(PlaygroundMode::Page);
    let mut differences = Vec::new();
    for (block, label, file) in [
        ("empty-text", "Type '/' for commands", "page-text.png"),
        ("empty-heading", "Heading 2", "page-heading.png"),
    ] {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.select_document_range(
                        DocumentSelection::caret(DocPoint::new(block, 0)),
                        window,
                        cx,
                    );
                })
                .unwrap();
        });
        let mut glyphs = Vec::new();
        for (style, family) in [
            (Sans, None),
            (Mono, None),
            (Custom, Some(Mono)),
            (Custom, None),
        ] {
            session.view(|view, cx| view.set_editor_typography(typography(style, family), cx));
            let (snapshot, frame) = session.frame();
            let hint = &snapshot.elements["page.block_placeholder"];
            assert_eq!(hint.text.as_deref(), Some(label));
            assert!(!snapshot.elements.contains_key("page.local_caret"));
            let bounds = hint.bounds;
            let (x, y) = (bounds.x.floor() as u32, bounds.y.floor() as u32);
            let width = (bounds.x + bounds.width).ceil() as u32 - x;
            let height = (bounds.y + bounds.height).ceil() as u32 - y;
            let crop = imageops::crop_imm(&frame, x, y, width, height).to_image();
            assert!(
                crop.pixels()
                    .any(|pixel| pixel != crop.get_pixel(width - 1, 0))
            );
            glyphs.push(crop);
            if family.is_some() {
                save_evidence(file, &frame);
            }
        }
        let [sans, mono, custom, fallback]: [RgbaImage; 4] = glyphs.try_into().unwrap();
        let diff = [
            changed_pixels(&custom, &mono),
            changed_pixels(&custom, &sans),
            changed_pixels(&fallback, &sans),
        ];
        eprintln!(
            "{block}: custom/mono={}, custom/sans={}, fallback/sans={}",
            diff[0], diff[1], diff[2]
        );
        differences.push((block, diff));

        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, cx| {
                    view.replace_and_mark_text_in_range(None, "preedit", Some(7..7), window, cx);
                })
                .unwrap();
        });
        assert!(
            !session
                .frame()
                .0
                .elements
                .contains_key("page.block_placeholder")
        );
    }
    for (block, [mono_diff, sans_diff, fallback_diff]) in differences {
        assert_eq!(
            mono_diff, 0,
            "{block}: custom Mono must match built-in Mono"
        );
        assert_ne!(sans_diff, 0, "{block}: custom Mono must differ from Sans");
        assert_eq!(
            fallback_diff, 0,
            "{block}: custom without a family must match Sans"
        );
    }
}

fn note_font(session: &Session) -> (Option<EditorTypography>, f32, f32) {
    session.view(|view, _| {
        let layout = view.edgeless.cached_note_layout("note").unwrap();
        let text = &layout
            .block("body")
            .unwrap()
            .body
            .text
            .as_ref()
            .unwrap()
            .layout;
        (
            view.edgeless.note_typography(),
            text.content_width(),
            text.line_height(),
        )
    })
}

fn capture(session: &Session) -> RgbaImage {
    let before = session.view(|view, cx| {
        view.set_edgeless_camera(5000.0, 5000.0, 1.75, cx);
        (
            view.edgeless.camera,
            view.doc_epoch,
            view.doc_rev,
            view.local_commits(),
        )
    });
    let image = session.app.update(|cx| {
        let editor = session.window.entity(cx).unwrap();
        cx.update_window(session.window.into(), |_, window, cx| {
            PlaygroundView::capture_full_document_rgba(&editor, window, cx)
                .unwrap()
                .rgba()
                .clone()
        })
        .unwrap()
    });
    let after = session.view(|view, _| {
        (
            view.edgeless.camera,
            view.doc_epoch,
            view.doc_rev,
            view.local_commits(),
        )
    });
    assert_eq!(
        (before.0.pan_x, before.0.pan_y, before.0.zoom),
        (after.0.pan_x, after.0.pan_y, after.0.zoom)
    );
    assert_eq!((before.1, before.2, before.3), (after.1, after.2, after.3));
    session.view(|view, cx| view.set_edgeless_camera(0.0, 0.0, 1.0, cx));
    image
}

#[test]
fn edgeless_note_font_survives_page_switch_document_replacement_and_capture() {
    use EditorFontStyle::{Custom, Mono, Sans, Serif};

    let session = open_font_sample(PlaygroundMode::Edgeless);
    session.view(|view, cx| view.set_edgeless_camera(0.0, 0.0, 1.0, cx));
    session.frame();
    let baseline = note_font(&session);
    assert_eq!(baseline.0, None);
    let sans_capture = capture(&session);

    let custom = typography(Custom, Some(Mono));
    session.view(|view, cx| view.set_editor_typography(custom.clone().with_size(24.0), cx));
    session.frame();
    let initial = note_font(&session);
    assert_eq!(initial.0.as_ref(), Some(&custom));
    assert_ne!(initial.1, baseline.1);
    assert_eq!(initial.2, baseline.2);
    let custom_capture = capture(&session);
    save_evidence("edgeless-export.png", &custom_capture);
    let export_difference = changed_pixels(&custom_capture, &sans_capture);

    let mut measurements = Vec::new();
    for (page, stage) in [(SECOND_PAGE, "switch to B"), (HOME_PAGE_ID, "return to A")] {
        session.view(|view, cx| {
            view.set_active_page_id(page, cx);
            assert_eq!(view.active_page_id(), Some(page));
            view.set_edgeless_camera(0.0, 0.0, 1.0, cx);
        });
        let (_, image) = session.frame();
        if page == SECOND_PAGE {
            save_evidence("edgeless-switch.png", &image);
        }
        measurements.push((stage, note_font(&session)));
    }
    session.view(|view, cx| view.set_document(document("replacement", 44), cx));
    session.frame();
    measurements.push(("replace document", note_font(&session)));
    let replacement_capture = capture(&session);

    for style in [Custom, Sans, Serif, Mono] {
        session.view(|view, cx| view.set_editor_typography(typography(style, None), cx));
        session.frame();
        assert_eq!(note_font(&session), baseline, "{style:?}");
    }
    let cleared_capture = capture(&session);

    eprintln!("Note widths: sans={}, custom={}", baseline.1, initial.1);
    for (stage, (family, width, line_height)) in &measurements {
        eprintln!("{stage}: family={family:?}, width={width}, line height={line_height}");
    }
    eprintln!("Export changed pixels: {export_difference}");
    for (stage, actual) in measurements {
        assert_eq!(actual, initial, "{stage}");
    }
    assert!(export_difference > 0, "export must paint the custom family");
    assert_eq!(changed_pixels(&replacement_capture, &custom_capture), 0);
    assert_eq!(changed_pixels(&cleared_capture, &sans_capture), 0);
}
