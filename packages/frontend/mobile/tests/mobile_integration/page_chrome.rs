//! Page chrome through the shell: the header `Share` button and `Read-only` eye, the expanded
//! outgoing links and properties of `Doc Info`, `Today's activity`, and the immersive chrome of
//! a landscape Edgeless page, by clicks and by accessibility actions.

use std::{cell::RefCell, rc::Rc, time::Duration};

use affine_client::{AccessibilityRole, AccessibilityTree, Scope, domain::PropertyKind};
use affine_mobile::{
    Locale, MobileA11yAction, MobileAppState, MobileDocRecord, MobileRoute, MobileSheet,
    MobileShellView, WorkspaceData, WorkspaceSummary, register_mobile_fonts, seed_showcase_state,
    state::{DocMode, MobileDocProperty},
    validate_accessibility_tree,
};
use affine_store::{AccountScope, CanonicalOrigin};
use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use ui::{
    Application, ApplicationHandle, Bounds, HeadlessPlatform, WindowBounds, WindowHandle,
    WindowOptions, audit_frame_snapshot, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window: WindowHandle<MobileShellView>,
    headless: ui::HeadlessWindow,
}

impl Shell {
    fn launch(width: u32, height: u32, state: MobileAppState) -> Self {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let out: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::new(RefCell::new(None));
        let handle = out.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("register mobile fonts");
            let bounds = Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(width as f32), px(height as f32)),
            );
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| MobileShellView::new(state, cx)),
                )
                .expect("open headless mobile window");
            *handle.borrow_mut() = Some(window);
        });
        let window = out.borrow_mut().take().expect("window handle initialized");
        let headless = platform.windows().into_iter().next().expect("window");
        let shell = Self {
            platform,
            app,
            window,
            headless,
        };
        shell.headless.request_frame();
        shell
    }

    fn read<R>(&self, f: impl FnOnce(&MobileShellView) -> R) -> R {
        self.app
            .update(|cx| self.window.update(cx, |view, _, _| f(view)))
            .expect("read the shell")
    }

    fn tree(&self) -> AccessibilityTree {
        self.headless.request_frame();
        self.read(|view| view.published_a11y_tree().clone())
    }

    fn activate(&self, id: &str) -> bool {
        let handled = self
            .app
            .update(|cx| {
                self.window.update(cx, |view, _, cx| {
                    view.perform_a11y_action(id, MobileA11yAction::Activate, cx)
                })
            })
            .expect("activate");
        self.platform.run_until_parked();
        self.headless.request_frame();
        handled
    }

    fn element_center(&self, id: &str) -> ui::Point<ui::Pixels> {
        self.headless.request_frame();
        self.app
            .update(|cx| {
                self.window.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let el = snap
                        .elements
                        .get(id)
                        .unwrap_or_else(|| panic!("element `{id}` missing from the snapshot"));
                    point(
                        px(el.bounds.x + el.bounds.width * 0.5),
                        px(el.bounds.y + el.bounds.height * 0.5),
                    )
                })
            })
            .expect("snapshot")
    }

    fn click(&self, id: &str) {
        let at = self.element_center(id);
        self.headless.simulate_click(at);
        self.platform.run_until_parked();
        self.headless.request_frame();
    }
}

const CLOUD_WS: &str = "ws-team";
const CLOUD_DOC: &str = "team-doc";

/// The showcase with a signed-in account and its cloud workspace open on one page.
fn cloud_page() -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let scope = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
        user_id: "alice".into(),
    };
    state.register_signed_in_account(scope.clone(), "alice@example.com", "Cloud", 0.0);
    state.close_sheet(0.0);
    let mut ws = WorkspaceData::empty(
        Scope::new("alice", scope.origin.as_str(), CLOUD_WS),
        WorkspaceSummary {
            id: CLOUD_WS.into(),
            name: "Team Space".into(),
            doc_count: 1,
            is_cloud: true,
        },
        Locale::En,
    );
    ws.docs_mut().push(MobileDocRecord {
        id: CLOUD_DOC.into(),
        title: "Team plan".into(),
        body_preview: String::new(),
        tags: Vec::new(),
        updated_date_ms: Some(1_764_310_000_000),
        updated_at_ms: 1_764_310_000_000,
        is_favorite: false,
        trashed: false,
        journal_date: None,
        primary_mode: DocMode::Page,
        clock: 1,
        outgoing_edges: Vec::new(),
        blocks: Vec::new(),
    });
    state.workspace_store.push(ws);
    let idx = state.workspace_store.len() - 1;
    state.select_workspace(idx, 0.0);
    state.settle_animations(1_000.0);
    state.open_document(CLOUD_DOC, 0.0);
    state
}

/// `Doc Info` of `doc-arch`: its two backlinks, one outgoing link, and three properties.
fn doc_info_with_links_and_properties() -> MobileAppState {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let property = |id: &str, kind, show: &str, value: Option<&str>| MobileDocProperty {
        id: id.into(),
        name: id.into(),
        kind,
        property_type: String::new(),
        show: show.into(),
        values: value
            .map(|v| [("doc-arch".to_string(), v.to_string())].into())
            .unwrap_or_default(),
    };
    let ws = state.active_workspace_mut();
    ws.doc_properties = vec![
        property("status", PropertyKind::Text, "always-show", Some("Draft")),
        property("done", PropertyKind::Checkbox, "always-show", None),
        property("points", PropertyKind::Number, "hide-when-empty", None),
    ];
    let mut link = ws.doc("doc-sync").expect("doc-sync").outgoing_edges[0].clone();
    link.source_doc_id = "doc-arch".into();
    link.target_doc_id = "doc-journal".into();
    ws.doc_mut("doc-arch")
        .expect("doc-arch")
        .outgoing_edges
        .push(link);
    state.open_document("doc-arch", 0.0);
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    state
}

#[test]
fn doc_info_renders_date_reference_glyphs_and_workspace_tag_color() {
    use std::sync::Arc;
    use ui::{SvgRenderer, SvgSize};
    use ui_tokens::icons;

    let mut state = doc_info_with_links_and_properties();
    let ws = state.active_workspace_mut();
    ws.doc_mut("doc-sync").unwrap().primary_mode = DocMode::Edgeless;
    ws.tag_colors.insert("rust".into(), "#3ba46c".into());
    let shell = Shell::launch(390, 932, state);
    shell.platform.run_until_parked();
    let assert_row_icons = |window: &mut ui::Window, rows: &[(String, ui_tokens::IconDef)]| {
        let frame = window.frame_snapshot();
        let pixels = window.render_to_image().unwrap();
        let svg = SvgRenderer::new(Arc::new(()));
        for (id, icon) in rows {
            let rect = frame.elements[id.as_str()].bounds;
            let inset = if id.ends_with("updated") { 14.0 } else { 28.0 };
            let x = (rect.x + inset).round() as u32;
            let y = (rect.center_y() - 9.0).round() as u32;
            let background = pixels.get_pixel(x, y).0;
            let source = svg.parse_svg(icon.svg.as_bytes()).unwrap();
            let expected = svg
                .render_parsed(&source, SvgSize::ExactSize(size(18.into(), 18.into())))
                .unwrap();
            let alpha = expected.as_bytes(0).unwrap();
            let mut shared = 0;
            let mut union = 0;
            for dy in 0..18 {
                for dx in 0..18 {
                    let expected_ink = alpha[((dy * 18 + dx) * 4 + 3) as usize] > 75;
                    let actual_ink = pixels.get_pixel(x + dx, y + dy).0[..3]
                        .iter()
                        .zip(background)
                        .any(|(a, b)| a.abs_diff(b) > 28);
                    shared += usize::from(expected_ink && actual_ink);
                    union += usize::from(expected_ink || actual_ink);
                }
            }
            assert!(
                union > 24 && shared * 4 > union * 3,
                "{id} {}: {shared}/{union}",
                icon.name
            );
        }
    };
    let _ = shell.tree();
    shell.app.update(|cx| {
        shell
            .window
            .update(cx, |view, window, _| {
                assert_row_icons(
                    window,
                    &[(
                        "mobile.sheet.doc_info.updated".to_string(),
                        icons::DATE_TIME,
                    )],
                );
                let frame = window.frame_snapshot();
                let pixels = window.render_to_image().unwrap();
                let rect = frame.elements["mobile.sheet.doc_info.tag.rust"].bounds;
                let colored = pixels
                    .enumerate_pixels()
                    .filter(|(x, y, pixel)| {
                        rect.contains_point(*x as f32, *y as f32)
                            && pixel.0[..3]
                                .iter()
                                .zip([0x3b, 0xa4, 0x6c])
                                .all(|(a, b)| a.abs_diff(b) <= 2)
                    })
                    .count();
                assert!(colored >= 12, "{colored} tag color pixels");
                assert!(
                    view.state
                        .doc_by_id("doc-arch")
                        .unwrap()
                        .tags
                        .iter()
                        .any(|tag| tag == "rust")
                );
            })
            .unwrap();
    });
    // The unified Tags header row adds one row above the link sections; scroll to bring
    // outgoing links and backlinks into the viewport before rendering their icons.
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, _, cx| {
                view.state.sheet_scroll_y = view.state.sheet_extent.max_scroll();
                cx.notify();
            })
        })
        .expect("scroll doc info sheet");
    shell.platform.run_until_parked();
    let tree = shell.tree();
    shell.app.update(|cx| {
        shell
            .window
            .update(cx, |_, window, _| {
                let mut rows = vec![("mobile.sheet.doc_info.outgoing.0".to_string(), icons::TODAY)];
                for (id, node) in &tree.nodes {
                    if id.starts_with("mobile.sheet.backlink.") {
                        let icon = if node.name.contains("Offline Sync") {
                            icons::LINKED_EDGELESS
                        } else {
                            icons::TODAY
                        };
                        rows.push((id.clone(), icon));
                    }
                }
                assert_eq!(rows.len(), 3);
                assert_row_icons(window, &rows);
            })
            .unwrap();
    });
}

/// `Today's activity` of a journal whose day has `extra` more updated documents.
fn journal_activity_with(extra: usize) -> MobileAppState {
    // The showcase stores update times of 2025-11-24 UTC.
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2025-11-24");
    let ws = state.active_workspace_mut();
    let source = ws.doc("doc-sync").expect("doc-sync").clone();
    for index in 0..extra {
        let mut doc = source.clone();
        doc.id = format!("activity-{index:02}");
        doc.title = format!("Activity {index:02}");
        doc.outgoing_edges.clear();
        doc.updated_at_ms = 1_764_000_000 + index as i64;
        ws.docs_mut().push(doc);
    }
    state.open_document("doc-journal", 0.0);
    assert!(state.open_journal_activity(0.0));
    state.settle_animations(500.0);
    state
}

fn journal_activity() -> MobileAppState {
    journal_activity_with(0)
}

#[test]
fn page_chrome_nodes_publish_valid_trees_and_every_button_activates() {
    type Factory = fn() -> MobileAppState;
    let factories: [(&str, Factory, &[&str]); 3] = [
        ("cloud-page", cloud_page, &["mobile.page.share_btn"]),
        (
            "doc-info",
            doc_info_with_links_and_properties,
            &[
                "mobile.sheet.doc_info.backlinks",
                "mobile.sheet.backlink.0",
                "mobile.sheet.backlink.1",
                "mobile.sheet.doc_info.outgoing_links",
                "mobile.sheet.doc_info.property.done",
                "mobile.sheet.doc_info.property.status",
                "mobile.sheet.doc_info.properties_toggle",
                "mobile.sheet.doc_info.add_property",
            ],
        ),
        (
            "journal-activity",
            journal_activity,
            &[
                "mobile.sheet.journal_activity.updated.doc-arch",
                "mobile.sheet.journal_activity.updated.doc-journal",
            ],
        ),
    ];
    for (name, factory, expected) in factories {
        let tree = Shell::launch(390, 844, factory()).tree();
        assert!(
            validate_accessibility_tree(&tree).is_empty(),
            "{name}: invalid tree"
        );
        for id in expected {
            assert!(tree.nodes.contains_key(*id), "{name}: missing `{id}`");
        }
        for (id, node) in &tree.nodes {
            if node.state.disabled
                || !matches!(
                    node.role,
                    AccessibilityRole::Button | AccessibilityRole::Tab | AccessibilityRole::Link
                )
            {
                continue;
            }
            assert!(
                Shell::launch(390, 844, factory()).activate(id),
                "{name}: `{id}` failed Activate"
            );
        }
    }
}

#[test]
fn header_share_opens_share_and_the_read_only_toggle_switches_its_state() {
    let shell = Shell::launch(390, 844, cloud_page());
    shell.click("mobile.page.share_btn");
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::Share);

    let local = Shell::launch(390, 844, {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
        state.open_document("doc-arch", 0.0);
        state
    });
    assert!(!local.tree().nodes.contains_key("mobile.page.share_btn"));
    local.click("mobile.page.readonly_toggle");
    assert!(local.read(|v| v.state.page_readonly("doc-arch")));
    let toggle = &local.tree().nodes["mobile.page.readonly_toggle"];
    assert_eq!(toggle.state.checked, Some(true));
}

#[test]
fn doc_info_lists_links_once_in_collapsible_rows_and_toggles_a_checkbox_property() {
    let shell = Shell::launch(390, 844, doc_info_with_links_and_properties());
    let tree = shell.tree();
    let name = |id: &str| tree.nodes[id].name.clone();
    assert_eq!(name("mobile.sheet.doc_info.backlinks"), "Backlinks: 2");
    assert_eq!(
        name("mobile.sheet.doc_info.outgoing_links"),
        "Outgoing links: 1"
    );
    // Each backlink row is where its accessibility node says it is.
    shell.headless.request_frame();
    let drift = shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, window, _| {
                let snap = window.frame_snapshot();
                let row = snap.elements["mobile.sheet.backlink.1"].bounds;
                let node = view.published_a11y_tree().nodes["mobile.sheet.backlink.1"].bounds;
                (row.y - node.y).abs().max((row.height - node.height).abs())
            })
        })
        .expect("snapshot");
    assert!(drift <= 0.5, "backlink row drift {drift}");

    shell.click("mobile.sheet.doc_info.backlinks");
    assert!(!shell.tree().nodes.contains_key("mobile.sheet.backlink.0"));
    shell.click("mobile.sheet.doc_info.backlinks");
    assert!(shell.tree().nodes.contains_key("mobile.sheet.backlink.0"));
    assert!(shell.activate("mobile.sheet.doc_info.outgoing_links"));
    assert!(
        !shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.outgoing.0")
    );
    assert!(shell.activate("mobile.sheet.doc_info.outgoing_links"));

    shell.click("mobile.sheet.doc_info.property.done");
    let done = shell.read(|v| {
        v.state.active_workspace().doc_properties[1]
            .values
            .get("doc-arch")
            .cloned()
    });
    assert_eq!(done.as_deref(), Some("true"));
    let done = shell.tree().nodes["mobile.sheet.doc_info.property.done"]
        .state
        .checked;
    assert_eq!(done, Some(true));
    assert!(shell.activate("mobile.sheet.doc_info.properties_toggle"));
    assert!(
        shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.property.points")
    );
    assert!(shell.activate("mobile.sheet.doc_info.outgoing.0"));
    assert_eq!(
        shell.read(|v| v.state.route.clone()),
        MobileRoute::Page("doc-journal".into())
    );

    // A document without links hides both empty Backlinks and Outgoing links cards.
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    state.open_document("doc-trash", 0.0);
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    let tree = Shell::launch(390, 844, state).tree();
    assert!(!tree.nodes.contains_key("mobile.sheet.doc_info.backlinks"));
    assert!(
        !tree
            .nodes
            .contains_key("mobile.sheet.doc_info.outgoing_links")
    );
}

#[test]
fn journal_activity_clips_rows_to_the_scrolled_sheet() {
    let shell = Shell::launch(390, 844, journal_activity_with(24));
    let audit = |shell: &Shell, tag: &str| {
        shell.headless.request_frame();
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |view, window, _| {
                    let snap = window.frame_snapshot();
                    let violations = audit_frame_snapshot(snap);
                    assert!(violations.is_empty(), "{tag}: {violations:?}");
                    let errors = validate_accessibility_tree(view.published_a11y_tree());
                    assert!(errors.is_empty(), "{tag}: {errors:?}");
                    let panel = snap.elements["mobile.sheet.scroll_viewport"].bounds;
                    let rows: Vec<_> = snap
                        .elements
                        .iter()
                        .filter(|(id, _)| id.starts_with("mobile.sheet.journal_activity."))
                        .collect();
                    for (id, row) in &rows {
                        let b = row.bounds;
                        assert!(
                            b.y >= panel.y - 0.5 && b.y + b.height <= panel.y + panel.height + 0.5,
                            "{tag}: {id} outside the viewport"
                        );
                    }
                    rows.len()
                })
            })
            .expect("snapshot")
    };
    let shown = audit(&shell, "top");
    assert!(shown > 0 && shown < 26, "the long list is clipped: {shown}");
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, _, cx| {
                let max = view.state.sheet_extent.max_scroll();
                assert!(max > 0.0, "the list scrolls");
                view.state.sheet_scroll_y = max;
                cx.notify();
            })
        })
        .expect("scroll");
    assert!(audit(&shell, "end") > 0);
    assert!(
        shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.journal_activity.updated.activity-23")
    );
}

#[test]
fn header_title_shows_once_the_page_scrolls_past_its_title() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    let mut page = PageDocSession::new("doc-arch", 7).expect("page");
    let title = BlockSpec::Page {
        title: "Long page".into(),
    };
    page.add_block("root", title, None, None, 1).expect("root");
    let note = BlockSpec::Note { xywh: None };
    page.add_block("note", note, Some("root"), None, 1)
        .expect("note");
    for index in 0..30 {
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: format!("Paragraph {index} of a page that scrolls past its title."),
        };
        let id = format!("p{index}");
        page.add_block(&id, spec, Some("note"), None, 1)
            .expect("paragraph");
    }
    let update = page.encode_update_v1().expect("update");
    state
        .active_workspace_mut()
        .set_doc_crdt_update("doc-arch", update);
    state.open_document("doc-arch", 0.0);
    let shell = Shell::launch(390, 844, state);
    let has_title = |shell: &Shell| {
        shell.headless.request_frame();
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |_, window, _| {
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("mobile.page.header_title")
                })
            })
            .expect("snapshot")
    };
    assert!(!has_title(&shell));
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, _, cx| {
                let editor = view.page_editor().expect("editor").clone();
                editor.update(cx, |editor, cx| editor.scroll_to_block("p20", cx));
            })
        })
        .expect("scroll");
    shell.platform.run_until_parked();
    assert!(has_title(&shell), "the header shows the title past 158 px");
}

#[test]
fn immersive_edgeless_chrome_follows_canvas_taps_and_hides_after_three_seconds() {
    let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-06");
    state.open_document("doc-arch", 0.0);
    state.set_page_view_mode("doc-arch", DocMode::Edgeless, 0.0);
    let shell = Shell::launch(844, 390, state);
    let chrome = |shell: &Shell| {
        let tree = shell.tree();
        (
            tree.nodes.contains_key("mobile.page.back_btn"),
            tree.nodes.contains_key("app.nav.tabbar"),
        )
    };
    assert_eq!(
        chrome(&shell),
        (false, false),
        "landscape Edgeless starts immersive"
    );

    shell.headless.simulate_click(point(px(422.0), px(160.0)));
    shell.platform.run_until_parked();
    assert_eq!(
        chrome(&shell),
        (true, true),
        "a canvas tap shows the chrome"
    );

    shell.platform.advance_clock(Duration::from_millis(2_900));
    shell.platform.run_until_parked();
    assert_eq!(chrome(&shell), (true, true));
    shell.platform.advance_clock(Duration::from_millis(200));
    shell.platform.run_until_parked();
    assert_eq!(
        chrome(&shell),
        (false, false),
        "shown chrome hides after 3 s"
    );

    // A screen reader shows the hidden chrome, and it stays until the next canvas tap.
    assert!(shell.tree().nodes.contains_key("mobile.page.show_chrome"));
    assert!(shell.activate("mobile.page.show_chrome"));
    shell.platform.advance_clock(Duration::from_millis(5_000));
    shell.platform.run_until_parked();
    assert_eq!(chrome(&shell), (true, true));

    // Another route drops the shown chrome: the document opens with its chrome hidden again.
    assert!(shell.activate("mobile.tab.home"));
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, _, cx| {
                view.state.open_document("doc-arch", 0.0);
                cx.notify();
            })
        })
        .expect("open the document again");
    assert_eq!(chrome(&shell), (false, false));
}

#[test]
fn doc_info_opens_the_head_inserted_definition_after_scrolling_and_edits_it() {
    use ui::{Edges, EntityInputHandler, WindowInsets};

    let mut state = doc_info_with_links_and_properties();
    let workspace = state.active_workspace_mut();
    workspace
        .doc_properties
        .extend((0..14).map(|index| MobileDocProperty {
            id: format!("fixture-{index}"),
            name: format!("Property {index}"),
            kind: PropertyKind::Text,
            property_type: "text".into(),
            show: "always-show".into(),
            values: Default::default(),
        }));
    let shell = Shell::launch(390, 844, state);
    let update = |callback: &mut dyn FnMut(
        &mut MobileShellView,
        &mut ui::Window,
        &mut ui::Context<MobileShellView>,
    )| {
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |view, window, cx| {
                    callback(view, window, cx);
                    cx.notify();
                })
            })
            .expect("update");
        shell.headless.request_frame();
    };
    let key = |key: &'static str| {
        shell
            .headless
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            }));
        shell.platform.run_until_parked();
        shell.headless.request_frame();
    };
    for (kind, expected) in [
        ("text", PropertyKind::Text),
        ("number", PropertyKind::Number),
        ("checkbox", PropertyKind::Checkbox),
        ("date", PropertyKind::Date),
    ] {
        assert!(shell.activate("mobile.sheet.doc_info.add_property"));
        update(&mut |view, _, _| {
            let max_scroll = view.state.sheet_extent.max_scroll();
            view.state.sheet_scroll_y = (max_scroll - 420.0).clamp(450.0, max_scroll);
            assert!(view.state.sheet_scroll_y > 400.0);
        });
        let choice = format!("mobile.sheet.doc_info.add_property.{kind}");
        shell.click(&choice);
        let id = shell.read(|view| {
            let property = &view.state.active_workspace().doc_properties[0];
            assert_eq!(property.kind, expected);
            assert!(view.state.sheet_scroll_y < 400.0);
            property.id.clone()
        });
        let trigger = format!("mobile.sheet.doc_info.definition.{id}");
        let tree = shell.tree();
        assert!(tree.nodes[&trigger].state.selected, "{kind}");
        assert!(
            tree.nodes["mobile.sheet.doc_info.edit.show"].state.selected,
            "{kind}"
        );
    }
    let id = shell.read(|view| view.state.active_workspace().doc_properties[0].id.clone());
    let trigger = format!("mobile.sheet.doc_info.definition.{id}");
    shell.click("mobile.sheet.doc_info.edit.name");
    update(&mut |view, _, _| {
        view.set_insets_override(Some(WindowInsets {
            ime: Edges {
                bottom: px(334.0),
                ..Edges::default()
            },
            ..WindowInsets::default()
        }));
    });
    let field = &shell.tree().nodes["mobile.sheet.doc_info.property_field"];
    assert!(field.bounds.y + field.bounds.height <= 510.0);
    update(&mut |view, window, cx| {
        let len = view.text_length_utf16(window, cx).unwrap();
        view.replace_text_in_range(Some(0..len), "Deadline", window, cx);
    });
    key("enter");
    update(&mut |view, _, _| view.set_insets_override(None));
    assert!(
        !shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.property_field")
    );
    assert_eq!(shell.tree().nodes[&trigger].name, "Deadline");
    assert!(shell.activate("mobile.sheet.doc_info.edit.hide_empty"));
    assert!(
        shell.tree().nodes["mobile.sheet.doc_info.edit.hide_empty"]
            .state
            .selected
    );
    assert!(shell.activate("mobile.sheet.doc_info.edit.hide"));
    assert!(
        shell.tree().nodes["mobile.sheet.doc_info.edit.hide"]
            .state
            .selected
    );
    key("escape");
    assert!(!shell.tree().nodes.contains_key(&trigger));
    assert!(shell.activate("mobile.sheet.doc_info.properties_toggle"));
    assert!(shell.activate(&trigger));
    assert!(shell.activate("mobile.sheet.doc_info.edit.delete"));
    key("escape");
    assert!(
        shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.edit.delete")
    );
    assert!(shell.activate("mobile.sheet.doc_info.edit.delete"));
    assert!(shell.activate("mobile.sheet.doc_info.edit.confirm"));
    assert!(!shell.read(|view| {
        view.state
            .active_workspace()
            .doc_properties
            .iter()
            .any(|property| property.id == id)
    }));
}

#[test]
fn doc_info_keeps_long_definition_copy_visible_and_rejects_delete_when_read_only() {
    let mut state = doc_info_with_links_and_properties();
    let name = "Quarterly partner review and international documentation delivery";
    let workspace = state.active_workspace_mut();
    for (id, name, kind) in [
        ("long-name", name, PropertyKind::Text),
        ("unknown", "Unsupported", PropertyKind::Other),
    ] {
        workspace.doc_properties.insert(
            0,
            MobileDocProperty {
                id: id.into(),
                name: name.into(),
                kind,
                property_type: String::new(),
                show: "always-show".into(),
                values: Default::default(),
            },
        );
    }
    let shell = Shell::launch(320, 844, state);
    let unknown = "mobile.sheet.doc_info.definition.unknown";
    assert_eq!(shell.tree().nodes[unknown].role, AccessibilityRole::Region);
    assert!(!shell.activate(unknown));
    assert!(shell.activate("mobile.sheet.doc_info.definition.long-name"));
    let delete = "mobile.sheet.doc_info.edit.delete";
    let confirm = "mobile.sheet.doc_info.edit.confirm";
    let cancel = "mobile.sheet.doc_info.edit.cancel";
    let message = "mobile.sheet.doc_info.edit.delete_message";
    assert!(shell.activate(delete));
    let tree = shell.tree();
    assert_eq!(
        tree.nodes[message].name,
        affine_i18n::settings_workspace_delete_property_desc(Locale::En, &name),
    );
    assert_eq!(tree.nodes[message].role, AccessibilityRole::Region);
    assert!(tree.nodes[message].bounds.height > 44.0);
    assert!(
        tree.nodes[message].bounds.y + tree.nodes[message].bounds.height
            <= tree.nodes[confirm].bounds.y + 0.5
    );
    assert!(tree.nodes[cancel].bounds.y + tree.nodes[cancel].bounds.height <= 844.0);
    assert!(shell.activate(cancel));
    let field_name = "mobile.sheet.doc_info.edit.name";
    let tree = shell.tree();
    assert_eq!(tree.nodes[field_name].role, AccessibilityRole::Button);
    assert_eq!(tree.nodes[field_name].name, name);
    assert!(tree.nodes[field_name].bounds.height > 44.0);
    assert!(shell.activate(delete));
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, _, cx| {
                view.state.cloud.local_write_fenced_ws_id =
                    Some(view.state.active_workspace_id().to_owned());
                cx.notify();
            })
        })
        .expect("set the workspace read-only");
    assert!(shell.read(|view| view.state.is_active_workspace_write_fenced()));
    let tree = shell.tree();
    assert_eq!(tree.nodes[field_name].role, AccessibilityRole::Region);
    assert_eq!(tree.nodes[field_name].name, name);
    assert!(tree.nodes[field_name].bounds.height > 44.0);
    assert!(tree.nodes[delete].state.disabled);
    assert!(!shell.activate(field_name));
    assert!(!shell.activate(delete));
    assert!(!shell.activate(confirm));
    assert_eq!(
        shell.tree().nodes["mobile.sheet.doc_info.definition.long-name"].name,
        name
    );
}

#[test]
fn doc_info_adds_properties_edits_values_and_opens_database_rows() {
    use affine_mobile::seed_showcase_database_backlink;
    use ui::EntityInputHandler;

    let mut state = doc_info_with_links_and_properties();
    seed_showcase_database_backlink(&mut state, "doc-sync", "doc-arch").expect("database");
    // The sheet reads the database rows when it opens.
    state.open_sheet(MobileSheet::DocInfo, 0.0);
    state.settle_animations(500.0);
    let shell = Shell::launch(390, 844, state);
    let value = |id: &str| {
        shell.read(|v| {
            v.state
                .active_workspace()
                .doc_properties
                .iter()
                .find(|property| property.id == id || property.name == id)
                .and_then(|property| property.values.get("doc-arch").cloned())
        })
    };
    let type_text = |text: &str| {
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |view, window, cx| {
                    let len = view.text_length_utf16(window, cx).unwrap_or(0);
                    view.replace_text_in_range(Some(0..len), text, window, cx);
                })
            })
            .expect("type");
        shell.headless.request_frame();
    };

    let reopen = || {
        shell
            .app
            .update(|cx| {
                shell.window.update(cx, |view, _, cx| {
                    view.state.open_sheet(MobileSheet::DocInfo, 1_200.0);
                    view.state.settle_animations(1_700.0);
                    cx.notify();
                })
            })
            .expect("open Doc Info");
        shell.headless.request_frame();
    };

    // `+ Add property` lists the four types and adds one before the others.
    let tree = shell.tree();
    assert_eq!(
        tree.nodes["mobile.sheet.doc_info.add_property"].name,
        "Add property"
    );
    shell.click("mobile.sheet.doc_info.add_property");
    for kind in ["text", "number", "checkbox", "date"] {
        let id = format!("mobile.sheet.doc_info.add_property.{kind}");
        assert!(shell.tree().nodes.contains_key(&id), "{id}");
    }
    assert!(shell.activate("mobile.sheet.doc_info.add_property.date"));
    let first = shell.read(|v| {
        let property = &v.state.active_workspace().doc_properties[0];
        (property.name.clone(), property.kind, property.id.clone())
    });
    assert_eq!((first.0.as_str(), first.1), ("Date", PropertyKind::Date));
    assert!(
        !shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.add_property.date")
    );
    assert!(shell.activate(&format!("mobile.sheet.doc_info.definition.{}", first.2)));

    // A `text` value edits in its row, and `Done` writes the trimmed text.
    shell.click("mobile.sheet.doc_info.property.status");
    let tree = shell.tree();
    let field = &tree.nodes["mobile.sheet.doc_info.property_field"];
    assert_eq!(
        (field.role, field.name.as_str()),
        (AccessibilityRole::TextField, "status: Draft")
    );
    assert!(shell.activate("mobile.sheet.doc_info.property_field"));
    type_text("  Final  ");
    shell.click("mobile.sheet.doc_info.property_done_btn");
    assert_eq!(value("status").as_deref(), Some("Final"));

    // `Enter` writes the field, a pasted line break becomes a space, and `Escape` drops it.
    let key = |name: &'static str| {
        shell
            .headless
            .dispatch_input(ui::PlatformInput::KeyDown(ui::KeyDownEvent {
                keystroke: ui::Keystroke::parse(name).expect("keystroke"),
                is_held: false,
                prefer_character_input: false,
            }));
        shell.platform.run_until_parked();
        shell.headless.request_frame();
    };
    assert!(shell.activate("mobile.sheet.doc_info.property.status"));
    type_text("Line one\r\nLine two");
    key("enter");
    assert_eq!(value("status").as_deref(), Some("Line one Line two"));
    assert!(
        !shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.property_field")
    );
    // The return key of a soft keyboard types a line break, which writes the field.
    assert!(shell.activate("mobile.sheet.doc_info.property.status"));
    type_text("Soft return");
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, window, cx| {
                view.replace_text_in_range(None, "\n", window, cx);
            })
        })
        .expect("return");
    assert_eq!(value("status").as_deref(), Some("Soft return"));
    assert!(shell.activate("mobile.sheet.doc_info.property.status"));
    type_text("Dropped");
    key("escape");
    assert_eq!(value("status").as_deref(), Some("Soft return"));
    assert_eq!(shell.read(|v| v.state.active_sheet), MobileSheet::DocInfo);

    // A sheet that replaces `Doc Info` still writes the field.
    assert!(shell.activate("mobile.sheet.doc_info.property.status"));
    type_text("Moved");
    assert!(shell.activate("mobile.sheet.doc_info.location_trail"));
    assert_eq!(value("status").as_deref(), Some("Moved"));
    reopen();

    // A `number` value writes only a number, and a closed sheet writes the field.
    assert!(shell.activate("mobile.sheet.doc_info.properties_toggle"));
    assert!(shell.activate("mobile.sheet.doc_info.property.points"));
    type_text("abc");
    assert!(shell.activate("mobile.sheet.doc_info.property_done_btn"));
    assert_eq!(value("points"), None);
    assert!(shell.activate("mobile.sheet.doc_info.property.points"));
    type_text("12");
    shell
        .app
        .update(|cx| {
            shell.window.update(cx, |view, _, cx| {
                view.state.close_sheet(600.0);
                cx.notify();
            })
        })
        .expect("close the sheet");
    shell.headless.request_frame();
    assert_eq!(value("points").as_deref(), Some("12"));

    // A `date` value takes a day of its calendar.
    reopen();
    let date_row = format!("mobile.sheet.doc_info.property.{}", first.2);
    assert!(shell.activate(&date_row));
    let tree = shell.tree();
    assert_eq!(
        tree.nodes["mobile.sheet.doc_info.date.month"].name,
        "Dec 2026"
    );
    // The weeks of the calendar start on Sunday, as the `0.27.5` `DatePicker` does.
    let day_x = |date: &str| {
        tree.nodes[&format!("mobile.sheet.doc_info.date.day.{date}")]
            .bounds
            .x
    };
    assert!(day_x("2026-11-29") < day_x("2026-11-30"));
    assert!(day_x("2026-12-05") > day_x("2026-12-06"));
    assert!(shell.activate("mobile.sheet.doc_info.date.next_btn"));
    assert_eq!(
        shell.tree().nodes["mobile.sheet.doc_info.date.month"].name,
        "Jan 2027"
    );
    assert!(shell.activate("mobile.sheet.doc_info.date.day.2027-01-15"));
    assert_eq!(value(&first.2).as_deref(), Some("2027-01-15"));
    assert!(
        !shell
            .tree()
            .nodes
            .contains_key("mobile.sheet.doc_info.date.month")
    );

    // A database row that links to the page shows its cells and opens its document.
    let tree = shell.tree();
    assert_eq!(
        tree.nodes["mobile.sheet.doc_info.database.0"].name,
        "Roadmap Properties"
    );
    assert!(
        !tree
            .nodes
            .contains_key("mobile.sheet.doc_info.database.0.cell.col-estimate")
    );
    assert!(shell.activate("mobile.sheet.doc_info.database.0"));
    let tree = shell.tree();
    for (column, name) in [
        ("col-estimate", "Estimate: 3"),
        ("col-due", "Due: 2026-12-04"),
        ("col-tags", "Tags: Rust, UI"),
        ("col-progress", "Progress: 40%"),
        ("col-notes", "Notes: Ship the panel"),
    ] {
        let id = format!("mobile.sheet.doc_info.database.0.cell.{column}");
        assert_eq!(tree.nodes[&id].name, name);
    }
    assert!(validate_accessibility_tree(&tree).is_empty());
    assert!(shell.activate("mobile.sheet.doc_info.database.0.doc"));
    assert_eq!(
        shell.read(|v| v.state.route.clone()),
        MobileRoute::Page("doc-sync".into())
    );
}
