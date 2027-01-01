//! Adversarial regression suite for the domain-neutral Edgeless `SurfaceCardRenderer` slot.

use std::{cell::Cell, rc::Rc};

use blocksuite_editor::edgeless::{
    DragItemInitial, EdgelessGesture, HandleKind, PreparedSurfaceCard, SpatialItemInfo,
    SurfaceCardAction, SurfaceCardPrepareContext, SurfaceCardRegistrationErrorKind,
    SurfaceCardRegistry, SurfaceCardRenderer, SurfaceCardResizeInput, SurfaceCardResizeOutput,
    WorldRect, anchor_clamped_rect, hovered_frame_for_drag, spatial_blocks_with,
};
use blocksuite_playground_doc::schema::json_to_session_value;
use ui::{BoxShadow, Hsla, MouseButton, MouseUpEvent, point, px};
use y_octo::{Any, SessionValue};

use super::{
    SpatialItemKind, commands::max_spatial_index_with,
    edgeless_toolbar_tests::start_edgeless_toolbar_view, min_spatial_index_with,
};

pub(super) const CUSTOM_FLAVOUR: &str = "custom:surface-card";

pub(super) struct TestCardRenderer {
    rotatable: bool,
    prepare_calls: Rc<Cell<usize>>,
    paint_calls: Rc<Cell<usize>>,
    constrain: Option<Rc<dyn Fn(SurfaceCardResizeInput<'_>) -> Option<SurfaceCardResizeOutput>>>,
    revision: Rc<Cell<u64>>,
}

impl TestCardRenderer {
    pub(super) fn new() -> Self {
        Self {
            rotatable: false,
            prepare_calls: Rc::new(Cell::new(0)),
            paint_calls: Rc::new(Cell::new(0)),
            constrain: None,
            revision: Rc::new(Cell::new(1)),
        }
    }
}

impl SurfaceCardRenderer for TestCardRenderer {
    fn revision(&self) -> u64 {
        self.revision.get()
    }

    fn rotatable(&self) -> bool {
        self.rotatable
    }

    fn constrain_resize(
        &self,
        input: SurfaceCardResizeInput<'_>,
    ) -> Option<SurfaceCardResizeOutput> {
        self.constrain.as_ref().and_then(|f| f(input))
    }

    fn toolbar_actions(
        &self,
        _block: &blocksuite_playground_doc::read::BlockNode,
        readonly: bool,
    ) -> Vec<SurfaceCardAction> {
        let (id, label) = if readonly {
            ("inspect", "Inspect")
        } else {
            ("open-card", "Open")
        };
        vec![SurfaceCardAction {
            id: id.into(),
            label: label.into(),
            icon: None,
        }]
    }

    fn double_click_action(
        &self,
        _block: &blocksuite_playground_doc::read::BlockNode,
        readonly: bool,
    ) -> Option<String> {
        Some(if readonly { "inspect" } else { "open-card" }.into())
    }

    fn prepare(
        &self,
        _ctx: &SurfaceCardPrepareContext<'_>,
        _window: &ui::Window,
    ) -> PreparedSurfaceCard {
        self.prepare_calls.set(self.prepare_calls.get() + 1);
        let paint_calls = Rc::clone(&self.paint_calls);
        PreparedSurfaceCard {
            corner_radius: px(8.0),
            shadows: vec![BoxShadow {
                color: Hsla::black(),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(12.0),
                spread_radius: px(2.0),
                inset: false,
            }],
            background: Some(Hsla::white()),
            border: Some((px(1.0), Hsla::black())),
            paint: Rc::new(move |bounds, window, _cx| {
                paint_calls.set(paint_calls.get() + 1);
                window.paint_quad(ui::fill(bounds, Hsla::white()));
            }),
        }
    }
}

pub(super) fn add_custom_card(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    id: &str,
    parent: &str,
    xywh: &str,
    index: &str,
    scale: Option<f64>,
    now_ms: u64,
) {
    let mut props = vec![
        (
            "prop:xywh".into(),
            SessionValue::Any(Any::String(xywh.into())),
        ),
        (
            "prop:index".into(),
            SessionValue::Any(Any::String(index.into())),
        ),
        (
            "prop:label".into(),
            json_to_session_value(&serde_json::json!("v1")),
        ),
    ];
    if let Some(s) = scale {
        props.push((
            "prop:scale".into(),
            SessionValue::Any(Any::Float64(s.into())),
        ));
    }
    page.add_raw_block(id, CUSTOM_FLAVOUR, 1, props, Some(parent), None, now_ms)
        .unwrap();
}

pub(super) fn surface_id_of(v: &crate::PlaygroundView) -> String {
    v.snapshot
        .as_ref()
        .unwrap()
        .root
        .as_ref()
        .unwrap()
        .children
        .iter()
        .find(|c| c.flavour == "affine:surface")
        .unwrap()
        .id
        .clone()
}

fn drag_card_initial(id: &str, rect: WorldRect) -> DragItemInitial {
    DragItemInitial {
        id: id.into(),
        kind: SpatialItemKind::SurfaceCard,
        surface_id: None,
        rect,
        rotate_deg: 0.0,
        scale: 1.0,
        flavour: Some(CUSTOM_FLAVOUR.into()),
        connector_source: None,
        connector_target: None,
        connector_label_xywh: None,
    }
}

#[test]
fn surface_card_registry_rejects_builtins_and_duplicates_and_enforces_parent_isolation() {
    let mut reg = SurfaceCardRegistry::new();
    let reg_err = |r: &mut SurfaceCardRegistry, f: &str| {
        r.register(f, Rc::new(TestCardRenderer::new()))
            .unwrap_err()
            .reason
    };
    assert_eq!(
        reg_err(&mut reg, ""),
        SurfaceCardRegistrationErrorKind::EmptyFlavour
    );
    assert_eq!(
        reg_err(&mut reg, "affine:note"),
        SurfaceCardRegistrationErrorKind::BuiltInFlavour
    );
    assert!(
        reg.register(CUSTOM_FLAVOUR, Rc::new(TestCardRenderer::new()))
            .is_ok()
    );
    assert_eq!(
        reg_err(&mut reg, CUSTOM_FLAVOUR),
        SurfaceCardRegistrationErrorKind::DuplicateFlavour
    );

    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let reg = Rc::new(reg);
    let (card_id, bad_page_child, bad_note_child, bad_zero_w) = (
        "card-ok",
        "card-under-page",
        "card-under-note",
        "card-zero-w",
    );
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_surface_cards(Rc::clone(&reg), cx);
            let snap = v.snapshot.clone().unwrap();
            let root = snap.root.as_ref().unwrap();
            let page_id = root.id.clone();
            let surf_id = surface_id_of(v);
            let note_id = root
                .children
                .iter()
                .find(|c| c.flavour == "affine:note")
                .unwrap()
                .id
                .clone();
            v.page_mut()
                .unwrap()
                .structural_edit(200, |p| {
                    for (id, parent, xywh, idx, scale) in [
                        (
                            card_id,
                            surf_id.as_str(),
                            "[100,120,300,200]",
                            "aZ",
                            Some(1.0),
                        ),
                        (
                            bad_page_child,
                            page_id.as_str(),
                            "[500,120,300,200]",
                            "b01",
                            None,
                        ),
                        (
                            bad_note_child,
                            note_id.as_str(),
                            "[600,120,300,200]",
                            "b02",
                            None,
                        ),
                        (bad_zero_w, surf_id.as_str(), "[0,0,0,100]", "b03", None),
                    ] {
                        add_custom_card(p, id, parent, xywh, idx, scale, 200);
                    }
                    Ok(())
                })
                .unwrap();
            v.refresh_document();
            cx.notify();
        })
        .unwrap();
    });
    hw.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let snap = v.snapshot.as_ref().unwrap();
            let root = snap.root.as_ref().unwrap();
            let ids: Vec<&str> = spatial_blocks_with(root, &reg)
                .into_iter()
                .map(|n| n.id.as_str())
                .collect();
            assert!(ids.contains(&card_id) && !ids.contains(&bad_page_child));
            assert!(!ids.contains(&bad_note_child) && !ids.contains(&bad_zero_w));
            let bounds = v.edgeless.scene_world_bounds(snap);
            assert!(
                bounds.x <= 100.0
                    && bounds.right() >= 400.0
                    && bounds.y <= 120.0
                    && bounds.bottom() >= 320.0,
                "scene_world_bounds must include registered surface card: {bounds:?}"
            );
            assert_eq!(max_spatial_index_with(snap, &reg).as_deref(), Some("aZ"));
            assert!(min_spatial_index_with(snap, &reg).is_some());
            let item = v.edgeless.authoring.painted_item(card_id).expect("painted");
            assert_eq!(item.kind, SpatialItemKind::SurfaceCard);
            assert_eq!(item.rect, WorldRect::new(100.0, 120.0, 300.0, 200.0));
            assert!(v.edgeless.authoring.painted_item(bad_page_child).is_none());
            assert!(v.edgeless.authoring.painted_item(bad_note_child).is_none());
            assert!(v.edgeless.authoring.painted_item(bad_zero_w).is_none());
        })
        .unwrap();
    });
}

#[test]
fn surface_card_cache_eviction_and_invalidation_and_reset_canvas() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let renderer = Rc::new(TestCardRenderer::new());
    let prepare_calls = Rc::clone(&renderer.prepare_calls);
    let mut reg = SurfaceCardRegistry::new();
    reg.register(CUSTOM_FLAVOUR, renderer).unwrap();
    let reg = Rc::new(reg);

    let cache_len = |platform: &ui::HeadlessPlatform,
                     app: &ui::ApplicationHandle,
                     win: ui::WindowHandle<crate::PlaygroundView>,
                     hw: &ui::HeadlessWindow| {
        hw.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |v, _, _| v.edgeless.surface_card_cache_len())
                .unwrap()
        })
    };
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_surface_cards(Rc::clone(&reg), cx);
            let surf_id = surface_id_of(v);
            v.page_mut()
                .unwrap()
                .structural_edit(100, |p| {
                    for i in 0..5 {
                        add_custom_card(
                            p,
                            &format!("card-{i}"),
                            &surf_id,
                            &format!("[{},0,200,150]", i * 240),
                            &format!("a{i}"),
                            Some(1.0),
                            100,
                        );
                    }
                    Ok(())
                })
                .unwrap();
            v.refresh_document();
            cx.notify();
        })
        .unwrap();
    });
    assert_eq!(cache_len(&platform, &app, win, &hw), 5);

    // Delete 3 cards -> 2 remain in cache (0 orphans), Undo -> 5, Redo -> 2.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let surf_id = surface_id_of(v);
            let page = v.page_mut().unwrap();
            page.stop_capturing().unwrap();
            page.structural_edit(1000, |p| {
                for i in 0..3 {
                    p.delete_block_subtree(&surf_id, &format!("card-{i}"), 1000)?;
                }
                Ok(())
            })
            .unwrap();
            v.refresh_document();
            cx.notify();
        })
        .unwrap();
    });
    assert_eq!(cache_len(&platform, &app, win, &hw), 2);

    let run_op = |op: fn(&mut crate::PlaygroundView, &mut ui::Context<crate::PlaygroundView>)| {
        app.update(|cx| {
            win.update(cx, |v, _, cx| op(v, cx)).unwrap();
        });
    };
    run_op(|v, cx| {
        v.page_mut().unwrap().undo().unwrap();
        v.refresh_document();
        cx.notify();
    });
    assert_eq!(cache_len(&platform, &app, win, &hw), 5);
    run_op(|v, cx| {
        v.page_mut().unwrap().redo().unwrap();
        v.refresh_document();
        cx.notify();
    });
    assert_eq!(cache_len(&platform, &app, win, &hw), 2);

    // Custom prop mutation invalidates cache via hash_block_sig + doc_rev.
    let before_prepares = prepare_calls.get();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.page_mut()
                .unwrap()
                .set_block_prop(
                    "card-3",
                    "prop:label",
                    json_to_session_value(&serde_json::json!("v2")),
                    2000,
                )
                .unwrap();
            v.refresh_document();
            cx.notify();
        })
        .unwrap();
    });
    hw.request_frame();
    platform.run_until_parked();
    assert!(prepare_calls.get() > before_prepares);

    // Locale change invalidates both spatial scene cache and surface card cache.
    let before_locale = prepare_calls.get();
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_locale(ui_i18n::Locale::ZhHans, cx);
        })
        .unwrap();
    });
    hw.request_frame();
    platform.run_until_parked();
    assert!(prepare_calls.get() > before_locale);

    // reset_document_canvas inherits surface_cards.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.reset_document_canvas();
            cx.notify();
        })
        .unwrap();
    });
    assert_eq!(cache_len(&platform, &app, win, &hw), 2);

    // Clearing registry immediately evicts cached cards on next frame.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_surface_cards(Rc::new(SurfaceCardRegistry::new()), cx);
        })
        .unwrap();
    });
    assert_eq!(cache_len(&platform, &app, win, &hw), 0);
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            assert!(v.edgeless.authoring.painted_item("card-3").is_none());
        })
        .unwrap();
    });
}

#[test]
fn surface_card_resize_anchor_math_and_atomic_scale_undo_and_frame_membership() {
    // Exact 0.0px opposite-anchor math across 0/30/90/180 deg.
    let initial = WorldRect::new(10.0, 20.0, 300.0, 320.0);
    for (handle, exp_x, exp_y) in [
        (HandleKind::N, -65.0_f32, -110.0_f32),
        (HandleKind::W, -140.0_f32, -45.0_f32),
        (HandleKind::NW, -140.0_f32, -110.0_f32),
    ] {
        let r = anchor_clamped_rect(initial, handle, 450.0, 450.0, 0.0);
        assert!((r.x - exp_x).abs() < 1e-3 && (r.y - exp_y).abs() < 1e-3);
        assert!((r.w - 450.0).abs() < 1e-3 && (r.h - 450.0).abs() < 1e-3);
    }
    let rot = |px: f32, py: f32, cx: f32, cy: f32, deg: f32| {
        let (s, c) = deg.to_radians().sin_cos();
        let (dx, dy) = (px - cx, py - cy);
        (cx + dx * c - dy * s, cy + dx * s + dy * c)
    };
    for angle in [0.0_f32, 30.0, 90.0, 180.0] {
        let r = anchor_clamped_rect(initial, HandleKind::NW, 450.0, 450.0, angle);
        let (cx0, cy0) = initial.center();
        let (cx1, cy1) = r.center();
        let se0 = rot(
            initial.x + initial.w,
            initial.y + initial.h,
            cx0,
            cy0,
            angle,
        );
        let se1 = rot(r.x + r.w, r.y + r.h, cx1, cy1, angle);
        assert!((se0.0 - se1.0).abs() < 1e-3 && (se0.1 - se1.1).abs() < 1e-3);
        assert!((r.w - 450.0).abs() < 1e-3 && (r.h - 450.0).abs() < 1e-3);
    }
    let frame_rect = WorldRect::new(0.0, 0.0, 500.0, 500.0);
    let painted = vec![SpatialItemInfo {
        id: "frame-1".into(),
        kind: SpatialItemKind::Frame,
        shape_type: None,
        surface_id: None,
        rect: frame_rect,
        rotate_deg: 0.0,
        index: "a0".into(),
        scale: 1.0,
        stroke_width: 0.0,
        polyline: Vec::new(),
        frame_children: Vec::new(),
        group_children: Vec::new(),
        parent_group_id: None,
        title_pill_rect: None,
        locked: false,
        in_mindmap: false,
        is_mindmap_container: false,
    }];
    let drag = EdgelessGesture::DragSelection {
        start_world: (100.0, 100.0),
        current_world: (150.0, 150.0),
        initial: vec![drag_card_initial("card-r", initial)],
        shift: false,
        alt_clone: false,
        pending_dblclick: None,
    };
    assert_eq!(
        hovered_frame_for_drag(&painted, Some(&drag)).as_deref(),
        Some("frame-1")
    );
    assert!(!SpatialItemKind::SurfaceCard.locks_ratio_on_handle(HandleKind::SE));

    // Full resize commit with constrain_resize changing scale -> atomic 1-step Undo/Redo.
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    let mut renderer = TestCardRenderer::new();
    renderer.constrain = Some(Rc::new(|input| {
        if input.shift {
            let s = (input.proposed_rect.w / input.initial_rect.w).clamp(0.5, 2.0)
                * input.initial_scale;
            Some(SurfaceCardResizeOutput {
                width: 450.0,
                height: 450.0,
                scale: s,
            })
        } else {
            None
        }
    }));
    let mut reg = SurfaceCardRegistry::new();
    reg.register(CUSTOM_FLAVOUR, Rc::new(renderer)).unwrap();
    let reg = Rc::new(reg);

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.set_surface_cards(Rc::clone(&reg), cx);
            let surf_id = surface_id_of(v);
            let page = v.page_mut().unwrap();
            page.stop_capturing().unwrap();
            page.structural_edit(100, |p| {
                add_custom_card(
                    p,
                    "card-r",
                    &surf_id,
                    "[10,20,300,320]",
                    "c0",
                    Some(1.0),
                    100,
                );
                Ok(())
            })
            .unwrap();
            page.stop_capturing().unwrap();
            v.refresh_document();
            cx.notify();
        })
        .unwrap();
    });
    hw.request_frame();
    platform.run_until_parked();

    // Default rotatable == false.
    app.update(|cx| {
        win.update(cx, |v, _, _| {
            let item = v
                .edgeless
                .authoring
                .painted_item("card-r")
                .expect("painted");
            assert!(!v.edgeless.authoring.can_rotate(item));
        })
        .unwrap();
    });
    // set_surface_cards cancels active SurfaceCard ResizeSelection gesture.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let b = WorldRect::new(10.0, 20.0, 300.0, 320.0);
            v.edgeless.authoring.gesture = Some(EdgelessGesture::ResizeSelection {
                handle: HandleKind::NW,
                start_world: (10.0, 20.0),
                current_world: (0.0, 0.0),
                initial_box: b,
                initial: vec![drag_card_initial("card-r", b)],
                shift: false,
                rotate_deg: 0.0,
            });
            v.set_surface_cards(Rc::new(SurfaceCardRegistry::new()), cx);
            assert!(v.edgeless.authoring.gesture.is_none());
            v.set_surface_cards(Rc::clone(&reg), cx);
        })
        .unwrap();
    });

    // Shift-resize from NW corner -> constrained to 450x450 @ 1.5x, anchored at (-140, -110).
    app.update(|cx| {
        win.update(cx, |v, window, cx| {
            v.edgeless.authoring.selection.clear();
            v.edgeless.authoring.selection.insert("card-r".into());
            let initial_box = WorldRect::new(10.0, 20.0, 300.0, 320.0);
            v.edgeless.authoring.gesture = Some(EdgelessGesture::ResizeSelection {
                handle: HandleKind::NW,
                start_world: (10.0, 20.0),
                current_world: (-140.0, -140.0),
                initial_box,
                initial: vec![drag_card_initial("card-r", initial_box)],
                shift: true,
                rotate_deg: 0.0,
            });
            let live = v.edgeless.authoring.live_overrides();
            let ov = live.get("card-r").expect("live override");
            assert!((ov.rect.x - (-140.0)).abs() < 1e-2 && (ov.rect.y - (-110.0)).abs() < 1e-2);
            assert!((ov.rect.w - 450.0).abs() < 1e-2 && (ov.rect.h - 450.0).abs() < 1e-2);
            assert!((ov.scale.unwrap() - 1.5).abs() < 1e-2);

            let up = MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(0.0), px(0.0)),
                modifiers: Default::default(),
                click_count: 1,
            };
            v.on_edgeless_left_up(&up, window, cx);
        })
        .unwrap();
    });

    // Verify committed prop:xywh + prop:scale, then 1-step Undo restores BOTH, 1-step Redo restores BOTH.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let check = |v: &crate::PlaygroundView, exp_xywh: &str, exp_scale: f64| {
                let n = v.snapshot.as_ref().unwrap().block("card-r").unwrap();
                assert_eq!(
                    n.props.get("prop:xywh").unwrap().as_str().unwrap(),
                    exp_xywh
                );
                assert!(
                    (n.props.get("prop:scale").unwrap().as_f64().unwrap() - exp_scale).abs() < 1e-3
                );
            };
            check(v, "[-140,-110,450,450]", 1.5);
            v.page_mut().unwrap().undo().unwrap();
            v.refresh_document();
            cx.notify();
            check(v, "[10,20,300,320]", 1.0);
            v.page_mut().unwrap().redo().unwrap();
            v.refresh_document();
            cx.notify();
            check(v, "[-140,-110,450,450]", 1.5);
        })
        .unwrap();
    });
}
