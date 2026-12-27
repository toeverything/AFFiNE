use super::*;
use crate::DocViewMode;

#[test]
fn docked_sidebar_resize_handle_clears_narrow_split_journal_page_button() {
    for direction in [ui::Direction::Ltr, ui::Direction::Rtl] {
        let app = TestShell::at_size(768, 800, false);
        app.shell(|view, window, cx| {
            let journal_id = view.state.open_today_journal();
            assert!(!journal_id.is_empty(), "today journal must open");
            view.state.inspector_tab = None;
            view.state.sidebar.open = true;
            view.state.sidebar.width = 248.0;
            view.state
                .split
                .active_mut()
                .set_mode(DocViewMode::Edgeless);
            view.state.open_doc_in_split("doc-sync");
            window.set_root_layout_direction(direction);
            cx.notify();
        });
        app.frame();

        let (page_btn, handle) = app.shell(|_, window, _| {
            let snap = window.frame_snapshot();
            let page_btn = snap.elements["desktop.topbar.mode.page"].bounds;
            let handle = snap.elements["desktop.sidebar.resize"].bounds;
            (page_btn, handle)
        });

        // The docked resize handle starts below the pane topbar (`top + HEADER_HEIGHT`), so it
        // never overlaps the first pane's Page mode button at narrow split widths.
        assert!(
            handle.y >= page_btn.bottom() - 0.01,
            "{direction:?}: handle {handle:?} must start below page button {page_btn:?}"
        );

        // Clicking 1 px inside the leading edge of the first pane's Page button switches back
        // to Page mode without starting a resize or collapsing the sidebar.
        let click_x = match direction {
            ui::Direction::Ltr => page_btn.x + 1.0,
            ui::Direction::Rtl => page_btn.right() - 1.0,
        };
        let click_pt = point(px(click_x), px(page_btn.y + page_btn.height * 0.5));
        app.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: click_pt,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            }));
        app.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: click_pt,
                modifiers: Modifiers::none(),
                click_count: 1,
            }));
        app.frame();

        app.shell(|view, _, _| {
            assert_eq!(
                view.state.split.panes[0].active_mode(),
                DocViewMode::Page,
                "{direction:?}: leading-edge click on Page button must switch to Page"
            );
            assert!(
                view.state.sidebar.open,
                "{direction:?}: clicking Page button must not collapse sidebar"
            );
            assert!(
                !view.is_resizing_panels(),
                "{direction:?}: clicking Page button must not start resize"
            );
        });

        // Dragging and clicking desktop.sidebar.resize below HEADER_HEIGHT still widens and
        // collapses the docked sidebar normally.
        let handle_pt = point(px(handle.x + handle.width * 0.5), px(handle.y + 40.0));
        let drag_dx = match direction {
            ui::Direction::Ltr => 48.0,
            ui::Direction::Rtl => -48.0,
        };
        app.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: handle_pt,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            }));
        app.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(handle_pt.x + px(drag_dx), handle_pt.y),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            }));
        app.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: point(handle_pt.x + px(drag_dx), handle_pt.y),
                modifiers: Modifiers::none(),
                click_count: 1,
            }));
        app.frame();
        app.shell(|view, _, _| {
            assert!(
                view.state.sidebar.width > 280.0,
                "{direction:?}: dragging handle below header must widen sidebar, got {}",
                view.state.sidebar.width
            );
            assert!(view.state.sidebar.open);
        });

        let handle_after = app.shell(|_, window, _| {
            window.frame_snapshot().elements["desktop.sidebar.resize"].bounds
        });
        let collapse_pt = point(
            px(handle_after.x + handle_after.width * 0.5),
            px(handle_after.y + 40.0),
        );
        app.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: collapse_pt,
                modifiers: Modifiers::none(),
                click_count: 1,
                first_mouse: false,
            }));
        app.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: collapse_pt,
                modifiers: Modifiers::none(),
                click_count: 1,
            }));
        app.frame();
        app.shell(|view, _, _| {
            assert!(
                !view.state.sidebar.open,
                "{direction:?}: clicking handle below header must still collapse sidebar"
            );
        });
    }
}
