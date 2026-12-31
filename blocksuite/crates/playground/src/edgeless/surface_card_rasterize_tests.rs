//! Adversarial regression tests for `W23-B2` neutral `EdgelessRasterizeExclusions` post-filter:
//! - Transitive `Frame -> Group -> Card` exclusion across pass 1 and async image-decode pass 2
//!   (including a card inserted while decoding).
//! - Normal capture (`Default::default()`) preserves card pixels.
//! - Double-card same-flavour ID-only exclusion, all-excluded `Ok(None)`, and
//!   Frame-with-only-excluded-card empty Frame PNG bounds.
#![cfg(all(
    not(target_family = "wasm"),
    not(target_os = "android"),
    not(target_os = "ios")
))]

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};
use ui::AppContext as _;
use y_octo::{Any, SessionValue};

use super::{
    EdgelessRasterizeExclusions,
    surface_card_clipboard_tests::{
        TEST_CARD_FLAVOUR, draw_frame, insert_surface_card, open_edgeless_window,
    },
};
use crate::{CaptureError, PlaygroundView};

fn count_color_pixels(png: &[u8], pred: impl Fn([u8; 4]) -> bool) -> (u32, u32, usize) {
    let img = image::load_from_memory(png).unwrap().to_rgba8();
    let (w, h) = img.dimensions();
    let count = img.pixels().filter(|p| pred(p.0)).count();
    (w, h, count)
}

#[test]
fn surface_card_rasterize_exclusions_filter_nested_card_both_passes_and_preserve_normal_copy() {
    let (platform, app, window) = open_edgeless_window(1.0);

    app.update(|cx| {
        window
            .update(cx, |v, _, cx| {
                v.edit_page(cx, |page| {
                    let sid = page.ensure_surface_block(1)?;
                    page.add_block(
                        "frame-outer",
                        BlockSpec::Frame {
                            title: String::new(),
                            xywh: Some("[0,0,400,260]".into()),
                            presentation_index: Some("a0".into()),
                        },
                        Some(&sid),
                        None,
                        2,
                    )?;
                    insert_surface_card(
                        page,
                        &sid,
                        "card-red",
                        "[-80,40,140,140]",
                        "a1",
                        1.0,
                        &[(
                            "prop:colorTag",
                            SessionValue::Any(Any::String("red".into())),
                        )],
                        3,
                    );
                    page.add_surface_element(
                        &sid,
                        "shape-green",
                        "a2",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[220,40,120,120]".into(),
                            seed: 1,
                            filled: true,
                            text: None,
                        },
                        4,
                    )?;
                    page.add_surface_element(
                        &sid,
                        "group-1",
                        "a3",
                        SurfaceElementSpec::Group {
                            seed: 2,
                            title: "G".into(),
                            children: vec!["card-red".into(), "shape-green".into()],
                        },
                        5,
                    )?;
                    page.set_block_prop(
                        "frame-outer",
                        "prop:childElementIds",
                        SessionValue::Map(vec![("group-1".into(), SessionValue::Any(Any::True))]),
                        6,
                    )?;

                    page.add_block(
                        "frame-only-card",
                        BlockSpec::Frame {
                            title: String::new(),
                            xywh: Some("[600,0,200,150]".into()),
                            presentation_index: Some("a4".into()),
                        },
                        Some(&sid),
                        None,
                        7,
                    )?;
                    insert_surface_card(
                        page,
                        &sid,
                        "card-only",
                        "[620,20,120,90]",
                        "a5",
                        1.0,
                        &[(
                            "prop:colorTag",
                            SessionValue::Any(Any::String("red".into())),
                        )],
                        8,
                    );
                    page.set_block_prop(
                        "frame-only-card",
                        "prop:childElementIds",
                        SessionValue::Map(vec![("card-only".into(), SessionValue::Any(Any::True))]),
                        9,
                    )?;
                    page.add_surface_element(
                        &sid,
                        "group-only-card",
                        "a55",
                        SurfaceElementSpec::Group {
                            seed: 3,
                            title: "GOnly".into(),
                            children: vec!["card-only".into()],
                        },
                        9,
                    )?;

                    insert_surface_card(
                        page,
                        &sid,
                        "card-a",
                        "[0,400,100,100]",
                        "a6",
                        1.0,
                        &[(
                            "prop:colorTag",
                            SessionValue::Any(Any::String("red".into())),
                        )],
                        10,
                    );
                    insert_surface_card(
                        page,
                        &sid,
                        "card-b",
                        "[120,400,100,100]",
                        "a7",
                        1.0,
                        &[(
                            "prop:colorTag",
                            SessionValue::Any(Any::String("blue".into())),
                        )],
                        11,
                    );
                    Ok(())
                })
                .unwrap();
            })
            .unwrap();
    });
    draw_frame(&app, window);

    let run_raster = |ids: Vec<String>, excl: EdgelessRasterizeExclusions| {
        let slot: Rc<RefCell<Option<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>>>> =
            Rc::new(RefCell::new(None));
        let slot_bg = slot.clone();
        app.update(|cx| {
            let editor = window.entity(cx).unwrap();
            let task = cx
                .update_window(window.into(), |_, window, cx| {
                    PlaygroundView::rasterize_edgeless_elements_with_exclusions(
                        &editor,
                        &ids,
                        512,
                        0,
                        Some([255, 255, 255, 255]),
                        excl,
                        window,
                        cx,
                    )
                })
                .unwrap();
            cx.foreground_executor()
                .spawn(async move {
                    *slot_bg.borrow_mut() = Some(task.await);
                })
                .detach();
        });
        platform.run_until_parked();
        slot.borrow_mut()
            .take()
            .expect("task resolved")
            .expect("raster ok")
    };

    let is_red = |p: [u8; 4]| p[0] > 180 && p[1] < 80 && p[2] < 80;
    let is_blue = |p: [u8; 4]| p[2] > 180 && p[0] < 80 && p[1] < 120;

    // 1. Normal capture preserves red card pixels inside Frame -> Group -> Card.
    let (normal_png, _, _) = run_raster(
        vec!["frame-outer".into()],
        EdgelessRasterizeExclusions::default(),
    )
    .expect("normal png");
    let (_, _, normal_reds) = count_color_pixels(&normal_png, is_red);
    assert!(normal_reds > 1000, "got {normal_reds} red pixels");

    // 2. Flavour exclusion removes transitive Frame -> Group -> Card (0 red pixel bleed).
    let flavour_excl = EdgelessRasterizeExclusions {
        exclude_flavours: BTreeSet::from([TEST_CARD_FLAVOUR.to_string()]),
        exclude_ids: BTreeSet::new(),
    };
    let (excl_png, ew, eh) =
        run_raster(vec!["frame-outer".into()], flavour_excl.clone()).expect("excluded frame png");
    let (_, _, excl_reds) = count_color_pixels(&excl_png, is_red);
    assert_eq!(excl_reds, 0);
    assert_eq!((ew, eh), (400, 260));

    // 3. All targets excluded returns Ok(None), including Group containing only an excluded card.
    assert!(run_raster(vec!["card-red".into()], flavour_excl.clone()).is_none());
    assert!(run_raster(vec!["group-only-card".into()], flavour_excl.clone()).is_none());

    // 3b. Group containing excluded protruding card + green rect crops tightly to green rect only.
    let (group_png, gw, gh) =
        run_raster(vec!["group-1".into()], flavour_excl.clone()).expect("group-1 png");
    let (_, _, group_reds) = count_color_pixels(&group_png, is_red);
    assert_eq!(group_reds, 0);
    assert_eq!((gw, gh), (120, 120));

    // 4. Frame containing only an excluded card returns empty Frame PNG with exact Frame bounds.
    let (empty_frame_png, fw, fh) =
        run_raster(vec!["frame-only-card".into()], flavour_excl.clone()).expect("empty frame png");
    let (_, _, empty_frame_reds) = count_color_pixels(&empty_frame_png, is_red);
    assert_eq!(empty_frame_reds, 0);
    assert_eq!((fw, fh), (200, 150));

    // 5. Double-card same-flavour ID-only exclusion removes card-a (red) and keeps card-b (blue).
    let id_excl = EdgelessRasterizeExclusions {
        exclude_flavours: BTreeSet::new(),
        exclude_ids: BTreeSet::from(["card-a".to_string()]),
    };
    let (id_png, iw, ih) =
        run_raster(vec!["card-a".into(), "card-b".into()], id_excl).expect("card-b png");
    let (_, _, id_reds) = count_color_pixels(&id_png, is_red);
    let (_, _, id_blues) = count_color_pixels(&id_png, is_blue);
    assert_eq!(id_reds, 0);
    assert!(id_blues > 1000, "got {id_blues} blue pixels");
    assert_eq!((iw, ih), (100, 100));

    // 6. Pass-2 async image-decode re-filtering excludes a late-inserted card too.
    let mut png_1x1 = Vec::new();
    {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 180, 0, 255]));
        let mut cursor = std::io::Cursor::new(&mut png_1x1);
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    }
    app.update(|cx| {
        window
            .update(cx, |v, _, cx| {
                v.state
                    .blobs
                    .insert("blob-pass2".into(), std::sync::Arc::new(png_1x1.clone()));
                v.edit_page(cx, |page| {
                    let sid = page.ensure_surface_block(20)?;
                    page.add_block(
                        "img-pass2",
                        BlockSpec::Image {
                            source_id: "blob-pass2".into(),
                            caption: String::new(),
                            width: 40.0,
                            height: 40.0,
                            xywh: Some("[20,20,40,40]".into()),
                        },
                        Some(&sid),
                        None,
                        21,
                    )?;
                    page.set_block_prop(
                        "frame-outer",
                        "prop:childElementIds",
                        SessionValue::Map(vec![
                            ("group-1".into(), SessionValue::Any(Any::True)),
                            ("img-pass2".into(), SessionValue::Any(Any::True)),
                        ]),
                        22,
                    )?;
                    Ok(())
                })
                .unwrap();
            })
            .unwrap();
    });
    let pass2_slot: Rc<RefCell<Option<Result<Option<(Vec<u8>, u32, u32)>, CaptureError>>>> =
        Rc::new(RefCell::new(None));
    let pass2_bg = pass2_slot.clone();
    app.update(|cx| {
        let editor = window.entity(cx).unwrap();
        let task = cx
            .update_window(window.into(), |_, window, cx| {
                PlaygroundView::rasterize_edgeless_elements_with_exclusions(
                    &editor,
                    &["frame-outer".into()],
                    512,
                    0,
                    Some([255, 255, 255, 255]),
                    flavour_excl.clone(),
                    window,
                    cx,
                )
            })
            .unwrap();
        editor.update(cx, |v, cx| {
            v.edit_page(cx, |page| {
                insert_surface_card(
                    page,
                    "",
                    "card-late",
                    "[60,60,120,120]",
                    "a9",
                    1.0,
                    &[(
                        "prop:colorTag",
                        SessionValue::Any(Any::String("red".into())),
                    )],
                    25,
                );
                page.set_block_prop(
                    "frame-outer",
                    "prop:childElementIds",
                    SessionValue::Map(vec![
                        ("group-1".into(), SessionValue::Any(Any::True)),
                        ("img-pass2".into(), SessionValue::Any(Any::True)),
                        ("card-late".into(), SessionValue::Any(Any::True)),
                    ]),
                    26,
                )?;
                Ok(())
            })
            .unwrap();
        });
        cx.foreground_executor()
            .spawn(async move {
                *pass2_bg.borrow_mut() = Some(task.await);
            })
            .detach();
    });
    platform.run_until_parked();
    let (pass2_png, p2w, p2h) = pass2_slot
        .borrow_mut()
        .take()
        .expect("pass2 task resolved")
        .expect("pass2 raster ok")
        .expect("pass2 png");
    let (_, _, pass2_reds) = count_color_pixels(&pass2_png, is_red);
    assert_eq!(pass2_reds, 0);
    assert_eq!((p2w, p2h), (400, 260));
}
