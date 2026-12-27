//! Viewport coverage and edge dimming of the confirmation dialogs in Settings.

#![cfg(not(target_arch = "wasm32"))]

use super::{
    MODAL_ID, Page,
    backup_tests::{choose_row_action, session_with_archived_workspace},
    tests::Session,
};

#[test]
fn settings_confirmations_cover_the_window_and_darken_the_dialog_edge() {
    let frame = |app: &Session| app.shell(|_, window, _| window.frame_snapshot().clone());
    let cases: [(_, _, fn(&Session), _); 2] = [
        (
            "backup",
            Page::Backup,
            |app| choose_row_action(app, "delete"),
            "desktop.settings.backup.delete_confirm",
        ),
        (
            "workspace",
            Page::Preference,
            |app| {
                app.scroll_page(-400.0);
                app.click("desktop.settings.preference.delete_workspace");
            },
            "desktop.settings.delete_workspace_confirm",
        ),
    ];
    for (label, page, open, dialog) in cases {
        let app = session_with_archived_workspace();
        app.click(page.id());
        app.run_until_parked();
        let modal = frame(&app).elements[MODAL_ID].bounds;
        // Sample the border and its shadow halfway down the start edge.
        let y = (modal.y + modal.height / 2.0) as u32;
        let edge = [(modal.x as u32, y), (modal.x as u32 - 4, y)];
        let luma = |app: &Session| {
            app.shell(|_, window, _| {
                let image = window.render_to_image().expect("offscreen render");
                edge.map(|(x, y)| {
                    let [r, g, b, _] = image.get_pixel(x, y).0;
                    u32::from(r) + u32::from(g) + u32::from(b)
                })
            })
        };
        let before = luma(&app);
        open(&app);
        app.run_until_parked();
        let snap = frame(&app);
        let card = &snap.elements[dialog];
        let window = snap.elements["desktop.shell.root"].bounds;
        for (x, y) in [
            (window.x + 1.0, window.y + 1.0),
            (window.right() - 1.0, window.bottom() - 1.0),
        ] {
            assert!(
                card.content_mask.contains_point(x, y),
                "{label}: the confirmation mask {:?} must cover the window",
                card.content_mask
            );
        }
        let after = luma(&app);
        for (point, (before, after)) in ["border", "shadow"]
            .iter()
            .zip(before.into_iter().zip(after))
        {
            assert!(
                after + 12 <= before,
                "{label}: the backdrop must darken the dialog {point} ({before} -> {after})"
            );
        }
    }
}
