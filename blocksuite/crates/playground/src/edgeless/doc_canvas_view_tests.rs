//! The canvas card view of documents: the view switches of a document card set it, and a
//! document dropped on empty canvas or picked in the link picker gets a card of it.

use std::{cell::RefCell, rc::Rc};

use blocksuite_editor::edgeless::{EdgelessLinkPickerHost, LinkPickerRow};
use blocksuite_playground_doc::{read::BlockContent, schema::BlockSpec};
use ui::{point, px};
use y_octo::{Any, SessionValue};

use crate::{PlaygroundView, directory::EditorDocMode};

use super::{
    DocCanvasView, EdgelessElementAction, edgeless_toolbar_tests::start_edgeless_toolbar_view,
    parse_xywh,
};

/// Flavour, `prop:style`, frame, and `prop:scale` of block `id`.
fn card(v: &PlaygroundView, id: &str) -> (&'static str, Option<String>, [f32; 4], Option<f64>) {
    let snap = v.page_snapshot().unwrap();
    let node = snap.block(id).unwrap();
    let flavour = match node.content {
        BlockContent::EmbedLinkedDoc { .. } => "linked",
        BlockContent::EmbedSyncedDoc { .. } => "synced",
        _ => "other",
    };
    let r = parse_xywh(node.props["prop:xywh"].as_str().unwrap()).unwrap();
    (
        flavour,
        node.props
            .get("prop:style")
            .and_then(|s| s.as_str())
            .map(str::to_owned),
        [r.x, r.y, r.w, r.h],
        node.props.get("prop:scale").and_then(|s| s.as_f64()),
    )
}

fn selected(v: &PlaygroundView) -> String {
    let selection = &v.edgeless.authoring.selection;
    assert_eq!(selection.len(), 1);
    selection.iter().next().unwrap().clone()
}

#[test]
fn doc_card_view_switches_write_js_frames_and_set_the_canvas_card_view() {
    for scale in [1.0, 2.0] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        let reported = Rc::new(RefCell::new(Vec::new()));
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let sink = reported.clone();
                v.set_on_doc_canvas_view_change(Some(Box::new(move |view, _| {
                    sink.borrow_mut().push(view)
                })));
                assert_eq!(v.doc_canvas_view(), DocCanvasView::Synced);
                v.edit_page(cx, |page| {
                    page.add_block(
                        "synced",
                        BlockSpec::EmbedSyncedDoc {
                            page_id: "grove".into(),
                            caption: String::new(),
                        },
                        Some("surf"),
                        None,
                        300,
                    )?;
                    page.set_block_xywh(
                        "synced",
                        [100.0, 440.0, 800.0 * scale, 792.0 * scale],
                        300,
                    )?;
                    page.set_block_prop(
                        "synced",
                        "prop:scale",
                        SessionValue::Any(Any::Float64(scale.into())),
                        300,
                    )
                })
                .unwrap();
                v.edgeless_set_selection(["synced".into()], cx);
            })
        })
        .unwrap();
        hw.request_frame();

        // `Card view` of a synced card: BlockSuite `convertToCard` (364 × 390 `vertical`).
        let linked = app
            .update(|cx| {
                win.update(cx, |v, _, cx| {
                    v.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
                    let id = selected(v);
                    assert_eq!(
                        card(v, &id),
                        (
                            "linked",
                            Some("vertical".into()),
                            [100.0, 440.0, 364.0, 390.0],
                            None
                        ),
                        "scale {scale}"
                    );
                    assert_eq!(v.doc_canvas_view(), DocCanvasView::Linked);
                    id
                })
            })
            .unwrap();
        hw.request_frame();

        // `Embed view` of a linked card: BlockSuite `convertToEmbed` (800 × 792 `syncedDoc`).
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                v.apply_edgeless_element_action(EdgelessElementAction::MediaToggleView, cx);
                let id = selected(v);
                assert_ne!(id, linked);
                assert_eq!(
                    card(v, &id),
                    (
                        "synced",
                        Some("syncedDoc".into()),
                        [100.0, 440.0, 800.0, 792.0],
                        Some(1.0)
                    ),
                    "scale {scale}"
                );
                assert_eq!(v.doc_canvas_view(), DocCanvasView::Synced);
            })
        })
        .unwrap();
        assert_eq!(
            *reported.borrow(),
            [DocCanvasView::Linked, DocCanvasView::Synced]
        );
    }
}

#[test]
fn documents_dropped_or_picked_on_the_canvas_get_a_card_of_the_canvas_card_view() {
    // (view, flavour, style, width, height) from `DNDAPIExtension.fromEntity` and
    // `insertEmbedCard`.
    for (view, flavour, style, w, h) in [
        (None, "synced", "syncedDoc", 800.0, 792.0),
        (
            Some(DocCanvasView::Linked),
            "linked",
            "vertical",
            364.0,
            390.0,
        ),
        (
            Some(DocCanvasView::Synced),
            "synced",
            "syncedDoc",
            800.0,
            792.0,
        ),
    ] {
        let (_, app, win, hw) = start_edgeless_toolbar_view();
        let reported = Rc::new(RefCell::new(Vec::new()));
        let target = app
            .update(|cx| {
                win.update(cx, |v, _, cx| {
                    let sink = reported.clone();
                    v.set_on_doc_canvas_view_change(Some(Box::new(move |view, _| {
                        sink.borrow_mut().push(view)
                    })));
                    if let Some(view) = view {
                        v.set_doc_canvas_view(view);
                    }
                    v.set_edgeless_camera(6000.0, 6000.0, 1.0, cx);
                    v.create_linked_doc("Roadmap", EditorDocMode::Page, None)
                        .unwrap()
                        .id
                        .as_str()
                        .to_owned()
                })
            })
            .unwrap();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, window, cx| {
                assert!(v.drop_external_doc(&target, point(px(640.0), px(420.0)), window, cx));
                let (kind, card_style, [_, _, cw, ch], _) = card(v, &selected(v));
                assert_eq!(
                    (kind, card_style.as_deref(), cw, ch),
                    (flavour, Some(style), w, h),
                    "drop with {view:?}"
                );

                v.edgeless_open_link_picker_with_window(window, cx);
                v.edgeless_link_picker_input(window, cx, |q| q.replace(None, "Roadmap"));
                let row = v
                    .edgeless
                    .authoring
                    .link_picker
                    .as_ref()
                    .unwrap()
                    .rows()
                    .iter()
                    .position(|row| matches!(row, LinkPickerRow::Doc { id, .. } if *id == target))
                    .unwrap();
                v.edgeless_link_picker_choose(row, window, cx);
                let (kind, card_style, [_, _, cw, ch], _) = card(v, &selected(v));
                assert_eq!(
                    (kind, card_style.as_deref(), cw, ch),
                    (flavour, Some(style), w, h),
                    "link picker with {view:?}"
                );
            })
        })
        .unwrap();
        assert!(reported.borrow().is_empty(), "only a view switch reports");
    }
}
