use blocksuite_playground_doc::session::PageDocSession;

use super::{
    EdgelessElementAction, ElementSubMenu, NOTE_SHADOW_PRESETS,
    edgeless_canvas_media_tests::{click, frame},
    edgeless_toolbar_tests::start_edgeless_toolbar_view,
};

#[test]
fn note_shadow_tiles_follow_source_order_and_clicks_persist_in_crdt() {
    let (platform, app, win, hw) = start_edgeless_toolbar_view();
    app.update(|cx| {
        win.update(cx, |view, _, cx| {
            view.set_edgeless_camera(-20.0, 20.0, 1.0, cx);
            view.edgeless_set_selection(["note-main".into()], cx);
            view.apply_edgeless_element_action(
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::NoteStyle),
                cx,
            );
        })
    })
    .unwrap();

    let initial = frame(&app, win, &hw);
    let mut previous_x = f32::NEG_INFINITY;
    let cases = [
        ("none", ""),
        ("box", "--affine-note-shadow-box"),
        ("sticker", "--affine-note-shadow-sticker"),
        ("paper", "--affine-note-shadow-paper"),
        ("float", "--affine-note-shadow-float"),
        ("film", "--affine-note-shadow-film"),
    ];
    assert_eq!(NOTE_SHADOW_PRESETS.map(|(id, _, token)| (id, token)), cases);
    for (id, token) in cases {
        let key = format!("chrome.edgeless_element_toolbar.note_style.shadow.{id}");
        let bounds = initial.elements[&key].bounds;
        assert!(
            bounds.x > previous_x,
            "{id}: tiles must follow source order"
        );
        previous_x = bounds.x;
        click(&app, win, &hw, &platform, &key);
        app.update(|cx| {
            win.update(cx, |view, _, _| {
                assert_eq!(
                    view.edgeless.authoring.open_sub_menu,
                    Some(ElementSubMenu::NoteStyle)
                );
                let v1 = view.page().unwrap().encode_update_v1().unwrap();
                let mut reloaded = PageDocSession::new("reloaded", 999).unwrap();
                reloaded.apply_remote_update_v1(&v1).unwrap();
                let snapshot = reloaded.read_page_snapshot().unwrap();
                let note = snapshot.block("note-main").unwrap();
                assert_eq!(
                    note.props["prop:edgeless"]["style"]["shadowType"].as_str(),
                    Some(token),
                    "{id}: nested CRDT value after reload",
                );
            })
        })
        .unwrap();
    }
}
