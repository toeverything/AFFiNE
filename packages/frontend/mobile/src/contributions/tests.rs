use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_client::{
    DirectKind, Origin,
    remote::{
        ByteStream, ByteStreamPort, OpaqueEventHub, RemoteError, RemoteFuture, StreamRequest,
    },
};
use affine_store::AccountScope;
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::overlays::{ActiveSelection, OverlayEvent};
use ui::{
    Application, Bounds, Context, Edges, HeadlessPlatform, HeadlessWindow, IntoElement, Render,
    Styled, Window, WindowBounds, WindowHandle, WindowInsets, WindowOptions, div, point,
    prelude::*, px, size,
};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{
    BackOutcome, Locale, MobileBackCoordinator, MobileRoute, MobileSheet, MobileShellView,
    ThemePreference, seed_showcase_state,
};

pub(super) struct MobileTestHost {
    pub(super) app: ui::ApplicationHandle,
    pub(super) platform: Rc<HeadlessPlatform>,
    pub(super) headless: HeadlessWindow,
    window: WindowHandle<MobileShellView>,
}

impl MobileTestHost {
    pub(super) fn open(configure: Option<ShellConfigure>, insets: Option<WindowInsets>) -> Self {
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let handle: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
        let handle_out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("register mobile fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            let win = cx
                .open_window(options, move |_, cx| {
                    cx.new(|cx| {
                        let mut shell = MobileShellView::new(state, cx);
                        if let Some(insets) = insets {
                            shell.set_insets_override(Some(insets));
                        }
                        if let Some(configure) = configure {
                            shell.configure(configure);
                        }
                        shell
                    })
                })
                .expect("open mobile test window");
            *handle_out.borrow_mut() = Some(win);
        });
        let window = handle.borrow_mut().take().expect("window handle");
        let headless = platform
            .windows()
            .into_iter()
            .next()
            .expect("headless window");
        let host = Self {
            app,
            platform,
            headless,
            window,
        };
        host.pump();
        host
    }

    pub(super) fn pump(&self) {
        self.headless.request_frame();
        self.platform.run_until_parked();
        self.headless.request_frame();
        self.platform.run_until_parked();
    }

    pub(super) fn update<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut Window, &mut Context<MobileShellView>) -> R,
    ) -> R {
        self.app
            .update(|cx| self.window.update(cx, f).expect("update mobile shell"))
    }

    fn with_window<R>(&self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.window)
                .update(cx, |_, window, cx| f(window, cx))
                .expect("update mobile window")
        })
    }

    pub(super) fn frame_snapshot(&self) -> ui::FrameSnapshot {
        self.update(|_, window, _| window.frame_snapshot().clone())
    }
}

struct ReactiveSheetView {
    theme: ShellTheme,
    locale: ShellLocale,
    observed: Rc<RefCell<Vec<(ThemeMode, Locale)>>>,
}

impl Render for ReactiveSheetView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme.get(cx);
        let locale = self.locale.get(cx);
        self.observed.borrow_mut().push((theme, locale));
        div().id("contrib.reactive_sheet_body").h(px(60.0))
    }
}

struct StubStreamPort;

impl ByteStreamPort for StubStreamPort {
    fn open_stream<'a>(
        &'a mut self,
        _scope: &'a AccountScope,
        _request: StreamRequest,
    ) -> RemoteFuture<'a, ByteStream> {
        Box::pin(async { Err(RemoteError::TransientNetwork) })
    }
}

#[test]
fn empty_contributions_leave_shell_unchanged() {
    let host = MobileTestHost::open(None, None);
    let is_empty = host.update(|shell, _, _| shell.contributions.is_empty());
    assert!(is_empty);
    let snap = host.frame_snapshot();
    assert!(
        snap.elements
            .keys()
            .all(|k| !k.starts_with(CONTRIBUTED_ID_PREFIX))
    );
    assert!(
        !snap
            .elements
            .contains_key("mobile.keyboard_toolbar.contrib")
    );
    assert!(snap.elements.contains_key("mobile.tab.home"));
    assert!(snap.elements.contains_key("mobile.tab.explorer"));
    assert!(snap.elements.contains_key("mobile.tab.journals"));
    assert!(snap.elements.contains_key("mobile.tab.new_page"));
}

#[test]
fn contributed_bottom_sheet_back_stack_and_reactive_theme_locale() {
    let host = MobileTestHost::open(None, None);
    let builds = Rc::new(Cell::new(0usize));
    let observed = Rc::new(RefCell::new(Vec::new()));
    let sub_cancelled = Rc::new(Cell::new(false));

    let builds_cb = builds.clone();
    let observed_cb = observed.clone();
    let (sheets, doc_id) = host.update(|shell, _, _| {
        let doc_id = shell.state.active_workspace().docs[0].id.clone();
        shell
            .state
            .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
        let mut slots = WindowContributions { shell };
        let theme = slots.theme();
        let locale = slots.locale();
        slots.register_bottom_sheet(ContributedSheet {
            id: "unprefixed.sheet",
            title: "Ignored",
            title_in: None,
            takes_text: false,
            presentation: ContributedPresentation::default(),
            visible: None,
            build: Rc::new(|_, _, cx| cx.new(|_| ui::EmptyView).into()),
        });
        slots.register_bottom_sheet(ContributedSheet {
            id: "contrib.panel",
            title: "Panel",
            title_in: None,
            takes_text: true,
            presentation: ContributedPresentation::default(),
            visible: None,
            build: Rc::new(move |_, _, cx| {
                builds_cb.set(builds_cb.get() + 1);
                let theme = theme.clone();
                let locale = locale.clone();
                let observed = observed_cb.clone();
                cx.new(|_| ReactiveSheetView {
                    theme,
                    locale,
                    observed,
                })
                .into()
            }),
        });
        (slots.sheets(), doc_id)
    });
    host.pump();

    assert!(
        !host
            .app
            .update(|cx| sheets.open_bottom_sheet("unprefixed.sheet", cx))
    );
    assert!(
        host.app
            .update(|cx| sheets.open_bottom_sheet("contrib.panel", cx))
    );
    assert!(host.app.update(|cx| sheets.is_open("contrib.panel", cx)));
    assert_eq!(
        host.app.update(|cx| sheets.active_sheet_id(cx)),
        Some("contrib.panel")
    );
    host.pump();
    assert_eq!(builds.get(), 1);
    assert_eq!(
        observed.borrow().last().copied(),
        Some((ThemeMode::Light, Locale::En))
    );
    let sheet_a11y = host.update(|shell, _, _| shell.published_a11y_tree().clone());
    assert_eq!(sheet_a11y.nodes["app.sheet.dialog"].name, "Panel");
    assert_eq!(
        sheet_a11y.nodes["mobile.sheet.contributed_title"].name,
        "Panel"
    );
    assert!(sheet_a11y.nodes.contains_key("mobile.sheet.done_btn"));

    // Theme and locale changes re-render the existing view without rebuilding it.
    host.update(|shell, _, cx| {
        shell.state.settings.theme_preference = ThemePreference::Dark;
        shell.state.settings.locale = Locale::ZhHans;
        cx.notify();
    });
    host.pump();
    assert_eq!(builds.get(), 1);
    assert_eq!(
        observed.borrow().last().copied(),
        Some((ThemeMode::Dark, Locale::ZhHans))
    );

    // Back stack: sub-picker -> Sheet -> Page editor.
    let cancel_flag = sub_cancelled.clone();
    host.app.update(|cx| {
        sheets.set_sub_overlay(true, Some(Rc::new(move |_| cancel_flag.set(true))), cx);
    });
    let outcome1 = host.update(|shell, _, cx| {
        let now = shell.clock_ms(cx);
        let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
        cx.notify();
        out
    });
    assert_eq!(outcome1, BackOutcome::CancelledConfirmation);
    host.pump();
    assert!(sub_cancelled.get());
    assert!(host.app.update(|cx| sheets.is_open("contrib.panel", cx)));

    let outcome2 = host.update(|shell, _, cx| {
        let now = shell.clock_ms(cx);
        let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
        cx.notify();
        out
    });
    assert_eq!(outcome2, BackOutcome::ClosedSheet(MobileSheet::Contributed));
    assert!(!host.app.update(|cx| sheets.is_open("contrib.panel", cx)));
    let route = host.update(|shell, _, _| shell.state.route.clone());
    assert_eq!(route, MobileRoute::Page(doc_id));
}

#[test]
fn header_and_keyboard_toolbar_actions_render_and_dispatch() {
    let insets = WindowInsets {
        ime: Edges {
            bottom: px(280.0),
            ..Edges::default()
        },
        ..WindowInsets::default()
    };
    let host = MobileTestHost::open(None, Some(insets));
    let fired: Rc<RefCell<Vec<(&'static str, String)>>> = Rc::default();

    let fired_home = fired.clone();
    let fired_page = fired.clone();
    let fired_kb = fired.clone();
    let doc_id = host.update(|shell, _, cx| {
        let doc_id = shell.state.active_workspace().docs[0].id.clone();
        let mut slots = WindowContributions { shell };
        slots.add_header_action(HeaderAction {
            id: "bad.home",
            label: "Bad",
            label_in: None,
            icon: icons::INFORMATION,
            surface: HeaderActionSurface::Home,
            visible: None,
            run: Rc::new(|_, _| {}),
        });
        slots.add_header_action(HeaderAction {
            id: "contrib.home_btn",
            label: "Home Action",
            label_in: None,
            icon: icons::INFORMATION,
            surface: HeaderActionSurface::Home,
            visible: None,
            run: Rc::new(move |scope, _| {
                fired_home
                    .borrow_mut()
                    .push(("home", scope.workspace_id.clone()));
            }),
        });
        slots.add_header_action(HeaderAction {
            id: "contrib.page_btn",
            label: "Page Action",
            label_in: None,
            icon: icons::INFORMATION,
            surface: HeaderActionSurface::Page,
            visible: None,
            run: Rc::new(move |scope, _| {
                fired_page.borrow_mut().push(("page", scope.doc_id.clone()));
            }),
        });
        slots.add_keyboard_toolbar_action(KeyboardToolbarAction {
            id: "contrib.kb_btn",
            label: "KB Action",
            label_in: None,
            icon: icons::INFORMATION,
            visible: None,
            run: Rc::new(move |scope, _| {
                fired_kb.borrow_mut().push(("kb", scope.doc_id.clone()));
            }),
        });
        cx.notify();
        doc_id
    });
    host.pump();

    // Home header action shows with >= 44pt touch target; unprefixed ignored.
    let home_snap = host.frame_snapshot();
    assert!(!home_snap.elements.contains_key("bad.home"));
    let home_btn = &home_snap.elements["contrib.home_btn"];
    assert!(home_btn.bounds.width >= 44.0 && home_btn.bounds.height >= 44.0);
    let home_a11y = host.update(|shell, _, _| shell.published_a11y_tree().clone());
    assert_eq!(home_a11y.nodes["contrib.home_btn"].name, "Home Action");
    host.update(|shell, _, cx| {
        assert!(shell.perform_a11y_action(
            "contrib.home_btn",
            crate::MobileA11yAction::Activate,
            cx
        ));
    });
    host.pump();

    // Open page and activate editor selection so KeyboardToolbar becomes visible.
    host.update(|shell, _, cx| {
        shell
            .state
            .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
        cx.notify();
    });
    host.pump();
    host.update(|shell, window, cx| {
        if let Some(editor) = shell.page_editor_entity().cloned() {
            let block_id = editor
                .read(cx)
                .page_snapshot()
                .and_then(|snap| {
                    snap.root
                        .as_ref()
                        .and_then(|r| r.children.first())
                        .and_then(|n| n.children.first())
                        .map(|b| b.id.clone())
                })
                .expect("first body block");
            editor.update(cx, |pv, cx| {
                pv.dispatch_overlay(
                    OverlayEvent::SetSelection(Some(ActiveSelection::caret(&block_id, 0))),
                    window,
                    cx,
                );
            });
        }
        cx.notify();
    });
    host.pump();

    let page_snap = host.frame_snapshot();
    let page_btn = &page_snap.elements["contrib.page_btn"];
    assert!(page_btn.bounds.width >= 44.0 && page_btn.bounds.height >= 44.0);
    let kb_btn = &page_snap.elements["contrib.kb_btn"];
    assert!(kb_btn.bounds.width >= 44.0 && kb_btn.bounds.height >= 44.0);
    let page_a11y = host.update(|shell, _, _| shell.published_a11y_tree().clone());
    assert_eq!(page_a11y.nodes["contrib.page_btn"].name, "Page Action");
    assert_eq!(page_a11y.nodes["contrib.kb_btn"].name, "KB Action");

    host.update(|shell, _, cx| {
        assert!(shell.perform_a11y_action(
            "contrib.page_btn",
            crate::MobileA11yAction::Activate,
            cx
        ));
        assert!(shell.perform_a11y_action("contrib.kb_btn", crate::MobileA11yAction::Activate, cx));
    });
    host.pump();

    let log = fired.borrow().clone();
    assert_eq!(log.len(), 3);
    assert_eq!(log[0].0, "home");
    assert_eq!(log[1], ("page", doc_id.clone()));
    assert_eq!(log[2], ("kb", doc_id));
}

#[test]
fn preferences_kv_validates_keys_and_isolates_in_memory() {
    let store_a = ShellPreferencesStore::in_memory();
    let store_b = ShellPreferencesStore::in_memory();
    for (ns, key) in [
        ("", "k"),
        ("ns", ""),
        ("a.b", "c"),
        ("bad space", "k"),
        ("ns", "bad/key"),
    ] {
        assert!(!store_a.set_extension_pref(ns, key, "v"));
        assert_eq!(store_a.get_extension_pref(ns, key), None);
        assert!(!store_a.remove_extension_pref(ns, key));
    }
    assert!(store_a.set_extension_pref("ext_a", "mode.compact", "1"));
    assert_eq!(
        store_a
            .get_extension_pref("ext_a", "mode.compact")
            .as_deref(),
        Some("1")
    );
    assert_eq!(store_b.get_extension_pref("ext_a", "mode.compact"), None);
    assert!(store_a.remove_extension_pref("ext_a", "mode.compact"));
    assert_eq!(store_a.get_extension_pref("ext_a", "mode.compact"), None);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn preferences_kv_persists_across_instances_when_bound() {
    let nonce = blocksuite_playground_doc::try_random_client_id().unwrap_or(7);
    let dir = std::env::temp_dir().join(format!(
        "affine-mobile-contrib-prefs-{}-{nonce:x}",
        std::process::id()
    ));
    let path = dir.join("mobile-preferences.json");
    let _ = std::fs::remove_dir_all(&dir);

    let persisted_a = ShellPreferencesStore::in_memory();
    assert!(persisted_a.set_extension_pref("pre_mount", "flag", "yes"));
    persisted_a.bind_path(path.clone());
    assert!(persisted_a.set_extension_pref("post_mount", "density", "cozy"));

    let persisted_b = ShellPreferencesStore::in_memory();
    persisted_b.bind_path(path);
    assert_eq!(
        persisted_b
            .get_extension_pref("pre_mount", "flag")
            .as_deref(),
        Some("yes")
    );
    assert_eq!(
        persisted_b
            .get_extension_pref("post_mount", "density")
            .as_deref(),
        Some("cozy")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn editor_handle_read_edit_undo_highlight_and_guards() {
    let host = MobileTestHost::open(None, None);
    let (editors, doc_dir, nav, doc_id, second_doc_id, scope) = host.update(|shell, _, cx| {
        let doc_id = shell.state.active_workspace().docs[0].id.clone();
        let second_doc_id = shell.state.active_workspace().docs[1].id.clone();
        let slots = WindowContributions { shell };
        let editors = slots.editors();
        let doc_dir = slots.doc_directory();
        let nav = slots.navigation();
        let scope = shell.doc_scope(&doc_id);
        cx.notify();
        (editors, doc_dir, nav, doc_id, second_doc_id, scope)
    });

    // Directory & navigation checks.
    let docs = host.app.update(|cx| doc_dir.list_docs(&scope, cx));
    assert!(docs.iter().any(|d| d.doc_id == doc_id));
    assert!(
        host.app
            .update(|cx| doc_dir.get_doc(&scope, &doc_id, cx))
            .is_some()
    );
    assert!(!host.app.update(|cx| nav.open_doc("nonexistent-doc", cx)));
    assert!(host.app.update(|cx| nav.open_doc(&doc_id, cx)));
    host.pump();

    let handle = host
        .app
        .update(|cx| editors.for_doc(&scope, cx))
        .expect("live MobileEditorHandle");
    assert!(host.app.update(|cx| handle.is_live(cx)));

    let snap_before = host
        .app
        .update(|cx| handle.read_page(cx))
        .expect("read_page before");
    let note_id = snap_before
        .root
        .as_ref()
        .and_then(|r| r.children.first())
        .map(|n| n.id.clone())
        .expect("note root");
    let commits_before = host
        .app
        .update(|cx| handle.local_commits(cx))
        .expect("commits before");

    let added_id = "contrib-inserted-p".to_owned();
    let edit_note = note_id.clone();
    let edit_block = added_id.clone();
    host.app
        .update(|cx| {
            handle.edit_page(cx, move |page| {
                page.add_block(
                    &edit_block,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "Inserted by mobile seam test".into(),
                    },
                    Some(&edit_note),
                    None,
                    100,
                )
            })
        })
        .expect("edit_page");

    let commits_after = host
        .app
        .update(|cx| handle.local_commits(cx))
        .expect("commits after");
    assert_eq!(commits_after, commits_before + 1);
    assert!(
        host.app
            .update(|cx| handle.highlight_block(&added_id, 500, cx))
            .expect("highlight_block")
    );

    // Undo restores prior block tree.
    host.with_window(|window, cx| {
        handle.undo(window, cx).expect("undo");
    });
    let snap_after_undo = host
        .app
        .update(|cx| handle.read_page(cx))
        .expect("read_page after undo");
    let still_present = snap_after_undo
        .root
        .as_ref()
        .and_then(|r| r.children.first())
        .is_some_and(|n| n.children.iter().any(|b| b.id == added_id));
    assert!(!still_present);

    // Insert and read back a blob, verifying durable workspace local_blobs registration.
    let blob_payload = std::sync::Arc::new(b"mobile-contrib-blob".to_vec());
    host.app
        .update(|cx| {
            handle.insert_blob(
                "contrib-blob-1".into(),
                "image/png",
                blob_payload.clone(),
                cx,
            )
        })
        .expect("insert_blob");
    assert_eq!(
        host.app
            .update(|cx| handle.blob_bytes("contrib-blob-1", cx))
            .expect("blob_bytes"),
        Some(blob_payload)
    );
    let persisted_in_workspace = host.update(|shell, _, _| {
        shell
            .state
            .active_workspace()
            .local_blobs()
            .contains_key("contrib-blob-1")
    });
    assert!(persisted_in_workspace);

    // Read-only guard refuses edits.
    host.update(|shell, _, cx| {
        shell.state.toggle_page_readonly();
        cx.notify();
    });
    host.pump();
    let ro_err = host.app.update(|cx| {
        handle.edit_page(cx, |page| {
            page.add_block(
                "blocked-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "blocked".into(),
                },
                Some(&note_id),
                None,
                200,
            )
        })
    });
    assert!(matches!(ro_err, Err(EditorError::ReadOnly)));

    // Navigating to another doc makes the old handle stale.
    assert!(host.app.update(|cx| nav.open_doc(&second_doc_id, cx)));
    host.pump();
    assert!(!host.app.update(|cx| handle.is_live(cx)));
    assert!(matches!(
        host.app.update(|cx| handle.read_page(cx)),
        Err(EditorError::Stale)
    ));
}

#[test]
fn stream_ports_and_opaque_events_assembly() {
    let host = MobileTestHost::open(None, None);
    let (none_stream, none_opaque) = host.update(|shell, _, _| {
        let slots = WindowContributions { shell };
        (
            slots.stream_ports().is_none(),
            slots.opaque_events().is_none(),
        )
    });
    assert!(none_stream);
    assert!(none_opaque);

    let hub = OpaqueEventHub::new(|name| name == "reserved:event");
    let (has_stream, has_opaque) = host.update(|shell, _, _| {
        shell.set_stream_ports(Rc::new(|| Box::new(StubStreamPort)));
        shell.set_opaque_events(hub.clone());
        let slots = WindowContributions { shell };
        (
            slots.stream_ports().is_some(),
            slots.opaque_events().is_some(),
        )
    });
    assert!(has_stream);
    assert!(has_opaque);
}

#[test]
fn context_action_visible_hides_and_blocks_activation_until_shown() {
    let host = MobileTestHost::open(None, None);
    let shown = Rc::new(Cell::new(false));
    let runs = Rc::new(Cell::new(0usize));
    let shown_vis = shown.clone();
    let runs_cb = runs.clone();

    let doc_id = host.update(|shell, _, cx| {
        let doc_id = shell.state.active_workspace().docs[0].id.clone();
        shell
            .state
            .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
        shell
            .state
            .open_sheet_from(MobileSheet::DocActions, Some("mobile.page.more_btn"), 0.0);
        let expected_doc = doc_id.clone();
        let mut slots = WindowContributions { shell };
        slots.add_context_action(ContextAction {
            id: "contrib.gated",
            label: "Gated action",
            label_in: None,
            icon: icons::INFORMATION,
            visible: Some(Rc::new(move |scope, _| {
                shown_vis.get() && scope.doc_id == expected_doc
            })),
            run: Rc::new(move |_, _| runs_cb.set(runs_cb.get() + 1)),
        });
        cx.notify();
        doc_id
    });
    host.pump();

    // Hidden: omitted from DocActions, snapshot, and a11y tree; activation is refused.
    host.update(|shell, window, cx| {
        assert!(
            !shell
                .state
                .doc_actions(&doc_id)
                .iter()
                .any(|row| row.a11y_id() == "contrib.gated")
        );
        assert!(
            !window
                .frame_snapshot()
                .elements
                .contains_key("contrib.gated")
        );
        assert!(
            !shell
                .published_a11y_tree()
                .nodes
                .contains_key("contrib.gated")
        );
        assert!(!shell.perform_a11y_action("contrib.gated", crate::MobileA11yAction::Activate, cx));
        assert_eq!(shell.state.active_sheet, MobileSheet::DocActions);
    });
    host.pump();
    assert_eq!(runs.get(), 0);

    // Visible: listed in DocActions, present in snapshot & a11y tree, and activates cleanly.
    shown.set(true);
    host.update(|_, _, cx| cx.notify());
    host.pump();
    host.update(|shell, window, cx| {
        assert!(
            shell
                .state
                .doc_actions(&doc_id)
                .iter()
                .any(|row| row.a11y_id() == "contrib.gated")
        );
        assert!(
            window
                .frame_snapshot()
                .elements
                .contains_key("contrib.gated")
        );
        assert!(
            shell
                .published_a11y_tree()
                .nodes
                .contains_key("contrib.gated")
        );
        assert!(shell.perform_a11y_action("contrib.gated", crate::MobileA11yAction::Activate, cx));
    });
    host.pump();
    assert_eq!(runs.get(), 1);
}

#[test]
fn context_action_label_in_tracks_locale_switch() {
    let host = MobileTestHost::open(None, None);
    let doc_id = host.update(|shell, _, cx| {
        let doc_id = shell.state.active_workspace().docs[0].id.clone();
        shell
            .state
            .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
        let mut slots = WindowContributions { shell };
        slots.add_context_action(
            ContextAction {
                id: "contrib.localized",
                label: "Fallback label",
                label_in: None,
                icon: icons::INFORMATION,
                visible: None,
                run: Rc::new(|_, _| {}),
            }
            .with_label_in(|locale| match locale {
                Locale::ZhHans => "中文标签",
                _ => "English label",
            }),
        );
        cx.notify();
        doc_id
    });
    host.pump();

    host.update(|shell, _, cx| {
        let row = shell
            .state
            .doc_actions(&doc_id)
            .into_iter()
            .find(|row| row.a11y_id() == "contrib.localized")
            .expect("localized context action should be listed");
        assert_eq!(row.label(Locale::En), "English label");
        shell.state.settings.locale = Locale::ZhHans;
        cx.notify();
    });
    host.pump();

    host.update(|shell, _, _| {
        let row = shell
            .state
            .doc_actions(&doc_id)
            .into_iter()
            .find(|row| row.a11y_id() == "contrib.localized")
            .expect("localized context action should remain listed after locale switch");
        assert_eq!(row.label(Locale::ZhHans), "中文标签");
    });
}
