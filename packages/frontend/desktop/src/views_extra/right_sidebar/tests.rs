use std::rc::Rc;

use affine_store::{
    directory::DocMode,
    workspace_db::{NavigationEdit, WorkspaceDb, WorkspaceTag},
};
use blocksuite_playground_doc::schema::BlockSpec;
use ui::{
    AppContext as _, Application, Bounds, HeadlessPlatform, PlatformInput, ScrollDelta,
    ScrollEvent, WindowBounds, WindowOptions, point, px, size,
};
use ui_tokens::{DARK_THEME, LIGHT_THEME, ThemeMode};

use super::resolve_tag_color;
use crate::{
    DesktopAppState, DesktopRoute, doc_store::DesktopDocStore, doc_store::LocalUpdates,
    register_desktop_fonts, workbench::DesktopShellView, workbench::DocInspectorTab,
};

#[test]
fn inspector_and_sidebar_tag_colors_track_the_theme_and_preserve_literal_rgb() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-02");
    let cases = [
        ("literal", "#E1EEFF", 0xe1eeff, 0xe1eeff),
        ("token", "var(--affine-tag-blue)", 0x4f90ff, 0x4f90ff),
        ("bare-token", "--affine-tag-blue", 0x4f90ff, 0x4f90ff),
    ];
    for (id, color, _, _) in cases {
        store
            .directory
            .db_mut()
            .edit_navigation(
                &NavigationEdit::CreateTag(WorkspaceTag {
                    id: id.into(),
                    name: id.into(),
                    color: color.into(),
                }),
                1_764_300_950,
            )
            .unwrap()
            .unwrap();
    }
    store.load_navigation();
    store.touch_meta();

    let views = store.views();
    for (id, _, light, dark) in cases {
        let tag = views.tag(id).expect("sidebar tag");
        for (mode, tokens, expected) in [
            (ThemeMode::Light, &LIGHT_THEME, light),
            (ThemeMode::Dark, &DARK_THEME, dark),
        ] {
            assert_eq!(tag.color(tokens), expected, "{id} in {mode:?}");
            assert_eq!(
                resolve_tag_color(id, &store, mode),
                expected,
                "{id} in {mode:?}"
            );
        }
    }
    store.tag_colors.insert("cached-only".into(), 0xe1eeff);
    assert!(store.views().tag("cached-only").is_none());
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        assert_eq!(resolve_tag_color("cached-only", &store, mode), 0xe1eeff);
        assert_eq!(
            resolve_tag_color("missing", &store, mode),
            DesktopDocStore::FALLBACK_TAG_RGB
        );
    }
}

#[test]
fn inspector_hides_undefined_peer_tags_until_their_definition_arrives() {
    const DOC_ID: &str = "doc-sync";
    const NOW: i64 = 1_764_301_000;
    let tags = ["architecture".into(), "peer-new".into()];
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("fonts");
        let (mut state, sessions) =
            DesktopAppState::open_local(&Default::default(), ThemeMode::Dark, "2026-12-02", NOW)
                .expect("open workspace");
        state.open_doc_in_active_pane(DOC_ID);
        state.inspector_tab = Some(DocInspectorTab::Info);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    let mut shell = DesktopShellView::new(state, cx);
                    shell.bind_local_workspaces(
                        sessions,
                        Rc::new(LocalUpdates::default()),
                        NOW,
                        cx,
                    );
                    let store = &mut shell.state.store;
                    let peer_tags = store
                        .with_session(NOW, |session| {
                            let mut dir = session.directory().lock_directory();
                            let db = dir.db_mut();
                            let mut peer = WorkspaceDb::from_root_update_v1(
                                db.space_id(),
                                "u-peer",
                                2,
                                &db.root().encode_update_v1()?,
                                &[],
                            )?;
                            let update = peer.set_page_tags(DOC_ID, &tags)?.unwrap();
                            db.apply_remote_root_update(&update)?;
                            Ok(db.root().get_page(DOC_ID)?.unwrap().tags)
                        })
                        .expect("bound writer")
                        .expect("apply peer update");
                    assert_eq!(peer_tags, tags);
                    store.docs.get_mut(DOC_ID).unwrap().meta.tags = peer_tags;
                    store.touch_meta();
                    assert!(store.views().tag("architecture").is_some());
                    assert!(store.views().tag("peer-new").is_none());
                    shell
                })
            },
        )
        .expect("window")
    });
    let window = platform.windows().into_iter().next().unwrap();
    window.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |shell, window, cx| {
                let elements = &window.frame_snapshot().elements;
                assert!(elements.contains_key("desktop.inspector.tag.attached.architecture"));
                assert!(!elements.contains_key("desktop.inspector.tag.attached.peer-new"));
                let inspector = elements["desktop.inspector"].bounds;
                let frame = window.render_to_image().expect("render inspector");
                assert!(frame.enumerate_pixels().any(|(x, y, pixel)| {
                    x >= inspector.x as u32
                        && x < (inspector.x + inspector.width) as u32
                        && y < 300
                        && pixel.0[..3] == [0x7c, 0x5c, 0xfa]
                }));

                // Once the peer's tag definition arrives, the pill renders in its palette-line color.
                shell
                    .state
                    .store
                    .with_session(NOW + 1, |session| {
                        let mut dir = session.directory().lock_directory();
                        let db = dir.db_mut();
                        let mut peer = WorkspaceDb::from_root_update_v1(
                            db.space_id(),
                            "u-peer",
                            2,
                            &db.root().encode_update_v1()?,
                            &[],
                        )?;
                        let update = peer
                            .edit_navigation(
                                &NavigationEdit::CreateTag(WorkspaceTag {
                                    id: "peer-new".into(),
                                    name: "Peer New".into(),
                                    color: "var(--affine-tag-purple)".into(),
                                }),
                                NOW + 1,
                            )?
                            .unwrap();
                        db.apply_remote_root_update(&update)?;
                        Ok(())
                    })
                    .expect("bound writer")
                    .expect("apply peer definition");
                shell.state.store.load_connected_navigation();
                cx.notify();
            })
            .expect("view");
    });
    window.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(elements.contains_key("desktop.inspector.tag.attached.peer-new"));
                let inspector = elements["desktop.inspector"].bounds;
                let frame = window.render_to_image().expect("render inspector");
                assert!(frame.enumerate_pixels().any(|(x, y, pixel)| {
                    x >= inspector.x as u32
                        && x < (inspector.x + inspector.width) as u32
                        && y < 300
                        && pixel.0[..3] == [0x6e, 0x52, 0xdf]
                }));
            })
            .expect("view");
    });
}

#[test]
fn inspector_outline_and_rail_preserve_snapshots_across_scroll_and_body_edits() {
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("fonts");
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.inspector_tab = Some(DocInspectorTab::Outline);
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
        .expect("window")
    });
    let win = platform.windows().into_iter().next().expect("window");
    win.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(elements.contains_key("desktop.inspector"));
                assert!(elements.contains_key("desktop.inspector.heading.h1-1"));
                assert!(elements.contains_key("desktop.inspector.heading.h2-1"));
            })
            .expect("view")
    });

    // Scroll inspector outline and re-render.
    win.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(1160.0), px(300.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-40.0))),
        modifiers: ui::Modifiers::default(),
        touch_phase: ui::TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    win.request_frame();
    platform.run_until_parked();

    // Pure body edit without touching headings.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                let doc_id = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .expect("doc")
                    .to_owned();
                let now = shell.state.logical_clock_ms + 10;
                shell
                    .state
                    .store
                    .append_paragraph(&doc_id, "Body paragraph edit", now);
                cx.notify();
            })
            .expect("update")
    });
    win.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                assert!(elements.contains_key("desktop.inspector.heading.h1-1"));
                assert!(elements.contains_key("desktop.inspector.heading.h2-1"));
            })
            .expect("view")
    });
}

#[test]
fn inspector_outline_empty_state_matches_web_copy() {
    for mode in [DocMode::Page, DocMode::Edgeless] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let doc = state.store.create_doc("Empty Outline", mode, None, 10);
        if mode == DocMode::Edgeless {
            let entry = state.store.docs.get_mut(&doc).unwrap();
            entry
                .try_session_mut()
                .unwrap()
                .structural_edit(20, |page| {
                    page.add_block(
                        "edgeless-only-note",
                        BlockSpec::Note {
                            xywh: Some("[0,0,400,200]".into()),
                        },
                        Some("root"),
                        None,
                        20,
                    )?;
                    page.set_block_prop(
                        "edgeless-only-note",
                        "prop:displayMode",
                        y_octo::SessionValue::Any(y_octo::Any::String("edgeless".into())),
                        21,
                    )?;
                    Ok(())
                })
                .unwrap();
            {
                let snap = entry
                    .try_session()
                    .unwrap()
                    .read_page_snapshot_arc()
                    .unwrap();
                entry.set_snapshot(snap);
            }
            entry.revision = entry.try_session_mut().unwrap().revision();
        }
        state.open_doc_in_active_pane(&doc);
        state.inspector_tab = Some(DocInspectorTab::Outline);

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("fonts");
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
            .expect("window")
        });
        let win = platform.windows().into_iter().next().expect("window");
        win.request_frame();
        platform.run_until_parked();

        app.update(|cx| {
            handle
                .update(cx, |_, window, _| {
                    let elements = &window.frame_snapshot().elements;
                    let empty = elements
                        .get("desktop.inspector.outline.empty")
                        .expect("empty outline placeholder");
                    assert_eq!(
                        empty.text.as_deref(),
                        Some("Use headings to create a table of contents.")
                    );
                    assert!(!window.rendered_scene().monochrome_sprites.is_empty());
                })
                .expect("view")
        });
    }
}

#[test]
fn inspector_properties_virtualizes_1002_backlinks_and_updates_across_mutations() {
    const MAX_MOUNTED_ROWS: usize = 32;
    let platform = HeadlessPlatform::new(1280, 800, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let handle = app.update(|cx| {
        register_desktop_fonts(cx).expect("fonts");
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let existing = state.store.backlinks_for("doc-arch").len();
        let needed = 1002 - existing;
        for i in 0..needed {
            let id = state.store.create_doc(
                format!("Backlink Source {i:04}"),
                DocMode::Page,
                None,
                1_764_400_000 + i as i64,
            );
            // Push duplicate refs to verify deduplication (one row per source doc).
            let refs = &mut state.store.docs.get_mut(&id).unwrap().meta.outgoing_refs;
            refs.push("doc-arch".into());
            refs.push("doc-arch".into());
            state.store.index_doc_links(&id);
        }
        state.store.touch_meta();
        assert_eq!(state.store.backlinks_for("doc-arch").len(), 1002);
        state.open_doc_in_active_pane("doc-arch");
        state.inspector_tab = Some(DocInspectorTab::Info);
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
        .expect("window")
    });
    let win = platform.windows().into_iter().next().expect("window");
    win.request_frame();
    platform.run_until_parked();

    let (first_id, last_id) = app.update(|cx| {
        handle
            .update(cx, |shell, window, _| {
                let backlinks = shell.state.store.backlinks_for("doc-arch");
                assert_eq!(backlinks.len(), 1002);
                let mounted: Vec<_> = window
                    .frame_snapshot()
                    .elements
                    .keys()
                    .filter(|id| id.starts_with("desktop.inspector.backlink."))
                    .cloned()
                    .collect();
                assert!(
                    !mounted.is_empty() && mounted.len() <= MAX_MOUNTED_ROWS,
                    "mounted {} backlinks on first frame",
                    mounted.len()
                );
                let first = backlinks[0].id.clone();
                let last = backlinks[1001].id.clone();
                assert!(
                    mounted.contains(&format!("desktop.inspector.backlink.{first}")),
                    "first backlink missing on initial frame"
                );
                assert!(
                    !mounted.contains(&format!("desktop.inspector.backlink.{last}")),
                    "1002nd backlink should not be mounted at scroll=0"
                );
                (first, last)
            })
            .expect("view")
    });

    // Scroll outer Properties container to bottom and click the 1,002nd backlink.
    win.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(1160.0), px(400.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-1_000_000.0))),
        modifiers: ui::Modifiers::default(),
        touch_phase: ui::TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    win.request_frame();

    let last_pos = app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let mounted = elements
                    .keys()
                    .filter(|id| id.starts_with("desktop.inspector.backlink."))
                    .count();
                assert!(
                    mounted > 0 && mounted <= MAX_MOUNTED_ROWS,
                    "mounted {mounted} backlinks after scroll to bottom"
                );
                assert!(!elements.contains_key(&format!("desktop.inspector.backlink.{first_id}")));
                let last_el = elements
                    .get(&format!("desktop.inspector.backlink.{last_id}"))
                    .expect("1002nd backlink must be mounted at bottom");
                let b = &last_el.bounds;
                assert!(
                    b.y + b.height <= 800.5,
                    "1002nd row outside viewport: {b:?}"
                );
                point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
            })
            .expect("view")
    });

    win.simulate_click(last_pos);
    win.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                assert_eq!(
                    shell.state.split.active().active_route(),
                    &DesktopRoute::Doc(last_id.clone())
                );
            })
            .expect("view")
    });

    // Return to doc-arch, scroll to bottom, then rename & trash to verify immediate sync and clamp.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                shell.state.open_doc_in_active_pane("doc-arch");
                cx.notify();
            })
            .expect("view")
    });
    win.request_frame();
    platform.run_until_parked();

    win.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(1160.0), px(400.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-1_000_000.0))),
        modifiers: ui::Modifiers::default(),
        touch_phase: ui::TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    win.request_frame();

    // Rename the 1002nd backlink and trash 900 backlinks -> scroll clamps cleanly and updates immediately.
    let surviving_last = app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(
                    shell
                        .state
                        .store
                        .rename_doc(&last_id, "Renamed Last Backlink", 10_000)
                );
                let to_trash: Vec<String> = shell
                    .state
                    .store
                    .backlinks_for("doc-arch")
                    .into_iter()
                    .skip(102)
                    .map(|doc| doc.id.clone())
                    .collect();
                for (idx, id) in to_trash.iter().enumerate() {
                    assert!(shell.state.store.trash_doc(id, 20_000 + idx as i64));
                }
                let remaining = shell.state.store.backlinks_for("doc-arch");
                assert_eq!(remaining.len(), 102);
                let new_last = remaining.last().unwrap().id.clone();
                cx.notify();
                new_last
            })
            .expect("view")
    });
    win.request_frame();
    platform.run_until_parked();

    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let mounted = elements
                    .keys()
                    .filter(|id| id.starts_with("desktop.inspector.backlink."))
                    .count();
                assert!(mounted > 0 && mounted <= MAX_MOUNTED_ROWS);
                let el = elements
                    .get(&format!("desktop.inspector.backlink.{surviving_last}"))
                    .expect("clamped bottom backlink must be mounted");
                assert!(el.bounds.y + el.bounds.height <= 800.5);
                assert!(!elements.contains_key(&format!("desktop.inspector.backlink.{last_id}")));
            })
            .expect("view")
    });

    // Restore the renamed doc and verify it reappears immediately with its new title.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(shell.state.store.restore_doc(&last_id, 30_000));
                assert_eq!(
                    shell.state.store.get_doc(&last_id).unwrap().meta.title,
                    "Renamed Last Backlink"
                );
                cx.notify();
            })
            .expect("view")
    });
    win.request_frame();
    platform.run_until_parked();
    win.dispatch_input(PlatformInput::Scroll(ScrollEvent {
        position: point(px(1160.0), px(400.0)),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-1_000_000.0))),
        modifiers: ui::Modifiers::default(),
        touch_phase: ui::TouchPhase::Moved,
        source: ui::ScrollSource::Pointer,
    }));
    win.request_frame();
    app.update(|cx| {
        handle
            .update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let restored = elements
                    .get(&format!("desktop.inspector.backlink.{last_id}"))
                    .expect("restored backlink must be mounted");
                assert_eq!(restored.text.as_deref(), Some("Renamed Last Backlink"));
            })
            .expect("view")
    });

    // Switching workspace immediately clears stale backlinks from the previous workspace.
    app.update(|cx| {
        handle
            .update(cx, |shell, _, cx| {
                assert!(shell.state.store.workspaces.len() >= 2);
                shell.state.switch_workspace(1);
                cx.notify();
            })
            .expect("view")
    });
    win.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        handle
            .update(cx, |shell, window, _| {
                let expected = shell
                    .state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .map(|id| shell.state.store.backlinks_for(id).len())
                    .unwrap_or(0);
                let mounted = window
                    .frame_snapshot()
                    .elements
                    .keys()
                    .filter(|id| id.starts_with("desktop.inspector.backlink."))
                    .count();
                assert_eq!(mounted, expected);
                assert!(
                    !window
                        .frame_snapshot()
                        .elements
                        .contains_key(&format!("desktop.inspector.backlink.{last_id}"))
                );
            })
            .expect("view")
    });
}

const FRAME_TAB: &str = "desktop.inspector.tab.frame";
const FRAME_NOTES: &str = "desktop.inspector.frame.item.frame-notes";
const FRAME_WORKBENCH: &str = "desktop.inspector.frame.item.frame-workbench";

struct FramePanelTest {
    platform: Rc<HeadlessPlatform>,
    app: ui::ApplicationHandle,
    handle: ui::WindowHandle<DesktopShellView>,
    window: ui::HeadlessWindow,
}

impl FramePanelTest {
    fn open(state: DesktopAppState, width: u32) -> Self {
        Self::open_at_size(state, width, 800)
    }

    fn open_at_size(state: DesktopAppState, width: u32, height: u32) -> Self {
        let (platform, app, handle, window) =
            crate::editor_host::tests::open_test_shell(state, width, height);
        let test = Self {
            platform,
            app,
            handle,
            window,
        };
        test.frame();
        test
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn inspect<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|cx| self.handle.update(cx, f).unwrap())
    }

    fn center(&self, id: &str) -> ui::Point<ui::Pixels> {
        self.inspect(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
        })
    }

    fn click(&self, id: &str) {
        self.window.simulate_click(self.center(id));
        self.frame();
    }
}

#[test]
fn frame_panel_presentation_switches_page_mode_and_reports_empty_docs() {
    use crate::DocViewMode;
    const EMPTY: &str = "desktop.inspector.frame.empty";

    for (doc, progress) in [("doc-board", Some("1 / 2")), ("doc-sync", None)] {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Dark, "2026-12-02");
        state.open_doc_in_active_pane(doc);
        state.split.active_mut().set_mode(DocViewMode::Page);
        state.inspector_tab = Some(DocInspectorTab::Frame);
        let test = FramePanelTest::open(state, 1280);
        test.inspect(|_, window, _| {
            let snapshot = window.frame_snapshot();
            assert_eq!(
                snapshot
                    .elements
                    .get(EMPTY)
                    .and_then(|node| node.text.as_deref()),
                progress
                    .is_none()
                    .then_some("Add frames to organize and present your Edgeless")
            );
        });
        test.click("desktop.inspector.frame.present");
        test.inspect(|shell, window, cx| {
            let pane = shell.state.split.active();
            assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
            let editor = shell.editor_host().pane_entity(pane.id).unwrap();
            assert!(editor.read(cx).is_presentation_fullscreen());
            let snapshot = window.frame_snapshot();
            if let Some(progress) = progress {
                assert_eq!(
                    snapshot.elements["chrome.edgeless_toolbar.presentation.current"]
                        .text
                        .as_deref(),
                    Some(progress)
                );
            } else {
                assert!(snapshot.elements.contains_key("overlay.context_menu.toast"));
            }
        });
    }
}

#[test]
fn frame_panel_virtualizes_and_scrolls_to_the_last_card() {
    const COUNT: usize = 50;
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    state.open_doc_in_active_pane("doc-board");
    state.inspector_tab = Some(DocInspectorTab::Frame);
    let entry = state.store.docs.get_mut("doc-board").unwrap();
    for i in 0..COUNT {
        entry
            .try_session_mut()
            .unwrap()
            .add_block(
                &format!("extra-{i}"),
                BlockSpec::Frame {
                    title: String::new(),
                    xywh: Some("[0,0,100,100]".into()),
                    presentation_index: Some(format!("b{i:02}")),
                },
                Some("surface-board"),
                None,
                100 + i as u64,
            )
            .unwrap();
    }
    {
        let snap = entry
            .try_session()
            .unwrap()
            .read_page_snapshot_arc()
            .unwrap();
        entry.set_snapshot(snap);
    }

    let test = FramePanelTest::open(state, 320);
    let last_id = format!("desktop.inspector.frame.item.extra-{}", COUNT - 1);
    test.inspect(|_, window, _| {
        let snapshot = window.frame_snapshot();
        let elements = &snapshot.elements;
        assert!(!elements.contains_key(&last_id));
        let pane = elements["desktop.inspector"].bounds;
        for id in ["outline", "info", "frame", "journal"] {
            let button = elements[&format!("desktop.inspector.tab.{id}")].bounds;
            assert!(button.x >= pane.x && button.x + button.width <= pane.x + pane.width);
        }
    });
    test.window
        .dispatch_input(PlatformInput::Scroll(ScrollEvent {
            position: test.center("desktop.inspector.frame.list"),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-20_000.0))),
            ..Default::default()
        }));
    test.frame();
    test.inspect(|_, window, _| {
        let snapshot = window.frame_snapshot();
        assert!(!snapshot.elements.contains_key(FRAME_NOTES));
        assert_eq!(snapshot.elements[&last_id].text.as_deref(), Some("Frame"));
    });
}

#[cfg(test)]
mod frame_regressions {
    use super::*;
    use crate::DocViewMode;
    use blocksuite_editor::edgeless::{NavigatorMode, WorldRect};
    use image::{RgbaImage, imageops::crop_imm};

    const PRESENT: &str = "desktop.inspector.frame.present";
    const TEXT_DOC: &str = "doc-sync";
    const EMPTY: &str = "desktop.inspector.frame.empty";

    impl FramePanelTest {
        fn press(&self, position: ui::Point<ui::Pixels>, shift: bool, click_count: usize) {
            let modifiers = ui::Modifiers {
                shift,
                ..Default::default()
            };
            let button = ui::MouseButton::Left;
            for input in [
                PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }),
                PlatformInput::MouseDown(ui::MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }),
                PlatformInput::MouseUp(ui::MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                }),
            ] {
                self.window.dispatch_input(input);
            }
            self.frame();
        }

        fn preview_center(&self, id: &str) -> ui::Point<ui::Pixels> {
            self.inspect(|_, window, _| {
                let card = window.frame_snapshot().elements[id].bounds;
                point(px(card.x + card.width / 2.0), px(card.y + 28.0 + 85.0))
            })
        }

        fn double_click_preview(&self, id: &str) {
            let position = self.preview_center(id);
            self.press(position, false, 1);
            self.press(position, false, 2);
        }
    }

    impl FramePanelTest {
        fn start_drag(&self, source: ui::Point<ui::Pixels>, target: ui::Point<ui::Pixels>) {
            self.window
                .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: source,
                    pressed_button: None,
                    modifiers: Default::default(),
                }));
            self.window
                .dispatch_input(PlatformInput::MouseDown(ui::MouseDownEvent {
                    button: ui::MouseButton::Left,
                    position: source,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }));
            for position in [point(source.x, source.y + px(8.0)), target] {
                self.window
                    .dispatch_input(PlatformInput::MouseMove(ui::MouseMoveEvent {
                        position,
                        pressed_button: Some(ui::MouseButton::Left),
                        modifiers: Default::default(),
                    }));
                self.frame();
            }
        }

        fn end_drag(&self, position: ui::Point<ui::Pixels>) {
            self.window
                .dispatch_input(PlatformInput::MouseUp(ui::MouseUpEvent {
                    button: ui::MouseButton::Left,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                }));
            self.frame();
        }

        fn key(&self, key: &str) {
            self.window
                .dispatch_input(PlatformInput::KeyDown(ui::KeyDownEvent {
                    keystroke: ui::Keystroke {
                        key: key.into(),
                        ..Default::default()
                    },
                    is_held: false,
                    prefer_character_input: false,
                }));
            self.frame();
        }

        fn evidence(&self, name: &str) {
            let Some(dir) = std::env::var_os("INSPECTOR_EVIDENCE_DIR") else {
                return;
            };
            self.inspect(|_, window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(std::path::Path::new(&dir).join(format!("{name}.png")))
                    .unwrap();
            });
        }

        fn undo(&self, doc: &str) {
            self.inspect(|shell, _, cx| {
                let editor = shell
                    .editor_host()
                    .pane_entity(shell.state.split.active().id)
                    .unwrap();
                editor.update(cx, |view, cx| {
                    view.edit_document(cx, |state| {
                        assert!(
                            state
                                .workspace
                                .page_mut(doc)
                                .unwrap()
                                .undo()
                                .unwrap()
                                .is_some()
                        );
                    });
                });
            });
            self.frame();
        }
    }

    #[test]
    fn frame_panel_reorders_and_renames_frames_with_input_and_cancel() {
        use ui::PlatformWindow;

        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_active_pane(TEXT_DOC);
            state.inspector_tab = Some(DocInspectorTab::Frame);
            let entry = state.store.docs.get_mut(TEXT_DOC).unwrap();
            for (id, title, order) in [
                ("first", "First frame", "a0"),
                ("second", "Second frame", "a1"),
            ] {
                entry
                    .try_session_mut()
                    .unwrap()
                    .add_block(
                        id,
                        BlockSpec::Frame {
                            title: title.into(),
                            xywh: Some("[700,50,320,180]".into()),
                            presentation_index: Some(order.into()),
                        },
                        Some("surface-sync"),
                        None,
                        2_000,
                    )
                    .unwrap();
            }
            {
                let snap = entry
                    .try_session()
                    .unwrap()
                    .read_page_snapshot_arc()
                    .unwrap();
                entry.set_snapshot(snap);
            }
            entry.revision = entry.try_session_mut().unwrap().revision();
            let test = FramePanelTest::open(state, 1280);
            let order = || {
                test.inspect(|shell, _, _| {
                    blocksuite_editor::edgeless::presentation_frames(
                        &shell.state.store.docs[TEXT_DOC].snapshot(),
                    )
                    .into_iter()
                    .map(|frame| frame.id)
                    .collect::<Vec<_>>()
                })
            };
            let first = test.preview_center("desktop.inspector.frame.item.first");
            let second = test.preview_center("desktop.inspector.frame.item.second");
            let destination = point(first.x, first.y - px(24.0));
            test.evidence(&format!("before-frame-{name}"));
            test.start_drag(second, destination);
            test.key("escape");
            test.end_drag(destination);
            assert_eq!(order(), ["first", "second"]);
            test.start_drag(second, destination);
            test.evidence(&format!("frame-drop-{name}"));
            test.end_drag(destination);
            assert_eq!(order(), ["second", "first"]);
            test.evidence(&format!("after-frame-{name}"));
            test.undo(TEXT_DOC);
            assert_eq!(order(), ["first", "second"]);

            let start_rename = || {
                test.press(test.center("desktop.inspector.frame.title.first"), false, 2);
                assert!(test.inspect(|_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("desktop.inspector.frame.title_input")
                }));
            };
            let set_text = |value: &str| {
                let mut host = test.window.clone();
                let mut input = host.take_input_handler().unwrap();
                input.replace_and_mark_text_in_range(None, "zhong", Some(5..5));
                input.replace_text_in_range(None, value);
                host.set_input_handler(input);
                test.frame();
            };
            let title = || {
                test.inspect(|shell, _, _| {
                    let snapshot = &shell.state.store.docs[TEXT_DOC].snapshot();
                    let Some(blocksuite_playground_doc::read::BlockContent::Frame {
                        title, ..
                    }) = snapshot.block("first").map(|node| &node.content)
                    else {
                        panic!("missing Frame");
                    };
                    title.plain.clone()
                })
            };
            start_rename();
            set_text("取消");
            test.key("escape");
            assert_eq!(title(), "First frame");
            start_rename();
            set_text("项目 🧭");
            test.key("enter");
            assert_eq!(title(), "项目 🧭");
            start_rename();
            set_text("路线图");
            test.evidence(&format!("frame-title-{name}"));
            test.window.simulate_click(point(px(900.0), px(80.0)));
            test.frame();
            assert_eq!(title(), "路线图");
            test.undo(TEXT_DOC);
            assert_eq!(title(), "项目 🧭");
        }
    }

    #[test]
    fn outline_reorders_headings_with_single_undo_and_respects_read_only() {
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.inspector_tab = Some(DocInspectorTab::Outline);
            let doc = state
                .split
                .active()
                .active_route()
                .doc_id()
                .unwrap()
                .to_owned();
            let test = FramePanelTest::open(state, 1280);
            let order = || {
                let first = test.center("desktop.inspector.heading.h1-1");
                let second = test.center("desktop.inspector.heading.h2-1");
                first.y < second.y
            };
            assert!(order());
            let first = test.center("desktop.inspector.heading.h1-1");
            let second = test.center("desktop.inspector.heading.h2-1");
            let destination = point(first.x, first.y - px(5.0));
            // Drag-reorder is gated behind `Visibility and sort` (off by default).
            test.start_drag(second, destination);
            test.end_drag(destination);
            assert!(
                order(),
                "drag must not reorder headings before sorting is enabled"
            );
            test.click("desktop.inspector.outline.sort");
            let first = test.center("desktop.inspector.heading.h1-1");
            let second = test.center("desktop.inspector.heading.h2-1");
            let destination = point(first.x, first.y - px(5.0));
            test.evidence(&format!("before-outline-{name}"));
            test.start_drag(second, destination);
            test.key("escape");
            test.end_drag(destination);
            assert!(order());
            test.start_drag(second, destination);
            test.evidence(&format!("outline-drop-{name}"));
            test.end_drag(destination);
            assert!(!order());
            test.evidence(&format!("after-outline-{name}"));
            test.undo(&doc);
            assert!(order());
            test.inspect(|shell, _, cx| {
                shell.state.store.sqlite_backing =
                    Some(crate::sqlite_loader::SqliteLazyBacking::new(
                        "readonly-outline.affine",
                        "ws-readonly-outline",
                        0,
                    ));
                cx.notify();
            });
            test.frame();
            test.start_drag(second, destination);
            test.end_drag(destination);
            assert!(order());
        }
    }

    #[test]
    fn frame_panel_only_previews_select_and_fit_and_blank_clicks_clear_selection() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        state.open_doc_in_active_pane("doc-board");
        state.split.active_mut().set_mode(DocViewMode::Page);
        state.inspector_tab = Some(DocInspectorTab::Outline);
        let test = FramePanelTest::open(state, 1280);
        test.click(FRAME_TAB);
        assert!(test.center(FRAME_NOTES).y < test.center(FRAME_WORKBENCH).y);
        let observe = || {
            test.inspect(|shell, _, cx| {
                let pane = shell.state.split.active();
                let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                let editor = editor.read(cx);
                let camera = editor.edgeless_camera();
                let selection = editor.edgeless_selection().iter().cloned();
                (
                    pane.active_mode(),
                    selection.collect::<Vec<_>>(),
                    (camera.pan_x, camera.pan_y, camera.zoom),
                )
            })
        };

        let chrome = test.inspect(|_, window, _| {
            let card = window.frame_snapshot().elements[FRAME_WORKBENCH].bounds;
            [
                ("number", 8.0, 9.0),
                ("title", 40.0, 9.0),
                ("gap", 40.0, 24.0),
            ]
            .map(|(region, x, y)| (region, point(px(card.x + x), px(card.y + y))))
        });
        let (_, _, page_camera) = observe();
        assert_eq!(observe(), (DocViewMode::Page, Vec::new(), page_camera));
        for (region, position) in chrome {
            for count in [1, 2] {
                test.press(position, false, count);
                assert_eq!(
                    observe(),
                    (DocViewMode::Page, Vec::new(), page_camera),
                    "{region} click count={count}"
                );
            }
        }

        test.press(test.preview_center(FRAME_WORKBENCH), false, 1);
        assert_eq!(
            observe(),
            (
                DocViewMode::Page,
                vec!["frame-workbench".into()],
                page_camera
            )
        );

        for (region, position) in chrome {
            for count in [1, 2] {
                test.press(position, false, count);
                assert_eq!(
                    observe(),
                    (
                        DocViewMode::Page,
                        vec!["frame-workbench".into()],
                        page_camera
                    ),
                    "{region} click count={count} with selection"
                );
            }
        }

        test.press(test.preview_center(FRAME_WORKBENCH), false, 1);
        assert_eq!(observe(), (DocViewMode::Page, Vec::new(), page_camera));
        test.double_click_preview(FRAME_WORKBENCH);
        let (mode, selection, fitted) = observe();
        assert_eq!(
            (mode, selection),
            (DocViewMode::Edgeless, vec!["frame-workbench".into()])
        );
        test.inspect(|shell, window, cx| {
            let pane = shell.state.split.active();
            let editor = shell.editor_host().pane_entity(pane.id).unwrap();
            let editor = editor.read(cx);
            assert_eq!(editor.mode(), playground::PlaygroundMode::Edgeless);
            let (origin, viewport) = editor.canvas_rect(window);
            let camera = editor.edgeless_camera();
            let top_left = camera.world_to_screen(point(px(580.0), px(55.0)), origin);
            let bottom_right = camera.world_to_screen(point(px(880.0), px(390.0)), origin);
            let margins = [
                f32::from(top_left.x - origin.x),
                f32::from(top_left.y - origin.y),
                f32::from(origin.x + viewport.width - bottom_right.x),
                f32::from(origin.y + viewport.height - bottom_right.y),
            ];
            assert!(margins.iter().all(|margin| *margin >= 19.99), "{margins:?}");
            assert!((margins[0] - margins[2]).abs() < 0.01, "{margins:?}");
            assert!((margins[1] - margins[3]).abs() < 0.01, "{margins:?}");
            assert!((margins.into_iter().reduce(f32::min).unwrap() - 20.0).abs() < 0.01);
        });

        let both = ["frame-notes", "frame-workbench"];
        for (card, shift, expected) in [
            (FRAME_NOTES, false, &both[..1]),
            (FRAME_WORKBENCH, true, &both[..]),
            (FRAME_NOTES, true, &both[1..]),
            (FRAME_WORKBENCH, false, &[][..]),
            (FRAME_NOTES, false, &both[..1]),
        ] {
            test.press(test.preview_center(card), shift, 1);
            let expected = expected.iter().map(|id| id.to_string()).collect();
            assert_eq!(
                observe(),
                (DocViewMode::Edgeless, expected, fitted),
                "{card} shift={shift}"
            );
        }

        let card_edge = |id: &str| {
            test.inspect(|_, window, _| {
                let card = window.frame_snapshot().elements[id].bounds;
                let pixel = window
                    .render_to_image()
                    .unwrap()
                    .get_pixel((card.x + card.width / 2.0) as u32, (card.y + 29.0) as u32)
                    .0;
                pixel[..3].to_vec()
            })
        };
        let brand = vec![0x1e, 0x96, 0xeb];
        assert_eq!(card_edge(FRAME_NOTES), brand);
        assert_ne!(card_edge(FRAME_WORKBENCH), brand);

        // A click on the list outside the cards clears the selection.
        let list = test.inspect(|_, window, _| {
            let list = window.frame_snapshot().elements["desktop.inspector.frame.list"].bounds;
            point(
                px(list.x + list.width / 2.0),
                px(list.y + list.height - 8.0),
            )
        });
        test.press(list, false, 1);
        assert_eq!(observe(), (DocViewMode::Edgeless, Vec::new(), fitted));
        assert_ne!(card_edge(FRAME_NOTES), brand);

        // The cards follow a selection change on the canvas.
        test.press(test.preview_center(FRAME_WORKBENCH), false, 1);
        assert_eq!(card_edge(FRAME_WORKBENCH), brand);
        let blank = test.inspect(|_, window, _| {
            let viewport = window.frame_snapshot().elements["edgeless.viewport"].bounds;
            point(px(viewport.x + 10.0), px(viewport.y + 8.0))
        });
        test.window.simulate_click(blank);
        test.frame();
        assert_ne!(card_edge(FRAME_WORKBENCH), brand);
        assert!(observe().1.is_empty());
    }

    #[test]
    fn frame_panel_empty_message_scrolls_into_view_in_a_short_window() {
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            let empty_panel = |height| {
                let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
                state.open_doc_in_active_pane(TEXT_DOC);
                state.inspector_tab = Some(DocInspectorTab::Frame);
                FramePanelTest::open_at_size(state, 1280, height)
            };
            let normal = empty_panel(800);
            let short = empty_panel(204);
            let message_crop = |test: &FramePanelTest, at_bottom| {
                test.inspect(|_, window, _| {
                    let body = window.frame_snapshot().elements[EMPTY].bounds;
                    let x = (body.x + (body.width - 230.0) / 2.0) as u32;
                    let y = if at_bottom {
                        body.y + body.height - 48.0
                    } else {
                        body.y + 252.0
                    };
                    crop_imm(&window.render_to_image().unwrap(), x, y as u32, 230, 48).to_image()
                })
            };
            let expected = message_crop(&normal, false);
            let before = message_crop(&short, true);
            assert!(
                before != expected,
                "{theme:?}: message visible before scroll"
            );

            short
                .window
                .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                    position: short.center(EMPTY),
                    delta: ScrollDelta::Pixels(point(px(0.0), px(-260.0))),
                    ..Default::default()
                }));
            short.frame();

            let after = message_crop(&short, true);
            assert!(after != before, "{theme:?}: scroll kept the same pixels");
            assert!(
                after == expected,
                "{theme:?}: complete message must enter view"
            );
        }
    }

    #[test]
    fn frame_panel_thumbnails_paint_edgeless_text_and_refresh_after_edits() {
        let mut counts = Vec::new();
        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            state.open_doc_in_active_pane(TEXT_DOC);
            state.split.active_mut().set_mode(DocViewMode::Edgeless);
            state.inspector_tab = Some(DocInspectorTab::Frame);
            let entry = state.store.docs.get_mut(TEXT_DOC).unwrap();
            for (id, title, xywh, order) in [
                ("empty-preview", "Empty frame", "[700,300,320,180]", "a0"),
                ("text-preview", "Text only", "[700,50,320,180]", "a1"),
            ] {
                entry
                    .try_session_mut()
                    .unwrap()
                    .add_block(
                        id,
                        BlockSpec::Frame {
                            title: title.into(),
                            xywh: Some(xywh.into()),
                            presentation_index: Some(order.into()),
                        },
                        Some("surface-sync"),
                        None,
                        2_000,
                    )
                    .unwrap();
            }
            entry
                .try_session_mut()
                .unwrap()
                .add_edgeless_text(
                    Some("surface-sync"),
                    "preview-text",
                    "preview-paragraph",
                    "a2",
                    [728.0, 116.0, 240.0, 40.0],
                    "Frame preview heading",
                    2_001,
                )
                .unwrap();
            entry
                .try_session_mut()
                .unwrap()
                .set_block_rotate("preview-text", -12.0, 2_002)
                .unwrap();
            entry
                .try_session_mut()
                .unwrap()
                .set_block_prop(
                    "preview-text",
                    "prop:scale",
                    y_octo::SessionValue::Any(y_octo::Any::Float64(1.4.into())),
                    2_003,
                )
                .unwrap();
            {
                let snap = entry
                    .try_session()
                    .unwrap()
                    .read_page_snapshot_arc()
                    .unwrap();
                entry.set_snapshot(snap);
            }
            entry.revision = entry.try_session_mut().unwrap().revision();

            let test = FramePanelTest::open(state, 1280);
            let crop = |id: &str| {
                test.inspect(|_, window, _| {
                    let key = format!("desktop.inspector.frame.item.{id}");
                    let card = window.frame_snapshot().elements[&key].bounds;
                    let shot = window.render_to_image().unwrap();
                    if id == "text-preview"
                        && let Some(dir) = std::env::var_os("FRAME25C_R2_EVIDENCE")
                    {
                        let filename = format!("{name}-edgeless-text.png");
                        let path = std::path::Path::new(&dir).join(filename);
                        if !path.exists() {
                            shot.save(path).unwrap();
                        }
                    }
                    crop_imm(&shot, card.x as u32 + 4, card.y as u32 + 32, 276, 160).to_image()
                })
            };
            let empty = crop("empty-preview");
            let before = crop("text-preview");

            let revision = test.inspect(|shell, _, cx| {
                let revision = shell.state.store.docs[TEXT_DOC].revision;
                let editor = shell
                    .editor_host()
                    .pane_entity(shell.state.split.active().id)
                    .unwrap();
                editor.update(cx, |view, cx| {
                    view.edit_document(cx, |doc| {
                        doc.workspace
                            .page_mut(TEXT_DOC)
                            .unwrap()
                            .insert_text("preview-paragraph", "prop:text", 0, "Updated: ", 2_004)
                            .unwrap();
                    });
                });
                revision
            });
            test.frame();
            test.inspect(|shell, _, _| {
                assert_ne!(shell.state.store.docs[TEXT_DOC].revision, revision);
            });
            let edited = crop("text-preview");
            let changed_pixels = |a: &RgbaImage, b: &RgbaImage| {
                a.pixels().zip(b.pixels()).filter(|(a, b)| a != b).count()
            };
            counts.push((
                theme,
                changed_pixels(&empty, &before),
                changed_pixels(&before, &edited),
            ));
        }
        for (theme, initial, edited) in counts {
            assert!(
                initial > 100,
                "{theme:?}: {initial} pixels differ from an empty frame"
            );
            assert!(
                edited > 100,
                "{theme:?}: {edited} pixels changed after editing"
            );
        }
    }

    #[test]
    fn frame_panel_thumbnails_match_canvas_order_for_overlapping_note_text_and_shape() {
        use blocksuite_playground_doc::schema::SurfaceElementSpec;
        use y_octo::{Any, SessionValue};

        const CARD: &str = "desktop.inspector.frame.item.layer-frame";
        let [note_front, items_front] =
            [("note-front", "a0"), ("text-front", "a2")].map(|(name, index)| {
                let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
                state.open_doc_in_active_pane("doc-board");
                state.split.active_mut().set_mode(DocViewMode::Page);
                state.inspector_tab = Some(DocInspectorTab::Frame);
                let entry = state.store.docs.get_mut("doc-board").unwrap();
                let root = entry.snapshot().root.as_ref().unwrap().id.clone();
                let page = &mut entry.try_session_mut().unwrap();
                page.add_block(
                    "layer-frame",
                    BlockSpec::Frame {
                        title: "Layer order".into(),
                        xywh: Some("[3000,3000,420,230]".into()),
                        presentation_index: Some("Zz".into()),
                    },
                    Some("surface-board"),
                    None,
                    400,
                )
                .unwrap();
                page.add_edgeless_note(
                    &root,
                    "layer-note",
                    "layer-note-body",
                    "a1",
                    [3020.0, 3020.0, 380.0, 175.0],
                    "",
                    401,
                )
                .unwrap();
                page.add_surface_element(
                    "surface-board",
                    "layer-shape",
                    index,
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: "[3060,3050,180,40]".into(),
                        filled: true,
                        seed: 42,
                        text: None,
                    },
                    402,
                )
                .unwrap();
                page.set_surface_element_field(
                    "surface-board",
                    "layer-shape",
                    "fillColor",
                    SessionValue::Any(Any::String("#38bdf8".into())),
                    403,
                )
                .unwrap();
                page.add_edgeless_text(
                    Some("surface-board"),
                    "layer-text",
                    "layer-text-body",
                    index,
                    [3050.0, 3110.0, 280.0, 50.0],
                    "Frame preview heading",
                    404,
                )
                .unwrap();
                let rev = page.revision();
                let snap = page.read_page_snapshot_arc().unwrap();
                entry.revision = rev;
                entry.set_snapshot(snap);

                let test = FramePanelTest::open(state, 1280);
                test.double_click_preview(CARD);
                test.inspect(|shell, window, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    let editor = editor.read(cx);
                    assert!(editor.edgeless_selection().contains("layer-frame"));
                    let (origin, _) = editor.canvas_rect(window);
                    let camera = editor.edgeless_camera();
                    let card = window.frame_snapshot().elements[CARD].bounds;
                    let shot = window.render_to_image().unwrap();
                    if let Some(dir) = std::env::var_os("FRAME25C_R3_EVIDENCE") {
                        shot.save(std::path::Path::new(&dir).join(format!("{name}.png")))
                            .unwrap();
                    }
                    [(3045.0, 65), (3100.0, 102)].map(|(y, row)| {
                        let a = camera.world_to_screen(point(px(3045.0), px(y)), origin);
                        let b = camera.world_to_screen(point(px(3340.0), px(y + 55.0)), origin);
                        let canvas = crop_imm(
                            &shot,
                            f32::from(a.x) as u32,
                            f32::from(a.y) as u32,
                            f32::from(b.x - a.x) as u32,
                            f32::from(b.y - a.y) as u32,
                        )
                        .to_image();
                        let thumbnail =
                            crop_imm(&shot, card.x as u32 + 20, card.y as u32 + row, 225, 37)
                                .to_image();
                        (canvas, thumbnail)
                    })
                })
            });

        for (name, ((canvas_before, thumb_before), (canvas_after, thumb_after))) in
            ["shape", "text"]
                .into_iter()
                .zip(note_front.into_iter().zip(items_front))
        {
            for (view, before, after) in [
                ("canvas", canvas_before, canvas_after),
                ("thumbnail", thumb_before, thumb_after),
            ] {
                let changed = before
                    .pixels()
                    .zip(after.pixels())
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(
                    changed > 100,
                    "{name}: only {changed} pixels changed in {view}"
                );
            }
        }
    }

    #[test]
    fn frame_panel_presentation_fits_the_current_slide_on_first_fullscreen_frame() {
        let slides = [
            ("1 / 2", WorldRect::new(0.0, 40.0, 520.0, 340.0)),
            ("2 / 2", WorldRect::new(580.0, 55.0, 300.0, 335.0)),
        ];
        for index in [1, 0] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.open_doc_in_active_pane("doc-board");
            state.split.active_mut().set_mode(DocViewMode::Page);
            state.inspector_tab = Some(DocInspectorTab::Frame);
            let test = FramePanelTest::open(state, 1280);
            if index == 1 {
                test.click(FRAME_WORKBENCH);
            }
            test.click(PRESENT);
            test.frame();
            if index == 1
                && let Some(dir) = std::env::var_os("FRAME25C_R2_EVIDENCE")
            {
                test.inspect(|_, window, _| {
                    window
                        .render_to_image()
                        .unwrap()
                        .save(std::path::Path::new(&dir).join("first-fullscreen.png"))
                        .unwrap();
                });
            }
            let stage = |(progress, frame)| {
                test.inspect(|shell, window, cx| {
                    let snapshot = window.frame_snapshot();
                    assert_eq!(
                        snapshot.elements["chrome.edgeless_toolbar.presentation.current"]
                            .text
                            .as_deref(),
                        Some(progress)
                    );
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    let editor = editor.read(cx);
                    let (origin, viewport) = editor.canvas_rect(window);
                    assert_eq!(origin, point(px(0.0), px(0.0)));
                    assert_eq!(viewport, size(px(1280.0), px(800.0)));
                    let actual = editor.edgeless_camera();
                    let expected = NavigatorMode::Fit.camera(frame, viewport).unwrap();
                    for (a, b) in [
                        (actual.pan_x, expected.pan_x),
                        (actual.pan_y, expected.pan_y),
                        (actual.zoom, expected.zoom),
                    ] {
                        assert!(
                            (a - b).abs() < 0.01,
                            "{progress}: {actual:?} != {expected:?}"
                        );
                    }
                    let image = window.render_to_image().unwrap();
                    (actual, crop_imm(&image, 180, 100, 920, 540).to_image())
                })
            };
            let initial = stage(slides[index]);
            let step = |key| {
                test.app.update(|cx| {
                    ui::AnyWindowHandle::from(test.handle)
                        .update(cx, |_, window, cx| {
                            window.dispatch_keystroke(ui::Keystroke::parse(key).unwrap(), cx);
                        })
                        .unwrap();
                });
                test.frame();
            };
            let (away, back) = if index == 1 {
                ("left", "right")
            } else {
                ("right", "left")
            };
            step(away);
            stage(slides[1 - index]);
            step(back);
            let returned = stage(slides[index]);
            for (a, b) in [
                (initial.0.pan_x, returned.0.pan_x),
                (initial.0.pan_y, returned.0.pan_y),
                (initial.0.zoom, returned.0.zoom),
            ] {
                assert!((a - b).abs() < 0.01);
            }
            assert_eq!(initial.1.as_raw(), returned.1.as_raw());
        }
    }
}

#[cfg(test)]
mod controls_tests {
    use super::*;
    use crate::DocViewMode;
    use blocksuite_editor::edgeless::{NavigatorMode, WorldRect};

    #[test]
    fn right_sidebar_outline_frame_journal_and_doc_info_controls_work() {
        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        state.store.set_doc_is_template("doc-arch", true);
        state.navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
        state.inspector_tab = Some(DocInspectorTab::Info);
        let shell = FramePanelTest::open(state, 1280);
        let has = |s: &FramePanelTest, id: &str| {
            s.inspect(|_, w, _| w.frame_snapshot().elements.contains_key(id))
        };

        // 1. Right sidebar open hides duplicate topbar toggle and shows active blue sidebar close button.
        assert!(!has(&shell, "desktop.topbar.inspector_toggle"));
        assert!(has(&shell, "desktop.inspector.close"));
        assert!(has(&shell, "desktop.inspector.tab.info"));

        // 2. Outline tab exposes Preview Settings and Visibility and sort buttons with real effects.
        shell.click("desktop.inspector.tab.outline");
        assert!(has(&shell, "desktop.inspector.outline.settings"));
        assert!(has(&shell, "desktop.inspector.outline.sort"));
        assert!(
            !has(&shell, "desktop.inspector.outline.notes"),
            "outline note cards must be hidden while Visibility and sort is off"
        );
        let count = |s: &FramePanelTest, icons: bool| {
            s.inspect(|_, w, _| {
                w.frame_snapshot()
                    .elements
                    .keys()
                    .filter(|id| {
                        id.starts_with("desktop.inspector.heading.")
                            && id.ends_with(".type_icon") == icons
                    })
                    .count()
            })
        };
        let headings = count(&shell, false);
        assert!(headings > 0);
        assert_eq!(count(&shell, true), 0, "type icons start hidden");
        shell.click("desktop.inspector.outline.settings");
        assert!(has(&shell, "desktop.inspector.outline.settings_menu"));
        for expected in [headings, 0] {
            shell.click("desktop.inspector.outline.setting.show_icons");
            assert!(has(&shell, "desktop.inspector.outline.settings_menu"));
            assert_eq!(
                count(&shell, true),
                expected,
                "Show type icon toggles the icons"
            );
            assert!(!has(&shell, "desktop.inspector.outline.notes"));
        }
        shell.click("desktop.inspector.outline.sort");
        assert!(
            has(&shell, "desktop.inspector.outline.notes"),
            "Visibility and sort toggle must show note cards"
        );

        // 3. Frame tab exposes All Frames Settings gear button and 3 playback/preview toggles
        // wired bidirectionally to PlaygroundView presentation settings.
        shell.click("desktop.inspector.tab.frame");
        assert!(has(&shell, "desktop.inspector.frame.settings"));
        shell.click("desktop.inspector.frame.settings");
        assert!(has(&shell, "desktop.inspector.frame.settings_menu"));
        assert!(has(&shell, "desktop.inspector.frame.setting.fill_screen"));
        assert!(has(
            &shell,
            "desktop.inspector.frame.setting.black_background"
        ));
        assert!(has(&shell, "desktop.inspector.frame.setting.hide_toolbar"));
        shell.click("desktop.inspector.frame.setting.fill_screen");
        shell.click("desktop.inspector.frame.setting.black_background");
        shell.click("desktop.inspector.frame.setting.hide_toolbar");
        let (fill, black_bg, hide_bar) = shell.inspect(|view, _, cx| {
            let pane = view.state.split.active();
            view.editor_host()
                .pane_entity(pane.id)
                .unwrap()
                .read(cx)
                .presentation_settings()
        });
        assert_eq!(
            (fill, black_bg, hide_bar),
            (true, true, true),
            "Frame settings toggles must update PlaygroundView presentation settings"
        );

        // Verify presentation actually applies Fill Screen camera and Hide toolbar on a framed doc.
        {
            let mut board = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
            board.open_doc_in_active_pane("doc-board");
            board.split.active_mut().set_mode(DocViewMode::Page);
            board.inspector_tab = Some(DocInspectorTab::Frame);
            let board_shell = FramePanelTest::open(board, 1280);
            board_shell.click("desktop.inspector.frame.settings");
            board_shell.click("desktop.inspector.frame.setting.fill_screen");
            board_shell.click("desktop.inspector.frame.setting.black_background");
            board_shell.click("desktop.inspector.frame.setting.hide_toolbar");
            board_shell.click("desktop.inspector.frame.present");
            board_shell.frame();
            assert!(
                !has(&board_shell, "chrome.edgeless_toolbar.presentation.current"),
                "Hide toolbar setting must hide the presentation toolbar"
            );
            board_shell.inspect(|view, window, cx| {
                let editor = view
                    .editor_host()
                    .pane_entity(view.state.split.active().id)
                    .unwrap()
                    .read(cx);
                assert_eq!(editor.presentation_settings(), (true, true, true));
                let (_, viewport) = editor.canvas_rect(window);
                let actual = editor.edgeless_camera();
                let frame = WorldRect::new(0.0, 40.0, 520.0, 340.0);
                let fill_cam = NavigatorMode::Fill.camera(frame, viewport).unwrap();
                let fit_cam = NavigatorMode::Fit.camera(frame, viewport).unwrap();
                assert!(
                    (actual.zoom - fill_cam.zoom).abs() < 0.01,
                    "Fill Screen must use Fill camera ({actual:?} vs {fill_cam:?})"
                );
                assert!(
                    (actual.zoom - fit_cam.zoom).abs() > 0.05,
                    "Fill camera must differ from Fit camera"
                );
            });
        }

        // 4. Journal tab exposes calendar dots and bottom JournalTemplateSetting picker.
        shell.click("desktop.inspector.tab.journal");
        assert!(has(&shell, "desktop.inspector.journal.template_setting"));
        shell.click("desktop.inspector.journal.template_setting");
        assert!(has(&shell, "desktop.inspector.journal.template_menu"));
        shell.click("desktop.inspector.journal.template.option.doc-arch");
        assert_eq!(
            shell.inspect(|view, _, _| view.state.store.template_settings().journal_template_id),
            Some("doc-arch".to_owned())
        );

        // 5. Topbar (i) opens DocInfoDialog with reusable TitleInput (paste, Escape cancel, Enter commit)
        // and without any close button node.
        shell.click("desktop.topbar.doc_info");
        assert!(has(&shell, "desktop.header.dialog"));
        assert!(has(&shell, "desktop.header.info.title"));
        assert!(
            !has(&shell, "desktop.header.dialog.close"),
            "DocInfoDialog must render withoutCloseButton with no close node"
        );
        let original_title = shell.inspect(|view, _, _| {
            view.state
                .store
                .get_doc("doc-sync")
                .unwrap()
                .meta
                .title
                .clone()
        });
        let send_key = |key: &'static str| {
            shell.app.update(|cx| {
                ui::AnyWindowHandle::from(shell.handle)
                    .update(cx, |_, window, cx| {
                        window.dispatch_keystroke(ui::Keystroke::parse(key).unwrap(), cx);
                    })
                    .unwrap();
            });
            shell.frame();
        };
        shell.app.update(|cx| {
            cx.write_to_clipboard(ui::ClipboardItem::new_string("Pasted Dialog Title".into()));
        });
        shell.click("desktop.header.info.title");
        assert!(has(&shell, "desktop.header.info.title.input"));
        send_key("ctrl-v");
        send_key("escape");
        assert!(
            has(&shell, "desktop.header.dialog"),
            "Escape while editing title must cancel title edit without closing DocInfoDialog"
        );
        assert_eq!(
            shell.inspect(|view, _, _| {
                view.state
                    .store
                    .get_doc("doc-sync")
                    .unwrap()
                    .meta
                    .title
                    .clone()
            }),
            original_title,
            "Escape must discard edited title"
        );
        shell.click("desktop.header.info.title");
        assert!(has(&shell, "desktop.header.info.title.input"));
        send_key("ctrl-v");
        send_key("enter");
        assert!(
            has(&shell, "desktop.header.dialog"),
            "Enter must commit title edit while keeping DocInfoDialog open"
        );
        assert_eq!(
            shell.inspect(|view, _, _| {
                view.state
                    .store
                    .get_doc("doc-sync")
                    .unwrap()
                    .meta
                    .title
                    .clone()
            }),
            "Pasted Dialog Title",
            "Cmd/Ctrl+V paste + Enter must commit new title"
        );
        send_key("escape");
        assert!(
            !has(&shell, "desktop.header.dialog"),
            "Escape after title edit closes DocInfoDialog"
        );

        if let Some(dir) = std::env::var_os("AFFINE_PARITY_EVIDENCE").map(std::path::PathBuf::from)
        {
            std::fs::create_dir_all(&dir).expect("evidence folder");
            let save = |shell: &FramePanelTest, path: std::path::PathBuf| {
                shell.inspect(|_, window, _| {
                    window
                        .render_to_image()
                        .expect("offscreen render")
                        .save(path)
                        .expect("save png");
                });
            };
            for (theme_name, theme) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
                // StarterBar on empty non-template page
                {
                    let mut st = DesktopAppState::seed_showcase(theme, "2026-12-08");
                    st.store.set_doc_is_template("doc-arch", true);
                    let empty_id = st.create_new_doc(DocMode::Page);
                    st.open_doc_in_active_pane(&empty_id);
                    let s = FramePanelTest::open(st, 1280);
                    save(&s, dir.join(format!("starter-bar-{theme_name}.png")));
                }
                // Bi-Directional Links expanded + Right Sidebar Info / Outline / Frame / Journal + DocInfoDialog
                {
                    let mut st = DesktopAppState::seed_showcase(theme, "2026-12-08");
                    st.store.set_doc_is_template("doc-arch", true);
                    st.navigate_active_pane(DesktopRoute::Doc("doc-sync".into()));
                    st.inspector_tab = Some(DocInspectorTab::Info);
                    let s = FramePanelTest::open(st, 1280);
                    save(&s, dir.join(format!("right-sidebar-info-{theme_name}.png")));

                    s.click("desktop.page_footer.toggle");
                    if let Some(toggle_id) = s.inspect(|_, w, _| {
                        w.frame_snapshot()
                            .elements
                            .keys()
                            .find(|k| k.starts_with("desktop.page_footer.backlink.toggle."))
                            .cloned()
                    }) {
                        s.click(&toggle_id);
                    }
                    save(
                        &s,
                        dir.join(format!("bidirectional-links-{theme_name}.png")),
                    );

                    s.click("desktop.inspector.tab.outline");
                    s.click("desktop.inspector.outline.settings");
                    save(
                        &s,
                        dir.join(format!("right-sidebar-outline-{theme_name}.png")),
                    );

                    s.click("desktop.inspector.tab.frame");
                    s.click("desktop.inspector.frame.settings");
                    save(
                        &s,
                        dir.join(format!("right-sidebar-frame-{theme_name}.png")),
                    );

                    s.click("desktop.inspector.tab.journal");
                    save(
                        &s,
                        dir.join(format!("right-sidebar-journal-{theme_name}.png")),
                    );

                    s.click("desktop.topbar.doc_info");
                    save(&s, dir.join(format!("doc-info-dialog-{theme_name}.png")));
                }
            }
        }
    }
}

#[cfg(test)]
mod collaboration_popovers {
    use super::*;

    #[test]
    fn notifications_delete_all_reads_unloaded_pages_once() {
        use std::{cell::Cell, rc::Rc};

        use affine_client::remote::{
            Notification, NotificationsPort, Page, PageQuery, RemoteFuture,
        };
        use affine_store::AccountScope;

        use super::super::comments_tests::{Desktop, DiscussionPorts};

        #[derive(Default)]
        struct Calls {
            read_all: Cell<usize>,
            next_page: Cell<usize>,
        }

        struct PagedInbox(Rc<Calls>);

        impl NotificationsPort for PagedInbox {
            fn list_notifications<'a>(
                &'a mut self,
                scope: &'a AccountScope,
                query: &'a PageQuery,
            ) -> RemoteFuture<'a, Page<Notification>> {
                Box::pin(async move {
                    let first_page = query.after().is_none();
                    if !first_page {
                        self.0.next_page.set(self.0.next_page.get() + 1);
                    }
                    let mut source = DiscussionPorts {
                        notifications_read: self.0.read_all.get() > 0,
                        ..Default::default()
                    };
                    let mut page = source.list_notifications(scope, query).await?;
                    let id = if first_page { "comment" } else { "mention" };
                    page.items.retain(|entry| entry.id == id);
                    page.total_count = 2;
                    page.has_next_page = first_page;
                    page.end_cursor = first_page.then(|| id.into());
                    Ok(page)
                })
            }

            fn read_notification<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
            ) -> RemoteFuture<'a, bool> {
                panic!("Delete all must not read notifications one at a time")
            }

            fn read_all_notifications<'a>(
                &'a mut self,
                _: &'a AccountScope,
            ) -> RemoteFuture<'a, bool> {
                self.0.read_all.set(self.0.read_all.get() + 1);
                Box::pin(async { Ok(true) })
            }
        }

        let calls = Rc::new(Calls::default());
        let desktop = Desktop::open_with(
            ThemeMode::Light,
            DiscussionPorts::default(),
            Box::new(PagedInbox(calls.clone())),
        );
        desktop.click("desktop.notifications.trigger");
        desktop.update(|view, _, _| {
            assert_eq!(view.cloud.notifications.unread(), 0);
            assert!(view.cloud.notifications.may_have_more_unread());
        });
        desktop.click("desktop.notifications.actions");
        desktop.click("desktop.notifications.read_all");
        assert_eq!(calls.read_all.get(), 1);
        assert_eq!(calls.next_page.get(), 0);
        assert!(!desktop.has("desktop.notifications.actions"));
    }

    #[test]
    fn comment_filter_notification_menu_import_and_readonly_history_render_in_both_themes() {
        use std::path::PathBuf;

        use affine_client::remote::{
            DocHistoryEntry, DocHistoryPage, DocHistoryPort, DocHistorySnapshot, RemoteFuture,
        };
        use affine_store::AccountScope;
        use blocksuite_playground_doc::{schema::ParagraphType, session::PageDocSession};

        use super::super::comments_tests::{DOC, Desktop, DiscussionPorts};
        use crate::cloud::DesktopCollabPorts;

        struct HistoryPort;
        impl DocHistoryPort for HistoryPort {
            fn list_doc_histories<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a str,
                _: Option<&'a str>,
                _: u32,
            ) -> RemoteFuture<'a, DocHistoryPage> {
                Box::pin(async {
                    Ok(DocHistoryPage {
                        entries: [1_765_000_200_000_i64, 1_765_000_100_000, 1_764_900_000_000]
                            .into_iter()
                            .map(|timestamp_ms| DocHistoryEntry {
                                timestamp_ms,
                                opaque_version_token: timestamp_ms.to_string(),
                                editor_name: Some("Lin".into()),
                                editor_avatar_url: None,
                            })
                            .collect(),
                        has_more: false,
                    })
                })
            }

            fn fetch_history_snapshot<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                doc: &'a str,
                entry: &'a DocHistoryEntry,
            ) -> RemoteFuture<'a, DocHistorySnapshot> {
                Box::pin(async move {
                    let mut page = PageDocSession::new(doc, 97).unwrap();
                    page.add_block(
                        "page",
                        BlockSpec::Page {
                            title: if entry.timestamp_ms == 1_765_000_200_000 {
                                "Offline Sync Protocol"
                            } else {
                                "Offline Sync Protocol (draft)"
                            }
                            .into(),
                        },
                        None,
                        None,
                        1,
                    )
                    .unwrap();
                    page.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("page"),
                        None,
                        2,
                    )
                    .unwrap();
                    page.add_block(
                        "summary",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "The client saves offline changes locally and delivers them in edit order when the connection returns.".into(),
                        },
                        Some("note"),
                        None,
                        3,
                    ).unwrap();
                    Ok(DocHistorySnapshot {
                        timestamp_ms: entry.timestamp_ms,
                        update_v1: page.encode_update_v1().unwrap(),
                    })
                })
            }

            fn archive_before_recover<'a>(
                &'a mut self,
                _: &'a AccountScope,
                _: &'a str,
                _: &'a str,
                _: &'a DocHistoryEntry,
            ) -> RemoteFuture<'a, ()> {
                Box::pin(async { Ok(()) })
            }
        }

        for (theme, name) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
            let desktop = Desktop::open_with(
                theme,
                DiscussionPorts::default(),
                Box::new(DiscussionPorts::default()),
            );
            let save = |surface: &str| {
                if let Some(out) = std::env::var_os("AFFINE_DISCUSSION_SCREENSHOTS") {
                    let out = PathBuf::from(out);
                    std::fs::create_dir_all(&out).unwrap();
                    let image = desktop.update(|_, window, _| window.render_to_image().unwrap());
                    assert_eq!(image.dimensions(), (1280, 800));
                    image
                        .save(out.join(format!("desktop-{surface}-{name}.png")))
                        .unwrap();
                }
            };

            assert!(desktop.has("desktop.comments.thread.thread"));
            assert!(!desktop.has("desktop.comments.thread.resolved"));
            desktop.click("desktop.comments.filter");
            desktop.click("desktop.comments.filter.resolved");
            assert!(desktop.has("desktop.comments.thread.thread"));
            assert!(desktop.has("desktop.comments.thread.resolved"));
            desktop.click("desktop.comments.filter");
            save("comments-filter");
            desktop.click("desktop.comments.filter.resolved");

            desktop.click("desktop.notifications.trigger");
            desktop.click("desktop.notifications.actions");
            assert!(desktop.has("desktop.notifications.read_all"));
            save("notifications-menu");
            desktop.click("desktop.notifications.read_all");
            assert_eq!(
                desktop.update(|view, _, _| view.cloud.notifications.unread()),
                0
            );
            assert!(!desktop.has("desktop.notifications.entry.mention"));

            desktop.update(|view, window, cx| {
                view.cloud.notifications.visible = false;
                view.show_doc_import(window, cx);
            });
            desktop.frame();
            desktop.update(|_, window, _| {
                let frame = window.frame_snapshot();
                let rows = ["markdown", "markdown_zip", "html", "notion", "snapshot"]
                    .map(|id| frame.elements[&format!("desktop.header.import.{id}")].bounds);
                for pair in rows.windows(2) {
                    let [upper, lower] = [pair[0], pair[1]];
                    assert_eq!(lower.x, upper.x);
                    assert_eq!(lower.width, upper.width);
                    assert_eq!(lower.y - upper.bottom(), 12.0);
                }
            });
            save("import");

            desktop.update(|view, window, cx| {
                view.close_header_overlay(window, cx);
                view.attach_collab_ports(
                    DesktopCollabPorts {
                        history: Some(Box::new(HistoryPort)),
                        ..Default::default()
                    },
                    cx,
                );
                view.open_doc_history(DOC, cx);
            });
            desktop.frame();
            let day = desktop.update(|_, window, _| {
                let frame = window.frame_snapshot();
                let preview = frame.elements["desktop.history.content"].bounds;
                let timeline = frame.elements["desktop.history.timeline"].bounds;
                assert!(preview.right() <= timeline.x);
                frame
                    .elements
                    .keys()
                    .filter(|id| id.starts_with("desktop.history.day."))
                    .max()
                    .expect("latest history day")
                    .to_string()
            });
            save("history");
            desktop.click(&day);
            assert!(!desktop.has("desktop.history.entry.0"));
            desktop.click(&day);
            assert!(desktop.has("desktop.history.entry.0"));
            desktop.click("desktop.history.entry.1");
            desktop.update(|shell, _, _| {
                let history = shell.collab.history.as_ref().expect("history");
                assert_eq!(history.selected_idx, Some(1));
                assert_eq!(
                    history.preview_session.current().expect("snapshot").title(),
                    "Offline Sync Protocol (draft)",
                );
            });

            let (scope, workspace, _, _) =
                desktop.update(|view, _, _| view.active_cloud_workspace().unwrap());
            desktop.update(|view, _, cx| {
                view.cloud
                    .set_workspace_write_fenced(scope.clone(), workspace.clone(), true);
                assert!(!view.can_edit_doc(DOC));
                cx.notify();
            });
            desktop.frame();
            desktop.click("desktop.history.restore");
            assert!(desktop.has("desktop.history.modal"));
            assert!(!desktop.has("desktop.history.confirm_bar"));

            let account = desktop.update(|view, _, cx| {
                view.cloud
                    .set_workspace_write_fenced(scope, workspace, false);
                view.close_doc_history(cx);
                let account = view.cloud.active_scope.take();
                view.sync_notification_inbox(cx);
                view.toggle_notifications(cx);
                account.expect("active account")
            });
            desktop.frame();
            assert!(desktop.has("desktop.notifications.sign_in"));
            save("notifications-signed-out");
            desktop.update(|view, _, cx| {
                assert!(view.collab_runtime.notifications.is_none());
                view.cloud.active_scope = Some(account);
                cx.notify();
            });
            desktop.frame();
            assert!(desktop.has("desktop.notifications.sign_in"));
            desktop.click("desktop.notifications.sign_in");
            assert!(!desktop.has("desktop.notifications"));
            desktop.update(|view, _, _| {
                assert!(matches!(
                    view.cloud.dialog,
                    Some(crate::cloud::CloudDialog::SignIn { .. })
                ));
            });
        }
    }
}
