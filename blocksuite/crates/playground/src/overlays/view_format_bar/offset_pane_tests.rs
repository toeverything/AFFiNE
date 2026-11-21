//! The formatting toolbar inside an editor pane that a host offsets beside a sidebar.

use std::{cell::Cell, rc::Rc};

use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px,
    size,
};

use crate::{
    PlaygroundOptions, PlaygroundView,
    overlays::{ActiveSelection, OverlayEvent},
    theme::register_bundled_fonts,
};

/// A host that puts the editor in an offset pane beside a sidebar that opens its own menu on a
/// right press, like the desktop workbench.
#[test]
fn format_toolbar_in_an_offset_pane_keeps_menus_inside_and_passes_outside_right_presses() {
    use ui::{
        Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent, Keystroke, Modifiers,
        MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, PlatformInput, Render,
        Styled as _, Window, div,
    };

    struct Host {
        editor: Entity<PlaygroundView>,
        sidebar_menus: Rc<Cell<u32>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let menus = self.sidebar_menus.clone();
            div()
                .relative()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(px(240.0))
                        .h(px(740.0))
                        .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                            menus.set(menus.get() + 1);
                            cx.stop_propagation();
                        }),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(240.0))
                        .top(px(84.0))
                        .w(px(900.0))
                        .h(px(620.0))
                        .child(self.editor.clone()),
                )
        }
    }

    let platform = HeadlessPlatform::new(1140, 740, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
        register_bundled_fonts(cx).unwrap();
    });
    let sidebar_menus = Rc::new(Cell::new(0));
    let win = app.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1140.0), px(740.0)),
                ))),
                ..Default::default()
            },
            |_, cx| {
                let editor = cx.new(|cx| {
                    let mut editor = PlaygroundView::with_options(
                        PlaygroundOptions {
                            hide_chrome: true,
                            ..Default::default()
                        },
                        cx,
                    );
                    editor.set_embedded_bounds(900.0, 620.0);
                    editor
                });
                cx.new(|_| Host {
                    editor,
                    sidebar_menus: sidebar_menus.clone(),
                })
            },
        )
        .unwrap()
    });
    let hw = platform.windows().pop().unwrap();
    let settle = || {
        hw.request_frame();
        platform.run_until_parked();
        platform.advance_clock(std::time::Duration::from_millis(200));
        platform.run_until_parked();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        })
    };
    let editor = |f: &dyn Fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>)| {
        app.update(|cx| {
            win.update(cx, |host, window, cx| {
                host.editor.update(cx, |view, cx| f(view, window, cx));
            })
            .unwrap()
        });
    };
    let click = |frame: &ui::FrameSnapshot, id: &str, button: MouseButton| {
        let b = frame
            .elements
            .get(id)
            .unwrap_or_else(|| panic!("{id} is not in the frame"))
            .bounds;
        let position = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
    };
    let right_press_sidebar = || {
        let position = point(px(120.0), px(300.0));
        hw.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Right,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }));
        hw.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Right,
            position,
            modifiers: Modifiers::default(),
            click_count: 1,
        }));
        platform.run_until_parked();
    };
    settle();

    // A selection in the lower part of the pane.
    let block = "showcase-numbered-2";
    editor(&|view, _, cx| {
        let y = view.flow_layout().unwrap().block(block).unwrap().y;
        view.scroll_y = (y - 620.0 * 0.72).max(0.0);
        cx.notify();
    });
    settle();
    editor(&|view, window, cx| {
        view.dispatch_overlay(
            OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: block.into(),
                start_utf16: 0,
                end_utf16: 6,
            })),
            window,
            cx,
        );
    });
    let frame = settle();
    click(
        &frame,
        "overlay.format_toolbar.highlight",
        MouseButton::Left,
    );
    settle();
    editor(&|view, window, cx| {
        view.dispatch_overlay(OverlayEvent::HighlightMenuScroll(-10_000.0), window, cx);
    });
    let frame = settle();
    let menu = frame.elements["overlay.format_toolbar.highlight_menu"].bounds;
    assert!(
        menu.x >= 240.0 && menu.y >= 84.0 && menu.y + menu.height <= 704.0,
        "menu {menu:?} leaves the pane"
    );
    let last = frame.elements["overlay.format_toolbar.highlight.background.grey"].bounds;
    assert!(
        last.y >= menu.y && last.y + last.height <= menu.y + menu.height,
        "last background row {last:?} is cut by the menu {menu:?}"
    );

    // Escape closes only the color menu, as in `editor-menu-button`; the toolbar stays.
    hw.dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers::default(),
            key: "escape".into(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    }));
    let frame = settle();
    assert!(
        !frame
            .elements
            .contains_key("overlay.format_toolbar.highlight_menu")
    );
    assert!(frame.elements.contains_key("overlay.format_toolbar"));

    // A right press outside the editor reaches the sidebar.
    right_press_sidebar();
    assert_eq!(sidebar_menus.get(), 1);
    // Also while the color menu is open.
    let frame = settle();
    click(
        &frame,
        "overlay.format_toolbar.highlight",
        MouseButton::Left,
    );
    let frame = settle();
    assert!(
        frame
            .elements
            .contains_key("overlay.format_toolbar.highlight_menu")
    );
    right_press_sidebar();
    assert_eq!(sidebar_menus.get(), 2);
}
