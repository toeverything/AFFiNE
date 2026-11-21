//! Integration tests for E2 deliverables:
//! - C-E3-1: Multi-level `TreeDropTarget` (+24px stepped indent), shared `Tab` nesting predicate,
//!   collapsed parent auto-expand on drop, and drag-handle click and format toolbar.
//! - C-E3-2: Pure local-view-state `Paragraph`/`Quote` collapse (zero CRDT `prop:collapsed` writes,
//!   cleared on document switch, 24px gutter slot released when childless).
//! - C-E4-2 & C-E1-1: Logical bottom-left Edgeless zoom bar `[FitIcon] [−] [100%] [+]` and
//!   `170ms ease-out` Fit camera transition (instant when `reduce_motion` is enabled).
//! - Edgeless floating `Element Toolbar` MVP-1 (colors, stroke style/width, rough style, font size)
//!   with single-step Undo.

use std::time::Duration;

use blocksuite_playground_doc::{
    read::{BlockContent, ShapeStyle, StrokeStyle, SurfaceElementKind},
    schema::{BlockSpec, ListType, ParagraphType, SurfaceElementSpec},
    session::PageDocSession,
};
use ui::{AppContext, HeadlessPlatform, point, px};

use crate::{
    DocState, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
    edgeless::{CAMERA_TRANSITION_MS, EdgelessElementAction, ElementColorSlot},
    overlays::{BlockMenuAction, FormatMoreAction, OverlayEvent, find_parent},
};

fn build_e2_page_state() -> DocState {
    let mut state = DocState::new("e2-test", 42).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "E2 Test", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "E2 Test".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "n1",
        BlockSpec::Note { xywh: None },
        Some("root"),
        Some(0),
        1,
    )
    .unwrap();
    page.add_block(
        "p1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Parent paragraph".into(),
        },
        Some("n1"),
        Some(0),
        2,
    )
    .unwrap();
    page.add_block(
        "p1_child",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Child under p1".into(),
        },
        Some("p1"),
        Some(0),
        3,
    )
    .unwrap();
    page.add_block(
        "q1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Quote,
            text: "Quote with child".into(),
        },
        Some("n1"),
        Some(1),
        4,
    )
    .unwrap();
    page.add_block(
        "q1_child",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Child under quote".into(),
        },
        Some("q1"),
        Some(0),
        5,
    )
    .unwrap();
    page.add_block(
        "p_leaf",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Childless paragraph".into(),
        },
        Some("n1"),
        Some(2),
        6,
    )
    .unwrap();
    page.add_block(
        "t1",
        BlockSpec::List {
            list_type: ListType::Toggle,
            text: "Collapsed toggle".into(),
            checked: false,
            order: None,
        },
        Some("n1"),
        Some(3),
        7,
    )
    .unwrap();
    page.set_block_prop(
        "t1",
        "prop:collapsed",
        y_octo::SessionValue::Any(y_octo::Any::True),
        7,
    )
    .unwrap();
    page.add_block(
        "t1_child",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Hidden toggle child".into(),
        },
        Some("t1"),
        Some(0),
        8,
    )
    .unwrap();
    page.add_block(
        "p_drag",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Draggable paragraph".into(),
        },
        Some("n1"),
        Some(4),
        9,
    )
    .unwrap();
    page.stop_capturing().unwrap();
    state
}

fn open_view(
    state: DocState,
    mode: PlaygroundMode,
) -> (
    std::rc::Rc<HeadlessPlatform>,
    ui::ApplicationHandle,
    ui::WindowHandle<PlaygroundView>,
    ui::HeadlessWindow,
) {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
        crate::register_bundled_fonts(cx).unwrap();
    });
    let win = app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |_, cx| {
            let mut opts = PlaygroundOptions::default();
            opts.mode = mode;
            opts.theme = PlaygroundTheme::Light;
            cx.new(|cx| {
                let mut v = PlaygroundView::with_options(opts, cx);
                v.set_document(state, cx);
                v
            })
        })
        .unwrap()
    });
    let hw = platform.windows().into_iter().next().unwrap();
    hw.request_frame();
    (platform, app, win, hw)
}

#[test]
fn e2_tree_drop_target_indents_outdents_and_expands_collapsed_toggle_on_drop() {
    let (_platform, app, win, hw) = open_view(build_e2_page_state(), PlaygroundMode::Page);

    // 1. Drag `p_drag` onto the gap below `t1` with +24px horizontal indent -> nests into `t1`
    // and auto-expands `t1` only on drop (not during hover!).
    let t1_rect = app
        .update(|cx| {
            win.update(cx, |v, _, _| {
                v.flow_layout().unwrap().block("t1").unwrap().rect()
            })
        })
        .unwrap();
    let col_x = crate::block_flow::page_geometry(1280.0).column_x;
    let target_screen_x = col_x + 32.0; // > 24px -> depth 1 (inside t1)
    let target_screen_y = crate::TOPBAR_HEIGHT + t1_rect.bottom() + 2.0;

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.dispatch_overlay(OverlayEvent::DragStart("p_drag".into()), w, cx);
            v.dispatch_overlay(
                OverlayEvent::PointerMoved {
                    x: target_screen_x,
                    y: target_screen_y,
                    pressed: true,
                },
                w,
                cx,
            );
            // Hovering must NOT expand `t1` prematurely (zero hover jitter).
            let snap = v.page_snapshot().unwrap();
            assert!(matches!(
                snap.block("t1").unwrap().content,
                BlockContent::List {
                    collapsed: true,
                    ..
                }
            ));
            let slot = v
                .overlays()
                .tree_drop_target()
                .expect("drop slot must resolve");
            assert_eq!(slot.parent_id, "t1");
            assert_eq!(slot.depth, 1);
            assert!((slot.indicator_world_x - crate::block_flow::CHILD_INDENT).abs() < 0.5);
        })
    })
    .unwrap();
    hw.request_frame();

    // Release -> reparents `p_drag` under `t1` and expands `t1` in ONE undo step.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.dispatch_overlay(OverlayEvent::PointerUp, w, cx);
            let snap = v.page_snapshot().unwrap();
            let root = snap.root.as_ref().unwrap();
            let (parent, _) = find_parent(root, "p_drag").unwrap();
            assert_eq!(parent.id, "t1");
            assert!(matches!(
                snap.block("t1").unwrap().content,
                BlockContent::List {
                    collapsed: false,
                    ..
                }
            ));
            // Single undo restores both parent and collapsed state.
            let _ = v.page_mut().unwrap().undo();
            v.refresh_document();
            let snap2 = v.page_snapshot().unwrap();
            let (parent2, _) = find_parent(snap2.root.as_ref().unwrap(), "p_drag").unwrap();
            assert_eq!(parent2.id, "n1");
            assert!(matches!(
                snap2.block("t1").unwrap().content,
                BlockContent::List {
                    collapsed: true,
                    ..
                }
            ));
        })
    })
    .unwrap();
}

#[test]
fn e2_drag_handle_selects_block_for_undoable_format_toolbar_actions() {
    let (_platform, app, win, hw) = open_view(build_e2_page_state(), PlaygroundMode::Page);

    // A click selects the block without moving it.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            v.dispatch_overlay(
                OverlayEvent::DragHandlePress {
                    block_id: "p_leaf".into(),
                    anchor: (240.0, 260.0),
                },
                w,
                cx,
            );
            v.dispatch_overlay(OverlayEvent::PointerUp, w, cx);
            assert_eq!(v.editor.block_selection, ["p_leaf"]);
        })
    })
    .unwrap();
    hw.request_frame();

    // Duplicate creates a sibling right after `p_leaf`, undone in 1 step.
    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let before_count = v
                .page_snapshot()
                .unwrap()
                .block("n1")
                .unwrap()
                .children
                .len();
            v.dispatch_overlay(OverlayEvent::FormatMore(FormatMoreAction::Duplicate), w, cx);
            let after_count = v
                .page_snapshot()
                .unwrap()
                .block("n1")
                .unwrap()
                .children
                .len();
            assert_eq!(after_count, before_count + 1);
            let _ = v.page_mut().unwrap().undo();
            v.refresh_document();
            assert_eq!(
                v.page_snapshot()
                    .unwrap()
                    .block("n1")
                    .unwrap()
                    .children
                    .len(),
                before_count
            );

            // Delete removes `p_leaf`, undone in 1 step.
            v.dispatch_overlay(OverlayEvent::FormatMore(FormatMoreAction::Delete), w, cx);
            assert!(v.page_snapshot().unwrap().block("p_leaf").is_none());
            let _ = v.page_mut().unwrap().undo();
            v.refresh_document();
            assert!(v.page_snapshot().unwrap().block("p_leaf").is_some());
        })
    })
    .unwrap();
}

#[test]
fn e2_paragraph_and_quote_collapse_is_pure_local_state_with_zero_crdt_writes() {
    let (_platform, app, win, hw) = open_view(build_e2_page_state(), PlaygroundMode::Page);

    app.update(|cx| {
        win.update(cx, |v, w, cx| {
            let layout = v.flow_layout().unwrap();
            assert!(layout.block("p1").unwrap().has_gutter_chevron);
            assert!(layout.block("q1").unwrap().has_gutter_chevron);
            // Childless paragraph releases its 24px gutter slot.
            assert!(!layout.block("p_leaf").unwrap().has_gutter_chevron);

            let rev_before = v.doc_rev;
            v.dispatch_overlay(OverlayEvent::ToggleCollapsed("p1".into()), w, cx);
            v.dispatch_overlay(OverlayEvent::ToggleCollapsed("q1".into()), w, cx);
            // Zero CRDT mutation!
            assert_eq!(v.doc_rev, rev_before);
            assert!(v.flow.local_collapsed.contains("p1"));
            assert!(v.flow.local_collapsed.contains("q1"));
            let snap = v.page_snapshot().unwrap();
            assert!(matches!(
                snap.block("p1").unwrap().content,
                BlockContent::Paragraph {
                    collapsed: false,
                    ..
                }
            ));
            assert!(matches!(
                snap.block("q1").unwrap().content,
                BlockContent::Paragraph {
                    collapsed: false,
                    ..
                }
            ));
        })
    })
    .unwrap();
    hw.request_frame();

    // Children of `p1` and `q1` are hidden in layout, and switching documents clears local state.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            let layout = v.flow_layout().unwrap();
            assert!(layout.block("p1_child").is_none());
            assert!(layout.block("q1_child").is_none());

            v.set_document(build_e2_page_state(), cx);
            assert!(v.flow.local_collapsed.is_empty());
        })
    })
    .unwrap();
}

#[test]
fn e2_edgeless_zoom_bar_bottom_left_fit_motion_and_element_toolbar_undo() {
    let mut state = DocState::new("e2-edgeless", 99).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "E2 Edgeless", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "E2 Edgeless".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    let surface_id = page.ensure_surface_block(1).unwrap();
    page.add_surface_element(
        &surface_id,
        "s1",
        "a0",
        SurfaceElementSpec::Shape {
            shape_type: "rect".into(),
            xywh: PageDocSession::format_xywh([200.0, 200.0, 180.0, 100.0]),
            seed: 17,
            filled: true,
            text: Some("Box".into()),
        },
        2,
    )
    .unwrap();
    page.stop_capturing().unwrap();

    let (platform, app, win, hw) = open_view(state, PlaygroundMode::Edgeless);

    // 1. Zoom bar is at logical bottom-left in LTR, ordered [FitIcon] [-] [100%] [+].
    let snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    let zoom_bar = snap.elements["chrome.edgeless_zoom"].bounds;
    assert!(
        zoom_bar.x < 40.0,
        "zoom bar should sit at bottom-left, got x={}",
        zoom_bar.x
    );
    let fit_x = snap.elements["chrome.edgeless_zoom.fit"].bounds.x;
    let out_x = snap.elements["chrome.edgeless_zoom.out"].bounds.x;
    let reset_x = snap.elements["chrome.edgeless_zoom.reset"].bounds.x;
    let in_x = snap.elements["chrome.edgeless_zoom.in"].bounds.x;
    assert!(fit_x < out_x && out_x < reset_x && reset_x < in_x);

    // 2. Fit button animates smoothly over 170ms on scheduler clock.
    app.update(|cx| win.update(cx, |v, _, cx| v.set_edgeless_zoom(2.5, cx)))
        .unwrap();
    hw.request_frame();
    let fit_b = app
        .update(|cx| {
            win.update(cx, |_, w, _| {
                w.frame_snapshot().elements["chrome.edgeless_zoom.fit"].bounds
            })
        })
        .unwrap();
    hw.simulate_click(point(
        px(fit_b.x + fit_b.width * 0.5),
        px(fit_b.y + fit_b.height * 0.5),
    ));
    platform.run_until_parked();
    platform.advance_clock(Duration::from_millis((CAMERA_TRANSITION_MS * 0.5) as u64));
    hw.request_frame();
    let mid_zoom = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera().zoom))
        .unwrap();
    assert!(mid_zoom < 2.5 && mid_zoom > 1.0);
    platform.advance_clock(Duration::from_millis(CAMERA_TRANSITION_MS as u64));
    hw.request_frame();
    let end_zoom = app
        .update(|cx| win.update(cx, |v, _, _| v.edgeless_camera().zoom))
        .unwrap();
    assert!((end_zoom - 1.0).abs() < 0.05);

    // 3. Selecting shape `s1` mounts `chrome.edgeless_element_toolbar` and actions undo in 1 step.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.edgeless.authoring.selection.clear();
            v.edgeless.authoring.selection.insert("s1".into());
            cx.notify();
        })
    })
    .unwrap();
    hw.request_frame();
    let sel_snap = app
        .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
        .unwrap();
    assert!(
        sel_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar")
    );
    assert!(
        sel_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.fill")
    );
    assert!(
        !sel_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.stroke_style")
    );
    assert!(
        sel_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.rough_style")
    );
    assert!(
        sel_snap
            .elements
            .contains_key("chrome.edgeless_element_toolbar.font_size")
    );

    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Fill),
                cx,
            );
        })
    })
    .unwrap();
    hw.request_frame();
    app.update(|cx| {
        win.update(cx, |v, w, _| {
            assert_eq!(
                v.edgeless_element_color_picker(),
                Some(ElementColorSlot::Fill)
            );
            let frame = w.frame_snapshot();
            assert!(
                frame
                    .elements
                    .contains_key("chrome.edgeless_element_toolbar.sub.style_dash")
            );
            for slot in ["fill", "stroke"] {
                let prefix = format!("chrome.edgeless_element_toolbar.color.{slot}.");
                assert!(frame.elements.keys().any(|id| id.starts_with(&prefix)));
            }
        })
    })
    .unwrap();

    // Style changes and undo use the same Shape selection.
    app.update(|cx| {
        win.update(cx, |v, _, cx| {
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetFillColor("--affine-palette-shape-blue".into()),
                cx,
            );
            assert_eq!(v.edgeless_element_color_picker(), None);
            v.apply_edgeless_element_action(
                EdgelessElementAction::SetStrokeStyle(StrokeStyle::Dash),
                cx,
            );
            v.apply_edgeless_element_action(EdgelessElementAction::ToggleRoughStyle, cx);
            v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(24.0), cx);

            let read_shape = |v: &PlaygroundView| {
                let snap = v.page_snapshot().unwrap();
                for node in snap.root.as_ref().unwrap().walk() {
                    if let BlockContent::Surface { elements, .. } = &node.content {
                        if let Some(el) = elements.iter().find(|e| e.id == "s1") {
                            if let SurfaceElementKind::Shape(s) = &el.kind {
                                return s.clone();
                            }
                        }
                    }
                }
                panic!("shape s1 missing");
            };
            let s = read_shape(v);
            assert_eq!(s.stroke_style, StrokeStyle::Dash);
            assert_eq!(s.shape_style, ShapeStyle::Scribbled);
            assert!((s.font_size - 24.0).abs() < 1e-3);

            // Single undo reverts font_size only.
            let _ = v.page_mut().unwrap().undo();
            v.refresh_document();
            let s_undo = read_shape(v);
            assert!((s_undo.font_size - 20.0).abs() < 1e-3);
            assert_eq!(s_undo.shape_style, ShapeStyle::Scribbled);

            // P0-1: unified color resolver handles bare `--affine-palette-*` identically to `var(...)`.
            let expected_blue = PlaygroundTheme::Light
                .css_color("--affine-palette-shape-blue")
                .expect("bare palette token must resolve");
            assert_eq!(
                PlaygroundTheme::Light.css_color("var(--affine-palette-shape-blue)"),
                Some(expected_blue)
            );
            let summary = crate::edgeless::summarize_element_toolbar(
                &v.page_snapshot().unwrap(),
                &v.edgeless.authoring,
                PlaygroundTheme::Light,
                &PlaygroundTheme::Light.palette(),
                |id| v.can_download_blob(id),
            )
            .expect("summary");
            assert_eq!(summary.fill_color, expected_blue);

            // P1: switching selection immediately invalidates stale color picker.
            v.apply_edgeless_element_action(
                EdgelessElementAction::ToggleColorPicker(ElementColorSlot::Stroke),
                cx,
            );
            assert_eq!(
                v.edgeless_element_color_picker(),
                Some(ElementColorSlot::Stroke)
            );
            v.edgeless_set_selection(["other".to_string()], cx);
            assert_eq!(v.edgeless_element_color_picker(), None);
        })
    })
    .unwrap();
}

#[test]
fn heading_collapse_split_and_numbered_list_renumber() {
    let mut state = DocState::new("heading-collapse-renumber", 7).unwrap();
    state
        .workspace
        .create_page(HOME_PAGE_ID, "CollapseRenumber", 1)
        .unwrap();
    let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
    page.add_block(
        "root",
        BlockSpec::Page {
            title: "CollapseRenumber".into(),
        },
        None,
        None,
        1,
    )
    .unwrap();
    page.add_block(
        "n1",
        BlockSpec::Note { xywh: None },
        Some("root"),
        Some(0),
        1,
    )
    .unwrap();
    // Locally collapsed paragraph with a child.
    page.add_block(
        "p_parent",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Parent".into(),
        },
        Some("n1"),
        Some(0),
        2,
    )
    .unwrap();
    page.add_block(
        "p_child",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Child".into(),
        },
        Some("p_parent"),
        Some(0),
        3,
    )
    .unwrap();
    // P0-3: collapsed heading with hidden body.
    page.add_block(
        "h1",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::H1,
            text: "Section".into(),
        },
        Some("n1"),
        Some(1),
        4,
    )
    .unwrap();
    page.set_block_prop(
        "h1",
        "prop:collapsed",
        y_octo::SessionValue::Any(y_octo::Any::True),
        4,
    )
    .unwrap();
    page.add_block(
        "h1_body",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Hidden body".into(),
        },
        Some("n1"),
        Some(2),
        5,
    )
    .unwrap();
    // P0-4: numbered list run + non-list separator block.
    for (idx, (id, txt)) in [("l1", "One"), ("l2", "Two"), ("l3", "Three")]
        .into_iter()
        .enumerate()
    {
        page.add_block(
            id,
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: txt.into(),
                checked: false,
                order: Some((idx + 1) as i32),
            },
            Some("n1"),
            Some(3 + idx as u64),
            6 + idx as u64,
        )
        .unwrap();
    }
    page.add_block(
        "sep",
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Separator".into(),
        },
        Some("n1"),
        Some(6),
        10,
    )
    .unwrap();

    // Only childless/collapsed lists accept direct `in` drops; paragraphs and headings hold
    // children via `Tab` indentation (`can_hold_children`), not direct `in` drops.
    let snap = page.read_page_snapshot().unwrap();
    assert!(!super::can_accept_nested_child(snap.block("h1").unwrap()));
    assert!(!super::can_accept_nested_child(
        snap.block("p_parent").unwrap()
    ));
    assert!(super::can_hold_children(snap.block("p_parent").unwrap()));

    // P0-2: split on locally collapsed paragraph inserts sibling after, NOT into (p_parent, 0).
    page.split_text_block_with_collapsed(
        "p_parent",
        "p_after",
        6,
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        },
        true,
        11,
    )
    .unwrap();
    let snap = page.read_page_snapshot().unwrap();
    let (after_parent, _) = find_parent(snap.root.as_ref().unwrap(), "p_after").unwrap();
    assert_eq!(after_parent.id, "n1");
    assert_eq!(snap.block("p_parent").unwrap().children.len(), 1);

    // P0-4: moving a non-list block into the middle of [l1, l2, l3] renumbers [l2, l3] to [1, 2];
    // moving it back out merges [l1, l2, l3] back to [1, 2, 3]; moving l3 up renumbers cleanly.
    let orders = |p: &mut PageDocSession| -> Vec<Option<i64>> {
        let s = p.read_page_snapshot().unwrap();
        ["l1", "l2", "l3"]
            .into_iter()
            .map(|id| match &s.block(id).unwrap().content {
                BlockContent::List { order, .. } => *order,
                _ => None,
            })
            .collect()
    };
    let n1_children = |p: &mut PageDocSession| -> Vec<String> {
        p.read_page_snapshot()
            .unwrap()
            .block("n1")
            .unwrap()
            .children
            .iter()
            .map(|c| c.id.clone())
            .collect()
    };
    let l2_idx = n1_children(page).iter().position(|id| id == "l2").unwrap() as u64;
    page.reparent_block("sep", "n1", "n1", l2_idx, 12).unwrap();
    assert_eq!(orders(page), vec![Some(1), Some(1), Some(2)]);

    let end_idx = (n1_children(page).len() - 1) as u64;
    page.reparent_block("sep", "n1", "n1", end_idx, 13).unwrap();
    assert_eq!(orders(page), vec![Some(1), Some(2), Some(3)]);

    let l1_idx = n1_children(page).iter().position(|id| id == "l1").unwrap() as u64;
    page.reparent_block("l3", "n1", "n1", l1_idx, 14).unwrap();
    assert_eq!(orders(page), vec![Some(2), Some(3), Some(1)]);
}

#[cfg(test)]
mod block_actions_and_edgeless_toolbar_tests {
    use blocksuite_playground_doc::{
        read::{BlockContent, ColorValue, SurfaceElementKind},
        schema::{BlockSpec, ConnectorEndpointSpec, ListType, ParagraphType, SurfaceElementSpec},
    };
    use ui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px};

    use super::{
        BlockMenuAction, DocState, EdgelessElementAction, HOME_PAGE_ID, OverlayEvent,
        PlaygroundMode, PlaygroundTheme, build_e2_page_state, open_view,
    };

    fn real_click(
        platform: &std::rc::Rc<ui::HeadlessPlatform>,
        hw: &ui::HeadlessWindow,
        x: f32,
        y: f32,
    ) {
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            pressed_button: None,
            modifiers: Default::default(),
        }));
        platform.run_until_parked();
        hw.request_frame();
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }));
        platform.run_until_parked();
        hw.request_frame();
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: point(px(x), px(y)),
            modifiers: Default::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
        hw.request_frame();
    }

    #[test]
    fn real_pointer_turn_into_submenu_click_and_second_handle_click_toggle() {
        let (platform, app, win, hw) = open_view(build_e2_page_state(), PlaygroundMode::Page);
        hw.request_frame();

        // Hover `p_leaf` to reveal its drag handle, then read its screen-space bounds.
        let p_leaf_y = app
            .update(|cx| {
                win.read_with(cx, |v, _| {
                    let b = v.flow_layout().unwrap().block("p_leaf").unwrap().rect();
                    crate::TOPBAR_HEIGHT + b.y + 8.0
                })
            })
            .unwrap();
        hw.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(300.0), px(p_leaf_y)),
            pressed_button: None,
            modifiers: Default::default(),
        }));
        platform.run_until_parked();
        hw.request_frame();

        let snap0 = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        let handle_b = snap0.elements["overlay.drag_handle"].bounds;
        let hx = handle_b.x + handle_b.width * 0.5;
        let hy = handle_b.y + handle_b.height * 0.5;

        real_click(&platform, &hw, hx, hy);
        app.update(|cx| {
            win.update(cx, |v, w, _| {
                assert_eq!(v.editor.block_selection, ["p_leaf"]);
                assert!(
                    w.frame_snapshot()
                        .elements
                        .contains_key("overlay.format_toolbar")
                );
            })
        })
        .unwrap();

        real_click(&platform, &hw, hx, hy);
        assert!(
            app.update(|cx| win.read_with(cx, |v, _| v.editor.block_selection.is_empty()))
                .unwrap()
        );

        // Re-open menu, click `Turn into`, then click `Heading 1` across frames (`MouseDown` -> frame -> `MouseUp`).
        real_click(&platform, &hw, hx, hy);
        let snap_menu = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        let ti_b = snap_menu.elements["overlay.format_toolbar.turn_into"].bounds;
        real_click(&platform, &hw, ti_b.x + 24.0, ti_b.y + ti_b.height * 0.5);

        let snap_sub = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        let h1_b = snap_sub.elements["overlay.format_toolbar.turn_into.h1"].bounds;
        real_click(&platform, &hw, h1_b.x + 24.0, h1_b.y + h1_b.height * 0.5);

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let snap = v.page_snapshot().unwrap();
                let block = snap.block("n1").unwrap().children[2].clone();
                assert!(
                    matches!(
                        block.content,
                        BlockContent::Paragraph {
                            kind: ParagraphType::H1,
                            ..
                        }
                    ),
                    "real MouseDown->frame->MouseUp on Turn into Heading 1 must convert p_leaf"
                );

                // Read-only mode suppresses drag handle and ignores DragHandlePress.
                let selection_before = v.editor.block_selection.clone();
                v.set_page_readonly(true, cx);
                v.dispatch_overlay(
                    OverlayEvent::DragHandlePress {
                        block_id: block.id.clone(),
                        anchor: (hx, hy),
                    },
                    w,
                    cx,
                );
                v.dispatch_overlay(OverlayEvent::PointerUp, w, cx);
                assert_eq!(v.editor.block_selection, selection_before);
            })
        })
        .unwrap();
        hw.request_frame();
        let ro_snap = app
            .update(|cx| win.update(cx, |_, w, _| w.frame_snapshot().clone()))
            .unwrap();
        assert!(
            !ro_snap.elements.contains_key("overlay.drag_handle"),
            "page_readonly must suppress drag handle element"
        );

        // Collapsed heading `Turn into` converts ONLY the heading itself, keeping hidden section
        // body paragraphs as `ParagraphType::Text` instead of expanding `resolve_multi_drag_ids`.
        let mut collapsed_state = DocState::new("turn-into-collapsed-h1", 10).unwrap();
        collapsed_state
            .workspace
            .create_page(HOME_PAGE_ID, "CollapsedTurnInto", 1)
            .unwrap();
        {
            let page = collapsed_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "CollapsedTurnInto".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n1",
                BlockSpec::Note { xywh: None },
                Some("root"),
                Some(0),
                1,
            )
            .unwrap();
            page.add_block(
                "sec_h1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H1,
                    text: "Collapsed Section".into(),
                },
                Some("n1"),
                Some(0),
                2,
            )
            .unwrap();
            page.set_block_prop(
                "sec_h1",
                "prop:collapsed",
                y_octo::SessionValue::Any(y_octo::Any::True),
                2,
            )
            .unwrap();
            page.add_block(
                "sec_body",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Hidden body paragraph".into(),
                },
                Some("n1"),
                Some(1),
                3,
            )
            .unwrap();
            page.add_block(
                "next_h1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H1,
                    text: "Next Section".into(),
                },
                Some("n1"),
                Some(2),
                4,
            )
            .unwrap();
        }
        let (_p2, app2, win2, hw2) = open_view(collapsed_state, PlaygroundMode::Page);
        hw2.request_frame();
        app2.update(|cx| {
            win2.update(cx, |v, w, cx| {
                v.set_block_selection(vec!["sec_h1".into()], false, w, cx);
                v.dispatch_overlay(
                    OverlayEvent::FormatTurnInto(crate::overlays::SlashCommand::Paragraph(
                        ParagraphType::H2,
                    )),
                    w,
                    cx,
                );
                let snap = v.page_snapshot().unwrap();
                let kinds: Vec<ParagraphType> = snap
                    .block("n1")
                    .unwrap()
                    .children
                    .iter()
                    .map(|c| match &c.content {
                        BlockContent::Paragraph { kind, .. } => *kind,
                        other => panic!("expected Paragraph, got {other:?}"),
                    })
                    .collect();
                assert_eq!(
                    kinds,
                    vec![ParagraphType::H2, ParagraphType::Text, ParagraphType::H1],
                    "Turn into on collapsed H1 must not convert hidden body paragraphs"
                );
            })
        })
        .unwrap();
    }

    #[test]
    fn duplicate_numbered_list_and_database_subtree_with_remapped_cells() {
        let (_platform, app, win, hw) =
            open_view(crate::seed_showcase_doc().unwrap(), PlaygroundMode::Page);
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                // 1. Duplicate `showcase-database` via the block action handler: duplicate must preserve child rows
                //    AND remap `prop:cells` keys to the duplicated row IDs.
                let orig_snap = v.page_snapshot().unwrap();
                let orig_db = orig_snap.block("showcase-database").expect("showcase db");
                let orig_row_ids: Vec<String> =
                    orig_db.children.iter().map(|r| r.id.clone()).collect();
                assert!(!orig_row_ids.is_empty());

                v.execute_block_menu_action("showcase-database", BlockMenuAction::Duplicate, w, cx)
                    .unwrap();

                let after_snap = v.page_snapshot().unwrap();
                let note = after_snap.block("showcase-note").unwrap();
                let orig_slot = note
                    .children
                    .iter()
                    .position(|c| c.id == "showcase-database")
                    .unwrap();
                let dup_db = &note.children[orig_slot + 1];
                assert_eq!(dup_db.flavour, "affine:database");
                assert_eq!(dup_db.children.len(), orig_row_ids.len());
                for dup_row in &dup_db.children {
                    assert!(!orig_row_ids.contains(&dup_row.id));
                }
                if let BlockContent::Database(db) = &dup_db.content {
                    assert!(!db.cells.is_empty(), "duplicated database must retain cell values");
                    for (cell_row_id, _) in db.cells.keys() {
                        assert!(
                            dup_db.children.iter().any(|r| &r.id == cell_row_id),
                            "duplicated database prop:cells key {cell_row_id} must map to a duplicated row ID"
                        );
                    }
                } else {
                    panic!("expected BlockContent::Database");
                }
            })
        })
        .unwrap();

        // 1b. Database whose legitimate row block ID is `"value"` preserves all sibling rows'
        //     cells (`Budget = 18000`, `Status`, `Tags`) when duplicated via BlockMenuAction::Duplicate.
        let mut val_db_state = DocState::new("dup-db-row-value", 10).unwrap();
        val_db_state
            .workspace
            .create_page(HOME_PAGE_ID, "DupValueRow", 1)
            .unwrap();
        {
            use blocksuite_playground_doc::schema::{
                DatabaseCellSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec,
            };
            use std::collections::BTreeMap;

            let page = val_db_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "DupValueRow".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n1",
                BlockSpec::Note { xywh: None },
                Some("root"),
                Some(0),
                1,
            )
            .unwrap();
            page.add_block(
                "db-val",
                BlockSpec::Database(DatabaseSpec {
                    title: "Budget DB".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "col-budget".into(),
                            column_type: "number".into(),
                            name: "Budget".into(),
                            data: serde_json::json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "col-status".into(),
                            column_type: "select".into(),
                            name: "Status".into(),
                            data: serde_json::json!({}),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: serde_json::json!({"columns": []}),
                    }],
                    cells: BTreeMap::from([
                        (
                            "value".into(),
                            BTreeMap::from([(
                                "col-budget".into(),
                                DatabaseCellSpec::Integer(12000),
                            )]),
                        ),
                        (
                            "row-2".into(),
                            BTreeMap::from([
                                ("col-budget".into(), DatabaseCellSpec::Integer(18000)),
                                ("col-status".into(), DatabaseCellSpec::Text("Done".into())),
                            ]),
                        ),
                    ]),
                }),
                Some("n1"),
                Some(0),
                2,
            )
            .unwrap();
            page.add_block(
                "value",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Row named value".into(),
                },
                Some("db-val"),
                Some(0),
                3,
            )
            .unwrap();
            page.add_block(
                "row-2",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Second row".into(),
                },
                Some("db-val"),
                Some(1),
                4,
            )
            .unwrap();
        }
        let (_pv, appv, winv, hwv) = open_view(val_db_state, PlaygroundMode::Page);
        hwv.request_frame();
        appv.update(|cx| {
            winv.update(cx, |v, w, cx| {
                v.execute_block_menu_action("db-val", BlockMenuAction::Duplicate, w, cx)
                    .unwrap();
                let snap = v.page_snapshot().unwrap();
                let dup_db = &snap.block("n1").unwrap().children[1];
                assert_eq!(dup_db.children.len(), 2);
                let dup_r1 = &dup_db.children[0].id;
                let dup_r2 = &dup_db.children[1].id;
                let BlockContent::Database(db) = &dup_db.content else {
                    panic!("expected Database");
                };
                assert_eq!(
                    db.cells
                        .get(&(dup_r1.clone(), "col-budget".into()))
                        .and_then(|c| c.as_i64()),
                    Some(12000)
                );
                assert_eq!(
                    db.cells
                        .get(&(dup_r2.clone(), "col-budget".into()))
                        .and_then(|c| c.as_i64()),
                    Some(18000)
                );
                assert_eq!(
                    db.cells.get(&(dup_r2.clone(), "col-status".into())),
                    Some(&blocksuite_playground_doc::read::DatabaseCellValue::Text(
                        "Done".into()
                    ))
                );
            })
        })
        .unwrap();

        // 2. Duplicate numbered list items `[1, 2, 3]` -> `[1, 2, 3, 4]` and duplicating last -> `[1, 2, 3, 4, 5]`.
        let mut list_state = DocState::new("dup-num", 9).unwrap();
        list_state
            .workspace
            .create_page(HOME_PAGE_ID, "DupNum", 1)
            .unwrap();
        {
            let page = list_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "DupNum".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n1",
                BlockSpec::Note { xywh: None },
                Some("root"),
                Some(0),
                1,
            )
            .unwrap();
            for (i, (id, txt)) in [("l1", "One"), ("l2", "Two"), ("l3", "Three")]
                .into_iter()
                .enumerate()
            {
                page.add_block(
                    id,
                    BlockSpec::List {
                        list_type: ListType::Numbered,
                        text: txt.into(),
                        checked: false,
                        order: Some((i + 1) as i32),
                    },
                    Some("n1"),
                    Some(i as u64),
                    2 + i as u64,
                )
                .unwrap();
            }
        }
        let (_p2, app2, win2, hw2) = open_view(list_state, PlaygroundMode::Page);
        hw2.request_frame();
        app2.update(|cx| {
            win2.update(cx, |v, w, cx| {
                v.execute_block_menu_action("l2", BlockMenuAction::Duplicate, w, cx)
                    .unwrap();
                let orders_1: Vec<Option<i64>> = v
                    .page_snapshot()
                    .unwrap()
                    .block("n1")
                    .unwrap()
                    .children
                    .iter()
                    .map(|c| match &c.content {
                        BlockContent::List { order, .. } => *order,
                        _ => None,
                    })
                    .collect();
                assert_eq!(orders_1, vec![Some(1), Some(2), Some(3), Some(4)]);

                let last_id = v
                    .page_snapshot()
                    .unwrap()
                    .block("n1")
                    .unwrap()
                    .children
                    .last()
                    .unwrap()
                    .id
                    .clone();
                v.execute_block_menu_action(&last_id, BlockMenuAction::Duplicate, w, cx)
                    .unwrap();
                let orders_2: Vec<Option<i64>> = v
                    .page_snapshot()
                    .unwrap()
                    .block("n1")
                    .unwrap()
                    .children
                    .iter()
                    .map(|c| match &c.content {
                        BlockContent::List { order, .. } => *order,
                        _ => None,
                    })
                    .collect();
                assert_eq!(orders_2, vec![Some(1), Some(2), Some(3), Some(4), Some(5)]);

                // Multi-block selection `["l1", "l2"]`: clicking the drag handle on `"l1"` preserves
                // the multi-block selection and `Duplicate` inserts after `"l2"` (`One, Two, One, Two, ...`).
                v.set_block_selection(vec!["l1".into(), "l2".into()], false, w, cx);
                v.select_from_drag_handle("l1".into(), w, cx);
                assert_eq!(v.editor.block_selection, vec!["l1", "l2"]);
                v.execute_block_menu_action("l1", BlockMenuAction::Duplicate, w, cx)
                    .unwrap();
                let texts: Vec<String> = v
                    .page_snapshot()
                    .unwrap()
                    .block("n1")
                    .unwrap()
                    .children
                    .iter()
                    .map(|c| match &c.content {
                        BlockContent::List { text, .. } => text.plain.clone(),
                        _ => String::new(),
                    })
                    .collect();
                assert_eq!(&texts[..4], &["One", "Two", "One", "Two"]);
            })
        })
        .unwrap();

        // 3. Callout child hover resolves to the child paragraph inside the body, while the
        //    page left gutter still resolves to the parent Callout so both handles are reachable.
        let mut cal_state = DocState::new("callout-hover", 9).unwrap();
        cal_state
            .workspace
            .create_page(HOME_PAGE_ID, "CalloutHover", 1)
            .unwrap();
        {
            let page = cal_state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "CalloutHover".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "n1",
                BlockSpec::Note { xywh: None },
                Some("root"),
                Some(0),
                1,
            )
            .unwrap();
            page.add_block(
                "cal1",
                BlockSpec::Callout {
                    icon: "\u{1F4A1}".into(),
                    background_color: Some("blue".into()),
                },
                Some("n1"),
                Some(0),
                2,
            )
            .unwrap();
            page.add_block(
                "cal1-p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Nested callout item".into(),
                },
                Some("cal1"),
                Some(0),
                3,
            )
            .unwrap();
        }
        let (_p3, app3, win3, hw3) = open_view(cal_state, PlaygroundMode::Page);
        hw3.request_frame();
        app3.update(|cx| {
            win3.update(cx, |v, w, cx| {
                let geom = crate::page_geometry(f32::from(w.viewport_size().width));
                let child_rect = v.flow_layout().unwrap().block("cal1-p1").unwrap().rect();
                let y = crate::TOPBAR_HEIGHT + child_rect.y + 8.0;
                v.dispatch_overlay(
                    OverlayEvent::PointerMoved {
                        x: geom.column_x + child_rect.x + 20.0,
                        y,
                        pressed: false,
                    },
                    w,
                    cx,
                );
                assert_eq!(v.overlays().hovered_block(), Some("cal1-p1"));

                v.dispatch_overlay(
                    OverlayEvent::PointerMoved {
                        x: geom.column_x - 12.0,
                        y,
                        pressed: false,
                    },
                    w,
                    cx,
                );
                assert_eq!(v.overlays().hovered_block(), Some("cal1"));
            })
        })
        .unwrap();
    }

    #[test]
    fn connector_fontsize_preserves_label_color_and_dark_note_palette_and_brush_toolbar() {
        let mut state = DocState::new("conn-style", 11).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Conn", 1)
            .unwrap();
        {
            let page = state.workspace.ensure_page(HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Conn".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block("surf", BlockSpec::Surface, Some("root"), Some(0), 1)
                .unwrap();
            page.add_block(
                "n1",
                BlockSpec::Note {
                    xywh: Some("[40,40,320,160]".into()),
                },
                Some("root"),
                Some(1),
                2,
            )
            .unwrap();
            page.add_surface_element(
                "surf",
                "c1",
                "a0",
                SurfaceElementSpec::Connector {
                    mode: 0,
                    seed: 1,
                    source: ConnectorEndpointSpec::point(20.0, 20.0),
                    target: ConnectorEndpointSpec::point(240.0, 120.0),
                    text: Some("Edge".into()),
                    label_xywh: None,
                },
                3,
            )
            .unwrap();
            let mut label_style = y_octo::AHashMap::default();
            label_style.insert("color".into(), y_octo::Any::String("#ff0055".into()));
            label_style.insert("fontSize".into(), y_octo::Any::Float64(16.0.into()));
            label_style.insert("fontFamily".into(), y_octo::Any::String("Inter".into()));
            label_style.insert("fontWeight".into(), y_octo::Any::String("600".into()));
            label_style.insert("fontStyle".into(), y_octo::Any::String("normal".into()));
            label_style.insert("textAlign".into(), y_octo::Any::String("center".into()));
            page.set_surface_element_field(
                "surf",
                "c1",
                "labelStyle",
                y_octo::SessionValue::Any(y_octo::Any::Object(Box::new(label_style))),
                4,
            )
            .unwrap();
            page.add_surface_element(
                "surf",
                "b1",
                "a1",
                SurfaceElementSpec::Brush {
                    seed: 2,
                    points: vec![vec![10.0, 10.0, 0.5], vec![80.0, 40.0, 0.5]],
                    xywh: "[10,10,70,30]".into(),
                },
                5,
            )
            .unwrap();
            page.add_block(
                "et1",
                BlockSpec::EdgelessText {
                    xywh: Some("[400,60,240,64]".into()),
                },
                Some("surf"),
                None,
                6,
            )
            .unwrap();
            page.add_block(
                "et1-p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::H4,
                    text: "Scaled EdgelessText".into(),
                },
                Some("et1"),
                Some(0),
                7,
            )
            .unwrap();
        }
        let (platform, app, win, hw) = open_view(state, PlaygroundMode::Edgeless);
        hw.request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                // 1. Connector `SetFontSize(24.0)` preserves `labelStyle.color == "#ff0055"`.
                v.edgeless_set_selection(["c1".to_string()], cx);
                v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(24.0), cx);
                let snap = v.page_snapshot().unwrap();
                let mut checked_conn = false;
                for node in snap.root.as_ref().unwrap().walk() {
                    if let BlockContent::Surface { elements, .. } = &node.content
                        && let Some(el) = elements.iter().find(|e| e.id == "c1")
                        && let SurfaceElementKind::Connector(conn) = &el.kind
                    {
                        assert!((conn.label_style.font_size - 24.0).abs() < 1e-3);
                        assert_eq!(conn.label_style.color, ColorValue::Single("#ff0055".into()));
                        assert_eq!(conn.label_style.font_weight, "600");
                        checked_conn = true;
                    }
                }
                assert!(checked_conn);

                // 2. Note `SetFillColor` writes theme-aware `--affine-v2-edgeless-note-blue`.
                v.edgeless_set_selection(["n1".to_string()], cx);
                v.apply_edgeless_element_action(
                    EdgelessElementAction::SetFillColor("--affine-palette-shape-blue".into()),
                    cx,
                );
                let note_bg =
                    v.page_snapshot().unwrap().block("n1").unwrap().props["prop:background"]
                        .as_str()
                        .unwrap()
                        .to_string();
                assert_eq!(note_bg, "--affine-v2-edgeless-note-blue");
                assert!(
                    PlaygroundTheme::Dark
                        .css_color(&note_bg)
                        .expect("dark note token")
                        .l
                        < 0.45,
                    "dark-mode Note background must stay dark for light-text contrast"
                );

                // 3. Brush element gets stroke color & stroke width toolbar controls.
                v.edgeless_set_selection(["b1".to_string()], cx);
                let brush_summary = crate::edgeless::summarize_element_toolbar(
                    &v.page_snapshot().unwrap(),
                    &v.edgeless.authoring,
                    PlaygroundTheme::Light,
                    &PlaygroundTheme::Light.palette(),
                    |id| v.can_download_blob(id),
                )
                .expect("Brush element must produce ElementToolbarSummary");
                assert!(brush_summary.has_stroke && brush_summary.has_stroke_width);
                assert!(!brush_summary.has_stroke_style);

                // 4. `affine:edgeless-text` omits font-size control (`Omit<TextStyleProps, 'fontSize'>`)
                //    and `SetFontSize` writes zero `prop:fontSize` keys into the CRDT block.
                v.edgeless_set_selection(["et1".to_string()], cx);
                let et_summary = crate::edgeless::summarize_element_toolbar(
                    &v.page_snapshot().unwrap(),
                    &v.edgeless.authoring,
                    PlaygroundTheme::Light,
                    &PlaygroundTheme::Light.palette(),
                    |id| v.can_download_blob(id),
                )
                .expect("EdgelessText summary");
                assert!(et_summary.has_stroke);
                assert!(
                    !et_summary.has_font_size,
                    "affine:edgeless-text must omit font-size control matching Web actions.ts"
                );
                v.apply_edgeless_element_action(EdgelessElementAction::SetFontSize(40.0), cx);
                let et_props = &v.page_snapshot().unwrap().block("et1").unwrap().props;
                assert!(
                    !et_props.contains_key("prop:fontSize"),
                    "SetFontSize must never write prop:fontSize onto affine:edgeless-text"
                );
            })
        })
        .unwrap();
    }
}
