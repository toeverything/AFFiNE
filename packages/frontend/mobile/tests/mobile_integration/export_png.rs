use std::{cell::RefCell, rc::Rc, time::Duration};

use affine_client::{DirectKind, Origin};
use affine_i18n::Key;
use affine_mobile::{
    ExportFormat, ExportOutcome, Locale, MobileA11yAction, MobileAppState, MobileSheet,
    MobileShellView, register_mobile_fonts, seed_showcase_state, state::DocMode,
};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType, SurfaceElementSpec, json_to_session_value},
    session::PageDocSession,
};
use playground::editor_session::{DocPoint, DocumentSelection};
use serde_json::json;
use ui::{
    Application, Bounds, Edges, HeadlessPlatform, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformInput, WindowBounds, WindowHandle, WindowInsets,
    WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

struct ExportTestApp {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    window: WindowHandle<MobileShellView>,
    headless: ui::HeadlessWindow,
}

impl ExportTestApp {
    fn new(width: u32, height: u32, state: MobileAppState) -> Self {
        Self::new_with_scale(width, height, 1.0, state)
    }

    fn new_with_scale(width: u32, height: u32, scale_factor: f32, state: MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(width, height, scale_factor);
        let cell: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let out = cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut shell = MobileShellView::new(state, cx);
                            shell.set_insets_override(Some(WindowInsets {
                                safe_area: Edges {
                                    top: px(47.0),
                                    bottom: px(34.0),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }));
                            shell
                        })
                    },
                )
                .expect("open mobile window");
            *out.borrow_mut() = Some(win);
        });
        let window = cell.borrow_mut().take().expect("window handle");
        let headless = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let test = Self {
            platform,
            app,
            window,
            headless,
        };
        test.frame();
        test
    }

    fn frame(&self) {
        self.headless.request_frame();
        self.platform.run_until_parked();
    }

    fn update_shell<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
    ) -> R {
        let out = self
            .app
            .update(|cx| {
                self.window.update(cx, |shell, _, cx| {
                    let out = f(shell, cx);
                    cx.notify();
                    out
                })
            })
            .unwrap();
        self.platform.run_until_parked();
        out
    }

    fn open_export_sheet(&self, supports_image: bool) {
        self.update_shell(|shell, _| {
            shell.enable_native_export(supports_image);
        });
        self.frame();
        assert!(self.update_shell(|shell, cx| {
            shell.perform_a11y_action("mobile.page.more_btn", MobileA11yAction::Activate, cx)
        }));
        self.platform.advance_clock(Duration::from_millis(500));
        self.frame();
        assert!(self.update_shell(|shell, cx| {
            shell.perform_a11y_action(
                "mobile.sheet.doc_action.export",
                MobileA11yAction::Activate,
                cx,
            )
        }));
        self.platform.advance_clock(Duration::from_millis(500));
        self.frame();
    }

    fn dispatch(&self, event: PlatformInput) {
        self.app.update(|cx| {
            cx.update_window(self.window.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
        });
        self.platform.run_until_parked();
        self.frame();
    }
}

fn ihdr_dimensions(png: &[u8]) -> (u32, u32) {
    assert!(png.len() >= 24);
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[12..16], b"IHDR");
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    (w, h)
}

fn page_state_with_doc(
    doc_id: &str,
    title: &str,
    mode: DocMode,
    build: impl FnOnce(&mut PageDocSession),
) -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-07");
    let mut page = PageDocSession::new(doc_id, 42).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: title.into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    build(&mut page);
    let update = page.encode_update_v1().unwrap();
    let ws = state.active_workspace_mut();
    let mut record = ws.doc("doc-arch").unwrap().clone();
    record.id = doc_id.into();
    record.title = title.into();
    record.primary_mode = mode;
    ws.docs_mut().push(record);
    ws.set_doc_crdt_update(doc_id, update);
    state.open_doc(doc_id, Origin::Direct(DirectKind::Home));
    state
}

#[test]
fn mobile_png_export_captures_full_long_page_and_preserves_scroll_and_selection() {
    let state = page_state_with_doc(
        "doc-long-png",
        "Long / Mobile: Spec",
        DocMode::Page,
        |page| {
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            for i in 0..40 {
                page.add_block(
                    &format!("p-{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!(
                            "Paragraph {i}: full document capture renders beyond the 844px viewport."
                        ),
                    },
                    Some("note"),
                    None,
                    3 + i as u64,
                )
                .unwrap();
            }
        },
    );
    let app = ExportTestApp::new(390, 844, state);
    app.update_shell(|shell, cx| {
        let editor = shell.page_editor().unwrap().clone();
        editor.update(cx, |view, cx| {
            assert!(view.scroll_to_block("p-20", cx));
        });
    });
    app.frame();
    let editor = app.update_shell(|shell, _| shell.page_editor().unwrap().clone());
    let (before_scroll, before_selection) = app
        .app
        .update(|cx| {
            cx.update_window(app.window.into(), |_, window, cx| {
                editor.update(cx, |view, cx| {
                    view.select_document_range(
                        DocumentSelection::caret(DocPoint::new("p-20", 5)),
                        window,
                        cx,
                    );
                    (view.scroll_offset(), view.document_selection().cloned())
                })
            })
        })
        .unwrap();
    assert!(before_scroll > 0.0);
    assert!(before_selection.is_some());

    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    let payload = app
        .update_shell(|shell, _| shell.take_native_export())
        .expect("PNG payload");
    assert_eq!(payload.document_format(), Some(ExportFormat::Png));
    assert_eq!(payload.filename, "Long _ Mobile_ Spec.png");
    let (w, h) = ihdr_dimensions(&payload.bytes);
    assert_eq!(w, 390);
    assert!(h > 1200, "expected full long page height > 1200, got {h}");

    let decoded = image::load_from_memory(&payload.bytes)
        .expect("decode PNG")
        .to_rgba8();
    let bg = *decoded.get_pixel(0, 0);
    let has_ink = |y_from: u32, y_to: u32| {
        (y_from..y_to).any(|y| (16..w - 16).any(|x| *decoded.get_pixel(x, y) != bg))
    };
    assert!(has_ink(0, 260), "missing ink in top portion");
    assert!(has_ink(844, h), "missing ink below viewport height");

    let (after_scroll, after_selection) = app.update_shell(|shell, cx| {
        let editor = shell.page_editor().unwrap().read(cx);
        (editor.scroll_offset(), editor.document_selection().cloned())
    });
    assert_eq!(after_scroll, before_scroll);
    assert_eq!(after_selection, before_selection);

    app.update_shell(|shell, cx| {
        shell.finish_native_export(payload.generation, ExportOutcome::Completed, cx);
    });
    assert_eq!(
        app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::None
    );
}

#[test]
fn mobile_png_export_captures_out_of_bounds_edgeless_and_preserves_camera_and_selection() {
    let mut state = page_state_with_doc(
        "doc-edgeless-png",
        "Edgeless Board",
        DocMode::Edgeless,
        |page| {
            page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
                .unwrap();
            page.add_surface_element(
                "surface",
                "near-shape",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[20,20,120,80]".into(),
                    seed: 11,
                    filled: true,
                    text: None,
                },
                3,
            )
            .unwrap();
            page.add_surface_element(
                "surface",
                "far-shape",
                "a1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[1100,1050,180,120]".into(),
                    seed: 22,
                    filled: true,
                    text: None,
                },
                4,
            )
            .unwrap();
        },
    );
    state.settings.enable_mobile_edgeless_editing = true;
    let app = ExportTestApp::new(390, 844, state);
    app.update_shell(|shell, cx| {
        let editor = shell.page_editor().unwrap().clone();
        editor.update(cx, |view, cx| {
            view.set_edgeless_camera(500.0, 400.0, 1.5, cx);
            view.edgeless_set_selection(["far-shape".to_string()], cx);
        });
    });
    app.frame();
    let (before_cam, before_sel) = app.update_shell(|shell, cx| {
        let editor = shell.page_editor().unwrap().read(cx);
        let cam = editor.edgeless_camera();
        (
            (cam.pan_x, cam.pan_y, cam.zoom),
            editor.edgeless_selection().clone(),
        )
    });

    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    let payload = app
        .update_shell(|shell, _| shell.take_native_export())
        .expect("Edgeless PNG payload");
    assert_eq!(payload.document_format(), Some(ExportFormat::Png));
    assert_eq!(payload.filename, "Edgeless Board.png");
    let (w, h) = ihdr_dimensions(&payload.bytes);
    assert!(
        w > 1100 && h > 1050,
        "expected out-of-bounds Edgeless dimensions > 1100x1050, got {w}x{h}"
    );
    let decoded = image::load_from_memory(&payload.bytes)
        .expect("decode Edgeless PNG")
        .to_rgba8();
    let bg = *decoded.get_pixel(0, 0);
    assert!(
        decoded
            .enumerate_pixels()
            .any(|(x, y, px)| x > 1000 && y > 1000 && *px != bg),
        "expected out-of-bounds shape pixels beyond (1000, 1000)"
    );

    let (after_cam, after_sel) = app.update_shell(|shell, cx| {
        let editor = shell.page_editor().unwrap().read(cx);
        let cam = editor.edgeless_camera();
        (
            (cam.pan_x, cam.pan_y, cam.zoom),
            editor.edgeless_selection().clone(),
        )
    });
    assert_eq!(after_cam, before_cam);
    assert_eq!(after_sel, before_sel);
}

#[test]
fn mobile_png_export_respects_doc_mode_and_allows_readonly_documents() {
    let state = page_state_with_doc("doc-mixed-png", "Mixed Mode", DocMode::Page, |page| {
        page.add_block(
            "note-page",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        page.set_block_prop(
            "note-page",
            "prop:displayMode",
            json_to_session_value(&json!("doc")),
            3,
        )
        .unwrap();
        for i in 0..24 {
            page.add_block(
                &format!("page-p-{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("Page-only line {i}"),
                },
                Some("note-page"),
                None,
                4 + i as u64,
            )
            .unwrap();
        }
        page.add_block(
            "note-edgeless",
            BlockSpec::Note {
                xywh: Some("[0,0,520,160]".into()),
            },
            Some("root"),
            None,
            30,
        )
        .unwrap();
        page.set_block_prop(
            "note-edgeless",
            "prop:displayMode",
            json_to_session_value(&json!("edgeless")),
            31,
        )
        .unwrap();
        page.add_block(
            "edgeless-p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Canvas-only note".into(),
            },
            Some("note-edgeless"),
            None,
            32,
        )
        .unwrap();
    });
    let app = ExportTestApp::new(390, 844, state);
    app.update_shell(|shell, _| {
        assert!(shell.state.toggle_page_readonly());
        assert!(shell.state.page_readonly("doc-mixed-png"));
    });
    app.frame();

    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    let page_png = app
        .update_shell(|shell, _| shell.take_native_export())
        .expect("read-only Page PNG payload");
    let (pw, ph) = ihdr_dimensions(&page_png.bytes);
    assert_eq!(pw, 390);
    assert!(ph > 400);
    app.update_shell(|shell, cx| {
        shell.finish_native_export(page_png.generation, ExportOutcome::Completed, cx)
    });

    app.update_shell(|shell, _| {
        shell
            .state
            .set_page_view_mode("doc-mixed-png", DocMode::Edgeless, 10.0);
    });
    app.frame();
    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    let edgeless_png = app
        .update_shell(|shell, _| shell.take_native_export())
        .expect("read-only Edgeless PNG payload");
    let (ew, _eh) = ihdr_dimensions(&edgeless_png.bytes);
    assert!(
        ew > 500,
        "expected Edgeless note width >= 520 + margin, got {ew}"
    );
}

#[test]
fn mobile_png_export_fails_closed_on_empty_canvas_oversize_drag_and_host_errors() {
    let locale = Locale::En;

    // 1. Unsupported host export hides Export from DocActions and refuses opening
    //    MobileSheet::Export; when host enables Markdown/PDF without image capture
    //    (`enable_native_export(false)`), Export sheet opens while PNG row stays hidden/refused;
    //    `DocRole::Reader` still allows export (`Doc_Copy = Doc_Read`) while `DocRole::Unknown`
    //    hides Export, refuses opening, and closes an already-open Export sheet.
    let disabled_state = page_state_with_doc("doc-disabled", "Disabled", DocMode::Page, |page| {
        page.add_block("n", BlockSpec::Note { xywh: None }, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Hello".into(),
            },
            Some("n"),
            None,
            3,
        )
        .unwrap();
    });
    let app = ExportTestApp::new(390, 844, disabled_state);
    app.update_shell(|shell, _| shell.state.open_sheet(MobileSheet::DocActions, 1.0));
    app.frame();
    assert!(!app.update_shell(|shell, _| {
        shell
            .published_a11y_tree()
            .nodes
            .contains_key("mobile.sheet.doc_action.export")
    }));
    app.update_shell(|shell, _| shell.state.open_sheet(MobileSheet::Export, 2.0));
    app.frame();
    assert_ne!(
        app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::Export
    );
    assert!(!app.update_shell(|shell, cx| {
        shell.perform_a11y_action(
            "mobile.sheet.export.markdown",
            MobileA11yAction::Activate,
            cx,
        )
    }));
    assert!(app.update_shell(|shell, _| shell.take_native_export().is_none()));

    app.update_shell(|shell, _| {
        shell.enable_native_export(false);
        shell.state.open_sheet(MobileSheet::Export, 3.0);
    });
    app.frame();
    assert_eq!(
        app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::Export
    );
    assert!(!app.update_shell(|shell, _| {
        shell
            .published_a11y_tree()
            .nodes
            .contains_key("mobile.sheet.export.png")
    }));
    assert!(!app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action(
            "mobile.sheet.export.markdown",
            MobileA11yAction::Activate,
            cx,
        )
    }));
    app.frame();
    assert!(app.update_shell(|shell, _| shell.take_native_export().is_some()));

    // Reader (`Doc_Copy = Doc_Read`) still shows Export and succeeds; Unknown hides & closes.
    let role_state = page_state_with_doc("doc-ro", "Readonly", DocMode::Page, |page| {
        page.add_block("n", BlockSpec::Note { xywh: None }, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Reader body".into(),
            },
            Some("n"),
            None,
            3,
        )
        .unwrap();
    });
    let ro_app = ExportTestApp::new(390, 844, role_state);
    ro_app.update_shell(|shell, _| {
        shell.enable_native_export(true);
        shell
            .state
            .active_workspace_mut()
            .set_doc_role("doc-ro", affine_mobile::state::DocRole::Reader);
        shell.state.open_sheet(MobileSheet::DocActions, 1.0);
    });
    ro_app.frame();
    assert!(ro_app.update_shell(|shell, _| {
        shell
            .published_a11y_tree()
            .nodes
            .contains_key("mobile.sheet.doc_action.export")
    }));
    ro_app.update_shell(|shell, _| shell.state.open_sheet(MobileSheet::Export, 2.0));
    ro_app.frame();
    assert_eq!(
        ro_app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::Export
    );
    assert!(ro_app.update_shell(|shell, cx| {
        shell.perform_a11y_action(
            "mobile.sheet.export.markdown",
            MobileA11yAction::Activate,
            cx,
        )
    }));
    ro_app.frame();
    assert!(ro_app.update_shell(|shell, _| shell.take_native_export().is_some()));

    // Flipping active doc role to Unknown while Export is open closes the sheet cleanly.
    ro_app.update_shell(|shell, _| {
        shell
            .state
            .active_workspace_mut()
            .set_doc_role("doc-ro", affine_mobile::state::DocRole::Unknown);
    });
    ro_app.frame();
    assert_ne!(
        ro_app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::Export
    );
    ro_app.update_shell(|shell, _| shell.state.open_sheet(MobileSheet::Export, 3.0));
    ro_app.frame();
    assert_ne!(
        ro_app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::Export
    );

    // 2. Empty Edgeless canvas fails closed with EmptyCanvas status.
    let empty_canvas =
        page_state_with_doc("doc-empty-canvas", "Empty", DocMode::Edgeless, |page| {
            page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
                .unwrap();
        });
    let app = ExportTestApp::new(390, 844, empty_canvas);
    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    app.frame();
    assert_eq!(
        app.update_shell(|shell, _| {
            let tree = shell.published_a11y_tree();
            (
                tree.nodes
                    .get("mobile.sheet.export.png")
                    .is_some_and(|n| n.state.disabled),
                tree.nodes
                    .get("mobile.sheet.export.status")
                    .map(|n| n.name.clone()),
            )
        }),
        (
            false,
            Some(Key::MobileShellExportCanvasEmpty.t(locale).to_string())
        )
    );
    assert!(app.update_shell(|shell, _| shell.take_native_export().is_none()));

    // 3. Oversized > 64MP Edgeless canvas fails closed with CaptureLimit status.
    let oversize = page_state_with_doc("doc-64mp", "Oversize", DocMode::Edgeless, |page| {
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_surface_element(
            "surface",
            "huge",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,9000,9000]".into(),
                seed: 5,
                filled: true,
                text: None,
            },
            3,
        )
        .unwrap();
    });
    let app = ExportTestApp::new(390, 844, oversize);
    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    app.frame();
    assert_eq!(
        app.update_shell(|shell, _| {
            shell
                .published_a11y_tree()
                .nodes
                .get("mobile.sheet.export.status")
                .map(|n| n.name.clone())
        })
        .as_deref(),
        Some(Key::MobileShellExportCaptureLimit.t(locale))
    );
    assert!(app.update_shell(|shell, _| shell.take_native_export().is_none()));

    // 4. Active pointer drag fails closed with DragInProgress, then succeeds after release,
    //    and share failure preserves the sheet with ShareFailed.
    let mut drag_state = page_state_with_doc("doc-drag", "Drag Guard", DocMode::Edgeless, |page| {
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_surface_element(
            "surface",
            "box",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[80,80,160,100]".into(),
                seed: 7,
                filled: true,
                text: None,
            },
            3,
        )
        .unwrap();
    });
    drag_state.settings.enable_mobile_edgeless_editing = true;
    let app = ExportTestApp::new(390, 844, drag_state);
    app.update_shell(|shell, cx| {
        shell.enable_native_export(true);
        let editor = shell.page_editor().unwrap().clone();
        editor.update(cx, |view, cx| view.set_edgeless_camera(0.0, 0.0, 1.0, cx));
    });
    app.frame();

    let start = point(px(160.0), px(52.0 + 130.0));
    let moved = point(px(210.0), px(52.0 + 165.0));
    app.dispatch(PlatformInput::MouseDown(MouseDownEvent {
        position: start,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Modifiers::default(),
        first_mouse: false,
    }));
    app.dispatch(PlatformInput::MouseMove(MouseMoveEvent {
        position: moved,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    }));
    app.update_shell(|shell, _| {
        shell.state.open_sheet(MobileSheet::Export, 2.0);
    });
    app.frame();
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    app.frame();
    assert_eq!(
        app.update_shell(|shell, _| {
            shell
                .published_a11y_tree()
                .nodes
                .get("mobile.sheet.export.status")
                .map(|n| n.name.clone())
        })
        .as_deref(),
        Some(Key::MobileShellExportDragInProgress.t(locale))
    );
    assert!(app.update_shell(|shell, _| shell.take_native_export().is_none()));

    app.update_shell(|shell, _| shell.state.close_sheet(3.0));
    app.frame();
    app.dispatch(PlatformInput::MouseUp(MouseUpEvent {
        position: moved,
        button: MouseButton::Left,
        click_count: 1,
        modifiers: Modifiers::default(),
    }));
    app.open_export_sheet(true);
    assert!(app.update_shell(|shell, cx| {
        shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
    }));
    let payload = app
        .update_shell(|shell, _| shell.take_native_export())
        .expect("PNG payload after drag ends");
    app.update_shell(|shell, cx| {
        shell.finish_native_export(payload.generation, ExportOutcome::Failed, cx)
    });
    app.frame();
    assert_eq!(
        app.update_shell(|shell, _| shell.state.active_sheet),
        MobileSheet::Export
    );
    assert_eq!(
        app.update_shell(|shell, _| {
            shell
                .published_a11y_tree()
                .nodes
                .get("mobile.sheet.export.status")
                .map(|n| n.name.clone())
        })
        .as_deref(),
        Some(Key::MobileShellExportShareFailed.t(locale))
    );
}

#[test]
fn mobile_native_export_png_matches_rgba_capture_and_ignores_stale_generation() {
    for mode in [DocMode::Page, DocMode::Edgeless] {
        let mut state = page_state_with_doc("doc-parity-png", "Parity Check", mode, |page| {
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "p-0",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Streaming PNG export matches RGBA capture.".into(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            page.add_block("surface", BlockSpec::Surface, Some("root"), None, 4)
                .unwrap();
            page.add_surface_element(
                "surface",
                "parity-shape",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[40,40,160,96]".into(),
                    seed: 9,
                    filled: true,
                    text: None,
                },
                5,
            )
            .unwrap();
        });
        state.settings.enable_mobile_edgeless_editing = true;
        let app = ExportTestApp::new(390, 844, state);
        app.open_export_sheet(true);

        // Cancelling the sheet before the spawned export runs must drop the stale generation.
        app.app
            .update(|cx| {
                app.window.update(cx, |shell, _, cx| {
                    assert!(shell.perform_a11y_action(
                        "mobile.sheet.export.png",
                        MobileA11yAction::Activate,
                        cx,
                    ));
                    assert!(shell.native_export_is_current(1));
                    shell.state.close_sheet(10.0);
                    assert!(!shell.native_export_is_current(1));
                    cx.notify();
                })
            })
            .unwrap();
        app.platform.run_until_parked();
        app.frame();
        assert!(app.update_shell(|shell, _| {
            !shell.native_export_is_current(1) && shell.take_native_export().is_none()
        }));

        // Re-opening and exporting starts generation 2 and matches RGBA pixel-for-pixel.
        app.open_export_sheet(true);
        assert!(app.update_shell(|shell, cx| {
            shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
        }));
        let payload = app
            .update_shell(|shell, _| shell.take_native_export())
            .expect("PNG payload for generation 2");
        assert_eq!(payload.generation, 2);
        assert_eq!(payload.document_format(), Some(ExportFormat::Png));

        let decoded = image::load_from_memory_with_format(&payload.bytes, image::ImageFormat::Png)
            .expect("decode PNG")
            .to_rgba8();
        assert!(decoded.width() > 0 && decoded.height() > 0);
        let editor = app.update_shell(|shell, _| shell.page_editor().unwrap().clone());
        let rgba = app
            .app
            .update(|cx| {
                cx.update_window(app.window.into(), |_, window, cx| {
                    playground::PlaygroundView::capture_full_document_rgba(&editor, window, cx)
                })
            })
            .unwrap()
            .expect("RGBA capture");
        assert_eq!(decoded.dimensions(), rgba.rgba().dimensions());
        assert_eq!(decoded.as_raw(), rgba.rgba().as_raw());
    }
}

#[test]
fn mobile_png_export_uses_window_scale_factor_at_2x_and_3x() {
    for scale_factor in [2.0_f32, 3.0_f32] {
        let scale = scale_factor as u32;

        // 1. Page mode at 2x / 3x: physical dimensions scale by window.scale_factor(),
        //    multi-band ink renders across the full document, and scroll/selection stay intact.
        let page_state = page_state_with_doc(
            "doc-hidpi-page",
            "HiDPI Page",
            DocMode::Page,
            |page| {
                page.add_block(
                    "note",
                    BlockSpec::Note { xywh: None },
                    Some("root"),
                    None,
                    2,
                )
                .unwrap();
                for i in 0..40 {
                    page.add_block(
                        &format!("p-{i}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!(
                                "Paragraph {i}: mobile PNG export renders sharply at {scale_factor}x."
                            ),
                        },
                        Some("note"),
                        None,
                        3 + i as u64,
                    )
                    .unwrap();
                }
            },
        );
        let page_app = ExportTestApp::new_with_scale(390, 844, scale_factor, page_state);
        page_app.update_shell(|shell, cx| {
            let editor = shell.page_editor().unwrap().clone();
            editor.update(cx, |view, cx| {
                assert!(view.scroll_to_block("p-20", cx));
            });
        });
        page_app.frame();
        let editor = page_app.update_shell(|shell, _| shell.page_editor().unwrap().clone());
        let before_scroll = page_app.app.update(|cx| editor.read(cx).scroll_offset());
        assert!(before_scroll > 0.0);

        page_app.open_export_sheet(true);
        assert!(page_app.update_shell(|shell, cx| {
            shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
        }));
        let payload = page_app
            .update_shell(|shell, _| shell.take_native_export())
            .expect("HiDPI Page PNG payload");
        let (pw, ph) = ihdr_dimensions(&payload.bytes);
        assert_eq!(pw, 390 * scale);
        assert!(
            ph > 1200 * scale,
            "expected full scaled page height > {}, got {ph}",
            1200 * scale
        );
        let decoded = image::load_from_memory_with_format(&payload.bytes, image::ImageFormat::Png)
            .expect("decode HiDPI Page PNG")
            .to_rgba8();
        let bg = *decoded.get_pixel(0, 0);
        let has_ink = |y_from: u32, y_to: u32| {
            (y_from..y_to)
                .any(|y| (16 * scale..pw - 16 * scale).any(|x| *decoded.get_pixel(x, y) != bg))
        };
        assert!(has_ink(0, 260 * scale), "missing top ink at {scale}x");
        assert!(
            has_ink(844 * scale, ph),
            "missing below-fold ink at {scale}x"
        );
        let rgba = page_app
            .app
            .update(|cx| {
                cx.update_window(page_app.window.into(), |_, window, cx| {
                    playground::PlaygroundView::capture_full_document_rgba_with_scale(
                        &editor,
                        window,
                        scale_factor,
                        cx,
                    )
                })
            })
            .unwrap()
            .expect("HiDPI Page RGBA");
        assert_eq!(decoded.dimensions(), rgba.rgba().dimensions());
        assert_eq!(decoded.as_raw(), rgba.rgba().as_raw());
        assert_eq!(
            page_app.app.update(|cx| editor.read(cx).scroll_offset()),
            before_scroll
        );

        // 2. Edgeless mode at 2x / 3x: physical bounds scale cleanly without 4x/9x or clipping.
        let mut edgeless_state = page_state_with_doc(
            "doc-hidpi-edgeless",
            "HiDPI Edgeless",
            DocMode::Edgeless,
            |page| {
                page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
                    .unwrap();
                page.add_surface_element(
                    "surface",
                    "near-shape",
                    "a0",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[20,20,120,80]".into(),
                        seed: 11,
                        filled: true,
                        text: None,
                    },
                    3,
                )
                .unwrap();
                page.add_surface_element(
                    "surface",
                    "far-shape",
                    "a1",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[1100,1050,180,120]".into(),
                        seed: 22,
                        filled: true,
                        text: None,
                    },
                    4,
                )
                .unwrap();
            },
        );
        edgeless_state.settings.enable_mobile_edgeless_editing = true;
        let edgeless_app = ExportTestApp::new_with_scale(390, 844, scale_factor, edgeless_state);
        edgeless_app.open_export_sheet(true);
        assert!(edgeless_app.update_shell(|shell, cx| {
            shell.perform_a11y_action("mobile.sheet.export.png", MobileA11yAction::Activate, cx)
        }));
        let edgeless_payload = edgeless_app
            .update_shell(|shell, _| shell.take_native_export())
            .expect("HiDPI Edgeless PNG payload");
        let (ew, eh) = ihdr_dimensions(&edgeless_payload.bytes);
        assert!(
            ew > 1100 * scale && ew < 1500 * scale,
            "expected scaled Edgeless width in ({}, {}), got {ew}",
            1100 * scale,
            1500 * scale
        );
        assert!(
            eh > 1050 * scale && eh < 1400 * scale,
            "expected scaled Edgeless height in ({}, {}), got {eh}",
            1050 * scale,
            1400 * scale
        );
        let edgeless_decoded =
            image::load_from_memory_with_format(&edgeless_payload.bytes, image::ImageFormat::Png)
                .expect("decode HiDPI Edgeless PNG")
                .to_rgba8();
        let e_bg = *edgeless_decoded.get_pixel(0, 0);
        assert!(
            edgeless_decoded
                .enumerate_pixels()
                .any(|(x, y, px)| x > 1000 * scale && y > 1000 * scale && *px != e_bg),
            "expected out-of-bounds shape pixels at {scale}x"
        );
    }
}
