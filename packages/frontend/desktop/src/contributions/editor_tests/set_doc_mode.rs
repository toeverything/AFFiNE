use affine_client::auth::AccountAccess;
use blocksuite_editor::edgeless::EdgelessTool;
use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};
use playground::PlaygroundMode;
use ui::{
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, WindowOptions,
    canvas, point, px,
};

use super::{frame_sync::bind_cloud_for_test, *};
use crate::split_view::DocViewMode;

struct BlankWindowView;

impl Render for BlankWindowView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div()
    }
}

struct DrawProbeView {
    handle: EditorHandle,
    same_mode_result: Rc<Cell<Option<bool>>>,
    diff_mode_result: Rc<Cell<Option<bool>>>,
}

impl Render for DrawProbeView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let handle = self.handle.clone();
        let same_mode_result = self.same_mode_result.clone();
        let diff_mode_result = self.diff_mode_result.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if ui::draw_in_progress() {
                    same_mode_result.set(Some(handle.set_doc_mode(DocMode::Page, window, cx)));
                    diff_mode_result.set(Some(handle.set_doc_mode(DocMode::Edgeless, window, cx)));
                }
            },
        )
        .w(px(32.0))
        .h(px(32.0))
    }
}

#[test]
fn set_doc_mode_switches_target_split_pane_same_turn_without_persisting_or_stealing_focus() {
    let ui = Ui::new();
    let (left_pane, right_pane, orig_default_mode) = ui.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(DOC);
        let left_pane = shell.state.split.active().id;
        let orig_default_mode = shell.state.store.get_doc(DOC).unwrap().meta.default_mode;
        assert_eq!(orig_default_mode, DocMode::Page);
        shell.state.open_doc_in_split(DOC);
        let right_pane = shell.state.split.panes[1].id;
        shell.state.split.focus_pane(0);
        cx.notify();
        (left_pane, right_pane, orig_default_mode)
    });
    ui.frame();
    ui.click("pane.0/page.block.p-1");
    let focused_before = ui.window(|window, cx| window.focused(cx));
    assert!(
        focused_before.is_some(),
        "left pane editor should hold real window focus before switching inactive right pane"
    );

    let editors = ui.editors();
    let right_handle = ui
        .app(|cx| editors.pane(right_pane, cx))
        .expect("right pane");
    // Seed a far-off canvas element while the document is still in Page mode so we verify
    // same-turn `edgeless_viewport_bounds` eagerly initializes the camera and matches the
    // next rendered frame component-for-component (0.0px jump).
    ui.app(|cx| {
        right_handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                "far-shape",
                "z0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: PageDocSession::format_xywh([2000.0, 3000.0, 320.0, 180.0]),
                    seed: 7,
                    filled: true,
                    text: None,
                },
                2,
            )?;
            Ok(())
        })
    })
    .unwrap();
    ui.frame();
    let commits_before = ui.app(|cx| right_handle.local_commits(cx)).unwrap();
    assert!(
        ui.app(|cx| right_handle.edgeless_viewport_bounds(cx))
            .is_none()
    );

    // Switch only the inactive right pane to Edgeless while the left pane remains active.
    let switched = ui.window(|window, cx| right_handle.set_doc_mode(DocMode::Edgeless, window, cx));
    assert!(switched);

    // Same-turn visibility: edgeless_viewport_bounds is immediately Some with the fitted camera,
    // right editor is Edgeless, left pane stays active with real window focus preserved, and
    // default_mode / CRDT commits are untouched.
    assert_eq!(
        ui.window(|window, cx| window.focused(cx)),
        focused_before,
        "set_doc_mode must not steal or drop real window focus"
    );
    let same_turn_bounds = ui
        .app(|cx| right_handle.edgeless_viewport_bounds(cx))
        .expect("edgeless_viewport_bounds must be available in the same turn after set_doc_mode");
    assert_eq!(
        ui.app(|cx| right_handle.local_commits(cx)).unwrap(),
        commits_before,
        "set_doc_mode must write zero CRDT commits"
    );
    ui.shell(|shell, _, cx| {
        assert_eq!(shell.state.split.active().id, left_pane);
        assert_eq!(shell.state.split.panes[0].active_mode(), DocViewMode::Page);
        assert_eq!(
            shell.state.split.panes[1].active_mode(),
            DocViewMode::Edgeless
        );
        let right_view = shell.editor_host().pane_entity(right_pane).unwrap();
        assert_eq!(right_view.read(cx).mode(), PlaygroundMode::Edgeless);
        assert_eq!(
            shell.state.store.get_doc(DOC).unwrap().meta.default_mode,
            orig_default_mode
        );
    });

    // Next frame must not bounce back and must keep identical viewport bounds (0.0px jump).
    ui.frame();
    let next_frame_bounds = ui
        .app(|cx| right_handle.edgeless_viewport_bounds(cx))
        .expect("edgeless_viewport_bounds after next frame");
    assert_eq!(
        same_turn_bounds, next_frame_bounds,
        "same-turn edgeless_viewport_bounds must match the next rendered frame without camera jump"
    );
    ui.shell(|shell, _, cx| {
        assert_eq!(shell.state.split.active().id, left_pane);
        assert_eq!(
            shell.state.split.panes[1].active_mode(),
            DocViewMode::Edgeless
        );
        let right_view = shell.editor_host().pane_entity(right_pane).unwrap();
        assert_eq!(right_view.read(cx).mode(), PlaygroundMode::Edgeless);
    });

    // Navigating away, going back, and reopening DOC must preserve original default_mode (Page).
    ui.shell(|shell, _, cx| {
        shell.state.split.focus_pane(1);
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        assert!(shell.state.split.active_mut().history.back().is_some());
        shell.state.open_doc_in_active_pane(DOC);
        assert_eq!(
            shell.state.store.get_doc(DOC).unwrap().meta.default_mode,
            DocMode::Page
        );
        assert_eq!(shell.state.split.active().active_mode(), DocViewMode::Page);
        cx.notify();
    });
}

#[test]
fn set_doc_mode_same_mode_is_idempotent_and_preserves_edgeless_camera() {
    let ui = Ui::new();
    ui.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(DOC);
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();

    let handle = ui.handle().expect("active handle");
    let editor = ui.editor();
    ui.app(|cx| {
        editor.update(cx, |view, cx| {
            view.set_edgeless_camera(321.5, -144.25, 1.75, cx);
        });
    });
    let camera_before = ui.app(|cx| editor.read(cx).edgeless_camera());

    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    let camera_after = ui.app(|cx| editor.read(cx).edgeless_camera());
    assert_eq!(camera_after.pan_x, camera_before.pan_x);
    assert_eq!(camera_after.pan_y, camera_before.pan_y);
    assert_eq!(camera_after.zoom, camera_before.zoom);
}

#[test]
fn set_doc_mode_allows_locked_readonly_sqlite_and_cloud_viewer_without_unlocking() {
    let ui = Ui::new();
    ui.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(DOC);
        let pane_id = shell.state.split.active().id;
        let tab_id = shell.state.split.active().active_tab().id;
        assert!(shell.toggle_pane_lock(pane_id, tab_id, DOC));
        assert!(shell.is_pane_readonly(pane_id, tab_id, DOC));
        cx.notify();
    });
    ui.frame();

    let handle = ui.handle().expect("locked handle");
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    ui.frame();
    ui.shell(|shell, _, cx| {
        let pane_id = shell.state.split.active().id;
        let tab_id = shell.state.split.active().active_tab().id;
        assert_eq!(
            shell.state.split.active().active_mode(),
            DocViewMode::Edgeless
        );
        assert!(
            shell.is_pane_readonly(pane_id, tab_id, DOC),
            "locked pane must stay locked after set_doc_mode"
        );
        let view = shell.editor_host().pane_entity(pane_id).unwrap();
        assert!(view.read(cx).edgeless_readonly());
    });

    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    ui.frame();
    ui.shell(|shell, _, cx| {
        let pane_id = shell.state.split.active().id;
        let tab_id = shell.state.split.active().active_tab().id;
        assert_eq!(shell.state.split.active().active_mode(), DocViewMode::Page);
        assert!(shell.is_pane_readonly(pane_id, tab_id, DOC));
        let view = shell.editor_host().pane_entity(pane_id).unwrap();
        assert!(view.read(cx).page_readonly());

        // Unlock pane and test standalone read-only SQLite workspace.
        assert!(!shell.toggle_pane_lock(pane_id, tab_id, DOC));
        shell.state.store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
            "readonly.affine",
            "readonly",
            0,
        ));
        cx.notify();
    });
    ui.frame();

    let handle = ui.handle().expect("readonly sqlite handle");
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    ui.frame();
    ui.shell(|shell, _, cx| {
        let pane_id = shell.state.split.active().id;
        assert!(shell.state.store.is_readonly_sqlite());
        let view = shell.editor_host().pane_entity(pane_id).unwrap();
        assert!(view.read(cx).edgeless_readonly());
        assert_eq!(view.read(cx).mode(), PlaygroundMode::Edgeless);

        // Clear SQLite backing and bind a signed-in cloud viewer workspace (`read_only: true`).
        shell.state.store.sqlite_backing = None;
        let _ = bind_cloud_for_test(
            shell,
            "https://cloud.example.com/",
            "viewer-1",
            "ws-viewer",
            true,
        );
        cx.notify();
    });
    ui.frame();

    let handle = ui.handle().expect("cloud viewer handle");
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    ui.frame();
    ui.shell(|shell, _, cx| {
        let pane_id = shell.state.split.active().id;
        let view = shell.editor_host().pane_entity(pane_id).unwrap();
        assert!(view.read(cx).page_readonly());
        assert_eq!(view.read(cx).mode(), PlaygroundMode::Page);
    });
}

#[test]
fn set_doc_mode_rejects_wrong_window_draw_in_progress_and_blocked_cloud_access() {
    let ui = Ui::new();
    ui.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(DOC);
        cx.notify();
    });
    ui.frame();
    let handle = ui.handle().expect("handle");

    // 1. Wrong window (Window B passed with Window A's handle) rejects both same- and diff-mode.
    let other_window = ui.app(|cx| {
        cx.open_window(WindowOptions::default(), |_, cx| {
            cx.new(|_| BlankWindowView)
        })
        .expect("second window")
    });
    let (same_wrong_win, diff_wrong_win) = ui.app(|cx| {
        other_window
            .update(cx, |_, window, cx| {
                (
                    handle.set_doc_mode(DocMode::Page, window, cx),
                    handle.set_doc_mode(DocMode::Edgeless, window, cx),
                )
            })
            .unwrap()
    });
    assert!(!same_wrong_win);
    assert!(!diff_wrong_win);

    // 2. draw_in_progress rejects both same- and diff-mode inside paint (even with matching owner_window).
    let same_draw = Rc::new(Cell::new(None));
    let diff_draw = Rc::new(Cell::new(None));
    let probe_window = ui.app(|cx| {
        let handle = handle.clone();
        let same_draw = same_draw.clone();
        let diff_draw = diff_draw.clone();
        cx.open_window(WindowOptions::default(), move |_, cx| {
            cx.new(|_| DrawProbeView {
                handle,
                same_mode_result: same_draw,
                diff_mode_result: diff_draw,
            })
        })
        .expect("probe window")
    });
    let orig_owner_window = ui.shell(|shell, _, _| {
        shell
            .contributions
            .confirm
            .owner_window
            .replace(probe_window.window_id())
    });
    ui.app(|cx| {
        probe_window
            .update(cx, |_, window, _| {
                let _ = window.render_to_image();
            })
            .unwrap();
    });
    ui.shell(|shell, _, _| {
        shell.contributions.confirm.owner_window = orig_owner_window;
    });
    assert_eq!(same_draw.get(), Some(false));
    assert_eq!(diff_draw.get(), Some(false));

    // 3. Blocked cloud access (Sealed / SignedOut / VaultLocked) rejects before idempotence.
    let account = ui.shell(|shell, _, cx| {
        let account = bind_cloud_for_test(
            shell,
            "https://cloud.example.com/",
            "user-1",
            "ws-active",
            false,
        );
        cx.notify();
        account
    });
    ui.frame();
    let handle = ui.handle().expect("cloud handle");
    let active = (account.clone(), "ws-active".to_owned());
    for blocked in [
        AccountAccess::Sealed,
        AccountAccess::SignedOut,
        AccountAccess::VaultLocked,
    ] {
        ui.shell(|shell, _, _| {
            shell.cloud.workspace_access.insert(active.clone(), blocked);
        });
        assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
        assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
        ui.shell(|shell, _, _| {
            shell.cloud.workspace_access.remove(&active);
            shell.cloud.access.insert(account.clone(), blocked);
        });
        assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
        assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
        ui.shell(|shell, _, _| {
            shell
                .cloud
                .access
                .insert(account.clone(), AccountAccess::Active);
        });
    }
    // Restored Active access succeeds again.
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
}

#[test]
fn set_doc_mode_rejects_pre_gates_inline_edits_page_find_and_active_drags() {
    let ui = Ui::new();
    ui.shell(|shell, _, cx| {
        shell.state.open_doc_in_active_pane(DOC);
        cx.notify();
    });
    ui.frame();
    let handle = ui.handle().expect("handle");

    // 1. Rendering guard rejects even same-mode call.
    let rendering = ui.shell(|shell, _, _| shell.rendering_contributions());
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    drop(rendering);

    // 2. Blocking shell overlay (QuickSearch) rejects even same-mode call.
    ui.shell(|shell, _, _| shell.state.quick_search.open = true);
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    ui.shell(|shell, _, _| shell.state.quick_search.open = false);

    // 3. CenterPeek open rejects even same-mode call.
    ui.shell(|shell, _, cx| {
        shell.state.open_peek_view_with_mode(DOC, None);
        cx.notify();
    });
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    ui.shell(|shell, _, cx| {
        shell.state.peek_view.close();
        cx.notify();
    });
    ui.frame();

    // 4. Focused Page Find rejects even same-mode call and preserves find-input focus.
    ui.click("page.block.p-1");
    ui.key("ctrl-f");
    assert!(ui.has("overlay.page_find.query"));
    let find_focus = ui.window(|window, cx| window.focused(cx));
    assert!(find_focus.is_some());
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    assert_eq!(ui.window(|window, cx| window.focused(cx)), find_focus);
    ui.key("escape");
    assert!(!ui.has("overlay.page_find.query"));

    // 5. Active IME composition rejects even same-mode call.
    ui.select("p-1", 0, 0);
    ui.view(|view, window, cx| view.replace_and_mark_text_in_range(None, "ni", None, window, cx));
    assert!(ui.app(|cx| handle.selection_snapshot(cx).unwrap().composing));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    ui.view(|view, window, cx| view.unmark_text(window, cx));
    assert!(!ui.app(|cx| handle.selection_snapshot(cx).unwrap().composing));

    // 6. Active Page image resize drag rejects even same-mode call.
    const ONE_BY_ONE_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let added = ui.app(|cx| {
        handle.insert_blob(
            "img-drag-src".into(),
            std::sync::Arc::new(ONE_BY_ONE_PNG.to_vec()),
            cx,
        )?;
        handle.edit_page(cx, |page| {
            let snap = page.read_page_snapshot()?;
            let (parent, slot) = find_parent(snap.root.as_ref().unwrap(), "p-1").unwrap();
            page.add_block(
                "img-drag-test",
                BlockSpec::Image {
                    source_id: "img-drag-src".into(),
                    caption: String::new(),
                    width: 240.0,
                    height: 160.0,
                    xywh: None,
                },
                Some(&parent.id),
                Some(slot as u64 + 1),
                0,
            )?;
            Ok(())
        })
    });
    assert!(added.is_ok());
    ui.frame();
    ui.view(|view, window, cx| {
        view.dispatch_overlay(
            OverlayEvent::SelectImageBlock("img-drag-test".into()),
            window,
            cx,
        );
    });
    ui.frame();
    let handle_center = ui.shell(|_, window, _| {
        let b = window
            .frame_snapshot()
            .elements
            .get("page.block.img-drag-test.resize_se")
            .expect("resize_se handle must mount for selected decoded image")
            .bounds;
        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
    });
    ui.window
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: handle_center,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }));
    ui.frame();
    ui.window
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(handle_center.x - px(24.0), handle_center.y),
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        }));
    ui.frame();
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    ui.key("escape");

    // 7. Active Edgeless empty text inline edit rejects with 0 CRDT commits.
    let editor = ui.editor();
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    ui.frame();
    let empty_text_id = ui.app(|cx| {
        handle.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_block(
                "empty-edgeless-text",
                BlockSpec::EdgelessText {
                    xywh: Some(PageDocSession::format_xywh([120.0, 120.0, 200.0, 48.0])),
                },
                Some(&sid),
                None,
                2,
            )?;
            Ok("empty-edgeless-text".to_owned())
        })
    });
    assert!(empty_text_id.is_ok());
    ui.frame();
    let began = ui.view(|view, window, cx| {
        view.edgeless_begin_inline_edit("empty-edgeless-text", window, cx)
    });
    assert!(began, "empty EdgelessText must enter inline edit");
    let commits_before = ui.app(|cx| handle.local_commits(cx)).unwrap();
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    assert_eq!(
        ui.app(|cx| handle.local_commits(cx)).unwrap(),
        commits_before,
        "rejected set_doc_mode during empty EdgelessText inline edit must write 0 CRDT commits"
    );
    ui.key("escape");

    // 8. Active canvas gesture rejects even same-mode call.
    ui.app(|cx| {
        editor.update(cx, |view, cx| {
            view.edgeless_set_marquee((10.0, 10.0), (80.0, 80.0), cx);
        });
    });
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    ui.window(|window, cx| {
        editor.update(cx, |view, cx| {
            view.edgeless_select_tool(EdgelessTool::Select, window, cx);
        });
    });

    // 8b. Middle-button pan drag rejects both same-mode and Page switch, then allows after release.
    let canvas_center = ui.shell(|_, window, _| {
        let b = window
            .frame_snapshot()
            .elements
            .get("edgeless.viewport")
            .expect("edgeless.viewport mounted")
            .bounds;
        point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
    });
    ui.window
        .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Middle,
            position: canvas_center,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        }));
    ui.frame();
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    ui.window
        .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Middle,
            position: canvas_center,
            modifiers: Default::default(),
            click_count: 1,
        }));
    ui.frame();
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
    assert!(ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));

    // 9. Trashed document rejects even same-mode call.
    ui.shell(|shell, _, cx| {
        assert!(shell.state.trash_doc(DOC));
        cx.notify();
    });
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Edgeless, window, cx)));

    // 10. Stale handle (after switching pane to another route) rejects.
    ui.shell(|shell, _, cx| {
        shell.state.restore_doc(DOC);
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    ui.frame();
    assert!(!ui.window(|window, cx| handle.set_doc_mode(DocMode::Page, window, cx)));
}
