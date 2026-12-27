use blocksuite_playground_doc::read::BlockContent;
use ui::{point, px};

use super::{external::ExternalBatch, tests::Ui};
use crate::split_view::{DesktopRoute, DocViewMode};

#[test]
fn external_drop_targets_the_inactive_editor_and_cancels_stale_commits() {
    let ui = Ui::new();
    let editor = ui.shell(|shell, _, cx| {
        let doc = "doc-arch".to_owned();
        shell
            .state
            .open_doc_in_split_with_mode(doc, DocViewMode::Page);
        shell.state.split.focus_pane(0);
        cx.notify();
        shell.state.split.panes[1].id
    });
    ui.frame();
    let (editor, at) = ui.shell(|shell, window, cx| {
        let editor = shell
            .editor_host
            .pane_entity(editor)
            .expect("second editor");
        let (origin, size) = editor.read(cx).canvas_rect(window);
        let at = point(origin.x + size.width / 2.0, origin.y + px(140.0));
        (editor, at)
    });
    let batch = || {
        let mut batch = ExternalBatch::default();
        batch.push_file("sample.txt".into(), "text/plain".into(), b"Sample".to_vec());
        batch.urls.push("https://example.com/".into());
        batch
    };
    ui.shell(|shell, window, cx| {
        assert!(shell.hover_external_drop(at, window, false, cx));
        assert!(shell.dnd.preview.read(cx).editor_drop.is_some());
        let token = shell
            .begin_external_drop(at, window, false, cx)
            .expect("drop token");
        assert!(shell.finish_external_drop(token, batch(), window, cx));
        assert!(shell.dnd.preview.read(cx).editor_drop.is_none());
        let snapshot = editor.read(cx).page_snapshot().expect("page snapshot");
        let root = snapshot.root.as_ref().expect("page root");
        let dropped = root
            .walk()
            .filter_map(|node| match &node.content {
                BlockContent::Attachment { name, .. } if name == "sample.txt" => Some("file"),
                BlockContent::Bookmark { url, .. } if url == "https://example.com/" => Some("url"),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(dropped, ["file", "url"]);
    });
    for changed_route in [false, true] {
        ui.shell(|shell, window, cx| {
            let token = shell
                .begin_external_drop(at, window, false, cx)
                .expect("drop token");
            if changed_route {
                let scope = shell.state.current_scope();
                shell.state.split.panes[1].navigate(scope, DesktopRoute::AllDocs, None);
            } else {
                assert!(shell.cancel_drag_on_escape(cx));
            }
            assert!(!shell.finish_external_drop(token, batch(), window, cx));
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn native_file_paths_use_the_window_drop_channel_and_keep_the_blob() {
    use std::path::PathBuf;

    use ui::{ExternalPaths, FileDropEvent, PlatformInput};

    let ui = Ui::new();
    let doc = "doc-arch";
    ui.shell(|shell, _, cx| {
        shell
            .state
            .navigate_active_pane(DesktopRoute::Doc(doc.into()));
        cx.notify();
    });
    ui.frame();
    let (editor, position) = ui.shell(|shell, window, cx| {
        let pane = shell.state.split.active().id;
        let editor = shell.editor_host.pane_entity(pane).expect("editor");
        let (origin, size) = editor.read(cx).canvas_rect(window);
        (
            editor,
            point(origin.x + size.width / 2.0, origin.y + px(140.0)),
        )
    });
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/blue.png");
    let original = std::fs::read(&path).expect("sample bytes");
    let paths = ExternalPaths([path].into_iter().collect());
    ui.window
        .dispatch_input(PlatformInput::FileDrop(FileDropEvent::Entered {
            position,
            paths,
        }));
    ui.frame();
    ui.shell(|shell, _, cx| {
        assert!(shell.dnd.preview.read(cx).editor_drop.is_some());
    });
    ui.window
        .dispatch_input(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
    ui.window
        .dispatch_input(PlatformInput::FileDrop(FileDropEvent::Exited));
    ui.frame();
    ui.shell(|shell, _, cx| {
        let snapshot = editor.read(cx).page_snapshot().expect("page snapshot");
        let root = snapshot.root.as_ref().expect("page root");
        let image = root
            .walk()
            .find_map(|node| match &node.content {
                BlockContent::Image {
                    source_id,
                    width,
                    height,
                    ..
                } if *width == Some(12.0) && *height == Some(12.0) => Some(source_id.clone()),
                _ => None,
            })
            .expect("dropped image");
        shell.save_mounted_local_media(cx, true);
        let workspace = shell.state.store.active_workspace().id.clone();
        assert_eq!(
            shell
                .editor_host
                .workspace_blobs_snapshot(&workspace)
                .get(&image),
            Some(&original)
        );
        assert!(ui.disk.0.borrow()[&workspace].contains_key(doc));
    });
}

#[test]
fn external_drop_keeps_the_canvas_point_after_pan_and_cold_open() {
    let ui = Ui::new();
    let doc = "doc-board";
    ui.shell(|shell, _, cx| {
        shell
            .state
            .navigate_active_pane(DesktopRoute::Doc(doc.into()));
        shell
            .state
            .split
            .active_mut()
            .set_mode(DocViewMode::Edgeless);
        cx.notify();
    });
    ui.frame();
    let (token, expected) = ui.shell(|shell, window, cx| {
        let editor = shell
            .editor_host
            .pane_entity(shell.state.split.active().id)
            .expect("canvas editor");
        editor.update(cx, |view, cx| {
            view.set_edgeless_camera(-8752.0, -6940.0, 1.0, cx)
        });
        let origin = editor.read(cx).canvas_rect(window).0;
        let position = point(origin.x + px(50.0), origin.y + px(100.0));
        let world = editor
            .read(cx)
            .edgeless_camera()
            .screen_to_world(position, origin);
        let token = shell
            .begin_external_drop(position, window, false, cx)
            .expect("drop token");
        editor.update(cx, |view, cx| view.set_edgeless_pan(-8452.0, -6940.0, cx));
        (token, [f32::from(world.x), f32::from(world.y)])
    });
    ui.frame();
    ui.shell(|shell, window, cx| {
        let mut batch = ExternalBatch::default();
        batch.push_file(
            "frozen-point.txt".into(),
            "text/plain".into(),
            b"Canvas".to_vec(),
        );
        assert!(shell.finish_external_drop(token, batch, window, cx));
    });
    let reopened = ui.reopen();
    let entry = reopened.store.get_doc(doc).expect("reopened document");
    let surface = entry.snapshot().block(&entry.surface_id).expect("surface");
    let attachment = surface.children.iter().find(|node| {
        matches!(&node.content, BlockContent::Attachment { name, .. } if name == "frozen-point.txt")
    }).expect("canvas attachment");
    let frame: [f32; 4] = serde_json::from_str(
        attachment.props["prop:xywh"]
            .as_str()
            .expect("canvas frame"),
    )
    .expect("frame coordinates");
    assert_eq!(expected, [-8702.0, -6840.0]);
    assert_eq!([frame[0], frame[1]], expected);
}

#[test]
fn invite_modal_blocks_external_drops_before_and_after_release() {
    use affine_client::remote::InviteToken;
    use affine_store::CanonicalOrigin;

    let ui = Ui::new();
    let doc = "doc-arch";
    ui.shell(|shell, _, cx| {
        shell
            .state
            .navigate_active_pane(DesktopRoute::Doc(doc.into()));
        shell.state.split.active_mut().set_mode(DocViewMode::Page);
        cx.notify();
    });
    ui.frame();
    let point = ui.shell(|shell, window, cx| {
        let editor = shell
            .editor_host
            .pane_entity(shell.state.split.active().id)
            .expect("editor");
        let (origin, size) = editor.read(cx).canvas_rect(window);
        point(origin.x + size.width / 2.0, origin.y + px(140.0))
    });
    let origin = CanonicalOrigin::parse("https://example.com").expect("invite origin");
    let batch = || {
        let mut batch = ExternalBatch::default();
        batch.push_file(
            "invite-guard.txt".into(),
            "text/plain".into(),
            b"Guard".to_vec(),
        );
        batch
    };
    let bytes = |shell: &crate::DesktopShellView| {
        shell
            .state
            .store
            .get_doc(doc)
            .expect("document")
            .try_session()
            .unwrap()
            .encode_update_v1()
            .expect("document bytes")
    };
    ui.shell(|shell, window, cx| {
        let before = bytes(shell);
        assert!(shell.hover_external_drop(point, window, false, cx));
        shell.open_invite(origin.clone(), InviteToken::new("invite"), cx);
        shell.refresh_external_drop(true, cx);
        assert!(shell.dnd.preview.read(cx).editor_drop.is_none());
        assert!(!shell.hover_external_drop(point, window, false, cx));
        assert!(
            shell
                .begin_external_drop(point, window, false, cx)
                .is_none()
        );
        assert_eq!(bytes(shell), before);
        shell.close_invite_modal(cx);

        let token = shell
            .begin_external_drop(point, window, false, cx)
            .expect("drop token");
        shell.open_invite(origin, InviteToken::new("invite"), cx);
        // Check the release guard before the next frame clears the pending drop.
        assert!(!shell.finish_external_drop(token, batch(), window, cx));
        assert_eq!(bytes(shell), before);
        shell.close_invite_modal(cx);

        let token = shell
            .begin_external_drop(point, window, false, cx)
            .expect("drop token");
        assert!(shell.finish_external_drop(token, batch(), window, cx));
        assert!(!shell.finish_external_drop(token, batch(), window, cx));
        let root = shell
            .state
            .store
            .get_doc(doc)
            .expect("document")
            .snapshot()
            .root
            .as_ref()
            .expect("root");
        assert_eq!(
            root.walk()
                .filter(|node| matches!(
                    &node.content,
                    BlockContent::Attachment { name, .. } if name == "invite-guard.txt"
                ))
                .count(),
            1
        );
    });
}
