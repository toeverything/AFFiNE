use blocksuite_playground_doc::schema::{BlockSpec, SurfaceElementSpec};

use crate::{
    FormFactor, PlaygroundOptions, PlaygroundView,
    overlays::{
        ActiveSelection, KeyboardToolbarAction, OverlayEvent,
        tests::{Session, element, open_with_options},
    },
};

const SURFACE: &str = "showcase-surface";
const ANCHOR: &str = "showcase-intro";

fn seed_targets(view: &mut PlaygroundView) {
    let page = view.page_mut().unwrap();
    page.delete_block_subtree(SURFACE, "showcase-frame", 1)
        .unwrap();
    page.remove_surface_element(SURFACE, "workflow", 2).unwrap();
    for id in ["B", "A"] {
        page.add_block(
            id,
            BlockSpec::Frame {
                title: format!("Set {id}"),
                xywh: None,
                presentation_index: Some("a1".into()),
            },
            Some(SURFACE),
            Some(0),
            3,
        )
        .unwrap();
    }
    for (id, index, title) in [("10", "a1", "Set X"), ("2", "a0", "Set Y")] {
        page.add_surface_element(
            SURFACE,
            id,
            index,
            SurfaceElementSpec::Group {
                seed: 1,
                title: title.into(),
                children: vec![],
            },
            4,
        )
        .unwrap();
    }
    view.refresh_document();
}

fn save_image(session: &Session, name: &str) {
    let Some(dir) = std::env::var_os("SURFACE_REF_EVIDENCE_DIR") else {
        return;
    };
    let dir = std::path::Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    session.app.update(|cx| {
        session
            .window
            .update(cx, |_, window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(dir.join(name))
                    .unwrap()
            })
            .unwrap();
    });
}

#[test]
fn surface_ref_menu_rows_follow_registration_and_refresh_after_rename() {
    let desktop = open_with_options(1280, 800, PlaygroundOptions::default());
    desktop.view(|view, cx| {
        seed_targets(view);
        cx.notify();
    });
    desktop.overlay(OverlayEvent::OpenSlashMenu {
        block_id: ANCHOR.into(),
        utf16_offset: 0,
        anchor: None,
    });
    desktop.overlay(OverlayEvent::SetSlashQuery {
        query: "Set".into(),
        in_document: false,
    });
    let frame = desktop.settle();
    save_image(&desktop, "desktop-slash.png");
    let row = |id| {
        element(&frame, &format!("overlay.slash_menu.item.{id}"))
            .bounds
            .y
    };
    assert!(row("frame_B") < row("frame_A"));
    assert!(row("group_10") < row("group_2"));

    let phone = open_with_options(
        390,
        844,
        PlaygroundOptions::for_form_factor(FormFactor::Phone),
    );
    phone.view(|view, cx| {
        seed_targets(view);
        cx.notify();
    });
    phone.overlay(OverlayEvent::SetSelection(Some(ActiveSelection::caret(
        ANCHOR, 0,
    ))));
    phone.overlay(OverlayEvent::KeyboardToolbar(
        KeyboardToolbarAction::ToggleMorePanel,
    ));
    let id = |key| format!("overlay.keyboard_toolbar.panel.doc_group_frame.{key}");
    let frame = (0..40)
        .find_map(|_| {
            let frame = phone.frame();
            if frame.elements.contains_key(&id("frame_B")) {
                Some(frame)
            } else {
                phone.overlay(OverlayEvent::KeyboardToolbarPanelScroll(-30.0));
                None
            }
        })
        .expect("document reference tiles are visible");
    save_image(&phone, "mobile-more.png");
    let tile = |key| element(&frame, &id(key)).bounds.x;
    assert!(tile("frame_B") < tile("frame_A"));
    assert!(tile("group_10") < tile("group_2"));

    phone.view(|view, cx| {
        view.page_mut()
            .unwrap()
            .set_surface_element_text(SURFACE, "10", "title", "Renamed", 10)
            .unwrap();
        view.refresh_document();
        cx.notify();
    });
    let renamed = phone.frame();
    assert_eq!(
        element(&renamed, &id("group_10")).text.as_deref(),
        Some("Group: Renamed")
    );
}
