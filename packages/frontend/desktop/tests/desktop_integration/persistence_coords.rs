use std::collections::HashMap;

use affine_desktop::{DesktopAppState, DesktopShellView, register_desktop_fonts};
use ui::{
    AppContext, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

#[test]
fn persistence_clicks_hit_the_desktop_controls() {
    let script = include_str!("../../../hosts/web/scripts/verify-desktop-persistence.mjs");
    let (clicks, _) = script
        .split_once("const CLICKS = JSON.parse(`")
        .and_then(|(_, rest)| rest.split_once("`);"))
        .expect("click coordinates in the persistence script");
    let clicks: HashMap<String, [f32; 2]> =
        serde_json::from_str(clicks).expect("click coordinates");
    let (state, _) =
        DesktopAppState::open_local(&Default::default(), ThemeMode::Light, "2026-12-02", 0)
            .expect("open the showcase workspace");
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let shell = app.update(|cx| {
        register_desktop_fonts(cx).expect("desktop fonts");
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            },
            |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
        )
        .expect("desktop window")
    });
    let window = platform.windows().remove(0);
    let check = |id: &str| {
        window.request_frame();
        platform.run_until_parked();
        let [x, y] = clicks[id];
        let y = app
            .update(|cx| {
                shell.update(cx, |_, window, _| {
                    let frame = window.frame_snapshot();
                    // The web shell omits the native app tab strip.
                    let y = y + frame.elements["desktop.app_tabs"].bounds.height;
                    let b = frame.elements[id].bounds;
                    assert!(
                        b.x <= x && x < b.x + b.width && b.y <= y && y < b.y + b.height,
                        "{id}: ({x}, {y}) is outside {b:?}"
                    );
                    y
                })
            })
            .expect("desktop shell");
        point(px(x), px(y))
    };
    check("desktop.sidebar.new_page");
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                shell.state_mut().editor_settings.ask_new_doc_mode = true;
                cx.notify();
            })
            .expect("desktop shell");
    });
    let options = check("desktop.sidebar.new_doc_options");
    window.simulate_click(options);
    let edgeless = check("desktop.sidebar.new_edgeless");
    window.simulate_click(edgeless);
    check("desktop.topbar.title");
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                shell.state_mut().editor_settings.ask_new_doc_mode = false;
                cx.notify();
            })
            .expect("desktop shell");
    });
    window.simulate_click(check("desktop.sidebar.new_page"));
    check("desktop.topbar.title");
}
