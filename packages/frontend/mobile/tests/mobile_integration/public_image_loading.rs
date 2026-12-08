use std::{
    future::ready,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::remote::{
    PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
    PublicDocViewMode, RemoteError, RemoteFuture,
};
use affine_mobile::{
    MobileLocale, MobileShellView, PublicReaderPhase, register_mobile_fonts, seed_showcase_state,
};
use affine_store::CanonicalOrigin;
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use tokio::sync::oneshot;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform, HeadlessWindow,
    WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

const PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/blue.png");

struct Gallery {
    update: Vec<u8>,
    mode: PublicDocViewMode,
    calls: Arc<Mutex<Vec<(String, String)>>>,
    first: Option<oneshot::Receiver<()>>,
    stale: Option<oneshot::Receiver<()>>,
}

impl PublicDocReader for Gallery {
    fn head_public_doc<'a>(
        &'a mut self,
        _: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocHead> {
        Box::pin(ready(Err(RemoteError::PermissionRevoked)))
    }

    fn fetch_public_doc<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
    ) -> RemoteFuture<'a, PublicDocBundle> {
        Box::pin(ready(Ok(PublicDocBundle {
            address: address.clone(),
            mode: self.mode,
            doc_update_v1: self.update.clone(),
            public_root_update_v1: None,
        })))
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        address: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        self.calls
            .lock()
            .unwrap()
            .push((address.doc_id.clone(), key.into()));
        let gate = match (address.doc_id.as_str(), key) {
            ("first", "image-000") => self.first.take(),
            ("first", key) if key >= "image-190" => self.stale.take(),
            _ => None,
        };
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await.map_err(|_| RemoteError::TransientNetwork)?;
            }
            let mut bytes = PNG.to_vec();
            bytes.extend_from_slice(address.doc_id.as_bytes());
            Ok(PublicDocBlob {
                bytes,
                content_type: Some("image/png".into()),
            })
        })
    }
}

fn gallery_update() -> Vec<u8> {
    let mut page = PageDocSession::new("gallery", 1).unwrap();
    page.add_block(
        "page",
        BlockSpec::Page {
            title: "Public gallery".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "note",
        BlockSpec::Note {
            xywh: Some("[0,0,380,100]".into()),
        },
        Some("page"),
        None,
        1,
    )
    .unwrap();
    for index in 0..201 {
        page.add_block(
            &format!("text-{index:03}"),
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: format!("Published paragraph {index:03}"),
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
        let id = format!("image-{index:03}");
        page.add_block(
            &id,
            BlockSpec::Image {
                source_id: id.clone(),
                caption: id.clone(),
                width: 320.0,
                height: 220.0,
                xywh: None,
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
    }
    page.encode_update_v1().unwrap()
}

fn address(doc_id: &str) -> PublicDocAddress {
    PublicDocAddress {
        origin: CanonicalOrigin::parse("https://example.com").unwrap(),
        workspace_id: "published".into(),
        doc_id: doc_id.into(),
    }
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<MobileShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn open(gallery: Gallery, doc_id: &str) -> Self {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_mobile_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(390.0), px(844.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let state =
                            seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-12-06");
                        let mut shell = MobileShellView::new(state, cx);
                        shell.set_public_reader(Box::new(gallery));
                        shell.open_public_doc(address(doc_id), cx);
                        shell
                    })
                },
            )
            .unwrap()
        });
        let window = platform.windows().remove(0);
        platform.run_until_parked();
        Self {
            platform,
            app,
            handle,
            window,
        }
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut Context<MobileShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, |shell, _, cx| f(shell, cx)).unwrap())
    }

    fn draw(&self, frames: usize) {
        for _ in 0..frames {
            self.window.request_frame();
            self.platform.run_until_parked();
        }
    }
}

#[test]
fn public_image_loading_keeps_text_readable_and_limits_requests_to_the_current_link_and_viewport() {
    let (first_send, first) = oneshot::channel();
    let (stale_send, stale) = oneshot::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let shell = Shell::open(
        Gallery {
            update: gallery_update(),
            mode: PublicDocViewMode::Page,
            calls: calls.clone(),
            first: Some(first),
            stale: Some(stale),
        },
        "first",
    );
    let phase_before_frame =
        shell.update(|shell, _| shell.public_doc_viewer().unwrap().phase.clone());
    let requests_before_frame = calls.lock().unwrap().len();
    println!(
        "Before the first frame: {phase_before_frame:?}, {requests_before_frame} image requests"
    );
    assert!(matches!(
        phase_before_frame,
        PublicReaderPhase::Ready { .. }
    ));
    assert_eq!(requests_before_frame, 0);
    shell.draw(2);
    assert_eq!(
        *calls.lock().unwrap(),
        [("first".to_owned(), "image-000".to_owned())]
    );
    shell.update(|shell, cx| {
        let viewer = shell.public_doc_viewer().unwrap();
        assert!(matches!(viewer.phase, PublicReaderPhase::Ready { .. }));
        let editor = viewer.editor().unwrap().read(cx);
        assert!(editor.document().blobs.is_empty());
        let layout = editor.flow_layout().unwrap();
        assert_eq!(
            layout.block("image-000").unwrap().body.plain,
            "Loading image"
        );
        assert!(
            shell
                .published_a11y_tree()
                .nodes
                .values()
                .any(|n| n.name == "Published paragraph 000")
        );
    });

    first_send.send(()).unwrap();
    shell.draw(12);
    let first_viewport_calls = calls.lock().unwrap().len();
    println!(
        "First viewport: {first_viewport_calls} image requests with 201 images in the document"
    );
    assert!((2..12).contains(&first_viewport_calls));
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|(_, key)| key.as_str() < "image-012")
    );
    shell.update(|shell, cx| {
        let editor = shell.public_doc_viewer().unwrap().editor().unwrap();
        assert!(editor.update(cx, |editor, cx| editor.scroll_to_block("image-200", cx)));
    });
    shell.draw(2);
    {
        let calls = calls.lock().unwrap();
        let [(doc, key)] = &calls[first_viewport_calls..] else {
            panic!(
                "expected one pending request after scrolling, got {:?}",
                &calls[first_viewport_calls..]
            );
        };
        assert_eq!(doc, "first");
        assert!(key.as_str() >= "image-190");
        println!("Scrolled viewport requested {key}");
    }

    shell.update(|shell, cx| shell.open_public_doc(address("second"), cx));
    shell.draw(12);
    assert!(stale_send.send(()).is_err());
    println!("The pending image was canceled when the second link opened");
    shell.update(|shell, cx| {
        let viewer = shell.public_doc_viewer().unwrap();
        assert_eq!(viewer.address, address("second"));
        assert!(matches!(viewer.phase, PublicReaderPhase::Ready { .. }));
        let blobs = &viewer.editor().unwrap().read(cx).document().blobs;
        assert!(blobs.get("image-000").unwrap().ends_with(b"second"));
        assert!(blobs.get("image-200").is_none());
        for (_, blob) in blobs.iter() {
            assert!(blob.ends_with(b"second"));
        }
        shell.close_public_doc();
        assert!(shell.public_doc_viewer().is_none());
    });
}

#[test]
fn public_image_loading_culls_images_inside_an_edgeless_note() {
    let (first_send, first) = oneshot::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let shell = Shell::open(
        Gallery {
            update: gallery_update(),
            mode: PublicDocViewMode::Edgeless,
            calls: calls.clone(),
            first: Some(first),
            stale: None,
        },
        "first",
    );
    shell.draw(1);
    let fit_calls = calls.lock().unwrap().len();
    shell.update(|shell, cx| {
        let editor = shell.public_doc_viewer().unwrap().editor().unwrap();
        editor.update(cx, |editor, cx| {
            editor.set_edgeless_camera(0.0, 0.0, 1.0, cx)
        });
    });
    shell.draw(2);
    {
        let calls = calls.lock().unwrap();
        assert!(calls.iter().any(|(_, key)| key == "image-000"));
        assert!(calls[fit_calls..].iter().all(|(_, key)| key == "image-000"));
    }

    first_send.send(()).unwrap();
    shell.draw(12);
    let first_viewport_calls = calls.lock().unwrap().len();
    assert!((2..12).contains(&first_viewport_calls));
    shell.update(|shell, cx| {
        let editor = shell.public_doc_viewer().unwrap().editor().unwrap();
        editor.update(cx, |editor, cx| {
            let layout = editor.edgeless_note_layout("note").unwrap();
            let last = layout.block("image-200").unwrap();
            editor.set_edgeless_camera(0.0, last.y, 1.0, cx);
        });
    });
    shell.draw(4);
    assert_eq!(
        &calls.lock().unwrap()[first_viewport_calls..],
        [("first".to_owned(), "image-200".to_owned())]
    );
}

#[test]
fn public_image_loading_culls_the_empty_corners_of_rotated_images() {
    let mut page = PageDocSession::new("gallery", 1).unwrap();
    page.add_block(
        "page",
        BlockSpec::Page {
            title: "Rotated image".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block("surface", BlockSpec::Surface, Some("page"), None, 1)
        .unwrap();
    page.add_block(
        "frame",
        BlockSpec::Frame {
            title: String::new(),
            xywh: Some("[-40000,-40000,80000,80000]".into()),
            presentation_index: None,
        },
        Some("surface"),
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "image",
        BlockSpec::Image {
            source_id: "rotated".into(),
            caption: String::new(),
            width: 3000.0,
            height: 40.0,
            xywh: Some("[20000,20000,3000,40]".into()),
        },
        Some("surface"),
        None,
        1,
    )
    .unwrap();
    page.set_block_rotate("image", 45.0, 1).unwrap();
    let update = page.encode_update_v1().unwrap();

    for (case, pan_x, pan_y, expected) in [
        ("visible", 21300.0, 19620.0, 1),
        ("outside the outer bounds", 23000.0, 19000.0, 0),
        ("empty corner", 22100.0, 19000.0, 0),
    ] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let shell = Shell::open(
            Gallery {
                update: update.clone(),
                mode: PublicDocViewMode::Edgeless,
                calls: calls.clone(),
                first: None,
                stale: None,
            },
            "rotated",
        );
        shell.draw(1);
        assert!(
            calls.lock().unwrap().is_empty(),
            "the initial fit must miss the image"
        );
        shell.update(|shell, cx| {
            let editor = shell.public_doc_viewer().unwrap().editor().unwrap();
            editor.update(cx, |editor, cx| {
                editor.set_edgeless_camera(pan_x, pan_y, 1.0, cx)
            });
        });
        shell.draw(2);
        let requests = calls.lock().unwrap();
        assert_eq!(requests.len(), expected, "{case}: {requests:?}");
    }
}
