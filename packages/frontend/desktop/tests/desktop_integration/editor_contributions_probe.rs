//! An app root outside the crate uses only the public contribution API: a localized sidebar
//! tab whose views follow the shell language and stay for the last eight documents, an
//! editor action on all three surfaces with its anchored panel, and the editor handle.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_desktop::{
    CONTRIBUTED_ID_PREFIX, DesktopAppState, DesktopShellView, DocInspectorTab, EditorAction,
    EditorActionEvent, EditorError, HostAction, HostActionSurface, Locale, PanelHandle,
    ShellEditors, ShellLocale, SidebarTab, SidebarTabPlacement, TAB_VIEWS_PER_TAB,
    WindowContributions, register_desktop_fonts,
};
use affine_store::directory::DocMode;
use blocksuite_editor::overlays::{ActiveSelection, OverlayEvent, find_parent};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
use playground::PlaygroundView;
use ui::{
    AnyView, App, AppContext, Application, ApplicationHandle, Bounds, Context, Entity,
    EntityInputHandler, HeadlessPlatform, HeadlessWindow, IntoElement, Keystroke, Render, Styled,
    Window, WindowBounds, WindowHandle, WindowOptions, point, px, size,
};
use ui_tokens::{ThemeMode, icons};

const DOC: &str = "doc-arch";
const TAB: &str = "contrib.probe_tab";
const ACTION: &str = "contrib.probe_action";
/// The panel of the action fills its box with this color.
const PANEL_RGB: [u8; 3] = [0x00, 0xff, 0x00];
const PANEL_SIZE: (usize, usize) = (200, 80);

thread_local! {
    static EDITORS: RefCell<Option<ShellEditors>> = const { RefCell::new(None) };
    static LOCALE: RefCell<Option<ShellLocale>> = const { RefCell::new(None) };
    static BUILDS: Cell<usize> = const { Cell::new(0) };
    static RENDERED: Cell<Option<Locale>> = const { Cell::new(None) };
    static STARTED: RefCell<Vec<HostActionSurface>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<PanelHandle>> = const { RefCell::new(Vec::new()) };
}

/// The view of the probe tab: it reads the shell language while it renders.
struct TabProbe(ShellLocale);

impl Render for TabProbe {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        RENDERED.with(|rendered| rendered.set(Some(self.0.get(cx))));
        ui::div()
    }
}

struct PanelProbe;

impl Render for PanelProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::div()
            .w(px(PANEL_SIZE.0 as f32))
            .h(px(PANEL_SIZE.1 as f32))
            .bg(ui::rgb(0x00ff00))
    }
}

fn tab_label(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhHans => "探针",
        _ => "Probe",
    }
}

fn configure(slots: &mut WindowContributions<'_>) {
    EDITORS.with(|kept| *kept.borrow_mut() = Some(slots.editors()));
    LOCALE.with(|kept| *kept.borrow_mut() = Some(slots.locale()));
    let _theme = slots.theme();
    let _ports = slots.stream_ports();
    assert!(TAB.starts_with(CONTRIBUTED_ID_PREFIX));
    slots.add_sidebar_tab(SidebarTab {
        id: TAB,
        label: "Probe",
        label_in: Some(tab_label),
        icon: icons::INFORMATION,
        placement: SidebarTabPlacement::AfterBuiltIn,
        visible: None,
        build: Rc::new(|_, cx| {
            BUILDS.with(|builds| builds.set(builds.get() + 1));
            let locale = LOCALE.with(|kept| kept.borrow().clone()).unwrap();
            cx.new(|_| TabProbe(locale)).into()
        }),
    });
    let run: Rc<dyn Fn(&EditorActionEvent, &mut App) -> Option<AnyView>> = Rc::new(|event, cx| {
        STARTED.with(|started| started.borrow_mut().push(event.surface));
        PANELS.with(|panels| panels.borrow_mut().push(event.panel.clone()));
        let selection = event.editor.selection_snapshot(cx).ok()?;
        assert!(!selection.readonly && !selection.composing);
        Some(cx.new(|_| PanelProbe).into())
    });
    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: ACTION,
            label: "Probe",
            description: "Probe the page.",
            group: "Probe",
            icon: icons::INFORMATION.name,
            keywords: &[],
            ..HostAction::default()
        },
        format_toolbar: true,
        slash_menu: true,
        empty_paragraph: true,
        edgeless_selection: false,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: None,
        run,
    });
}

struct Shell {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn open_with(configure_fn: affine_desktop::ShellConfigure) -> Self {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let out: Rc<RefCell<Option<WindowHandle<DesktopShellView>>>> = Rc::default();
        let kept = out.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_desktop_fonts(cx).expect("fonts");
            let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(px(1280.0), px(800.0)),
                ))),
                ..WindowOptions::default()
            };
            let handle = cx
                .open_window(options, |_, cx| {
                    cx.new(|cx| {
                        let mut shell = DesktopShellView::new(state, cx);
                        shell.configure(configure_fn);
                        shell
                    })
                })
                .expect("window");
            *kept.borrow_mut() = Some(handle);
        });
        let handle = out.borrow_mut().take().expect("handle");
        let window = platform.windows().into_iter().next().expect("window");
        let shell = Self {
            platform,
            app,
            handle,
            window,
        };
        shell.frame();
        shell
    }

    fn open() -> Self {
        Self::open_with(configure)
    }

    fn has(&self, id: &str) -> bool {
        self.frame();
        self.update(|_, _, cx| cx.notify());
        self.window.request_frame();
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn text(&self, block: &str) -> String {
        self.view(|view, _, _| {
            let page = view.document().workspace.page(DOC).unwrap();
            page.read_editable_text(block).unwrap().0.plain
        })
    }

    fn frame(&self) {
        self.update(|_, _, cx| cx.notify());
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> R,
    ) -> R {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("shell"))
    }

    fn window<R>(&self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| f(window, cx))
                .unwrap()
        })
    }

    fn open_doc(&self, doc: &str) {
        self.update(|shell, _, cx| {
            shell.state_mut().open_doc_in_active_pane(doc);
            cx.notify();
        });
        self.frame();
        self.frame();
    }

    fn editor(&self) -> Entity<PlaygroundView> {
        self.update(|shell, _, _| {
            let pane = shell.state().split.active().id;
            shell.editor_host().pane_entity(pane).expect("editor")
        })
    }

    fn view<T>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> T,
    ) -> T {
        let editor = self.editor();
        self.update(|_, window, cx| editor.update(cx, |view, cx| f(view, window, cx)))
    }

    fn click(&self, id: &str) {
        self.frame();
        let at = self.update(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
        });
        self.window.simulate_click(at);
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            ui::AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
                })
                .unwrap();
        });
        self.frame();
    }

    /// Focus the editor and put the selection on `block`.
    fn select(&self, block: &str, start: usize, end: usize) {
        self.click("page.block.p-1");
        self.view(|view, window, cx| {
            let selection = ActiveSelection {
                block_id: block.into(),
                start_utf16: start,
                end_utf16: end,
            };
            view.dispatch_overlay(OverlayEvent::SetSelection(Some(selection)), window, cx);
        });
        self.frame();
    }

    fn panel_shown(&self) -> bool {
        self.frame();
        self.update(|_, window, _| {
            let image = window.render_to_image().unwrap();
            let painted = image
                .pixels()
                .filter(|pixel| pixel.0[..3] == PANEL_RGB)
                .count();
            painted == PANEL_SIZE.0 * PANEL_SIZE.1
        })
    }

    fn last_surface(&self) -> Option<HostActionSurface> {
        STARTED.with(|started| started.borrow().last().copied())
    }
}

#[test]
fn an_app_root_uses_tabs_locale_editor_actions_and_the_editor_handle_through_public_api() {
    let shell = Shell::open();
    let editors = EDITORS.with(|kept| kept.borrow().clone()).expect("editors");
    let builds = || BUILDS.with(Cell::get);

    // The contributed tab builds a view for the shown document.
    shell.update(|shell, _, cx| {
        shell.state_mut().inspector_tab = Some(DocInspectorTab::Contributed(TAB));
        cx.notify();
    });
    shell.frame();
    shell.frame();
    assert_eq!(builds(), 1);

    // Its view follows the shell language without a new build.
    for (language, expected) in [("zh-Hans", Locale::ZhHans), ("en", Locale::En)] {
        shell.update(|shell, _, cx| {
            shell.state_mut().display_language = language.into();
            cx.notify();
        });
        shell.frame();
        assert_eq!(RENDERED.with(Cell::get), Some(expected), "{language}");
        assert_eq!(builds(), 1, "{language}");
    }

    // The tab keeps the views of the last eight documents and drops a trashed one.
    let docs: Vec<String> = shell.update(|shell, _, _| {
        (0..TAB_VIEWS_PER_TAB)
            .map(|index| {
                let store = &mut shell.state_mut().store;
                store.create_doc(format!("Probe {index}"), DocMode::Page, None, 100)
            })
            .collect()
    });
    shell.open_doc(&docs[0]);
    shell.open_doc(DOC);
    assert_eq!(builds(), 2, "the first document again reuses its view");
    for doc in &docs[1..] {
        shell.open_doc(doc);
    }
    assert_eq!(builds(), 1 + TAB_VIEWS_PER_TAB);
    shell.open_doc(&docs[0]);
    assert_eq!(
        builds(),
        2 + TAB_VIEWS_PER_TAB,
        "the oldest view went first"
    );
    let last = docs.last().unwrap().clone();
    shell.update(|shell, _, cx| {
        assert!(shell.state_mut().store.trash_doc(&last, 200));
        cx.notify();
    });
    shell.frame();
    shell.update(|shell, _, cx| {
        assert!(shell.state_mut().store.restore_doc(&last, 300));
        cx.notify();
    });
    shell.open_doc(&last);
    assert_eq!(
        builds(),
        3 + TAB_VIEWS_PER_TAB,
        "a trashed document lost its view"
    );
    shell.open_doc(DOC);

    // The handle edits the shown page in one step.
    let handle = shell.app.update(|cx| editors.active(cx)).expect("handle");
    assert_eq!(handle.scope().doc_id, DOC);
    let commits_before = shell.app.update(|cx| handle.local_commits(cx)).unwrap();
    let edit = shell.app.update(|cx| {
        handle.edit_page(cx, |page| {
            let snapshot = page.read_page_snapshot()?;
            let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            };
            page.add_block(
                "probe-empty",
                spec,
                Some(&parent.id),
                Some(slot as u64 + 1),
                0,
            )?;
            Ok(())
        })
    });
    assert!(
        edit.unwrap()
            .changed_blocks
            .contains(&"probe-empty".to_owned())
    );
    shell.frame();
    assert_eq!(
        shell.app.update(|cx| handle.local_commits(cx)).unwrap(),
        commits_before + 1
    );
    assert!(
        shell
            .app
            .update(|cx| handle.read_page(cx))
            .unwrap()
            .block("probe-empty")
            .is_some()
    );
    assert!(
        shell
            .app
            .update(|cx| handle.highlight_block("probe-empty", 500, cx))
            .unwrap()
    );

    // `Space` in the empty paragraph starts the action, and `Escape` closes its panel.
    shell.select("probe-empty", 0, 0);
    shell.key("space");
    assert_eq!(
        shell.last_surface(),
        Some(HostActionSurface::EmptyParagraph)
    );
    assert!(shell.panel_shown());
    shell.key("escape");
    assert!(!shell.panel_shown());

    // The format toolbar button starts it, and `PanelHandle::close` closes its panel.
    shell.select("p-1", 0, 4);
    shell.click(&format!("overlay.format_toolbar.{ACTION}"));
    assert_eq!(shell.last_surface(), Some(HostActionSurface::FormatToolbar));
    assert!(shell.panel_shown());
    let panel = PANELS
        .with(|panels| panels.borrow().last().cloned())
        .unwrap();
    shell.app.update(|cx| panel.close(cx));
    assert!(!shell.panel_shown());

    // The Slash row starts it.
    shell.select("probe-empty", 0, 0);
    shell.view(|view, window, cx| view.replace_text_in_range(None, "/", window, cx));
    shell.click(&format!("overlay.slash_menu.item.{ACTION}"));
    assert_eq!(shell.last_surface(), Some(HostActionSurface::SlashMenu));
    assert!(shell.panel_shown());

    // The handle reads the page, tracks local commits, and undoes the last local step.
    let before_undo_edit = shell.app.update(|cx| handle.local_commits(cx)).unwrap();
    let added = shell.app.update(|cx| {
        handle.edit_page(cx, |page| {
            let snapshot = page.read_page_snapshot()?;
            let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "probe undo".into(),
            };
            page.add_block(
                "probe-undo",
                spec,
                Some(&parent.id),
                Some(slot as u64 + 1),
                0,
            )?;
            Ok(())
        })
    });
    assert!(
        added
            .unwrap()
            .changed_blocks
            .contains(&"probe-undo".to_owned())
    );
    shell.frame();
    assert_eq!(
        shell.app.update(|cx| handle.local_commits(cx)).unwrap(),
        before_undo_edit + 1
    );
    assert!(
        shell
            .app
            .update(|cx| handle.read_page(cx))
            .unwrap()
            .block("probe-undo")
            .is_some()
    );
    shell.window(|window, cx| handle.undo(window, cx)).unwrap();
    shell.frame();
    assert_eq!(
        shell.app.update(|cx| handle.local_commits(cx)).unwrap(),
        before_undo_edit + 2
    );
    assert!(
        shell
            .app
            .update(|cx| handle.read_page(cx))
            .unwrap()
            .block("probe-undo")
            .is_none()
    );

    // Another document in the pane makes the handle stale and closes the panel.
    shell.open_doc(&docs[0]);
    let stale = shell.app.update(|cx| handle.selection_snapshot(cx));
    assert!(matches!(stale, Err(EditorError::Stale)), "{stale:?}");
    let stale_page = shell.app.update(|cx| handle.read_page(cx));
    assert!(
        matches!(stale_page, Err(EditorError::Stale)),
        "{stale_page:?}"
    );
    let stale_commits = shell.app.update(|cx| handle.local_commits(cx));
    assert!(
        matches!(stale_commits, Err(EditorError::Stale)),
        "{stale_commits:?}"
    );
    let stale_undo = shell.window(|window, cx| handle.undo(window, cx));
    assert!(
        matches!(stale_undo, Err(EditorError::Stale)),
        "{stale_undo:?}"
    );
    assert!(!shell.panel_shown());
}

const PROBE_SIDEBAR_TAB: &str = "contrib.probe";
const PROBE_VIS_ACTION: &str = "contrib.probe_vis_action";

thread_local! {
    static VIS_EDITORS: RefCell<Option<ShellEditors>> = const { RefCell::new(None) };
    static VIS_ENABLED: Cell<bool> = const { Cell::new(false) };
    static VIS_TAB_BUILDS: Cell<usize> = const { Cell::new(0) };
    static VIS_PANELS: RefCell<Vec<PanelHandle>> = const { RefCell::new(Vec::new()) };
    static VIS_SURFACES: RefCell<Vec<HostActionSurface>> = const { RefCell::new(Vec::new()) };
}

fn configure_visibility_and_sidebar(slots: &mut WindowContributions<'_>) {
    VIS_EDITORS.with(|kept| *kept.borrow_mut() = Some(slots.editors()));
    slots.add_sidebar_tab(SidebarTab {
        id: PROBE_SIDEBAR_TAB,
        label: "Probe",
        label_in: None,
        icon: icons::INFORMATION,
        placement: SidebarTabPlacement::AfterBuiltIn,
        visible: None,
        build: Rc::new(|_, cx| {
            VIS_TAB_BUILDS.with(|b| b.set(b.get() + 1));
            cx.new(|_| PanelProbe).into()
        }),
    });
    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: PROBE_VIS_ACTION,
            label: "Probe",
            description: "Probe visibility.",
            group: "Probe",
            icon: icons::INFORMATION.name,
            keywords: &[],
            ..HostAction::default()
        },
        format_toolbar: true,
        slash_menu: true,
        empty_paragraph: true,
        edgeless_selection: false,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: Some(Rc::new(|scope, _| {
            scope.account.is_some() || VIS_ENABLED.with(Cell::get)
        })),
        run: Rc::new(|event, cx| {
            VIS_SURFACES.with(|s| s.borrow_mut().push(event.surface));
            VIS_PANELS.with(|p| p.borrow_mut().push(event.panel.clone()));
            Some(cx.new(|_| PanelProbe).into())
        }),
    });
}

#[test]
fn editor_action_visibility_and_panel_open_sidebar_tab_work_through_public_api() {
    VIS_ENABLED.with(|v| v.set(false));
    VIS_TAB_BUILDS.with(|b| b.set(0));
    VIS_PANELS.with(|p| p.borrow_mut().clear());
    VIS_SURFACES.with(|s| s.borrow_mut().clear());

    let shell = Shell::open_with(configure_visibility_and_sidebar);
    let editors = VIS_EDITORS
        .with(|kept| kept.borrow().clone())
        .expect("editors");
    let handle = shell.app.update(|cx| editors.active(cx)).expect("handle");
    assert!(handle.scope().account.is_none());

    let add_empty = |block_id: &'static str| {
        shell
            .app
            .update(|cx| {
                handle.edit_page(cx, |page| {
                    let snapshot = page.read_page_snapshot()?;
                    let (parent, slot) =
                        find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
                    let spec = BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    };
                    page.add_block(block_id, spec, Some(&parent.id), Some(slot as u64 + 1), 0)?;
                    Ok(())
                })
            })
            .unwrap();
        shell.frame();
    };

    // 1. While `visible` returns `false` on a local workspace, `Space` types a normal space and
    //    neither the format toolbar nor Slash menu renders the hidden action.
    add_empty("probe-vis-hidden");
    shell.select("probe-vis-hidden", 0, 0);
    shell.key("space");
    assert_eq!(shell.text("probe-vis-hidden"), " ");
    assert!(!shell.panel_shown());
    assert!(VIS_SURFACES.with(|s| s.borrow().is_empty()));

    shell.select("p-1", 0, 4);
    assert!(!shell.has(&format!("overlay.format_toolbar.{PROBE_VIS_ACTION}")));

    add_empty("probe-vis-slash");
    shell.select("probe-vis-slash", 0, 0);
    shell.view(|view, window, cx| view.replace_text_in_range(None, "/", window, cx));
    assert!(!shell.has(&format!("overlay.slash_menu.item.{PROBE_VIS_ACTION}")));
    shell.key("escape");

    // 2. Once `visible` turns `true`, all surfaces activate and the anchored panel can expand
    //    the right sidebar from closed state to the registered contributed tab.
    VIS_ENABLED.with(|v| v.set(true));
    shell.frame();

    add_empty("probe-vis-shown");
    shell.select("probe-vis-shown", 0, 0);
    shell.key("space");
    assert_eq!(shell.text("probe-vis-shown"), "");
    assert_eq!(
        VIS_SURFACES.with(|s| s.borrow().clone()),
        vec![HostActionSurface::EmptyParagraph]
    );
    assert!(shell.panel_shown());

    let panel = VIS_PANELS
        .with(|panels| panels.borrow().last().cloned())
        .expect("panel handle");
    assert!(shell.update(|s, _, _| s.state().inspector_tab.is_none()));
    assert!(!shell.has("desktop.inspector"));
    assert!(
        !shell
            .app
            .update(|cx| panel.open_sidebar_tab("contrib.missing", cx))
    );
    assert!(!shell.has("desktop.inspector"));

    assert!(
        shell
            .app
            .update(|cx| panel.open_sidebar_tab(PROBE_SIDEBAR_TAB, cx))
    );
    shell.frame();
    assert_eq!(
        shell.update(|s, _, _| s.state().inspector_tab),
        Some(DocInspectorTab::Contributed(PROBE_SIDEBAR_TAB))
    );
    assert_eq!(VIS_TAB_BUILDS.with(Cell::get), 1);
    assert!(shell.has("desktop.inspector"));
    assert!(shell.has(PROBE_SIDEBAR_TAB));
}
