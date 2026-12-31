use std::collections::BTreeSet;

use blocksuite_playground_doc::{
    client_id_from_seed,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::{HOME_PAGE_ID, SHOWCASE_IMAGE_ID};
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point,
    size,
};

use crate::{DesktopAppState, DocInspectorTab, doc_store::DesktopDocStore};

use super::*;

const NOTES: u64 = 4;

struct Host;

impl ui::Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn board() -> PageDocSession {
    let mut s = PageDocSession::new("board", client_id_from_seed(7)).unwrap();
    let page = BlockSpec::Page {
        title: "Board".into(),
    };
    s.add_block("root", page, None, None, 1).unwrap();
    s.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
        .unwrap();
    for i in 0..NOTES {
        let note = format!("note-{i}");
        let xywh = Some(format!("[{},0,200,100]", i * 240));
        s.add_block(&note, BlockSpec::Note { xywh }, Some("root"), None, 3)
            .unwrap();
        let text = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: format!("Note {i}"),
        };
        s.add_block(format!("text-{i}"), text, Some(&note), None, 4)
            .unwrap();
    }
    let frame = BlockSpec::Frame {
        title: "All notes".into(),
        xywh: Some("[0,0,1000,120]".into()),
        presentation_index: Some("a0".into()),
    };
    s.add_block("frame", frame, Some("surface"), None, 5)
        .unwrap();
    s
}

fn with_window<R>(scale: f32, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
    let platform = HeadlessPlatform::new(800, 600, scale);
    let app = Application::with_platform(platform).run_embedded(|_| {});
    app.update(|cx| {
        crate::register_desktop_fonts(cx).unwrap();
        let window = cx
            .open_window(WindowOptions::default(), |_, cx| cx.new(|_| Host))
            .unwrap();
        window.update(cx, |_, window, cx| f(window, cx)).unwrap()
    })
}

#[test]
fn card_clicks_toggle_add_and_replace_the_frame_selection() {
    let set = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<BTreeSet<_>>();
    for (selection, id, multiselect, expected) in [
        (&[][..], "a", false, &["a"][..]),
        (&["b"], "a", false, &["a"]),
        (&["b"], "a", true, &["a", "b"]),
        (&["a", "b"], "a", false, &["b"]),
        (&["a", "b"], "a", true, &["b"]),
        (&["a"], "a", false, &[]),
    ] {
        assert_eq!(
            click_selection(set(selection), id, multiselect),
            set(expected),
            "{selection:?} {id} shift={multiselect}"
        );
    }
}

#[test]
fn thumbnail_canvas_keeps_note_layouts_across_edits_and_restarts_on_environment_changes() {
    // Each Note has one body block. The primary Note also lays out the page title.
    let full_layout = NOTES + 1;
    let mut session = board();
    let first = session.read_page_snapshot().unwrap();
    session
        .insert_text("text-1", "prop:text", 0, "Edited ", 6)
        .unwrap();
    let edited = session.read_page_snapshot().unwrap();
    let mut state = PanelState::default();
    let empty_cards = Rc::new(playground::edgeless::SurfaceCardRegistry::new());
    with_window(1.0, |window, cx| {
        let light = ThemeMode::Light;
        state.refresh(
            "board",
            Some((1, &first)),
            light,
            ui_i18n::Locale::En,
            0,
            None,
            &empty_cards,
            window,
        );
        assert_eq!(
            state.canvas.last_frame_relayouts, full_layout,
            "cold layout"
        );
        state.refresh(
            "board",
            Some((2, &edited)),
            light,
            ui_i18n::Locale::En,
            0,
            None,
            &empty_cards,
            window,
        );
        assert_eq!(state.canvas.last_frame_relayouts, 1, "one edited note");
        let scene = state.preview.clone().unwrap();
        state.refresh(
            "board",
            Some((2, &edited)),
            light,
            ui_i18n::Locale::En,
            0,
            None,
            &empty_cards,
            window,
        );
        assert!(Rc::ptr_eq(&scene, state.preview.as_ref().unwrap()));

        let view = cx.new(PlaygroundView::new);
        let mut restart = |label: &str, doc: &str, theme, editor: bool, window: &Window| {
            let editor = editor.then(|| (view.entity_id(), view.read(cx)));
            state.refresh(
                doc,
                Some((2, &edited)),
                theme,
                ui_i18n::Locale::En,
                0,
                editor,
                &empty_cards,
                window,
            );
            assert_eq!(state.canvas.last_frame_relayouts, full_layout, "{label}");
        };
        restart("other doc, same revision", "other", light, false, window);
        restart("theme", "other", ThemeMode::Dark, false, window);
        window.set_root_layout_direction(Direction::Rtl);
        restart("direction", "other", ThemeMode::Dark, false, window);
        restart(
            "editor titles and media",
            "other",
            ThemeMode::Dark,
            true,
            window,
        );

        crate::register_desktop_fonts(cx).unwrap();
        let editor = Some((view.entity_id(), view.read(cx)));
        let dark = ThemeMode::Dark;
        state.refresh(
            "other",
            Some((2, &edited)),
            dark,
            ui_i18n::Locale::En,
            0,
            editor,
            &empty_cards,
            window,
        );
        assert_eq!(
            state.canvas.last_frame_relayouts, full_layout,
            "added fonts"
        );
        state.refresh(
            "other",
            Some((3, &first)),
            dark,
            ui_i18n::Locale::En,
            0,
            editor,
            &empty_cards,
            window,
        );
        assert_eq!(state.canvas.last_frame_relayouts, 1, "edit with editor");

        view.update(cx, |view, cx| {
            view.edit_document(cx, |doc| {
                doc.workspace.set_page_title(HOME_PAGE_ID, "Renamed")
            })
            .unwrap();
        });
        let editor = Some((view.entity_id(), view.read(cx)));
        state.refresh(
            "other",
            Some((3, &first)),
            dark,
            ui_i18n::Locale::En,
            0,
            editor,
            &empty_cards,
            window,
        );
        assert_eq!(
            state.canvas.last_frame_relayouts, full_layout,
            "renamed title"
        );

        let mut image = None;
        for label in ["image unloaded", "image loaded"] {
            view.update(cx, |view, cx| {
                view.edit_document(cx, |doc| match image.take() {
                    None => image = doc.blobs.remove(SHOWCASE_IMAGE_ID),
                    Some(bytes) => {
                        doc.blobs.insert(SHOWCASE_IMAGE_ID.into(), bytes);
                    }
                });
            });
            let editor = Some((view.entity_id(), view.read(cx)));
            state.refresh(
                "other",
                Some((3, &first)),
                dark,
                ui_i18n::Locale::En,
                0,
                editor,
                &empty_cards,
                window,
            );
            assert_eq!(state.canvas.last_frame_relayouts, full_layout, "{label}");
        }
        let editor = Some((view.entity_id(), view.read(cx)));
        state.refresh(
            "other",
            Some((3, &first)),
            dark,
            ui_i18n::Locale::En,
            1,
            editor,
            &empty_cards,
            window,
        );
        assert_eq!(
            state.canvas.last_frame_relayouts, full_layout,
            "store metadata"
        );
        state.refresh(
            "other",
            Some((3, &first)),
            dark,
            ui_i18n::Locale::En,
            1,
            None,
            &empty_cards,
            window,
        );
        assert_eq!(
            state.canvas.last_frame_relayouts, full_layout,
            "editor detached"
        );
    });
    with_window(2.0, |window, _| {
        state.refresh(
            "other",
            Some((3, &first)),
            ThemeMode::Dark,
            ui_i18n::Locale::En,
            1,
            None,
            &empty_cards,
            window,
        );
        assert_eq!(
            state.canvas.last_frame_relayouts, full_layout,
            "scale and fonts"
        );
    });
}

const BOARD: &str = "doc-board";
const PROBE: &str = "desktop.inspector.frame.probe";
const BOARD_NOTES: u64 = 250;
const BOARD_FRAMES: u64 = 20;

/// Renders a frame panel of the shell and keeps the panel state that the panel reads.
struct Probe {
    shell: Entity<DesktopShellView>,
    panel: Option<Entity<PanelState>>,
}

impl ui::Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.read(cx);
        let panel = FramePanel {
            shell: self.shell.clone(),
            doc: BOARD.into(),
            workspace: shell.state.store.active_workspace().id.clone(),
            scroll_key: PROBE.into(),
            palette: crate::palette_for(shell.state.theme),
        };
        // Rendered in place, so the panel and the probe share one element scope.
        let element = RenderOnce::render(panel, window, cx).into_any_element();
        self.panel = Some(window.use_keyed_state(PROBE, cx, |_, _| PanelState::default()));
        div().size_full().child(element)
    }
}

/// Adds notes, frames, and a linked document card through the store update path.
fn grow_board(store: &mut DesktopDocStore) {
    let entry = store.get_doc(BOARD).unwrap();
    let base = entry
        .try_session()
        .unwrap()
        .encode_state_vector_v1()
        .unwrap();
    let mut s = PageDocSession::new(BOARD, client_id_from_seed(77)).unwrap();
    s.apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1().unwrap())
        .unwrap();
    for i in 0..BOARD_NOTES {
        let note = format!("probe-note-{i}");
        let (x, y) = ((i % 25) * 240, 900 + (i / 25) * 120);
        let xywh = Some(format!("[{x},{y},200,100]"));
        s.add_block(&note, BlockSpec::Note { xywh }, Some("root"), None, 100)
            .unwrap();
        let text = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: format!("Probe note {i}"),
        };
        s.add_block(format!("probe-text-{i}"), text, Some(&note), None, 100)
            .unwrap();
    }
    let frame = BlockSpec::Frame {
        title: "Linked".into(),
        xywh: Some("[0,600,400,200]".into()),
        presentation_index: Some("Zz".into()),
    };
    s.add_block("probe-frame", frame, Some("surface-board"), None, 101)
        .unwrap();
    for i in 1..BOARD_FRAMES {
        let frame = BlockSpec::Frame {
            title: format!("Frame {i}"),
            xywh: Some(format!(
                "[{},{},1200,480]",
                (i % 5) * 1200,
                900 + (i / 5) * 360
            )),
            presentation_index: Some(format!("b{i:02}")),
        };
        s.add_block(
            format!("probe-frame-{i}"),
            frame,
            Some("surface-board"),
            None,
            101,
        )
        .unwrap();
    }
    let card = BlockSpec::EmbedLinkedDoc {
        page_id: "doc-sync".into(),
        style: "horizontal".into(),
        caption: String::new(),
    };
    s.add_block("probe-linked", card, Some("surface-board"), None, 102)
        .unwrap();
    s.set_block_xywh("probe-linked", [20.0, 640.0, 360.0, 114.0], 102)
        .unwrap();
    let diff = s.encode_diff_v1(&base).unwrap();
    assert!(store.apply_remote_doc_update(BOARD, &diff));
}

#[test]
fn mounted_editor_text_edits_keep_the_thumbnail_canvas_and_metadata_restarts_it() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    grow_board(&mut state.store);
    state.open_doc_in_active_pane(BOARD);
    state.inspector_tab = Some(DocInspectorTab::Frame);
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let bounds = |width: f32, height: f32| WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(width), px(height)),
        ))),
        ..WindowOptions::default()
    };
    let (shell, probe) = app.update(|cx| {
        crate::register_desktop_fonts(cx).unwrap();
        let shell = cx
            .open_window(bounds(1280.0, 800.0), |_, cx| {
                cx.new(|cx| DesktopShellView::new(state, cx))
            })
            .unwrap();
        let entity = shell.root(cx).unwrap();
        let probe = cx
            .open_window(bounds(320.0, 2400.0), |_, cx| {
                cx.new(|_| Probe {
                    shell: entity,
                    panel: None,
                })
            })
            .unwrap();
        (shell, probe)
    });
    // The shell syncs the editor into the store when it draws, and the probe draws after.
    let frame = || {
        for _ in 0..2 {
            app.update(|cx| probe.update(cx, |_, _, cx| cx.notify()).unwrap());
            for window in platform.windows() {
                window.request_frame();
            }
            platform.run_until_parked();
        }
    };
    let read = || {
        app.update(|cx| {
            let panel = probe
                .update(cx, |p, _, _| p.panel.clone())
                .unwrap()
                .unwrap();
            let shell = shell.root(cx).unwrap();
            let (shell, panel) = (shell.read(cx), panel.read(cx));
            let store = &shell.state.store;
            let pane = shell.state.split.active().id;
            let editor = shell.editor_host().pane_entity(pane).unwrap();
            let revisions = editor.read(cx).preview_revisions();
            let env = panel.env.as_ref().unwrap();
            assert_eq!(
                env.editor,
                Some((editor.entity_id(), revisions)),
                "the panel reads the mounted editor"
            );
            assert_eq!(env.directory, store.derived.meta_rev);
            (
                store
                    .get_doc(BOARD)
                    .unwrap()
                    .try_session()
                    .unwrap()
                    .revision(),
                store.derived.meta_rev,
                revisions,
                panel.canvas.last_frame_relayouts,
                panel.frames.len(),
            )
        })
    };
    let image = || {
        app.update(|cx| probe.update(cx, |_, window, _| window.render_to_image()))
            .unwrap()
            .unwrap()
    };

    frame();
    let (mut doc_rev, meta, editor, cold, frames) = read();
    assert!(
        frames >= BOARD_FRAMES as usize,
        "the panel lists the board frames"
    );
    assert!(cold > BOARD_NOTES, "cold layout: {cold}");
    for i in 0..4 {
        app.update(|cx| {
            shell
                .update(cx, |shell, _, cx| {
                    let pane = shell.state.split.active().id;
                    let editor = shell.editor_host().pane_entity(pane).unwrap();
                    editor.update(cx, |view, cx| {
                        view.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut(BOARD).unwrap();
                            let block = format!("probe-text-{i}");
                            page.insert_text(&block, "prop:text", 0, "Edited ", 200 + i)
                                .unwrap();
                        });
                    });
                })
                .unwrap()
        });
        frame();
        let (next_doc_rev, next_meta, next_editor, relayouts, _) = read();
        assert!(next_doc_rev > doc_rev, "edit {i} reaches the store");
        assert_eq!(next_meta, meta, "edit {i} keeps the store metadata");
        assert_eq!(next_editor, editor, "edit {i} keeps the editor media");
        assert_eq!(relayouts, 1, "edit {i} lays out one note");
        doc_rev = next_doc_rev;
    }

    let before = image();
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                assert!(shell.state.store.rename_doc(
                    "doc-sync",
                    "Renamed sync spec",
                    1_764_400_000
                ));
                cx.notify();
            })
            .unwrap()
    });
    frame();
    let (_, next_meta, _, relayouts, _) = read();
    assert!(next_meta > meta, "the rename changes the store metadata");
    assert_eq!(relayouts, cold, "the rename starts a new canvas");
    let after = image();
    let changed = before
        .pixels()
        .zip(after.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed > 0, "the renamed title reaches the thumbnail");
}

#[test]
fn frame_panel_outer_padding_insets_header_and_cards_by_16px() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane(BOARD);
    state.inspector_tab = Some(DocInspectorTab::Frame);
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let shell = app.update(|cx| {
        crate::register_desktop_fonts(cx).unwrap();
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
        .unwrap()
    });
    for _ in 0..2 {
        for window in platform.windows() {
            window.request_frame();
        }
        platform.run_until_parked();
    }
    app.update(|cx| {
        shell
            .update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                let inspector = snap.elements["desktop.inspector"].bounds;
                let present = snap.elements[PRESENT_ID].bounds;
                let list = snap.elements[LIST_ID].bounds;
                let first_item = snap
                    .elements
                    .iter()
                    .find(|(k, _)| k.starts_with("desktop.inspector.frame.item."))
                    .expect("board has at least one frame item")
                    .1
                    .bounds;

                let right_inset = (inspector.x + inspector.width) - (present.x + present.width);
                assert!(
                    (right_inset - 16.0).abs() <= 0.5,
                    "Presentation button right inset should be 16px (8px outer + 8px header), got {right_inset}"
                );
                // Inspector has a 1px left border before the content box.
                let list_left_inset = list.x - (inspector.x + 1.0);
                assert!(
                    (list_left_inset - 8.0).abs() <= 0.5,
                    "Frame list left inset should be 8px outer padding, got {list_left_inset}"
                );
                let card_left_inset = first_item.x - (inspector.x + 1.0);
                assert!(
                    (card_left_inset - 16.0).abs() <= 0.5,
                    "Frame card left inset should be 16px (8px outer + 8px rows), got {card_left_inset}"
                );
            })
            .unwrap();
    });
}

#[test]
fn frame_panel_refresh_propagates_surface_cards_and_invalidates_env_rev() {
    let session = board();
    let snap = session.read_page_snapshot().unwrap();
    let empty_cards = Rc::new(SurfaceCardRegistry::new());
    let mut custom_cards = SurfaceCardRegistry::new();
    struct NoopCard;
    impl blocksuite_editor::edgeless::SurfaceCardRenderer for NoopCard {
        fn prepare(
            &self,
            _ctx: &blocksuite_editor::edgeless::SurfaceCardPrepareContext<'_>,
            _window: &Window,
        ) -> blocksuite_editor::edgeless::PreparedSurfaceCard {
            blocksuite_editor::edgeless::PreparedSurfaceCard {
                corner_radius: px(4.0),
                shadows: Default::default(),
                background: None,
                border: None,
                paint: Rc::new(|_, _, _| {}),
            }
        }
    }
    custom_cards
        .register("custom:frame-card", Rc::new(NoopCard))
        .unwrap();
    let custom_cards = Rc::new(custom_cards);

    with_window(1.0, |window, _| {
        let mut panel = PanelState::default();
        panel.refresh(
            "board",
            Some((1, &snap)),
            ThemeMode::Light,
            ui_i18n::Locale::En,
            0,
            None,
            &empty_cards,
            window,
        );
        let rev0 = panel.env.as_ref().unwrap().surface_cards_rev;
        assert_eq!(rev0, empty_cards.combined_revision());

        panel.refresh(
            "board",
            Some((1, &snap)),
            ThemeMode::Light,
            ui_i18n::Locale::En,
            0,
            None,
            &custom_cards,
            window,
        );
        let rev1 = panel.env.as_ref().unwrap().surface_cards_rev;
        assert_eq!(rev1, custom_cards.combined_revision());
        assert_ne!(rev0, rev1);
    });
}

#[test]
fn writable_editor_blocks_cloud_viewer_write_fence_and_trashed_doc() {
    use std::sync::{Arc, Mutex};

    use affine_client::{auth::AccountAccess, remote::RemoteWorkspace};
    use affine_store::{AccountScope, CanonicalOrigin};

    use crate::{StoredWorkspaces, WorkspaceKind, doc_store::PendingUpdates};

    let (mut state, mut sessions) = DesktopAppState::open_local(
        &StoredWorkspaces::new(),
        ThemeMode::Light,
        "2026-12-02",
        1_764_500_000_000,
    )
    .expect("open local state");
    let workspace = state.store.active_workspace().id.clone();
    let doc_id = state
        .split
        .active()
        .active_route()
        .doc_id()
        .expect("active doc")
        .to_owned();
    let idx = sessions
        .iter()
        .position(|(id, _)| id == &workspace)
        .expect("workspace session");
    let (_, session) = sessions.swap_remove(idx);
    state.store.workspaces[state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
    state.inspector_tab = Some(DocInspectorTab::Frame);

    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let shell = app.update(|cx| {
        crate::register_desktop_fonts(cx).unwrap();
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
        .unwrap()
    });
    for _ in 0..2 {
        for window in platform.windows() {
            window.request_frame();
        }
        platform.run_until_parked();
    }
    app.update(|cx| {
        shell
            .update(cx, |shell, _, cx| {
                let pane = shell.state.split.active();
                let target = Target {
                    workspace: workspace.clone(),
                    doc: doc_id.clone(),
                    pane: pane.id,
                    tab: pane.active_tab().id,
                };
                assert!(target.writable_editor(shell, cx).is_some());

                // Cloud viewer (read_only workspace) blocks frame edits via can_edit_doc even
                // before the mounted editor view syncs its readonly flags.
                let scope = AccountScope {
                    origin: CanonicalOrigin::parse("https://example.com").expect("origin"),
                    user_id: "viewer-user".into(),
                };
                let remote_id = "remote-ws-frame".to_owned();
                shell.cloud.active_scope = Some(scope.clone());
                shell
                    .cloud
                    .access
                    .insert(scope.clone(), AccountAccess::Active);
                shell
                    .cloud
                    .accounts
                    .entry(scope.clone())
                    .or_default()
                    .workspaces
                    .push(RemoteWorkspace {
                        id: remote_id.clone(),
                        name: "Team Cloud".into(),
                        read_only: true,
                    });
                shell.cloud.binding = Some(crate::cloud::CloudBinding {
                    scope: scope.clone(),
                    remote_id: remote_id.clone(),
                    shell_id: workspace.clone(),
                    session: Arc::new(Mutex::new(session)),
                    editor_updates: PendingUpdates::default(),
                    doc_id: Some(doc_id.clone()),
                    collaborators: Vec::new(),
                    #[cfg(target_arch = "wasm32")]
                    web_root_revision: None,
                    #[cfg(target_arch = "wasm32")]
                    web_doc_revisions: Default::default(),
                });
                assert!(!shell.can_edit_doc(&doc_id));
                assert!(target.writable_editor(shell, cx).is_none());

                // Writable cloud workspace with write-fence active is still blocked.
                shell
                    .cloud
                    .accounts
                    .get_mut(&scope)
                    .expect("account")
                    .workspaces[0]
                    .read_only = false;
                shell
                    .cloud
                    .set_workspace_write_fenced(scope.clone(), remote_id.clone(), true);
                assert!(!shell.can_edit_doc(&doc_id));
                assert!(target.writable_editor(shell, cx).is_none());

                // Clearing write-fence restores writability; trashing the doc blocks it again.
                shell
                    .cloud
                    .set_workspace_write_fenced(scope, remote_id, false);
                assert!(target.writable_editor(shell, cx).is_some());
                shell
                    .state
                    .store
                    .docs
                    .get_mut(&doc_id)
                    .expect("doc entry")
                    .meta
                    .trashed = true;
                assert!(!shell.can_edit_doc(&doc_id));
                assert!(target.writable_editor(shell, cx).is_none());
            })
            .unwrap();
    });
}
