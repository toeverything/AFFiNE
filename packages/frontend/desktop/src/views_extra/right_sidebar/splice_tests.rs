use crate::workbench::{
    shell_splice_tests::shell_render_count,
    sidebar_retention_tests::{Harness, assert_pixels_eq, seed_multi_heading_state},
};

const SETTINGS: &str = "desktop.inspector.outline.settings";
const MENU: &str = "desktop.inspector.outline.settings_menu";
const SHOW_ICONS: &str = "desktop.inspector.outline.setting.show_icons";
const FIRST_HEADING_ICON: &str = "desktop.inspector.heading.ret-heading-0.type_icon";

#[test]
fn sidebar_splice_keeps_the_shell_on_repeated_outline_hover_and_scroll() {
    let (state, doc, _, _) = seed_multi_heading_state();
    let h = Harness::new(true, state);
    let workspace = h.active_workspace_id();
    h.hover(h.bounds("desktop.inspector.heading.ret-heading-0").center());
    h.settle();
    // Mount a fresh projection with the pointer already over a heading.
    h.shell(|shell, _, cx| {
        shell.retained_sidebars.clear_right();
        cx.notify();
    });
    h.settle();
    assert!(h.right_key_is_some());
    let start = shell_render_count();
    let right_before = h.render_counts().1;
    h.shell(|shell, _, cx| {
        shell
            .retained_sidebars
            .right_view
            .update(cx, |_, cx| cx.notify());
    });
    h.settle();
    assert!(
        h.render_counts().1 > right_before,
        "right_view local notify"
    );
    assert_eq!(shell_render_count() - start, 0, "right_view local notify");

    for heading in ["ret-heading-2", "ret-heading-0"] {
        let row = h.bounds(&format!("desktop.inspector.heading.{heading}"));
        let right_start = h.render_counts().1;
        h.hover(row.center());
        h.settle();
        assert_eq!(shell_render_count() - start, 0, "hover {heading}");
        assert!(h.render_counts().1 > right_start, "hover {heading}");

        let right_start = h.render_counts().1;
        let offset = h.outline_scroll_offset(&workspace, &doc);
        h.wheel(row.center(), 0.0, -16.0, false);
        h.settle();
        assert!(h.outline_scroll_offset(&workspace, &doc) > offset);
        assert!(h.render_counts().1 > right_start, "scroll {heading}");
        assert_eq!(shell_render_count() - start, 0, "scroll {heading}");
    }
}

fn outline_harness(retained: bool) -> Harness {
    let (state, _, _, _) = seed_multi_heading_state();
    let h = Harness::new(retained, state);
    h.shell(|_, window, _| window.set_view_retention(retained));
    h.settle();
    assert_eq!(h.right_key_is_some(), retained);
    h
}

fn assert_frame_eq(retained: &(String, Vec<u8>), direct: &(String, Vec<u8>), step: &str) {
    assert!(retained.0 == direct.0, "{step}: snapshot differs");
    assert_pixels_eq(&retained.1, &direct.1, step);
}

fn preview_settings_frames(retain: bool) -> [(&'static str, (String, Vec<u8>)); 2] {
    let h = outline_harness(retain);
    h.click(h.bounds(SETTINGS).center());
    h.settle();
    assert!(h.has_snapshot(MENU));
    assert!(!h.has_snapshot(FIRST_HEADING_ICON));
    [("show type icons", true), ("hide type icons", false)].map(|(step, icons)| {
        h.click(h.bounds(SHOW_ICONS).center());
        h.settle();
        assert!(h.has_snapshot(MENU), "{step}");
        assert_eq!(h.has_snapshot(FIRST_HEADING_ICON), icons, "{step}");
        assert_eq!(h.right_key_is_some(), retain, "{step}");
        (step, h.capture())
    })
}

#[test]
fn sidebar_splice_preview_settings_clicks_match_direct_drawing() {
    for ((step, retained), (_, direct)) in preview_settings_frames(true)
        .into_iter()
        .zip(preview_settings_frames(false))
    {
        assert_frame_eq(&retained, &direct, step);
    }
}

#[test]
fn sidebar_splice_keeps_outline_header_updates_local() {
    let h = outline_harness(true);
    assert!(!h.has_snapshot(MENU));
    for icons in [true, false] {
        let start = shell_render_count();
        let right_start = h.render_counts().1;
        h.shell(|shell, _, cx| {
            shell
                .retained_sidebars
                .outline_header_state
                .update(cx, |header, cx| {
                    header.toggle_show_icons();
                    cx.notify();
                });
        });
        h.settle();
        assert_eq!(shell_render_count() - start, 0, "outline header update");
        assert!(h.render_counts().1 > right_start, "outline header update");
        assert_eq!(h.has_snapshot(FIRST_HEADING_ICON), icons);
    }
}
