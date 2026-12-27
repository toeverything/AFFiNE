//! The group header and `Select all` of a grouped document list report their states to the
//! harness (`expanded`, `select_mode`, `checked`).

use ui::{MouseMoveEvent, PlatformInput, point, px};
use ui_tokens::ThemeMode;

use super::tests::ExplorerShell;
use crate::DesktopAppState;

/// The states of `id` that the views recorded, as sorted `name=value` pairs.
fn state(shell: &ExplorerShell, id: &str) -> String {
    shell.update(|_, window, _| {
        let mut snap = window.frame_snapshot().clone();
        ui_kit::apply_snapshot_meta(&mut snap);
        let states = &snap.elements[id].state;
        let pairs = states
            .iter()
            .map(|(name, value)| format!("{name}={}", serde_json::to_string(value).unwrap()));
        pairs.collect::<Vec<_>>().join(" ")
    })
}

fn hover(shell: &ExplorerShell, x: f32, y: f32) {
    shell
        .window
        .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(y)),
            ..Default::default()
        }));
    shell.window.request_frame();
}

#[test]
fn group_controls_take_clicks_with_and_without_a_hover_frame() {
    let shell = ExplorerShell::open(
        1280,
        900,
        DesktopAppState::seed_showcase(ThemeMode::Light, "2026-11-28"),
    );
    let header = "desktop.explorer.group_header.2026-11-28";
    let select = "desktop.explorer.group_select.2026-11-28";
    let toggle = "desktop.explorer.group_toggle.2026-11-28";
    let label = "desktop.explorer.group_select_label.2026-11-28";
    let icon = "desktop.explorer.group_toggle_icon.2026-11-28";
    let opacity = |id| shell.update(|_, window, _| window.frame_snapshot().elements[id].opacity);
    shell.update(|_, window, _| {
        let elements = &window.frame_snapshot().elements;
        for id in [label, icon] {
            assert!(!elements[id].interactive, "{id}");
        }
        for id in [select, toggle] {
            assert!(elements[id].interactive, "{id}");
            assert_eq!(elements[id].opacity, 1.0, "{id}");
        }
    });
    // (action, hover first, header states, Select all states)
    let cases = [
        (
            None,
            false,
            "expanded=true",
            "checked=false expanded=true select_mode=false",
        ),
        (
            Some(toggle),
            false,
            "expanded=false",
            "checked=false expanded=false select_mode=false",
        ),
        (
            Some(toggle),
            true,
            "expanded=true",
            "checked=false expanded=true select_mode=false",
        ),
        (
            Some(select),
            false,
            "expanded=true",
            "checked=true expanded=true select_mode=true",
        ),
        (
            Some(select),
            true,
            "expanded=true",
            "checked=false expanded=true select_mode=true",
        ),
    ];
    for (click, hover_first, header_states, select_states) in cases {
        hover(&shell, 4.0, 400.0);
        assert_eq!(opacity(label), 0.0);
        assert_eq!(opacity(icon), 0.0);
        if let Some(id) = click {
            if hover_first {
                let bounds = shell.bounds(id);
                hover(&shell, bounds.x + bounds.width * 0.5, bounds.center_y());
                assert_eq!(opacity(label), 1.0);
                assert_eq!(opacity(icon), 1.0);
            }
            shell.click(id);
        }
        assert_eq!(state(&shell, header), header_states, "after {click:?}");
        assert_eq!(state(&shell, select), select_states, "after {click:?}");
        if select_states.starts_with("checked=true") {
            for doc in ["doc-arch", "doc-journal-today"] {
                assert!(shell.contains(&format!("desktop.explorer.selected.{doc}")));
            }
            assert!(shell.contains("desktop.explorer.selection.toolbar"));
        }
    }
}
