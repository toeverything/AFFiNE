//! Deterministic CRDT tests for `SurfaceText` `SetFontSize` `xywh` recalculation
//! (`has_max_width = false` auto-sizing and `has_max_width = true` wrapping) plus 1-step Undo.

use blocksuite_playground_doc::{read::SurfaceElementKind, schema::SurfaceElementSpec};

use super::{
    EdgelessElementAction, edgeless_toolbar_tests::start_edgeless_toolbar_view,
    find_surface_element,
};

#[test]
fn surface_text_set_font_size_resizes_xywh_and_undoes_atomically() {
    let (_platform, app, win, hw) = start_edgeless_toolbar_view();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let commit = v
                .page_mut()
                .unwrap()
                .structural_edit(80, |page| {
                    page.add_surface_element(
                        "surf",
                        "st-auto",
                        "c0",
                        SurfaceElementSpec::Text {
                            seed: 41,
                            text: "Heading".into(),
                            xywh: "[100,100,72,24]".into(),
                        },
                        80,
                    )?;
                    page.add_surface_element(
                        "surf",
                        "st-wrap",
                        "c1",
                        SurfaceElementSpec::Text {
                            seed: 42,
                            text: "Heading wraps across lines".into(),
                            xywh: "[100,240,140,48]".into(),
                        },
                        80,
                    )?;
                    page.set_surface_element_field(
                        "surf",
                        "st-wrap",
                        "hasMaxWidth",
                        y_octo::SessionValue::Any(y_octo::Any::True),
                        80,
                    )?;
                    Ok(())
                })
                .unwrap()
                .unwrap();
            v.did_edgeless_doc_commit(commit, cx);
        })
    })
    .unwrap();
    hw.request_frame();

    // 1. `has_max_width = false`: 16px -> 64px grows both w and h while keeping (x, y) fixed.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["st-auto".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(64.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "st-auto").unwrap();
            let SurfaceElementKind::Text(t) = &el.kind else {
                panic!("expected text");
            };
            assert!((t.font_size - 64.0).abs() < 0.01);
            assert!((t.xywh[0] - 100.0).abs() < 0.01 && (t.xywh[1] - 100.0).abs() < 0.01);
            assert!(
                t.xywh[2] > 200.0 && t.xywh[2] < 400.0 && t.xywh[3] >= 64.0 && t.xywh[3] < 120.0,
                "auto-width SurfaceText xywh must tightly fit 64px Heading, got {:?}",
                t.xywh
            );
        })
    })
    .unwrap();

    // Single Undo restores both fontSize (16px) and xywh ([100,100,72,24]).
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            if let Some(commit) = v.page_mut().unwrap().undo().unwrap() {
                v.did_edgeless_doc_commit(commit, cx);
            }
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "st-auto").unwrap();
            let SurfaceElementKind::Text(t) = &el.kind else {
                panic!("expected text");
            };
            assert!((t.font_size - 16.0).abs() < 0.01);
            assert_eq!(t.xywh, [100.0, 100.0, 72.0, 24.0]);
        })
    })
    .unwrap();

    // 2. `has_max_width = true`: 16px -> 64px preserves w=140 and grows wrapped h; 1 Undo restores both.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless_set_selection(["st-wrap".into()], cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(64.0), cx);
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "st-wrap").unwrap();
            let SurfaceElementKind::Text(t) = &el.kind else {
                panic!("expected text");
            };
            assert!((t.font_size - 64.0).abs() < 0.01);
            assert!((t.xywh[2] - 140.0).abs() < 0.01, "max-width must stay 140");
            assert!(
                t.xywh[3] > 180.0,
                "wrapped 64px height must grow substantially, got {:?}",
                t.xywh
            );
        })
    })
    .unwrap();

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            if let Some(commit) = v.page_mut().unwrap().undo().unwrap() {
                v.did_edgeless_doc_commit(commit, cx);
            }
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let (_, el) = find_surface_element(v.snapshot.as_ref().unwrap(), "st-wrap").unwrap();
            let SurfaceElementKind::Text(t) = &el.kind else {
                panic!("expected text");
            };
            assert!((t.font_size - 16.0).abs() < 0.01);
            assert_eq!(t.xywh, [100.0, 240.0, 140.0, 48.0]);
        })
    })
    .unwrap();
}
