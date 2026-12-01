use std::{future::ready, rc::Rc, sync::Arc, time::Instant};

use affine_client::remote::{
    PublicDocAddress, PublicDocBlob, PublicDocBundle, PublicDocHead, PublicDocReader,
    PublicDocViewMode, RemoteError, RemoteFuture,
};
use affine_desktop::{
    DesktopAppState, DesktopShellView,
    cloud::{DesktopCollabPorts, PublicReaderView},
    register_desktop_fonts,
};
use affine_store::CanonicalOrigin;
use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
use ui::{
    App, AppContext, Application, HeadlessPlatform, Image, ImageFormat, WindowHandle, WindowOptions,
};
use ui_tokens::ThemeMode;

const PNG: &[u8] = include_bytes!("../../../../../tests/fixtures/blue.png");

struct Gallery {
    snapshot: Vec<u8>,
    revoked: Rc<std::cell::Cell<bool>>,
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
            mode: PublicDocViewMode::Page,
            doc_update_v1: self.snapshot.clone(),
            public_root_update_v1: None,
        })))
    }

    fn fetch_public_blob<'a>(
        &'a mut self,
        _: &'a PublicDocAddress,
        key: &'a str,
    ) -> RemoteFuture<'a, PublicDocBlob> {
        let result = if self.revoked.get() {
            Err(RemoteError::PermissionRevoked)
        } else {
            let mut bytes = PNG.to_vec();
            bytes.extend_from_slice(key.as_bytes());
            Ok(PublicDocBlob {
                bytes,
                content_type: Some("image/png".into()),
            })
        };
        Box::pin(ready(result))
    }
}

fn snapshot() -> Vec<u8> {
    let mut doc = PageDocSession::new("gallery", 1).unwrap();
    doc.add_block(
        "page",
        BlockSpec::Page {
            title: "Gallery".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    doc.add_block(
        "note",
        BlockSpec::Note { xywh: None },
        Some("page"),
        None,
        1,
    )
    .unwrap();
    for index in 0..201 {
        let id = format!("image-{index:03}");
        doc.add_block(
            &id,
            BlockSpec::Image {
                source_id: id.clone(),
                caption: id.clone(),
                width: 64.0,
                height: 64.0,
                xywh: None,
            },
            Some("note"),
            None,
            1,
        )
        .unwrap();
    }
    doc.encode_update_v1().unwrap()
}

fn address(doc_id: &str) -> PublicDocAddress {
    PublicDocAddress {
        origin: CanonicalOrigin::parse("https://example.com").unwrap(),
        workspace_id: "published".into(),
        doc_id: doc_id.into(),
    }
}

fn open_gallery(
    cx: &mut App,
    revoked: Rc<std::cell::Cell<bool>>,
) -> WindowHandle<DesktopShellView> {
    cx.open_window(WindowOptions::default(), |_, cx| {
        cx.new(|cx| {
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
            let mut shell = DesktopShellView::new(state, cx);
            shell.attach_collab_ports(
                DesktopCollabPorts {
                    public_reader: Some(Box::new(Gallery {
                        snapshot: snapshot(),
                        revoked,
                    })),
                    ..Default::default()
                },
                cx,
            );
            shell.open_public_doc(address("gallery"), cx);
            shell
        })
    })
    .unwrap()
}

#[test]
fn public_image_cache_reuses_the_image_and_releases_it_on_reader_transitions() {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let revoked = Rc::new(std::cell::Cell::new(false));
    let shell = app.update(|cx| {
        register_desktop_fonts(cx).unwrap();
        open_gallery(cx, revoked.clone())
    });
    let window = platform.windows().remove(0);
    let draw = || {
        platform.run_until_parked();
        window.request_frame();
        platform.run_until_parked();
    };
    let image = || {
        app.update(|cx| {
            shell
                .update(cx, |shell, _, _| {
                    let PublicReaderView::Ready(doc) = &shell.public_reader_state().view else {
                        panic!("expected a public gallery");
                    };
                    Arc::downgrade(doc.blobs["image-000"].image().unwrap())
                })
                .unwrap()
        })
    };
    draw();
    let first = image();
    for _ in 0..3 {
        draw();
        assert!(first.ptr_eq(&image()));
    }

    app.update(|cx| {
        let image = first.upgrade().unwrap();
        assert!(image.is_asset_cached(cx));
    });
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| shell.public_reader_next_section(cx))
            .unwrap()
    });
    draw();
    assert_eq!(first.strong_count(), 0);

    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                shell.open_public_doc(address("gallery"), cx)
            })
            .unwrap()
    });
    draw();
    let old = image();
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                shell.open_public_doc(address("second"), cx)
            })
            .unwrap()
    });
    draw();
    assert_eq!(old.strong_count(), 0);
    let current = image();
    assert!(!old.ptr_eq(&current));

    revoked.set(true);
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                shell.fetch_public_doc_blob("check-publication".into(), cx);
            })
            .unwrap()
    });
    draw();
    assert_eq!(current.strong_count(), 0);
    app.update(|cx| {
        shell
            .update(cx, |shell, _, _| {
                assert!(matches!(
                    shell.public_reader_state().view,
                    PublicReaderView::Unavailable {
                        not_public: true,
                        ..
                    }
                ));
            })
            .unwrap()
    });

    revoked.set(false);
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                shell.open_public_doc(address("second"), cx)
            })
            .unwrap()
    });
    draw();
    let closing = image();
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| shell.close_public_doc(cx))
            .unwrap()
    });
    draw();
    assert_eq!(closing.strong_count(), 0);
}

#[test]
fn public_image_cache_releases_the_app_asset_when_its_window_closes() {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let (reader, other) = app.update(|cx| {
        register_desktop_fonts(cx).unwrap();
        let reader = open_gallery(cx, Rc::default());
        let other = cx
            .open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-06");
                    DesktopShellView::new(state, cx)
                })
            })
            .unwrap();
        (reader, other)
    });
    platform.run_until_parked();
    platform.windows()[0].request_frame();
    platform.run_until_parked();

    let image = app.update(|cx| {
        let image = reader
            .update(cx, |shell, _, _| {
                let PublicReaderView::Ready(doc) = &shell.public_reader_state().view else {
                    panic!("expected a public gallery");
                };
                Arc::clone(doc.blobs["image-000"].image().unwrap())
            })
            .unwrap();
        assert!(image.is_asset_cached(cx));
        image
    });
    app.update(|cx| {
        reader
            .update(cx, |_, window, _| window.remove_window())
            .unwrap()
    });
    platform.run_until_parked();
    app.update(|cx| {
        assert!(reader.update(cx, |_, _, _| ()).is_err());
        assert!(other.update(cx, |_, _, _| ()).is_ok());
        assert!(
            !image.is_asset_cached(cx),
            "the app still caches the closed reader's image"
        );
    });
}

#[test]
#[ignore = "run in release mode to compare steady frame image preparation"]
fn public_image_cache_frame_preparation() {
    use std::hint::black_box;

    for (count, bytes_per_image) in [(32, 1024 * 1024), (200, 256 * 1024)] {
        let originals: Vec<_> = (0..count)
            .map(|index| vec![index as u8; bytes_per_image])
            .collect();
        let cached: Vec<_> = originals
            .iter()
            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.clone())))
            .collect();
        let frames = 32;
        let start = Instant::now();
        for _ in 0..frames {
            for bytes in &originals {
                black_box(Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    black_box(bytes).clone(),
                )));
            }
        }
        let before_ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(frames);
        let frames = 100_000;
        let start = Instant::now();
        for _ in 0..frames {
            for image in &cached {
                black_box(Arc::clone(black_box(image)));
            }
        }
        let after_ms = start.elapsed().as_secs_f64() * 1000.0 / f64::from(frames);
        println!(
            "{count} x {bytes_per_image} bytes: {} -> 0 copied bytes, {count} -> 0 hashes, {before_ms:.6} -> {after_ms:.6} ms/frame",
            count * bytes_per_image,
        );
    }
}
