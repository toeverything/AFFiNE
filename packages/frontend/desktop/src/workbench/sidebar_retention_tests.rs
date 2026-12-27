//! Parity and render-count tests for retained desktop left and right sidebars.

use std::time::Duration;

use affine_store::{
    directory::DocMode,
    workspace_db::{CollectionFilter, WorkspaceCollection},
};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::editor_session::{DocPoint, DocumentSelection};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, Context, HeadlessPlatform, HeadlessWindow,
    Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

use super::DesktopShellView;
use crate::{
    DesktopAppState, DocInspectorTab, DocViewMode, register_desktop_fonts, sidebar::SidebarSection,
    sidebar_tree::TreeGroup,
};

pub(crate) struct Harness {
    pub(super) platform: std::rc::Rc<HeadlessPlatform>,
    pub(super) app: ApplicationHandle,
    pub(super) handle: WindowHandle<DesktopShellView>,
    pub(super) window: HeadlessWindow,
}

impl Harness {
    pub(crate) fn new(retained: bool, state: DesktopAppState) -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut shell = DesktopShellView::new(state, cx);
                        shell.retained_sidebars.retain_sidebars = retained;
                        shell
                    })
                },
            )
            .expect("desktop window")
        });
        let window = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let harness = Self {
            platform,
            app,
            handle,
            window,
        };
        harness.settle();
        harness
    }

    pub(crate) fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop shell"))
    }

    pub(super) fn notify(&self, f: impl FnOnce(&mut DesktopShellView)) {
        self.shell(|shell, _, cx| {
            f(shell);
            cx.notify();
        });
        self.frame();
    }

    fn active_outline_heading(&self, doc_id: &str) -> Option<String> {
        self.shell(|shell, _, cx| {
            let pane_id = shell.state.split.active().id;
            shell
                .editor_host()
                .active_outline_heading(pane_id, doc_id, cx)
                .map(str::to_owned)
        })
    }

    pub(super) fn frame(&self) {
        self.platform.advance_clock(Duration::from_millis(16));
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    pub(crate) fn settle(&self) {
        for _ in 0..3 {
            self.frame();
        }
    }

    pub(crate) fn bounds(&self, id: &str) -> Bounds<Pixels> {
        self.shell(|_, window, _| {
            let b = window
                .frame_snapshot()
                .elements
                .get(id)
                .unwrap_or_else(|| panic!("missing snapshot {id}"))
                .bounds;
            Bounds::new(point(px(b.x), px(b.y)), size(px(b.width), px(b.height)))
        })
    }

    pub(crate) fn capture(&self) -> (String, Vec<u8>) {
        self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, _| {
                    let snap =
                        serde_json::to_string(window.frame_snapshot()).expect("snapshot json");
                    let img = window.render_to_image().expect("offscreen image");
                    (snap, img.into_raw())
                })
                .expect("capture frame")
        })
    }

    pub(super) fn editor_center(&self) -> Point<Pixels> {
        self.shell(|shell, window, cx| {
            let pane_id = shell.state.split.active().id;
            let editor = shell
                .editor_host()
                .pane_entity(pane_id)
                .expect("active editor");
            let (origin, sz) = editor.read(cx).canvas_rect(window);
            point(
                px(f32::from(origin.x) + f32::from(sz.width) * 0.5),
                px(f32::from(origin.y) + f32::from(sz.height) * 0.5),
            )
        })
    }

    pub(crate) fn wheel(&self, pos: Point<Pixels>, dx: f32, dy: f32, control: bool) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: pos,
                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                modifiers: Modifiers {
                    control,
                    ..Default::default()
                },
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        self.frame();
    }

    pub(crate) fn hover(&self, pos: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: pos,
                ..Default::default()
            }));
        self.frame();
    }

    pub(crate) fn click(&self, pos: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                click_count: 1,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                click_count: 1,
                ..Default::default()
            }));
        self.frame();
    }

    fn key(&self, ch: &str) {
        let stroke = Keystroke {
            key: ch.to_owned(),
            key_char: Some(ch.to_owned()),
            ..Default::default()
        };
        let handled = self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| window.dispatch_keystroke(stroke, cx))
                .expect("dispatch keystroke")
        });
        assert!(handled, "keystroke {ch:?} was not handled");
        self.frame();
    }

    pub(crate) fn render_counts(&self) -> (u64, u64) {
        self.shell(|shell, _, cx| {
            (
                shell.retained_sidebars.sidebar_view.read(cx).render_count(),
                shell.retained_sidebars.right_view.read(cx).render_count(),
            )
        })
    }

    fn sidebar_has_prebuilt(&self) -> bool {
        self.shell(|shell, _, cx| shell.retained_sidebars.sidebar_view.read(cx).has_prebuilt())
    }

    pub(super) fn reset_render_counts(&self) {
        self.shell(|shell, _, cx| {
            shell
                .retained_sidebars
                .sidebar_view
                .update(cx, |v, _| v.reset_render_count());
            shell
                .retained_sidebars
                .right_view
                .update(cx, |v, _| v.reset_render_count());
        });
    }

    pub(super) fn block_text(&self, doc_id: &str, block_id: &str) -> String {
        self.shell(|shell, _, _| {
            let entry = shell.state.store.get_doc(doc_id).expect("doc");
            let root = entry.snapshot().root.as_ref().expect("root");
            fn find(
                node: &blocksuite_playground_doc::read::BlockNode,
                target: &str,
            ) -> Option<String> {
                if node.id == target {
                    return match &node.content {
                        blocksuite_playground_doc::read::BlockContent::Paragraph {
                            text, ..
                        } => Some(text.plain.clone()),
                        _ => None,
                    };
                }
                for child in &node.children {
                    if let Some(found) = find(child, target) {
                        return Some(found);
                    }
                }
                None
            }
            find(root, block_id).unwrap_or_default()
        })
    }

    pub(crate) fn has_snapshot(&self, id: &str) -> bool {
        self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    pub(crate) fn right_key_is_some(&self) -> bool {
        self.shell(|shell, _, _| shell.retained_sidebars.right_key.is_some())
    }

    fn outline_sorting_enabled(&self) -> bool {
        self.shell(|shell, _, cx| {
            shell
                .retained_sidebars
                .outline_header_state
                .read(cx)
                .sorting_enabled()
        })
    }

    pub(crate) fn outline_scroll_offset(&self, workspace: &str, doc: &str) -> f32 {
        self.shell(|shell, _, cx| {
            shell
                .retained_sidebars
                .outline_scroll_map
                .read(cx)
                .offset(workspace, doc)
        })
    }

    fn focus_block(&self, block_id: &str) {
        let block_id = block_id.to_owned();
        self.shell(|shell, window, cx| {
            let pane_id = shell.state.split.active().id;
            let editor = shell.editor_host().pane_entity(pane_id).expect("editor");
            editor.update(cx, |ed, cx| {
                ed.select_document_range(
                    DocumentSelection::caret(DocPoint::new(block_id, 0)),
                    window,
                    cx,
                );
            });
        });
    }

    pub(crate) fn active_workspace_id(&self) -> String {
        self.shell(|shell, _, _| shell.state.store.active_workspace().id.clone())
    }

    pub(super) fn edgeless_viewport_bounds(&self) -> Option<[f64; 4]> {
        self.shell(|shell, _, cx| {
            let pane_id = shell.state.split.active().id;
            let editor = shell.editor_host().pane_entity(pane_id)?;
            editor.read(cx).edgeless_viewport_bounds()
        })
    }
}

pub(crate) fn seed_multi_heading_state() -> (DesktopAppState, String, String, String) {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.sidebar.open = true;
    state.inspector_tab = Some(DocInspectorTab::Outline);
    let doc_id = state
        .store
        .create_doc("Retained Parity", DocMode::Page, None, 100);
    {
        let entry = state.store.docs.get_mut(&doc_id).expect("created doc");
        let note_id = entry.note_id.clone();
        entry
            .try_session_mut()
            .unwrap()
            .structural_edit(100, move |page| {
                let mut seq = 101u64;
                for section in 0..3 {
                    let heading_id = format!("ret-heading-{section}");
                    page.add_block(
                        &heading_id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H2,
                            text: format!("Section {section}"),
                        },
                        Some(&note_id),
                        None,
                        seq,
                    )?;
                    seq += 1;
                    for p in 0..18 {
                        let p_id = format!("ret-body-{section}-{p}");
                        page.add_block(
                            &p_id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text: format!("Section {section} body line {p} for scroll parity."),
                            },
                            Some(&note_id),
                            None,
                            seq,
                        )?;
                        seq += 1;
                    }
                }
                for extra in 3..28 {
                    let heading_id = format!("ret-heading-{extra}");
                    page.add_block(
                        &heading_id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::H2,
                            text: format!("Section {extra}"),
                        },
                        Some(&note_id),
                        None,
                        seq,
                    )?;
                    seq += 1;
                }
                Ok(())
            })
            .expect("seed headings and paragraphs");
        entry.refresh_snapshot();
    }
    let body_block = "ret-body-0-0".to_owned();
    let second_heading = "ret-heading-1".to_owned();
    state.open_doc_in_active_pane(&doc_id);
    (state, doc_id, body_block, second_heading)
}

fn assert_outline_sorting_roundtrip(
    h: &Harness,
    doc_id: &str,
    retained: bool,
    mut on_step: impl FnMut(&'static str),
) {
    if retained {
        assert!(h.right_key_is_some(), "right_key must exist before sorting");
    }
    let inspector_center = h.bounds("desktop.inspector").center();
    h.wheel(inspector_center, 0.0, -12.0, false);
    h.frame();
    let ws_id = h.active_workspace_id();
    let offset_before = h.outline_scroll_offset(&ws_id, doc_id);
    assert!(offset_before > 0.0, "outline scroll offset must be > 0");
    let sort_pos = h.bounds("desktop.inspector.outline.sort").center();
    h.click(sort_pos);
    h.frame();
    assert!(
        h.outline_sorting_enabled(),
        "sort click must enable sorting"
    );
    assert!(
        h.has_snapshot("desktop.inspector.outline.notes"),
        "sorting mode must render note cards"
    );
    if retained {
        assert!(
            !h.right_key_is_some(),
            "sorting mode must fail open and clear right_key"
        );
    }
    assert_eq!(
        h.outline_scroll_offset(&ws_id, doc_id),
        offset_before,
        "outline scroll offset must persist into sorting mode"
    );
    on_step("outline_sorting_on");
    h.click(sort_pos);
    h.frame();
    assert!(
        !h.outline_sorting_enabled(),
        "second click disables sorting"
    );
    assert!(
        !h.has_snapshot("desktop.inspector.outline.notes"),
        "exiting sorting mode must hide note cards"
    );
    if retained {
        assert!(
            h.right_key_is_some(),
            "exiting sorting mode must restore right_key"
        );
    }
    assert_eq!(
        h.outline_scroll_offset(&ws_id, doc_id),
        offset_before,
        "outline scroll offset must persist after sorting mode"
    );
    on_step("outline_sorting_off");
}

fn run_parity_script(retained: bool) -> Vec<(&'static str, String, Vec<u8>)> {
    let (state, doc_id, body_block, second_heading) = seed_multi_heading_state();
    let h = Harness::new(retained, state);
    let mut captures = Vec::new();
    let mut record = |label: &'static str| {
        assert!(
            !h.sidebar_has_prebuilt(),
            "prebuilt element must be consumed or cleared by frame end at {label}"
        );
        let (snap, px_bytes) = h.capture();
        captures.push((label, snap, px_bytes));
    };

    if retained {
        let (left, right) = h.render_counts();
        assert!(
            left > 0 && right > 0,
            "retained arm must exercise cold renders of both sidebars, got ({left}, {right})"
        );
    }
    record("initial");

    // 1. Scroll within section 0 (non-crossing).
    let center = h.editor_center();
    h.wheel(center, 0.0, -24.0, false);
    record("scroll_within_section");

    // 2. Scroll across heading boundary.
    for _ in 0..18 {
        h.wheel(center, 0.0, -48.0, false);
    }
    record("scroll_across_heading");

    // 3. Focus body paragraph and type normal text (no heading/title change).
    let body_before = h.block_text(&doc_id, &body_block);
    h.focus_block(&body_block);
    h.frame();
    h.key("a");
    h.key("b");
    assert_ne!(
        body_before,
        h.block_text(&doc_id, &body_block),
        "typing must mutate the body paragraph"
    );
    record("type_body");

    // 4. Edit heading text + doc title.
    h.focus_block(&second_heading);
    h.notify(|s| {
        let _ = s
            .state
            .store
            .rename_doc(&doc_id, "Retained Parity Renamed", 900);
    });
    h.key("X");
    record("edit_title_and_heading");

    // 5. Switch Page -> Edgeless -> pan/zoom -> Page.
    h.notify(|s| s.state.split.active_mut().set_mode(DocViewMode::Edgeless));
    let edgeless_center = h.editor_center();
    let vp_before = h.edgeless_viewport_bounds().expect("edgeless viewport");
    h.wheel(edgeless_center, 12.0, 16.0, false);
    h.wheel(edgeless_center, 0.0, 8.0, true);
    assert_ne!(
        vp_before,
        h.edgeless_viewport_bounds().expect("edgeless viewport"),
        "edgeless pan/zoom must mutate the camera viewport"
    );
    record("edgeless_pan_zoom");
    h.notify(|s| s.state.split.active_mut().set_mode(DocViewMode::Page));
    record("back_to_page");

    // 6. Toggle Outline sorting mode on (fail-open with Note cards) and off (back to retained),
    //    verifying shared `OutlineHeaderState` and `OutlineScrollMap` continuity across modes.
    assert_outline_sorting_roundtrip(&h, &doc_id, retained, &mut record);

    // 7. Sidebar hover, folder toggle, document switch.
    let all_docs_pos = h.bounds("desktop.sidebar.all_docs").center();
    h.hover(all_docs_pos);
    record("sidebar_hover");
    h.notify(|s| s.state.sidebar.toggle_section(SidebarSection::Folders));
    record("sidebar_toggle_folders");
    h.notify(|s| {
        s.state.open_doc_in_active_pane("doc-arch");
    });
    record("switch_doc");

    // 8. Open workspace switcher menu (fail-open) and dismiss.
    h.notify(|s| s.state.sidebar.workspace_menu_open = true);
    record("workspace_menu_open");
    h.notify(|s| s.state.sidebar.dismiss_popups());
    record("workspace_menu_closed");

    // 9. Collapse and reopen left sidebar.
    h.shell(|shell, _, cx| shell.toggle_sidebar(cx));
    for _ in 0..20 {
        h.frame();
    }
    record("sidebar_hidden");
    h.shell(|shell, _, cx| shell.toggle_sidebar(cx));
    for _ in 0..20 {
        h.frame();
    }
    record("sidebar_reopened");

    // 10. Theme switch + split view.
    h.notify(|s| {
        s.state.theme = ThemeMode::Dark;
        s.state.open_doc_in_split("doc-sync");
    });
    h.settle();
    record("dark_and_split");

    if !retained {
        assert_eq!(
            h.render_counts(),
            (0, 0),
            "unretained control arm must never render through retained sidebar views"
        );
    }

    captures
}

pub(crate) fn assert_pixels_eq(px_r: &[u8], px_u: &[u8], context: &str) {
    assert_eq!(px_r.len(), px_u.len(), "{context}: buffer length mismatch");
    if px_r != px_u {
        let mut diff_count = 0usize;
        let mut first = None;
        for (idx, (a, b)) in px_r.chunks_exact(4).zip(px_u.chunks_exact(4)).enumerate() {
            if a != b {
                diff_count += 1;
                if first.is_none() {
                    let x = idx % 1280;
                    let y = idx / 1280;
                    first = Some((x, y, a, b));
                }
            }
        }
        panic!("{context}: {diff_count} differing pixels, first at {first:?}");
    }
}

#[test]
fn sidebar_retention_matches_unretained_snapshots_and_pixels_across_interactions() {
    let retained = run_parity_script(true);
    let unretained = run_parity_script(false);
    assert_eq!(retained.len(), unretained.len());
    for ((label_r, snap_r, px_r), (label_u, snap_u, px_u)) in retained.into_iter().zip(unretained) {
        assert_eq!(label_r, label_u);
        assert_eq!(
            snap_r, snap_u,
            "FrameSnapshot diverged between retained and unretained at step {label_r}"
        );
        assert_pixels_eq(
            &px_r,
            &px_u,
            &format!("Offscreen RGBA pixels diverged at step {label_r}"),
        );
    }
}

#[test]
fn sidebar_retention_skips_renders_on_editor_scroll_pan_zoom_and_body_typing() {
    let (state, doc_id, body_block, second_heading) = seed_multi_heading_state();
    let h = Harness::new(true, state);
    assert!(
        !h.sidebar_has_prebuilt(),
        "prebuilt element must be consumed on initial frame"
    );

    // 1. Editor scroll (including crossing headings — OutlinePanel does not highlight active
    //    heading): 0 left renders, 0 right renders.
    let center = h.editor_center();
    h.wheel(center, 0.0, -8.0, false);
    h.settle();
    h.reset_render_counts();
    for _ in 0..4 {
        h.wheel(center, 0.0, -8.0, false);
    }
    assert_eq!(
        h.render_counts(),
        (0, 0),
        "non-crossing scroll must not re-render either sidebar"
    );
    let initial_heading = h.active_outline_heading(&doc_id);
    let mut crossed = false;
    for _ in 0..30 {
        h.wheel(center, 0.0, -40.0, false);
        if h.active_outline_heading(&doc_id) != initial_heading {
            crossed = true;
            break;
        }
    }
    assert!(crossed, "scroll script should cross an outline heading");
    assert_eq!(
        h.render_counts(),
        (0, 0),
        "crossing a heading without changing outline rows must not re-render either sidebar"
    );

    // 2. Normal body typing (no heading/title change): 0 left renders, 0 right renders, and
    //    body text actually updates.
    h.focus_block(&body_block);
    h.settle();
    // First keystroke installs the focused editor's platform input handler (one-time window refresh).
    h.key("a");
    h.settle();
    let body_before = h.block_text(&doc_id, &body_block);
    h.reset_render_counts();
    for ch in ["x", "y", "z", "w"] {
        h.key(ch);
    }
    assert_ne!(body_before, h.block_text(&doc_id, &body_block));
    assert_eq!(h.render_counts(), (0, 0), "body typing must skip sidebars");

    // 3. Editing a heading updates `outline_headings_rev`: 0 left renders, 1 right render.
    h.focus_block(&second_heading);
    h.settle();
    h.reset_render_counts();
    h.key("H");
    assert_eq!(h.render_counts(), (0, 1), "heading edit updates right once");

    // 4. Hovering a sidebar row and settling recovers clean retention for subsequent editor scroll.
    let all_docs_pos = h.bounds("desktop.sidebar.all_docs").center();
    h.hover(all_docs_pos);
    h.hover(center);
    h.settle();
    h.reset_render_counts();
    h.wheel(center, 0.0, -8.0, false);
    assert_eq!(
        h.render_counts(),
        (0, 0),
        "post-hover scroll skips sidebars"
    );
    assert!(!h.sidebar_has_prebuilt());

    // 4b. Outline sorting roundtrip fails open, preserves scroll offset, restores retained
    //     `right_key`, and keeps subsequent editor wheel + body typing at (0, 0) sidebar renders.
    assert_outline_sorting_roundtrip(&h, &doc_id, true, |_| {});
    h.hover(center);
    h.focus_block(&body_block);
    h.settle();
    // First keystroke after refocusing the editor reinstalls its platform input handler.
    h.key("p");
    h.settle();
    let body_before_rt = h.block_text(&doc_id, &body_block);
    h.reset_render_counts();
    h.wheel(center, 0.0, -8.0, false);
    h.key("q");
    h.key("r");
    assert_ne!(body_before_rt, h.block_text(&doc_id, &body_block));
    assert_eq!(
        h.render_counts(),
        (0, 0),
        "post-sorting editor scroll and body typing must skip both sidebars"
    );

    // 5. Edgeless pan and zoom: 0 left renders, 0 right renders, and camera actually moves.
    h.notify(|s| {
        s.state
            .open_doc_in_active_pane_with_mode("doc-board", Some(DocViewMode::Edgeless));
    });
    h.settle();
    let board_center = h.editor_center();
    let vp_before = h.edgeless_viewport_bounds().expect("edgeless viewport");
    h.reset_render_counts();
    for _ in 0..4 {
        h.wheel(board_center, 10.0, 14.0, false);
    }
    let vp_after_pan = h.edgeless_viewport_bounds().expect("edgeless viewport");
    assert_ne!(vp_before, vp_after_pan, "edgeless pan must move camera");
    for _ in 0..4 {
        h.wheel(board_center, 0.0, 8.0, true);
    }
    let vp_after_zoom = h.edgeless_viewport_bounds().expect("edgeless viewport");
    assert_ne!(vp_after_pan, vp_after_zoom, "edgeless zoom moves camera");
    assert_eq!(
        h.render_counts(),
        (0, 0),
        "edgeless pan/zoom skips sidebars"
    );
}

#[test]
fn sidebar_retention_refreshes_on_property_only_change_without_meta_rev_bump() {
    let run = |retained: bool| {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.sidebar.open = true;
        let prop_id = "prop-review-status".to_owned();
        let info = serde_json::json!({"id": prop_id, "name": "Review Status", "type": "text"});
        state
            .store
            .directory
            .db_mut()
            .upsert_db_row(
                affine_store::workspace_db::WorkspaceDbTableName::DocCustomPropertyInfo,
                &info,
            )
            .expect("seed custom property info");
        let col_id = state.store.collections[0].id.clone();
        assert!(state.store.update_collection(WorkspaceCollection {
            id: col_id.clone(),
            name: "Approved Docs".into(),
            allow_list: Vec::new(),
            filters: vec![CollectionFilter {
                kind: "property".into(),
                key: prop_id.clone(),
                method: "is".into(),
                value: Some("Approved".into()),
            }],
        }));
        state
            .sidebar
            .expanded_groups
            .insert(TreeGroup::Collection(col_id));
        let h = Harness::new(retained, state);
        let meta_before = h.shell(|shell, _, _| shell.state.store.derived.meta_rev);
        h.reset_render_counts();

        h.notify(|shell| {
            let changed = affine_client::WorkspaceSession::set_custom_property_value_in(
                shell.state.store.directory.db_mut(),
                "doc-sync",
                &prop_id,
                "Approved",
            )
            .expect("write custom property")
            .is_some();
            assert!(changed);
        });

        assert_eq!(
            meta_before,
            h.shell(|s, _, _| s.state.store.derived.meta_rev)
        );
        if retained {
            assert!(h.render_counts().0 >= 1, "property change refreshes left");
        } else {
            assert_eq!(h.render_counts(), (0, 0));
        }
        h.capture()
    };

    let (snap_r, px_r) = run(true);
    let (snap_u, px_u) = run(false);
    assert_eq!(snap_r, snap_u, "property-only snapshot diverged");
    assert_pixels_eq(&px_r, &px_u, "property-only pixels diverged");
}
