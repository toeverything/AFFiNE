//! Narrow-split width clipping, two-row bottom toolbar clearance, short-viewport scrolling,
//! and unplaceable-viewport auto-close regressions for `HostActionSurface::EdgelessSelection`
//! anchored panels.

use std::cell::Cell;
use std::rc::Rc;

use ui::{PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point, px};
use ui_tokens::ThemeMode;

use super::edgeless_anchored_panel::{EDGELESS_PADDING, open_edgeless_shell, seed_shape};
use crate::split_view::DocViewMode;

#[test]
fn edgeless_anchored_panel_narrow_split_clips_fixed_width_without_blocking_neighbor_pane() {
    let panel_size = Rc::new(Cell::new((320.0, 240.0)));
    let (ui, _, _, _) = open_edgeless_shell(ThemeMode::Light, 768, 800, panel_size);
    seed_shape(&ui, "shape-narrow-left", "[40,220,90,70]");

    ui.shell(|shell, _, cx| {
        shell.state.sidebar.open = true;
        shell.state.open_split_edgeless_for_active_doc();
        for pane in &mut shell.state.split.panes {
            pane.set_mode(DocViewMode::Edgeless);
        }
        shell.state.split.focus_pane(0);
        cx.notify();
    });
    ui.frame();
    ui.platform
        .advance_clock(std::time::Duration::from_millis(500));
    ui.frame();

    let (pane0, pane1) = ui.shell(|shell, _, _| {
        (
            shell
                .editor_host()
                .pane_entity(shell.state.split.panes[0].id)
                .unwrap(),
            shell
                .editor_host()
                .pane_entity(shell.state.split.panes[1].id)
                .unwrap(),
        )
    });
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-narrow-left".into()], cx);
        });
        pane1.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-narrow-left".into()], cx);
        });
    });
    ui.frame();

    ui.click("pane.0/chrome.edgeless_element_toolbar.contrib.canvas_panel");

    let (panel_bounds, pane0_canvas, pane1_canvas) = ui.shell(|_, window, cx| {
        let snap = window.frame_snapshot();
        let panel = snap.elements["desktop.anchored_panel"].bounds;
        let (c0, _, _) = pane0
            .read(cx)
            .edgeless_selection_panel_bounds(window)
            .expect("pane 0 canvas bounds");
        let (c1, _, _) = pane1
            .read(cx)
            .edgeless_selection_panel_bounds(window)
            .expect("pane 1 canvas bounds");
        (panel, c0, c1)
    });
    let pane0_left = f32::from(pane0_canvas.origin.x);
    let pane0_right = pane0_left + f32::from(pane0_canvas.size.width);
    let pane1_left = f32::from(pane1_canvas.origin.x);
    assert!(
        pane0_right - pane0_left < 320.0,
        "precondition: narrow split left pane must be narrower than 320px fixed panel, got {}px",
        pane0_right - pane0_left
    );
    assert!(
        panel_bounds.x >= pane0_left + EDGELESS_PADDING - 1.0,
        "panel must stay right of pane 0 left inset: {panel_bounds:?}, pane0_left={pane0_left}"
    );
    assert!(
        panel_bounds.x + panel_bounds.width <= pane0_right - EDGELESS_PADDING + 1.0,
        "fixed-width 320px panel must clamp to pane 0 right inset ({pane0_right}), got {panel_bounds:?}"
    );
    assert!(
        panel_bounds.x + panel_bounds.width <= pane1_left + 0.5,
        "panel must not bleed into neighbor pane 1 (left={pane1_left}), got {panel_bounds:?}"
    );

    // Clicking inside the neighbor right pane where an unclipped 320px panel would have bled must
    // still reach the shell/neighbor pane (dismissing the left pane's panel instead of being
    // swallowed by an overflowing panel hitbox).
    let bleed_x = pane1_left + 20.0;
    let bleed_y = panel_bounds.y + 40.0;
    ui.window.simulate_click(point(px(bleed_x), px(bleed_y)));
    ui.frame();
    assert!(
        !ui.has("desktop.anchored_panel"),
        "clicking neighbor pane at ({bleed_x}, {bleed_y}) must not be intercepted by clipped panel"
    );
}

#[test]
fn edgeless_anchored_panel_narrow_split_clears_two_row_bottom_bars() {
    let panel_size = Rc::new(Cell::new((200.0, 560.0)));
    let (ui, _, _, _) = open_edgeless_shell(ThemeMode::Light, 768, 420, panel_size);
    seed_shape(&ui, "shape-two-row-bars", "[40,120,90,70]");

    ui.shell(|shell, _, cx| {
        shell.state.sidebar.open = true;
        shell.state.open_split_edgeless_for_active_doc();
        for pane in &mut shell.state.split.panes {
            pane.set_mode(DocViewMode::Edgeless);
        }
        shell.state.split.focus_pane(0);
        cx.notify();
    });
    ui.frame();
    ui.platform
        .advance_clock(std::time::Duration::from_millis(500));
    ui.frame();

    let pane0 = ui.shell(|shell, _, _| {
        shell
            .editor_host()
            .pane_entity(shell.state.split.panes[0].id)
            .unwrap()
    });
    ui.app(|cx| {
        pane0.update(cx, |v, cx| {
            v.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-two-row-bars".into()], cx);
        });
    });
    ui.frame();

    ui.click("pane.0/chrome.edgeless_element_toolbar.contrib.canvas_panel");

    let (panel_bounds, toolbar_bounds, zoom_bounds) = ui.shell(|_, window, _| {
        let snap = window.frame_snapshot();
        (
            snap.elements["desktop.anchored_panel"].bounds,
            snap.elements
                .get("pane.0/chrome.edgeless_toolbar")
                .map(|el| el.bounds),
            snap.elements
                .get("pane.0/chrome.edgeless_zoom")
                .map(|el| el.bounds),
        )
    });
    let panel_bottom = panel_bounds.y + panel_bounds.height;
    assert!(
        toolbar_bounds.is_some() || zoom_bounds.is_some(),
        "precondition: at least one Edgeless bottom bar must be rendered in pane 0"
    );
    if let Some(tb) = toolbar_bounds {
        assert!(
            panel_bottom <= tb.y + 0.5,
            "panel bottom ({panel_bottom}) must not overlap chrome.edgeless_toolbar ({tb:?})"
        );
    }
    if let Some(zb) = zoom_bounds {
        assert!(
            panel_bottom <= zb.y + 0.5,
            "panel bottom ({panel_bottom}) must not overlap chrome.edgeless_zoom ({zb:?})"
        );
    }
}

#[test]
fn edgeless_anchored_panel_short_viewport_scrolls_and_unplaceable_auto_closes() {
    let panel_size = Rc::new(Cell::new((280.0, 360.0)));
    let (ui, _, _, last_row_clicks) = open_edgeless_shell(ThemeMode::Light, 1280, 220, panel_size);
    seed_shape(&ui, "shape-short-220", "[180,30,120,60]");

    ui.view(|view, _, cx| {
        view.reveal_linked_edgeless_selection(Vec::new(), vec!["shape-short-220".into()], cx);
    });
    ui.frame();
    assert!(ui.has("chrome.edgeless_element_toolbar.contrib.canvas_panel"));

    ui.click("chrome.edgeless_element_toolbar.contrib.canvas_panel");
    assert!(ui.has("desktop.anchored_panel"));
    assert!(!ui.has("chrome.edgeless_element_toolbar"));

    let (panel_bounds, toolbar_top) = ui.shell(|_, window, _| {
        let snap = window.frame_snapshot();
        let panel = snap.elements["desktop.anchored_panel"].bounds;
        let tb = snap
            .elements
            .get("chrome.edgeless_toolbar")
            .map(|e| e.bounds.y);
        (panel, tb)
    });
    assert!(
        panel_bounds.height >= 24.0 && panel_bounds.height < 360.0,
        "short 1280x220 viewport must clamp panel to a non-zero scrollable height, got {panel_bounds:?}"
    );
    if let Some(tb_y) = toolbar_top {
        assert!(
            panel_bounds.y + panel_bounds.height <= tb_y + 0.5,
            "short-viewport panel must stay above bottom toolbar (y={tb_y}), got {panel_bounds:?}"
        );
    }

    // Scroll to the bottom of the clamped panel and click the last row.
    let panel_center = point(
        px(panel_bounds.x + panel_bounds.width * 0.5),
        px(panel_bounds.y + panel_bounds.height * 0.5),
    );
    ui.window.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: panel_center,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-600.0))),
        modifiers: ui::Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    ui.frame();

    let last_row = ui.shell(|_, window, _| {
        window
            .frame_snapshot()
            .elements
            .get("test.canvas_panel.last_row")
            .map(|e| e.bounds)
            .expect("last row snapshot")
    });
    let click_y = (last_row.y + last_row.height * 0.5).clamp(
        panel_bounds.y + 4.0,
        panel_bounds.y + panel_bounds.height - 4.0,
    );
    ui.window
        .simulate_click(point(px(last_row.x + last_row.width * 0.5), px(click_y)));
    ui.frame();
    assert_eq!(
        last_row_clicks.get(),
        1,
        "scrolling a 1280x220 clamped panel must make its last row clickable"
    );

    // Shrink to an unplaceable extreme viewport height where no >=24px room exists above the
    // bottom toolbar: panel must auto-close and release Edgeless element toolbar suppression.
    let mut hw = ui.window.clone();
    ui::PlatformWindow::resize(&mut hw, ui::size(px(1280.0), px(140.0)));
    ui.frame();
    assert!(
        !ui.has("desktop.anchored_panel"),
        "unplaceable extreme viewport must auto-close anchored panel instead of leaving a 0px ghost"
    );

    // Restoring normal height confirms element toolbar suppression was released on auto-close.
    ui::PlatformWindow::resize(&mut hw, ui::size(px(1280.0), px(800.0)));
    ui.frame();
    assert!(
        ui.has("chrome.edgeless_element_toolbar"),
        "element toolbar must reappear after unplaceable auto-close"
    );
}
