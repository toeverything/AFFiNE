//! Regression test for Split View Todo checkbox outer-edge hit-testing against
//! narrow-gutter drag handles across viewport widths, scales, sidebar states, and scroll offsets.

use std::cell::RefCell;
use std::rc::Rc;

use affine_desktop::{DesktopAppState, DesktopShellView, register_desktop_fonts};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode},
    schema::ListType,
};
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, CursorStyle, HeadlessPlatform,
    HeadlessWindow, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, SnapshotRect, TouchPhase, WindowBounds,
    WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

struct SplitHarness {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl SplitHarness {
    fn open(
        width: u32,
        height: u32,
        scale: f32,
        sidebar_open: bool,
        focus_right: bool,
    ) -> Result<Self> {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        state.sidebar.open = sidebar_open;
        state.open_doc_in_split("doc-journal-today");
        if !focus_right {
            state.split.focus_pane(0);
        }
        let platform = HeadlessPlatform::new(width, height, scale);
        let state_cell = RefCell::new(Some(state));
        let handle_cell: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> =
            Rc::new(RefCell::new(None));
        let handle_out = handle_cell.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("register desktop fonts");
            let initial = state_cell.borrow_mut().take().expect("initial state");
            let wh = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(height as f32)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(initial, cx)),
                )
                .expect("desktop window");
            *handle_out.borrow_mut() = Some(wh);
        });
        let handle = handle_cell.borrow_mut().take().context("window handle")?;
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("headless window")?;
        let harness = Self {
            platform,
            app,
            handle,
            window,
        };
        for _ in 0..3 {
            harness.frame();
        }
        Ok(harness)
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn find_element_opt(&self, suffix: &str) -> Result<Option<(String, SnapshotRect)>> {
        self.app.update(|cx| {
            self.handle.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                snap.elements
                    .iter()
                    .find(|(id, _)| id.ends_with(suffix))
                    .map(|(id, el)| (id.clone(), el.bounds))
            })
        })
    }

    fn cursor_style(&self) -> Result<Option<CursorStyle>> {
        self.app
            .update(|cx| self.handle.update(cx, |_, window, _| window.cursor_style()))
    }

    fn pane_selection(
        &self,
        pane_index: usize,
    ) -> Result<Option<(Option<(String, u64)>, Vec<String>)>> {
        self.app.update(|cx| {
            self.handle.update(cx, |shell, _, cx| {
                let pane_id = shell.state.split.panes.get(pane_index)?.id;
                let editor = shell.editor_host().pane_entity(pane_id)?;
                let sel = editor.read(cx).editor_selection(cx)?;
                Some((sel.anchor, sel.blocks))
            })
        })
    }

    fn todo_checked(&self, doc_id: &str, block_id: &str) -> Result<bool> {
        self.app
            .update(|cx| {
                self.handle.update(cx, |shell, _, _| {
                    let entry = shell.state.store.get_doc(doc_id).expect("doc entry");
                    let root = entry.snapshot().root.as_ref().expect("doc root");
                    find_todo_checked(root, block_id)
                })
            })?
            .with_context(|| format!("find todo {block_id} in {doc_id}"))
    }

    fn move_to(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                ..Default::default()
            }));
        self.frame();
    }

    fn click(&self, position: Point<Pixels>) {
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
        self.frame();
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                position,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }));
        self.frame();
    }

    fn scroll_at(&self, position: Point<Pixels>, delta_y: f32) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.0), px(delta_y))),
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            }));
        self.frame();
    }
}

fn find_todo_checked(node: &BlockNode, target_id: &str) -> Option<bool> {
    if node.id == target_id
        && let BlockContent::List {
            kind: ListType::Todo,
            checked,
            ..
        } = &node.content
    {
        return Some(*checked);
    }
    for child in &node.children {
        if let Some(found) = find_todo_checked(child, target_id) {
            return Some(found);
        }
    }
    None
}

#[test]
fn split_pane_todo_checkbox_outer_edges_and_gutter_handle_stay_distinct() -> Result<()> {
    let cases = [
        (
            "wide_1440x900_1x_sb_open_inactive",
            1440,
            900,
            1.0,
            true,
            false,
            true,
            false,
        ),
        (
            "wide_1440x900_2x_sb_open_inactive",
            1440,
            900,
            2.0,
            true,
            false,
            true,
            false,
        ),
        (
            "wide_1440x900_1x_sb_open_active",
            1440,
            900,
            1.0,
            true,
            true,
            true,
            false,
        ),
        (
            "med_1280x800_1x_sb_open_inactive",
            1280,
            800,
            1.0,
            true,
            false,
            true,
            false,
        ),
        (
            "med_1280x800_1x_sb_closed_inactive",
            1280,
            800,
            1.0,
            false,
            false,
            true,
            false,
        ),
        (
            "narrow_960x720_1x_sb_open_inactive",
            960,
            720,
            1.0,
            true,
            false,
            true,
            true,
        ),
        (
            "narrow_800x600_1x_sb_open_inactive",
            800,
            600,
            1.0,
            true,
            false,
            false,
            true,
        ),
    ];

    let mut verified_scroll_cases = 0usize;
    for (label, w, h, scale, sidebar_open, focus_right, expect_left, expect_scroll) in cases {
        let harness = SplitHarness::open(w, h, scale, sidebar_open, focus_right)?;
        for (pane_prefix, pane_name, doc_id, block_id, suffix, expected) in [
            (
                "pane.0/",
                "left",
                "doc-arch",
                "l-1",
                "pane.0/page.block.l-1.checkbox",
                expect_left,
            ),
            (
                "pane.1/",
                "right",
                "doc-journal-today",
                "l-j1",
                "pane.1/page.block.l-j1.checkbox",
                true,
            ),
        ] {
            if !expected {
                continue;
            }
            let (_, cb) = harness
                .find_element_opt(suffix)?
                .with_context(|| format!("{label} {pane_name}: expected checkbox {suffix}"))?;
            let dh_suffix = format!("{pane_prefix}overlay.drag_handle");
            let sel_suffix = format!("{pane_prefix}page.block_selection");
            let fmt_suffix = format!("{pane_prefix}overlay.format_toolbar");

            // Hover the block text so the narrow-gutter drag handle mounts.
            harness.move_to(point(px(cb.x + 60.0), px(cb.y + cb.height * 0.5)));
            let (_, dh) = harness
                .find_element_opt(&dh_suffix)?
                .with_context(|| format!("{label} {pane_name}: expected drag handle"))?;
            assert_eq!(
                dh.width, 24.0,
                "{label} {pane_name}: drag handle keeps 24 px width"
            );
            assert!(
                dh.x + dh.width > cb.x + 3.0,
                "{label} {pane_name}: narrow split pane must exercise the 4 px handle/checkbox overlap (dh={dh:?}, cb={cb:?})"
            );

            // Every point inside the checkbox, including the 4 px overlap band, toggles the
            // checkbox without triggering drag-handle block selection or the format toolbar.
            let probe_points = [
                ("center", cb.x + cb.width * 0.5, cb.y + cb.height * 0.5),
                ("left_0.5", cb.x + 0.5, cb.y + cb.height * 0.5),
                ("left_2.0", cb.x + 2.0, cb.y + cb.height * 0.5),
                ("left_3.5", cb.x + 3.5, cb.y + cb.height * 0.5),
                ("right_0.5", cb.x + cb.width - 0.5, cb.y + cb.height * 0.5),
                ("top_0.5", cb.x + cb.width * 0.5, cb.y + 0.5),
                ("bottom_0.5", cb.x + cb.width * 0.5, cb.y + cb.height - 0.5),
            ];
            for (pt_name, x, y) in probe_points {
                harness.move_to(point(px(cb.x + 60.0), px(cb.y + cb.height * 0.5)));
                harness.move_to(point(px(x), px(y)));
                let before = harness.todo_checked(doc_id, block_id)?;
                harness.click(point(px(x), px(y)));
                let after = harness.todo_checked(doc_id, block_id)?;
                assert_ne!(
                    after, before,
                    "{label} {pane_name} {pt_name} ({x:.1},{y:.1}) must toggle checkbox"
                );
                assert!(
                    harness.find_element_opt(&sel_suffix)?.is_none(),
                    "{label} {pane_name} {pt_name} must not trigger block selection"
                );
                assert!(
                    harness.find_element_opt(&fmt_suffix)?.is_none(),
                    "{label} {pane_name} {pt_name} must not open format toolbar"
                );
            }

            // Clicking the gutter slot outside the checkbox still selects the block via the drag
            // handle without toggling the checkbox.
            let gutter_x = dh.x + (cb.x - dh.x) * 0.5;
            let gutter_y = dh.y + dh.height * 0.5;
            assert!(
                gutter_x < cb.x,
                "{label} {pane_name}: gutter center must stay left of cb"
            );
            harness.move_to(point(px(gutter_x), px(gutter_y)));
            let before = harness.todo_checked(doc_id, block_id)?;
            harness.click(point(px(gutter_x), px(gutter_y)));
            let after = harness.todo_checked(doc_id, block_id)?;
            assert_eq!(
                after, before,
                "{label} {pane_name}: gutter drag-handle click must not toggle checkbox"
            );
            assert!(
                harness.find_element_opt(&sel_suffix)?.is_some(),
                "{label} {pane_name}: gutter drag-handle click must select block"
            );
            // Second click on the same handle clears the selection.
            harness.click(point(px(gutter_x), px(gutter_y)));
            assert!(
                harness.find_element_opt(&sel_suffix)?.is_none(),
                "{label} {pane_name}: second drag-handle click must clear selection"
            );
        }

        // Scroll the right pane and verify outer-left edge still toggles cleanly.
        let (_, cb_before_scroll) = harness
            .find_element_opt("pane.1/page.block.l-j1.checkbox")?
            .with_context(|| format!("{label}: expected right checkbox before scroll"))?;
        harness.scroll_at(
            point(
                px(cb_before_scroll.x + 100.0),
                px(cb_before_scroll.y + 10.0),
            ),
            -40.0,
        );
        let (_, cb_scrolled) = harness
            .find_element_opt("pane.1/page.block.l-j1.checkbox")?
            .with_context(|| format!("{label}: expected right checkbox after scroll"))?;
        if expect_scroll {
            assert!(
                cb_scrolled.y < cb_before_scroll.y - 0.5,
                "{label}: scroll must move right checkbox upward (before={cb_before_scroll:?}, after={cb_scrolled:?})"
            );
            verified_scroll_cases += 1;
        }
        harness.move_to(point(
            px(cb_scrolled.x + 60.0),
            px(cb_scrolled.y + cb_scrolled.height * 0.5),
        ));
        let x = cb_scrolled.x + 0.5;
        let y = cb_scrolled.y + cb_scrolled.height * 0.5;
        harness.move_to(point(px(x), px(y)));
        let before = harness.todo_checked("doc-journal-today", "l-j1")?;
        harness.click(point(px(x), px(y)));
        let after = harness.todo_checked("doc-journal-today", "l-j1")?;
        assert_ne!(after, before, "{label} right scrolled left_0.5 must toggle");
        assert!(
            harness
                .find_element_opt("pane.1/page.block_selection")?
                .is_none(),
            "{label} right scrolled left_0.5 must not trigger block selection"
        );
    }
    assert!(
        verified_scroll_cases >= 2,
        "expected at least 2 real scroll cases, got {verified_scroll_cases}"
    );

    Ok(())
}

#[test]
fn narrow_split_pane_paragraph_leading_edge_places_caret_not_drag_handle() -> Result<()> {
    let harness = SplitHarness::open(1280, 800, 1.0, true, false)?;
    let (_, para) = harness
        .find_element_opt("pane.0/page.block.p-1")?
        .context("expected left pane paragraph p-1")?;

    // Hover the paragraph text so the narrow-gutter drag handle mounts and overlaps the first 4 px.
    harness.move_to(point(px(para.x + 60.0), px(para.y + 10.0)));
    let (_, dh) = harness
        .find_element_opt("pane.0/overlay.drag_handle")?
        .context("expected drag handle for paragraph p-1")?;
    assert!(
        dh.x + dh.width > para.x + 3.0,
        "narrow split pane must exercise 4 px handle/paragraph overlap (dh={dh:?}, para={para:?})"
    );

    // Moving into and clicking the first 4 px of the paragraph must keep the text cursor and place
    // the text caret rather than hijacking into DragHandlePress.
    let edge = point(px(para.x + 0.5), px(para.y + 10.0));
    harness.move_to(edge);
    assert_ne!(
        harness.cursor_style()?,
        Some(CursorStyle::OpenHand),
        "paragraph leading edge must not show grab cursor"
    );
    harness.click(edge);
    assert!(
        harness
            .find_element_opt("pane.0/page.block_selection")?
            .is_none(),
        "paragraph leading edge click must not select whole block"
    );
    assert!(
        harness
            .find_element_opt("pane.0/overlay.format_toolbar")?
            .is_none(),
        "paragraph leading edge click must not open format toolbar"
    );
    let (anchor, blocks) = harness
        .pane_selection(0)?
        .context("expected pane 0 editor selection")?;
    assert_eq!(
        anchor,
        Some(("p-1".to_string(), 0)),
        "paragraph leading edge click must place text caret at start of p-1"
    );
    assert!(
        blocks.is_empty(),
        "paragraph leading edge click must not populate block_selection"
    );

    // Clicking the gutter slot outside the paragraph still grabs and selects the block.
    let gutter = point(px(dh.x + (para.x - dh.x) * 0.5), px(dh.y + dh.height * 0.5));
    harness.move_to(gutter);
    assert_eq!(
        harness.cursor_style()?,
        Some(CursorStyle::OpenHand),
        "gutter slot must still show grab cursor"
    );
    harness.click(gutter);
    assert!(
        harness
            .find_element_opt("pane.0/page.block_selection")?
            .is_some(),
        "gutter drag-handle click must select paragraph block"
    );

    Ok(())
}
