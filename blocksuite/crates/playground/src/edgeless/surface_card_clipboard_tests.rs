//! Adversarial regression tests for `W23-B2` surface card clipboard & cloning:
//! - Copy / Cut (incl. partial export failure abort) / Paste (`+24,+24`) / Duplicate / Alt+Drag /
//!   mixed Frame+Shape+Note / empty-page cross-page paste / 1-step Undo-Redo / V1 replica /
//!   readonly & locked guards.
//! - Rejection of unregistered, undeclared, built-in masquerading, non-leaf, duplicate-key, and
//!   invalid-geometry clipboard payloads.

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot},
    schema::{BlockSpec, SurfaceElementSpec},
    session::{PageDocSession, PasteRoot, PastedBlockNode},
};
use serde_json::json;
use ui::{AppContext as _, ClipboardItem, Hsla, Rgba, Window, px};
use y_octo::{Any, SessionValue};

use super::{
    DragItemInitial, PreparedSurfaceCard, SpatialItemKind, SurfaceCardPrepareContext,
    SurfaceCardRegistry, SurfaceCardRenderer, max_spatial_index_with, parse_xywh,
};
use crate::{PlaygroundMode, PlaygroundOptions, PlaygroundView};

pub(super) const TEST_CARD_FLAVOUR: &str = "custom:surface-card";

struct ColorCardRenderer;

impl SurfaceCardRenderer for ColorCardRenderer {
    fn prepare(
        &self,
        ctx: &SurfaceCardPrepareContext<'_>,
        _window: &Window,
    ) -> PreparedSurfaceCard {
        let color_tag = ctx
            .block
            .props
            .get("prop:colorTag")
            .and_then(|v| v.as_str())
            .unwrap_or("red");
        let bg: Hsla = match color_tag {
            "blue" => Rgba {
                r: 0.08,
                g: 0.25,
                b: 0.92,
                a: 1.0,
            }
            .into(),
            _ => Rgba {
                r: 0.92,
                g: 0.10,
                b: 0.10,
                a: 1.0,
            }
            .into(),
        };
        PreparedSurfaceCard {
            corner_radius: px(0.0),
            shadows: Default::default(),
            background: Some(bg),
            border: None,
            paint: Rc::new(|_, _, _| {}),
        }
    }
}

pub(super) fn registry_with_color_card() -> Rc<SurfaceCardRegistry> {
    let mut reg = SurfaceCardRegistry::default();
    reg.register(TEST_CARD_FLAVOUR, Rc::new(ColorCardRenderer))
        .expect("register color card");
    Rc::new(reg)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn insert_surface_card(
    page: &mut PageDocSession,
    _surface_id: &str,
    id: &str,
    xywh: &str,
    index: &str,
    scale: f64,
    extra: &[(&str, SessionValue)],
    now_ms: u64,
) {
    let mut entries = vec![
        ("sys:id".into(), SessionValue::Any(Any::String(id.into()))),
        (
            "sys:flavour".into(),
            SessionValue::Any(Any::String(TEST_CARD_FLAVOUR.into())),
        ),
        ("sys:version".into(), SessionValue::Any(Any::Integer(1))),
        ("sys:children".into(), SessionValue::Array(Vec::new())),
        (
            "prop:xywh".into(),
            SessionValue::Any(Any::String(xywh.into())),
        ),
        (
            "prop:index".into(),
            SessionValue::Any(Any::String(index.into())),
        ),
        (
            "prop:scale".into(),
            SessionValue::Any(Any::Float64(scale.into())),
        ),
    ];
    for (k, v) in extra {
        entries.push(((*k).to_string(), v.clone()));
    }
    page.paste_edgeless_batch_with_parents(
        Vec::new(),
        None,
        vec![PasteRoot::surface(PastedBlockNode {
            id: id.to_string(),
            entries,
            children: Vec::new(),
        })],
        now_ms,
    )
    .expect("insert surface card");
}

fn surface_cards_in_snapshot(snap: &PageSnapshot) -> Vec<&BlockNode> {
    let Some(root) = snap.root.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for child in &root.children {
        if matches!(child.content, BlockContent::Surface { .. }) {
            for sub in &child.children {
                if sub.flavour == TEST_CARD_FLAVOUR {
                    out.push(sub);
                }
            }
        }
    }
    out
}

pub(super) fn open_edgeless_window(
    scale_factor: f32,
) -> (
    Rc<ui::HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
) {
    let platform = ui::HeadlessPlatform::new(960, 640, scale_factor);
    let handle_cell: Rc<RefCell<Option<ui::WindowHandle<PlaygroundView>>>> =
        Rc::new(RefCell::new(None));
    let handle_out = handle_cell.clone();
    let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
        crate::theme::register_bundled_fonts(cx).unwrap();
        let window = cx
            .open_window(
                ui::WindowOptions {
                    window_bounds: Some(ui::WindowBounds::Windowed(ui::Bounds::new(
                        ui::point(px(0.0), px(0.0)),
                        ui::size(px(960.0), px(640.0)),
                    ))),
                    ..ui::WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                mode: PlaygroundMode::Edgeless,
                                ..PlaygroundOptions::default()
                            },
                            cx,
                        );
                        view.set_surface_cards(registry_with_color_card(), cx);
                        view
                    })
                },
            )
            .unwrap();
        *handle_out.borrow_mut() = Some(window);
    });
    let window = handle_cell.borrow_mut().take().unwrap();
    (platform, app, window)
}

pub(super) fn draw_frame(app: &ui::ApplicationHandle, window: ui::WindowHandle<PlaygroundView>) {
    app.update(|cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
    });
}

#[test]
fn surface_card_copy_cut_paste_duplicate_alt_drag_mixed_frame_undo_redo_and_v1_replica() {
    let (_platform, app, window) = open_edgeless_window(1.0);
    let reg = registry_with_color_card();

    app.update(|cx| {
        window
            .update(cx, |v, _, cx| {
                v.edit_page(cx, |page| {
                    let sid = page.ensure_surface_block(1)?;
                    page.add_block(
                        "frame-1",
                        BlockSpec::Frame {
                            title: "F1".into(),
                            xywh: Some("[0,0,500,400]".into()),
                            presentation_index: Some("a0".into()),
                        },
                        Some(&sid),
                        None,
                        2,
                    )?;
                    insert_surface_card(
                        page,
                        &sid,
                        "card-1",
                        "[40,40,180,100]",
                        "a1",
                        1.25,
                        &[
                            (
                                "prop:title",
                                SessionValue::Any(Any::String("Plain Title".into())),
                            ),
                            ("prop:tag", SessionValue::Any(Any::String("alpha".into()))),
                        ],
                        3,
                    );
                    page.add_surface_element(
                        &sid,
                        "shape-1",
                        "a2",
                        SurfaceElementSpec::Shape {
                            shape_type: "rect".into(),
                            xywh: "[260,60,120,80]".into(),
                            seed: 1,
                            filled: true,
                            text: Some("S1".into()),
                        },
                        4,
                    )?;
                    page.set_block_prop(
                        "frame-1",
                        "prop:childElementIds",
                        SessionValue::Map(vec![
                            ("card-1".into(), SessionValue::Any(Any::True)),
                            ("shape-1".into(), SessionValue::Any(Any::True)),
                        ]),
                        5,
                    )?;
                    let root_id = page.read_page_snapshot()?.root.unwrap().id;
                    page.add_block(
                        "note-1",
                        BlockSpec::Note {
                            xywh: Some("[600,0,220,120]".into()),
                        },
                        Some(&root_id),
                        None,
                        6,
                    )?;
                    page.set_block_prop(
                        "note-1",
                        "prop:index",
                        SessionValue::Any(Any::String("a3".into())),
                        7,
                    )?;
                    Ok(())
                })
                .unwrap();
            })
            .unwrap();
    });
    draw_frame(&app, window);

    // 1. Copy {card-1, note-1} + Paste (+24, +24), verify parent, z-order, props, Undo/Redo, V1 replica.
    let mut copied_clip: Option<ClipboardItem> = None;
    app.update(|cx| {
        window
            .update(cx, |v, window, cx| {
                v.edgeless.authoring.selection =
                    BTreeSet::from(["card-1".to_string(), "note-1".to_string()]);
                assert!(v.edgeless_copy_selection(false, cx));
                let clip = cx.read_from_clipboard().expect("clipboard written");
                let meta: serde_json::Value =
                    serde_json::from_str(clip.metadata().expect("meta")).unwrap();
                assert_eq!(
                    meta[crate::clipboard::SNAPSHOT_MIME]["surfaceBlockIds"],
                    json!(["card-1"])
                );
                assert!(v.paste_edgeless_clipboard_item(&clip, window, cx));
                copied_clip = Some(clip);

                let snap = v.snapshot.as_ref().unwrap();
                let root = snap.root.as_ref().unwrap();
                assert!(root.children.iter().all(|c| c.flavour != TEST_CARD_FLAVOUR));
                let cards = surface_cards_in_snapshot(snap);
                assert_eq!(cards.len(), 2);
                let pasted = cards
                    .iter()
                    .find(|c| c.id != "card-1")
                    .expect("pasted card");
                assert_eq!(
                    pasted.props.get("prop:xywh").and_then(|v| v.as_str()),
                    Some("[64,64,180,100]")
                );
                assert_eq!(
                    pasted.props.get("prop:scale").and_then(|v| v.as_f64()),
                    Some(1.25)
                );
                assert_eq!(
                    pasted.props.get("prop:title").and_then(|v| v.as_str()),
                    Some("Plain Title")
                );
                assert_eq!(
                    pasted.props.get("prop:tag").and_then(|v| v.as_str()),
                    Some("alpha")
                );
                let card_idx = pasted
                    .props
                    .get("prop:index")
                    .and_then(|v| v.as_str())
                    .unwrap();
                assert!(card_idx > "a3");
                let pasted_note = root
                    .children
                    .iter()
                    .find(|c| {
                        matches!(c.content, BlockContent::Note { .. })
                            && c.props.get("prop:xywh").and_then(|v| v.as_str())
                                == Some("[624,24,220,120]")
                    })
                    .expect("pasted note");
                let note_idx = pasted_note
                    .props
                    .get("prop:index")
                    .and_then(|v| v.as_str())
                    .unwrap();
                assert!(note_idx > card_idx);

                let page_id = v.page_id.clone().unwrap();
                let page = v.state.workspace.page_mut(&page_id).unwrap();
                assert!(page.undo().unwrap().is_some());
                assert_eq!(
                    surface_cards_in_snapshot(&page.read_page_snapshot().unwrap()).len(),
                    1
                );
                assert!(page.redo().unwrap().is_some());
                assert_eq!(
                    surface_cards_in_snapshot(&page.read_page_snapshot().unwrap()).len(),
                    2
                );
                let v1 = page.encode_update_v1().unwrap();
                let mut replica = PageDocSession::new(&page_id, 999).unwrap();
                replica.apply_remote_update_v1(&v1).unwrap();
                assert_eq!(
                    surface_cards_in_snapshot(&replica.read_page_snapshot().unwrap()).len(),
                    2
                );
                assert!(page.undo().unwrap().is_some());
                v.refresh_document();
            })
            .unwrap();
    });
    draw_frame(&app, window);

    // 2. Mixed Frame + Card + Shape Alt+Drag / Duplicate remaps Frame childElementIds in 1 undo step.
    app.update(|cx| {
        window
            .update(cx, |v, _, cx| {
                let prev_max =
                    max_spatial_index_with(v.snapshot.as_deref().unwrap(), &reg).unwrap();
                let initial = vec![DragItemInitial {
                    id: "frame-1".into(),
                    kind: SpatialItemKind::Frame,
                    surface_id: None,
                    rect: parse_xywh("[0,0,500,400]").unwrap(),
                    rotate_deg: 0.0,
                    scale: 1.0,
                    flavour: None,
                    connector_source: None,
                    connector_target: None,
                    connector_label_xywh: None,
                }];
                v.edgeless.authoring.selection = BTreeSet::from(["frame-1".to_string()]);
                assert!(v.edgeless_clone_items_by_delta(&initial, 50.0, 30.0, cx));

                let snap = v.snapshot.as_ref().unwrap();
                let cards = surface_cards_in_snapshot(snap);
                assert_eq!(cards.len(), 2);
                let cloned_card = cards.iter().find(|c| c.id != "card-1").unwrap();
                assert_eq!(
                    cloned_card.props.get("prop:xywh").and_then(|v| v.as_str()),
                    Some("[90,70,180,100]")
                );
                assert!(
                    cloned_card
                        .props
                        .get("prop:index")
                        .and_then(|v| v.as_str())
                        .unwrap()
                        > prev_max.as_str()
                );
                let surface = snap
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| matches!(c.content, BlockContent::Surface { .. }))
                    .unwrap();
                let cloned_frame = surface
                    .children
                    .iter()
                    .find(|c| {
                        matches!(c.content, BlockContent::Frame { .. })
                            && c.id != "frame-1"
                            && c.props.get("prop:xywh").and_then(|v| v.as_str())
                                == Some("[50,30,500,400]")
                    })
                    .expect("cloned frame");
                let child_map = cloned_frame
                    .props
                    .get("prop:childElementIds")
                    .and_then(|v| v.as_object())
                    .expect("cloned frame children");
                assert!(child_map.contains_key(&cloned_card.id));
                assert!(!child_map.contains_key("card-1"));

                let page_id = v.page_id.clone().unwrap();
                let page = v.state.workspace.page_mut(&page_id).unwrap();
                assert!(page.undo().unwrap().is_some());
                v.refresh_document();
                assert_eq!(
                    surface_cards_in_snapshot(v.snapshot.as_ref().unwrap()).len(),
                    1
                );
            })
            .unwrap();
    });
    draw_frame(&app, window);

    // 3. Readonly & Locked guards.
    let card_drag = vec![DragItemInitial {
        id: "card-1".into(),
        kind: SpatialItemKind::SurfaceCard,
        surface_id: None,
        rect: parse_xywh("[40,40,180,100]").unwrap(),
        rotate_deg: 0.0,
        scale: 1.25,
        flavour: Some(TEST_CARD_FLAVOUR.into()),
        connector_source: None,
        connector_target: None,
        connector_label_xywh: None,
    }];
    app.update(|cx| {
        window
            .update(cx, |v, window, cx| {
                v.set_edgeless_readonly(true, window, cx);
                v.edgeless.authoring.selection = BTreeSet::from(["card-1".to_string()]);
                assert!(v.edgeless_copy_selection(false, cx));
                assert!(v.edgeless_copy_selection(true, cx));
                assert_eq!(
                    surface_cards_in_snapshot(v.snapshot.as_ref().unwrap()).len(),
                    1
                );
                assert!(!v.paste_edgeless_clipboard_item(
                    copied_clip.as_ref().unwrap(),
                    window,
                    cx
                ));
                assert!(!v.edgeless_clone_items_by_delta(&card_drag, 24.0, 24.0, cx));
                v.set_edgeless_readonly(false, window, cx);

                v.edit_page(cx, |page| {
                    page.set_block_prop(
                        "card-1",
                        "prop:lockedBySelf",
                        SessionValue::Any(Any::True),
                        50,
                    )?;
                    Ok(())
                })
                .unwrap();
            })
            .unwrap();
    });
    draw_frame(&app, window);
    app.update(|cx| {
        window
            .update(cx, |v, _, cx| {
                v.edgeless.authoring.selection = BTreeSet::from(["card-1".to_string()]);
                assert!(v.edgeless_copy_selection(true, cx));
                assert_eq!(
                    surface_cards_in_snapshot(v.snapshot.as_ref().unwrap()).len(),
                    1
                );
                assert!(!v.edgeless_clone_items_by_delta(&card_drag, 24.0, 24.0, cx));
                v.edit_page(cx, |page| {
                    page.set_block_prop(
                        "card-1",
                        "prop:lockedBySelf",
                        SessionValue::Any(Any::False),
                        55,
                    )?;
                    Ok(())
                })
                .unwrap();
            })
            .unwrap();
    });
    draw_frame(&app, window);

    // 4. Cut partial export failure (`copy_cut.rs:328` fix) aborts without deleting surviving note.
    app.update(|cx| {
        window
            .update(cx, |v, _, cx| {
                v.edgeless.authoring.selection =
                    BTreeSet::from(["card-1".to_string(), "note-1".to_string()]);
                let surface_id = v
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|c| matches!(c.content, BlockContent::Surface { .. }))
                    .unwrap()
                    .id
                    .clone();
                let page_id = v.page_id.clone().unwrap();
                let page = v.state.workspace.page_mut(&page_id).unwrap();
                page.delete_block_subtree(&surface_id, "card-1", 60)
                    .unwrap();
                assert!(!v.edgeless_copy_selection(true, cx));
                let snap_after = v
                    .state
                    .workspace
                    .page(&page_id)
                    .unwrap()
                    .read_page_snapshot()
                    .unwrap();
                assert!(snap_after.block("note-1").is_some());
            })
            .unwrap();
    });

    // 5. Cross-page paste of solo card onto an empty page with NO `affine:surface`.
    let (_platform2, app2, window2) = open_edgeless_window(1.0);
    app2.update(|cx| {
        window2
            .update(cx, |v, window, cx| {
                let page_id = v.page_id.clone().unwrap();
                let (root_id, existing_surfaces): (String, Vec<String>) = {
                    let root = v.snapshot.as_ref().unwrap().root.as_ref().unwrap();
                    (
                        root.id.clone(),
                        root.children
                            .iter()
                            .filter(|c| matches!(c.content, BlockContent::Surface { .. }))
                            .map(|c| c.id.clone())
                            .collect(),
                    )
                };
                let page = v.state.workspace.page_mut(&page_id).unwrap();
                for sid in existing_surfaces {
                    page.delete_block_subtree(&root_id, &sid, 1).unwrap();
                }
                v.refresh_document();
                let solo_clip = ClipboardItem::new_string_with_json_metadata(
                    String::new(),
                    json!({
                        crate::clipboard::SNAPSHOT_MIME: {
                            "blocks": [{
                                "id": "solo-1",
                                "flavour": TEST_CARD_FLAVOUR,
                                "version": 1,
                                "props": {
                                    "xywh": "[10,20,200,120]",
                                    "scale": 1.0,
                                    "index": "a0",
                                    "customKey": "preserved"
                                },
                                "children": []
                            }],
                            "surfaceBlockIds": ["solo-1"]
                        }
                    }),
                );
                assert!(v.paste_edgeless_clipboard_item(&solo_clip, window, cx));
                let cards = surface_cards_in_snapshot(v.snapshot.as_ref().unwrap());
                assert_eq!(cards.len(), 1);
                assert_eq!(
                    cards[0].props.get("prop:xywh").and_then(|v| v.as_str()),
                    Some("[34,44,200,120]")
                );
                assert_eq!(
                    cards[0]
                        .props
                        .get("prop:customKey")
                        .and_then(|v| v.as_str()),
                    Some("preserved")
                );
            })
            .unwrap();
    });
}

#[test]
fn surface_card_paste_rejects_unregistered_fake_unknown_masquerade_and_duplicate_keys() {
    let (_platform, app, window) = open_edgeless_window(1.0);
    let cases: Vec<(&str, serde_json::Value)> = vec![
        (
            "unregistered flavour in surfaceBlockIds",
            json!({
                "blocks": [{
                    "id": "u1",
                    "flavour": "custom:unregistered",
                    "props": { "xywh": "[0,0,120,80]" },
                    "children": []
                }],
                "surfaceBlockIds": ["u1"]
            }),
        ),
        (
            "registered flavour missing from surfaceBlockIds",
            json!({
                "blocks": [{
                    "id": "u2",
                    "flavour": TEST_CARD_FLAVOUR,
                    "props": { "xywh": "[0,0,120,80]" },
                    "children": []
                }]
            }),
        ),
        (
            "built-in affine:note masquerading in surfaceBlockIds",
            json!({
                "blocks": [{
                    "id": "n1",
                    "flavour": "affine:note",
                    "props": { "xywh": "[0,0,200,120]" },
                    "children": []
                }],
                "surfaceBlockIds": ["n1"]
            }),
        ),
        (
            "registered card with non-empty children",
            json!({
                "blocks": [{
                    "id": "c-children",
                    "flavour": TEST_CARD_FLAVOUR,
                    "props": { "xywh": "[0,0,120,80]" },
                    "children": [{ "id": "p1", "flavour": "affine:paragraph", "props": {} }]
                }],
                "surfaceBlockIds": ["c-children"]
            }),
        ),
        (
            "duplicate xywh and prop:xywh keys",
            json!({
                "blocks": [{
                    "id": "c-dup-key",
                    "flavour": TEST_CARD_FLAVOUR,
                    "props": { "xywh": "[0,0,120,80]", "prop:xywh": "[1,1,120,80]" },
                    "children": []
                }],
                "surfaceBlockIds": ["c-dup-key"]
            }),
        ),
        (
            "sys: key smuggled inside props",
            json!({
                "blocks": [{
                    "id": "c-sys",
                    "flavour": TEST_CARD_FLAVOUR,
                    "props": { "xywh": "[0,0,120,80]", "sys:flavour": "affine:note" },
                    "children": []
                }],
                "surfaceBlockIds": ["c-sys"]
            }),
        ),
        (
            "invalid non-positive width",
            json!({
                "blocks": [{
                    "id": "c-bad-w",
                    "flavour": TEST_CARD_FLAVOUR,
                    "props": { "xywh": "[0,0,0,80]" },
                    "children": []
                }],
                "surfaceBlockIds": ["c-bad-w"]
            }),
        ),
        (
            "duplicate surfaceBlockIds entry",
            json!({
                "blocks": [{
                    "id": "c-dup-id",
                    "flavour": TEST_CARD_FLAVOUR,
                    "props": { "xywh": "[0,0,120,80]" },
                    "children": []
                }],
                "surfaceBlockIds": ["c-dup-id", "c-dup-id"]
            }),
        ),
    ];

    app.update(|cx| {
        window
            .update(cx, |v, window, cx| {
                for (name, env) in cases {
                    let clip = ClipboardItem::new_string_with_json_metadata(
                        String::new(),
                        json!({ crate::clipboard::SNAPSHOT_MIME: env }),
                    );
                    assert!(
                        !v.paste_edgeless_clipboard_item(&clip, window, cx),
                        "case `{name}` must be rejected cleanly"
                    );
                }
                assert!(surface_cards_in_snapshot(v.snapshot.as_ref().unwrap()).is_empty());
            })
            .unwrap();
    });
}
