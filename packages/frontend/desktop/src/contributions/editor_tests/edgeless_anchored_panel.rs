//! Regression tests for `HostActionSurface::EdgelessSelection` anchored panel placement
//! (`right-start` / `left-start`, `16px` offset, `20px` padding, `100px` bottom toolbar reserve,
//! short-viewport vertical scrolling) and suppression/restoration of
//! `chrome.edgeless_element_toolbar` across dismiss paths and split panes.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use blocksuite_playground_doc::schema::SurfaceElementSpec;
use ui::{PlatformInput, Render, ScrollDelta, ScrollEvent, TouchPhase, point, prelude::*, px};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{
    DesktopAppState, WindowContributions,
    editor_host::tests::open_test_shell,
    split_view::DocViewMode,
    workbench::{APP_TABS_HEIGHT, HEADER_HEIGHT},
};

const CANVAS_PANEL_ACTION: &str = "contrib.canvas_panel";
const EDGELESS_OFFSET: f32 = 16.0;
pub(super) const EDGELESS_PADDING: f32 = 20.0;
const EDGELESS_TOOLBAR_RESERVE: f32 = 100.0;

struct SizedCanvasPanel {
    width: f32,
    height: f32,
    theme: ThemeMode,
    last_row_clicks: Rc<Cell<usize>>,
}

impl Render for SizedCanvasPanel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = crate::palette_for(self.theme);
        let rows = ((self.height - 44.0) / 34.0).max(2.0) as usize;
        let mut panel = ui::div()
            .w(px(self.width))
            .h(px(self.height))
            .flex()
            .flex_col()
            .flex_shrink(0.0)
            .gap(px(6.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.accent)
            .bg(palette.bg_elevated)
            .shadow(crate::theme_shadow(self.theme, "--affine-popover-shadow"))
            .child(
                ui::div()
                    .text_size(px(13.0))
                    .text_color(palette.accent)
                    .child("Canvas Action Panel"),
            );
        for idx in 1..=rows {
            let mut row = ui::div()
                .h(px(28.0))
                .flex_shrink(0.0)
                .px(px(8.0))
                .rounded(px(6.0))
                .bg(palette.bg_surface)
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(format!("Canvas option {idx}"));
            if idx == rows {
                let clicks = self.last_row_clicks.clone();
                row = row
                    .snapshot(ui::snap_id!("test.canvas_panel.last_row"), None)
                    .on_mouse_down(ui::MouseButton::Left, move |_, _, cx| {
                        clicks.set(clicks.get() + 1);
                        cx.stop_propagation();
                    });
            }
            panel = panel.child(row);
        }
        panel
    }
}

pub(super) fn open_edgeless_shell(
    theme: ThemeMode,
    width: u32,
    height: u32,
    panel_size: Rc<Cell<(f32, f32)>>,
) -> (
    Ui,
    Rc<RefCell<Option<ui::Bounds<ui::Pixels>>>>,
    Rc<RefCell<Option<PanelHandle>>>,
    Rc<Cell<usize>>,
) {
    let state = DesktopAppState::seed_showcase(theme, "2026-12-02");
    let (platform, app, handle, window) = open_test_shell(state, width, height);
    let ui = Ui {
        platform,
        app,
        handle,
        window,
    };
    ui.frame();

    let recorded_anchor: Rc<RefCell<Option<ui::Bounds<ui::Pixels>>>> = Rc::default();
    let recorded_panel: Rc<RefCell<Option<PanelHandle>>> = Rc::default();
    let last_row_clicks = Rc::new(Cell::new(0usize));
    let anchor_cb = recorded_anchor.clone();
    let panel_cb = recorded_panel.clone();
    let size_cb = panel_size.clone();
    let clicks_cb = last_row_clicks.clone();
    ui.shell(|shell, _, cx| {
        let mut slots = WindowContributions { shell };
        slots.add_editor_action(EditorAction {
            action: HostAction {
                id: CANVAS_PANEL_ACTION,
                label: "Panel",
                description: "Open an anchored canvas panel.",
                group: "Tools",
                icon: icons::INFORMATION.name,
                keywords: &[],
                ..HostAction::default()
            },
            format_toolbar: false,
            slash_menu: false,
            empty_paragraph: false,
            edgeless_selection: true,
            code_block_toolbar: false,
            image_block_toolbar: false,
            visible: None,
            run: Rc::new(move |event, cx| {
                *anchor_cb.borrow_mut() = Some(event.anchor);
                *panel_cb.borrow_mut() = Some(event.panel.clone());
                let (w, h) = size_cb.get();
                let last_row_clicks = clicks_cb.clone();
                Some(
                    cx.new(|_| SizedCanvasPanel {
                        width: w,
                        height: h,
                        theme,
                        last_row_clicks,
                    })
                    .into(),
                )
            }),
        });
        cx.notify();
    });
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    (ui, recorded_anchor, recorded_panel, last_row_clicks)
}

pub(super) fn seed_shape(ui: &Ui, id: &str, xywh: &str) {
    ui.view(|view, _, cx| {
        view.edit_page(cx, |page| {
            let sid = page.ensure_surface_block(1)?;
            page.add_surface_element(
                &sid,
                id,
                "z9",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: xywh.into(),
                    seed: 7,
                    filled: true,
                    text: Some("Canvas Item".into()),
                },
                2,
            )?;
            Ok(())
        })
        .unwrap();
    });
    ui.frame();
}

#[test]
fn edgeless_anchored_panel_hides_element_toolbar_and_restores_across_dismiss_paths() {
    let panel_size = Rc::new(Cell::new((320.0, 240.0)));
    let (ui, _, last_panel, _) = open_edgeless_shell(ThemeMode::Light, 1280, 800, panel_size);
    seed_shape(&ui, "shape-hide-test", "[400,220,180,110]");
    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-hide-test".into()], cx);
    });
    ui.frame();
    assert!(ui.has("chrome.edgeless_element_toolbar"));
    assert!(ui.has("chrome.edgeless_element_toolbar.contrib.canvas_panel"));

    // 1. Opening the anchored panel hides `chrome.edgeless_element_toolbar` and clears hitboxes.
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(!ui.has("chrome.edgeless_element_toolbar"));

    // 2. Closing via `PanelHandle::close` restores `chrome.edgeless_element_toolbar`.
    let handle = last_panel.borrow().clone().expect("panel handle");
    ui.app(|cx| handle.close(cx));
    ui.frame();
    assert!(!ui.has("desktop.anchored_panel"));
    assert!(ui.has("chrome.edgeless_element_toolbar"));

    // 3. Closing via `Escape` restores `chrome.edgeless_element_toolbar`.
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(!ui.has("chrome.edgeless_element_toolbar"));
    ui.key("escape");
    ui.frame();
    assert!(!ui.has("desktop.anchored_panel"));
    assert!(ui.has("chrome.edgeless_element_toolbar"));

    // 4. Closing via outside click on desktop chrome restores `chrome.edgeless_element_toolbar`
    // while keeping the canvas selection intact.
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(!ui.has("chrome.edgeless_element_toolbar"));
    ui.window
        .simulate_click(point(px(300.0), px(APP_TABS_HEIGHT + 16.0)));
    ui.frame();
    assert!(!ui.has("desktop.anchored_panel"));
    assert!(ui.has("chrome.edgeless_element_toolbar"));

    // 5. Mode switch (`Edgeless -> Page -> Edgeless`) closes stale panel and never leaves
    // `chrome.edgeless_element_toolbar` stuck suppressed.
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(!ui.has("chrome.edgeless_element_toolbar"));
    ui.shell(|shell, _, cx| {
        shell.state.split.active_mut().set_mode(DocViewMode::Page);
        cx.notify();
    });
    ui.frame();
    assert!(!ui.has("desktop.anchored_panel"));
    ui.shell(|shell, _, cx| {
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    assert!(ui.has("chrome.edgeless_element_toolbar"));
}

#[test]
fn edgeless_anchored_panel_split_pane_isolation() {
    let panel_size = Rc::new(Cell::new((280.0, 200.0)));
    let (ui, _, _, _) = open_edgeless_shell(ThemeMode::Light, 1280, 800, panel_size);
    seed_shape(&ui, "shape-split-test", "[400,220,160,100]");
    ui.shell(|shell, _, cx| {
        shell.state.open_split_edgeless_for_active_doc();
        shell.state.split.panes[1].set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    let (pane0, pane1) = ui.shell(|shell, _, _| {
        let p0 = shell
            .editor_host()
            .pane_entity(shell.state.split.panes[0].id)
            .unwrap();
        let p1 = shell
            .editor_host()
            .pane_entity(shell.state.split.panes[1].id)
            .unwrap();
        (p0, p1)
    });
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-split-test".into()], cx);
        });
        pane1.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-split-test".into()], cx);
        });
    });
    ui.frame();
    assert!(ui.has("pane.0/chrome.edgeless_element_toolbar"));
    assert!(ui.has("pane.1/chrome.edgeless_element_toolbar"));

    // Opening the panel from pane 0 suppresses only pane 0's toolbar, leaving pane 1 visible.
    ui.click("pane.0/chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(!ui.has("pane.0/chrome.edgeless_element_toolbar"));
    assert!(ui.has("pane.1/chrome.edgeless_element_toolbar"));

    // Opening the panel from pane 1 restores pane 0's toolbar and suppresses pane 1's toolbar.
    ui.click("pane.1/chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(ui.has("pane.0/chrome.edgeless_element_toolbar"));
    assert!(!ui.has("pane.1/chrome.edgeless_element_toolbar"));
}

#[test]
fn edgeless_anchored_panel_placement_right_start_flip_left_bottom_reserve_and_short_scroll() {
    let panel_size = Rc::new(Cell::new((320.0, 240.0)));
    let (ui, recorded_anchor, last_panel, _) =
        open_edgeless_shell(ThemeMode::Light, 1280, 800, panel_size.clone());
    seed_shape(&ui, "shape-place", "[400,220,160,100]");
    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-place".into()], cx);
    });
    ui.frame();

    // 1. Default `right-start` when right side has room: `panel.x == anchor.right() + 16`,
    // `panel.y == anchor.top`, clear of bottom `chrome.edgeless_toolbar`.
    ui.view(|view, _, cx| {
        view.set_edgeless_camera(300.0, 120.0, 1.0, cx);
    });
    ui.frame();
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    let anchor = recorded_anchor.borrow().expect("recorded anchor");
    let (panel_b, bar_b) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["desktop.anchored_panel"].bounds,
            els["chrome.edgeless_toolbar"].bounds,
        )
    });
    let anchor_right = f32::from(anchor.origin.x) + f32::from(anchor.size.width);
    let anchor_top = f32::from(anchor.origin.y);
    assert!(
        (panel_b.x - (anchor_right + EDGELESS_OFFSET)).abs() <= 2.0,
        "right-start expected x={}, got {}",
        anchor_right + EDGELESS_OFFSET,
        panel_b.x
    );
    assert!(
        (panel_b.y - anchor_top).abs() <= 2.0,
        "right-start expected y={anchor_top}, got {}",
        panel_b.y
    );
    assert!(
        panel_b.y + panel_b.height <= 800.0 - EDGELESS_TOOLBAR_RESERVE - EDGELESS_PADDING + 1.0,
        "panel must stay above bottom toolbar reserve: bottom={}",
        panel_b.y + panel_b.height
    );
    assert!(
        panel_b.y + panel_b.height <= bar_b.y + 1.0,
        "panel must not overlap chrome.edgeless_toolbar"
    );
    let handle = last_panel.borrow().clone().unwrap();
    ui.app(|cx| handle.close(cx));
    ui.frame();

    // 2. Flip to `left-start` when the element sits near the right edge of the viewport.
    ui.view(|view, _, cx| {
        // Shift camera left so shape x=400..560 sits near right edge (~1060..1220).
        view.set_edgeless_camera(-400.0, 120.0, 1.0, cx);
    });
    ui.frame();
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    let anchor_r = recorded_anchor.borrow().expect("recorded right anchor");
    let panel_l =
        ui.shell(|_, window, _| window.frame_snapshot().elements["desktop.anchored_panel"].bounds);
    let anchor_left = f32::from(anchor_r.origin.x);
    assert!(
        ((panel_l.x + panel_l.width) - (anchor_left - EDGELESS_OFFSET)).abs() <= 2.0,
        "left-start expected right={}, got {}",
        anchor_left - EDGELESS_OFFSET,
        panel_l.x + panel_l.width
    );
    assert!(panel_l.x >= EDGELESS_PADDING - 1.0);
    let handle = last_panel.borrow().clone().unwrap();
    ui.app(|cx| handle.close(cx));
    ui.frame();

    // 3. Bottom `100px` toolbar reserve + upward shift when element sits near the bottom.
    ui.view(|view, _, cx| {
        // Shift camera up so shape y=220..320 lands near y=540..640 on screen.
        view.set_edgeless_camera(300.0, -220.0, 1.0, cx);
    });
    ui.frame();
    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    let (panel_shifted, bar_b2) = ui.shell(|_, window, _| {
        let els = &window.frame_snapshot().elements;
        (
            els["desktop.anchored_panel"].bounds,
            els["chrome.edgeless_toolbar"].bounds,
        )
    });
    let safe_bottom = 800.0 - EDGELESS_TOOLBAR_RESERVE - EDGELESS_PADDING;
    assert!(
        panel_shifted.y + panel_shifted.height <= safe_bottom + 1.0,
        "bottom-anchored panel must shift up to <= {safe_bottom}, got bottom={}",
        panel_shifted.y + panel_shifted.height
    );
    assert!(
        panel_shifted.y + panel_shifted.height <= bar_b2.y + 1.0,
        "shifted panel must not cover chrome.edgeless_toolbar (bar_y={})",
        bar_b2.y
    );
    assert!(
        panel_shifted.y >= APP_TABS_HEIGHT + HEADER_HEIGHT + EDGELESS_PADDING - 1.0,
        "shifted panel must stay below top chrome + 20px"
    );

    // 4. Short viewport (`1280x420`) with tall panel (`560px`): clamps to safe height,
    // scrolls via wheel to reveal and click the last row, and never pans the Edgeless canvas.
    let short_size = Rc::new(Cell::new((320.0, 560.0)));
    let (short_ui, _, _, last_row_clicks) =
        open_edgeless_shell(ThemeMode::Light, 1280, 420, short_size);
    seed_shape(&short_ui, "shape-short", "[400,160,160,90]");
    short_ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-short".into()], cx);
    });
    short_ui.frame();
    short_ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    let (short_panel, cam_before) = short_ui.shell(|shell, window, cx| {
        let b = window.frame_snapshot().elements["desktop.anchored_panel"].bounds;
        let pane = shell.state.split.active().id;
        let cam = shell
            .editor_host()
            .pane_entity(pane)
            .unwrap()
            .read(cx)
            .edgeless_camera();
        (b, cam)
    });
    let short_safe_top = APP_TABS_HEIGHT + HEADER_HEIGHT + EDGELESS_PADDING;
    let short_safe_bottom = 420.0 - EDGELESS_TOOLBAR_RESERVE - EDGELESS_PADDING;
    assert!(
        short_panel.height > 40.0,
        "short viewport must not collapse max_h <= 0"
    );
    assert!(
        short_panel.y >= short_safe_top - 1.0
            && short_panel.y + short_panel.height <= short_safe_bottom + 1.0,
        "short viewport panel must stay in [{short_safe_top}, {short_safe_bottom}], got {short_panel:?}"
    );
    short_ui
        .window
        .dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: point(
                px(short_panel.x + short_panel.width * 0.5),
                px(short_panel.y + short_panel.height * 0.5),
            ),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-600.0))),
            modifiers: ui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ui::ScrollSource::Pointer,
        }));
    short_ui.frame();
    let last_row_b = short_ui.shell(|_, window, _| {
        window.frame_snapshot().elements["test.canvas_panel.last_row"].bounds
    });
    assert!(
        last_row_b.y + last_row_b.height <= short_panel.y + short_panel.height + 1.0,
        "scrolled last row must sit inside the panel viewport: row={last_row_b:?} panel={short_panel:?}"
    );
    short_ui.window.simulate_click(point(
        px(last_row_b.x + last_row_b.width * 0.5),
        px(last_row_b.y + last_row_b.height * 0.5),
    ));
    short_ui.frame();
    assert_eq!(
        last_row_clicks.get(),
        1,
        "clicking scrolled last row inside clamped panel must trigger its handler"
    );
    let cam_after = short_ui.shell(|shell, _, cx| {
        let pane = shell.state.split.active().id;
        shell
            .editor_host()
            .pane_entity(pane)
            .unwrap()
            .read(cx)
            .edgeless_camera()
    });
    assert_eq!(
        cam_before, cam_after,
        "wheel scrolling a clamped anchored panel must not pan the Edgeless canvas"
    );

    // 5. Extreme short viewports (`1280x220` and `800x260`) must never overlap bottom
    // `chrome.edgeless_toolbar` or `chrome.edgeless_zoom`.
    for (w, h) in [(1280u32, 220u32), (800u32, 260u32)] {
        let tiny_size = Rc::new(Cell::new((280.0, 240.0)));
        let (tiny_ui, _, _, _) = open_edgeless_shell(ThemeMode::Light, w, h, tiny_size);
        seed_shape(&tiny_ui, "shape-tiny", "[400,120,140,80]");
        tiny_ui.view(|view, _, cx| {
            view.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-tiny".into()], cx);
        });
        tiny_ui.frame();
        tiny_ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
        tiny_ui.shell(|_, window, _| {
            let els = &window.frame_snapshot().elements;
            let panel_b = els["desktop.anchored_panel"].bounds;
            if let Some(tb) = els.get("chrome.edgeless_toolbar") {
                assert!(
                    panel_b.y + panel_b.height <= tb.bounds.y + 1.0,
                    "{w}x{h}: panel bottom {} must not overlap chrome.edgeless_toolbar y={}",
                    panel_b.y + panel_b.height,
                    tb.bounds.y
                );
            }
            if let Some(zoom) = els.get("chrome.edgeless_zoom") {
                assert!(
                    panel_b.y + panel_b.height <= zoom.bounds.y + 1.0,
                    "{w}x{h}: panel bottom {} must not overlap chrome.edgeless_zoom y={}",
                    panel_b.y + panel_b.height,
                    zoom.bounds.y
                );
            }
        });
    }
}

#[test]
fn edgeless_anchored_panel_stays_inside_split_pane_and_follows_camera_pan_zoom() {
    let panel_size = Rc::new(Cell::new((260.0, 200.0)));
    let (ui, _, _, _) = open_edgeless_shell(ThemeMode::Light, 1280, 800, panel_size);
    seed_shape(&ui, "shape-split-live", "[400,220,140,90]");
    ui.shell(|shell, _, cx| {
        shell.state.open_split_edgeless_for_active_doc();
        shell.state.split.panes[1].set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();

    let (pane0, pane0_left, pane0_right) = ui.shell(|shell, window, cx| {
        let p0 = shell
            .editor_host()
            .pane_entity(shell.state.split.panes[0].id)
            .unwrap();
        let (orig, sz) = p0.read(cx).canvas_rect(window);
        let left = f32::from(orig.x);
        (p0, left, left + f32::from(sz.width))
    });
    let pane0_w = pane0_right - pane0_left;
    // Place the shape near the right edge of pane 0 so `right-start` overflows pane 0 and must
    // flip to `left-start` inside pane 0 rather than crossing into pane 1.
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-split-live".into()], cx);
            v.set_edgeless_camera(560.0 - pane0_w + 40.0, 120.0, 1.0, cx);
        });
    });
    ui.frame();
    ui.click("pane.0/chrome.edgeless_element_toolbar.contrib.canvas_panel");
    let panel_before =
        ui.shell(|_, window, _| window.frame_snapshot().elements["desktop.anchored_panel"].bounds);
    assert!(
        panel_before.x >= pane0_left + EDGELESS_PADDING - 1.0
            && panel_before.x + panel_before.width <= pane0_right - EDGELESS_PADDING + 1.0,
        "split pane 0 panel must flip inside pane 0 [{pane0_left}, {pane0_right}], got {panel_before:?}"
    );

    // Panning and zooming pane 0 updates the anchored panel live to track the selection.
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.set_edgeless_camera(360.0, 60.0, 1.25, cx);
        });
    });
    ui.frame();
    let (panel_after, live_anchor) = ui.shell(|_, window, cx| {
        let b = window.frame_snapshot().elements["desktop.anchored_panel"].bounds;
        let (_, anchor, _) = pane0
            .read(cx)
            .edgeless_selection_panel_bounds(window)
            .expect("live anchor");
        (b, anchor)
    });
    assert!(
        (panel_after.x - panel_before.x).abs() > 20.0
            || (panel_after.y - panel_before.y).abs() > 20.0,
        "anchored panel must move live when Edgeless camera pans/zooms: before={panel_before:?} after={panel_after:?}"
    );
    let anchor_top = f32::from(live_anchor.origin.y);
    let anchor_bottom = anchor_top + f32::from(live_anchor.size.height);
    assert!(
        (panel_after.y - anchor_top).abs() <= 2.0
            || (panel_after.y - (anchor_bottom + EDGELESS_OFFSET)).abs() <= 2.0,
        "anchored panel y={} must track live anchor top={anchor_top} or bottom-start={}",
        panel_after.y,
        anchor_bottom + EDGELESS_OFFSET
    );

    // Opening both docked left sidebar and right inspector keeps the panel inside the target
    // pane's live canvas bounds (never overlapping sidebar or inspector).
    ui.shell(|shell, _, cx| {
        shell.state.sidebar.open = true;
        shell.state.inspector_tab = Some(crate::state::DocInspectorTab::Outline);
        cx.notify();
    });
    ui.frame();
    let (panel_docked, canvas_docked) = ui.shell(|_, window, cx| {
        let b = window.frame_snapshot().elements["desktop.anchored_panel"].bounds;
        let (canvas, _, _) = pane0
            .read(cx)
            .edgeless_selection_panel_bounds(window)
            .expect("live canvas with sidebars");
        (b, canvas)
    });
    let dock_left = f32::from(canvas_docked.origin.x);
    let dock_right = dock_left + f32::from(canvas_docked.size.width);
    assert!(
        panel_docked.x >= dock_left + EDGELESS_PADDING - 1.0
            && panel_docked.x + panel_docked.width <= dock_right - EDGELESS_PADDING + 1.0,
        "panel must stay inside canvas [{dock_left}, {dock_right}] with sidebars open: {panel_docked:?}"
    );

    // Folding split view (<640px) while pane 1 is active hides pane 0, closes the orphaned
    // panel, and restores pane 0's Edgeless element toolbar suppression.
    ui.shell(|shell, _, cx| {
        shell.state.split.focus_pane(1);
        cx.notify();
    });
    let mut hw = ui.window.clone();
    ui::PlatformWindow::resize(&mut hw, ui::size(px(560.0), px(800.0)));
    ui.frame();
    ui.frame();
    ui.shell(|_, window, _| {
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("desktop.anchored_panel"),
            "folded inactive split pane must close orphaned anchored panel"
        );
    });
    // Expanding back to split width confirms pane 0's Edgeless element toolbar suppression was
    // cleared when the orphaned panel closed.
    ui::PlatformWindow::resize(&mut hw, ui::size(px(1280.0), px(800.0)));
    ui.frame();
    ui.shell(|_, window, _| {
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("pane.0/chrome.edgeless_element_toolbar"),
            "pane 0 Edgeless element toolbar must reappear once orphaned panel closes"
        );
    });
}

#[test]
fn edgeless_anchored_panel_realigns_same_frame_on_sidebar_toggle_and_resize() {
    let panel_size = Rc::new(Cell::new((260.0, 200.0)));
    let (ui, _, _, _) = open_edgeless_shell(ThemeMode::Light, 1280, 800, panel_size);
    seed_shape(&ui, "shape-left-sidebar", "[20,220,100,80]");
    ui.shell(|shell, _, cx| {
        shell.state.sidebar.open = false;
        cx.notify();
    });
    ui.frame();
    ui.platform
        .advance_clock(std::time::Duration::from_millis(500));
    let pane0 = ui.shell(|shell, _, _| {
        shell
            .editor_host()
            .pane_entity(shell.state.split.panes[0].id)
            .unwrap()
    });
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-left-sidebar".into()], cx);
        });
    });
    ui.frame();
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.set_edgeless_camera(0.0, 100.0, 1.0, cx);
        });
    });
    ui.frame();
    ui.click("pane.0/chrome.edgeless_element_toolbar.contrib.canvas_panel");

    let initial_panel =
        ui.shell(|_, window, _| window.frame_snapshot().elements["desktop.anchored_panel"].bounds);
    assert!(
        initial_panel.x < 248.0,
        "precondition: with sidebar closed, panel should start left of 248px, got {initial_panel:?}"
    );

    // Open docked left sidebar: start the motion, then jump to its settled width in ONE frame so
    // `embedded_rect_probe` shifts `canvas_left` from 0 -> >=200px during that single frame's
    // `prepaint`; `LiveEdgelessAnchoredPanel` must shift right on that exact same frame.
    ui.shell(|shell, _, cx| {
        shell.state.sidebar.open = true;
        cx.notify();
    });
    ui.frame();
    ui.platform
        .advance_clock(std::time::Duration::from_millis(500));
    ui.frame();
    let (after_sidebar, canvas_after_sidebar) = ui.shell(|_, window, cx| {
        let b = window.frame_snapshot().elements["desktop.anchored_panel"].bounds;
        let (canvas, _, _) = pane0
            .read(cx)
            .edgeless_selection_panel_bounds(window)
            .expect("live canvas after sidebar open");
        (b, canvas)
    });
    let sidebar_canvas_left = f32::from(canvas_after_sidebar.origin.x);
    assert!(
        sidebar_canvas_left >= 200.0,
        "precondition: docked sidebar should shift canvas left >= 200px, got {sidebar_canvas_left}"
    );
    assert!(
        after_sidebar.x >= sidebar_canvas_left + EDGELESS_PADDING - 1.0,
        "panel must shift right on Frame 1 when sidebar opens (canvas_left={sidebar_canvas_left}), got {after_sidebar:?}"
    );

    // Shrink window width and run ONLY ONE frame: panel must stay inside the narrower canvas.
    let mut hw = ui.window.clone();
    ui::PlatformWindow::resize(&mut hw, ui::size(px(720.0), px(800.0)));
    ui.frame();
    let (after_resize, canvas_after_resize) = ui.shell(|_, window, cx| {
        let b = window.frame_snapshot().elements["desktop.anchored_panel"].bounds;
        let (canvas, _, _) = pane0
            .read(cx)
            .edgeless_selection_panel_bounds(window)
            .expect("live canvas after resize");
        (b, canvas)
    });
    let resize_canvas_right =
        f32::from(canvas_after_resize.origin.x) + f32::from(canvas_after_resize.size.width);
    assert!(
        after_resize.x + after_resize.width <= resize_canvas_right - EDGELESS_PADDING + 1.0,
        "panel must stay within canvas right={resize_canvas_right} on Frame 1 after resize, got {after_resize:?}"
    );
}
