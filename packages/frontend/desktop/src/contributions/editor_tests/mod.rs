#![cfg(not(target_family = "wasm"))]
//! Editor actions on a mounted shell driven by keys and clicks, typing in its editor, and the lifecycle of
//! `EditorHandle`.

mod anchored_panel;
mod edgeless_anchored_panel;
mod edgeless_anchored_panel_bounds;
mod focus;
mod frame_sync;
mod handle;
mod rasterize;
mod set_doc_mode;
mod surfaces;
mod typing;
mod visibility_and_sidebar;

use std::cell::{Cell, RefCell};
use std::{rc::Rc, time::Duration};

use blocksuite_editor::overlays::{ActiveSelection, OverlayEvent, find_parent};
use blocksuite_playground_doc::{
    DocResult,
    schema::{BlockSpec, ParagraphType},
    session::PageDocSession,
};
use playground::PlaygroundView;
use ui::{
    AnyWindowHandle, ApplicationHandle, Context, Entity, EntityInputHandler, FocusHandle,
    HeadlessPlatform, HeadlessWindow, IntoElement, KeyDownEvent, Keystroke, Render, Window,
    WindowHandle, point, prelude::*, px,
};
use ui_tokens::{ThemeMode, icons};

use super::*;
use crate::{DesktopAppState, editor_host::tests::open_test_shell, split_view::DesktopRoute};

const DOC: &str = "doc-arch";
const ACTION: &str = "contrib.note";

struct Ui {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Ui {
    fn new() -> Self {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let ui = Self {
            platform,
            app,
            handle,
            window,
        };
        ui.frame();
        ui
    }

    fn frame(&self) {
        self.shell(|_, _, cx| cx.notify());
        self.window.request_frame();
        self.platform.run_until_parked();
        self.window.request_frame();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app.update(|cx| self.handle.update(cx, f).unwrap())
    }

    fn app<T>(&self, f: impl FnOnce(&mut App) -> T) -> T {
        self.app.update(f)
    }

    fn window<T>(&self, f: impl FnOnce(&mut Window, &mut App) -> T) -> T {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
                .update(cx, |_, window, cx| f(window, cx))
                .unwrap()
        })
    }

    fn editor(&self) -> Entity<PlaygroundView> {
        self.shell(|shell, _, _| {
            let pane = shell.state.split.active().id;
            shell.editor_host().pane_entity(pane).unwrap()
        })
    }

    fn editors(&self) -> ShellEditors {
        self.shell(|shell, _, cx| {
            ShellEditors::new(cx.weak_entity(), shell.contributions.live.clone())
        })
    }

    fn handle(&self) -> Option<EditorHandle> {
        let editors = self.editors();
        self.app(|cx| editors.active(cx))
    }

    fn has(&self, id: &str) -> bool {
        self.frame();
        self.shell(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    /// Whether the window paints the whole panel of the action.
    fn panel_shown(&self) -> bool {
        self.frame();
        self.shell(|_, window, _| {
            let image = window.render_to_image().unwrap();
            let painted = image
                .pixels()
                .filter(|pixel| pixel.0[..3] == PANEL_RGB)
                .count();
            painted == PANEL_SIZE.0 * PANEL_SIZE.1
        })
    }

    fn click(&self, id: &str) {
        self.frame();
        let at = self.shell(|_, window, _| {
            let b = window.frame_snapshot().elements[id].bounds;
            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
        });
        self.window.simulate_click(at);
        self.frame();
    }

    fn key(&self, key: &'static str) {
        self.app.update(|cx| {
            AnyWindowHandle::from(self.handle)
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
        let editor = self.editor();
        self.shell(|_, window, cx| {
            editor.update(cx, |view, cx| {
                let selection = ActiveSelection {
                    block_id: block.into(),
                    start_utf16: start,
                    end_utf16: end,
                };
                view.dispatch_overlay(OverlayEvent::SetSelection(Some(selection)), window, cx);
            });
        });
        self.frame();
    }

    fn view<T>(
        &self,
        f: impl FnOnce(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) -> T,
    ) -> T {
        let editor = self.editor();
        self.shell(|_, window, cx| editor.update(cx, |view, cx| f(view, window, cx)))
    }

    fn text(&self, block: &str) -> String {
        self.view(|view, _, _| {
            let page = view.document().workspace.page(DOC).unwrap();
            page.read_editable_text(block).unwrap().0.plain
        })
    }

    fn state_vector(&self) -> Vec<u8> {
        self.view(|view, _, _| {
            let page = view.document().workspace.page(DOC).unwrap();
            page.encode_state_vector_v1().unwrap()
        })
    }

    /// Add an empty paragraph after `p-1` through the handle of the active pane.
    fn add_paragraph(&self, id: &'static str) {
        let handle = self.handle().unwrap();
        let edit = self.app(|cx| handle.edit_page(cx, add_paragraph(id)));
        assert_eq!(edit.unwrap().changed_blocks.contains(&id.to_owned()), true);
        self.frame();
    }
}

fn add_paragraph(id: &'static str) -> impl FnOnce(&mut PageDocSession) -> DocResult<()> + Clone {
    move |page: &mut PageDocSession| {
        let snapshot = page.read_page_snapshot()?;
        let (parent, slot) = find_parent(snapshot.root.as_ref().unwrap(), "p-1").unwrap();
        let spec = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: String::new(),
        };
        page.add_block(id, spec, Some(&parent.id), Some(slot as u64 + 1), 0)?;
        Ok(())
    }
}

thread_local! {
    static STARTED: RefCell<Vec<HostActionSurface>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<PanelHandle>> = const { RefCell::new(Vec::new()) };
    static PANEL_VIEW: RefCell<Option<Entity<ActionPanel>>> = const { RefCell::new(None) };
}

/// The action panel fills its box with this color, so a frame shows whether it is painted.
const PANEL_RGB: [u8; 3] = [0x00, 0xff, 0x00];
const PANEL_SIZE: (usize, usize) = (240, 96);

/// A focusable panel that takes `Escape` itself while `swallow` holds.
struct ActionPanel {
    focus: FocusHandle,
    swallow: bool,
}

impl Render for ActionPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ui::div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, _, cx| {
                if panel.swallow && event.keystroke.key == "escape" {
                    cx.stop_propagation();
                }
            }))
            .w(px(PANEL_SIZE.0 as f32))
            .h(px(PANEL_SIZE.1 as f32))
            .bg(ui::rgb(0x00ff00))
    }
}

fn configure_actions(slots: &mut WindowContributions<'_>) {
    let run: Rc<dyn Fn(&EditorActionEvent, &mut App) -> Option<AnyView>> = Rc::new(|event, cx| {
        assert_eq!(event.id, ACTION);
        assert_eq!(event.editor.scope().doc_id, DOC);
        assert!(f32::from(event.anchor.size.height) > 0.0);
        STARTED.with(|started| started.borrow_mut().push(event.surface));
        PANELS.with(|panels| panels.borrow_mut().push(event.panel.clone()));
        let panel = cx.new(|cx| ActionPanel {
            focus: cx.focus_handle(),
            swallow: true,
        });
        PANEL_VIEW.with(|kept| *kept.borrow_mut() = Some(panel.clone()));
        Some(panel.into())
    });
    let action = HostAction {
        id: ACTION,
        label: "Note",
        description: "Write a note about the page.",
        group: "Notes",
        icon: icons::INFORMATION.name,
        keywords: &["note"],
        ..HostAction::default()
    };
    slots.add_editor_action(EditorAction {
        action,
        format_toolbar: true,
        slash_menu: true,
        empty_paragraph: true,
        edgeless_selection: false,
        code_block_toolbar: false,
        image_block_toolbar: false,
        visible: None,
        run: run.clone(),
    });
    slots.add_editor_action(EditorAction {
        action: HostAction {
            id: "unprefixed.note",
            ..action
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

fn started() -> Vec<HostActionSurface> {
    STARTED.with(|started| started.borrow().clone())
}

#[test]
fn editor_actions_start_from_space_slash_and_the_format_toolbar_and_anchor_a_panel() {
    let ui = Ui::new();

    // Without an action `Space` types a space in an empty paragraph.
    ui.add_paragraph("e-plain");
    ui.select("e-plain", 0, 0);
    ui.key("space");
    assert_eq!(ui.text("e-plain"), " ");
    assert!(!ui.panel_shown());

    ui.shell(|shell, _, _| shell.configure(configure_actions));
    ui.frame();
    assert_eq!(ui.shell(|shell, _, _| shell.contributions.actions.len()), 1);

    // `Space` in an empty paragraph starts the action and types nothing.
    ui.add_paragraph("e-space");
    ui.select("e-space", 0, 0);
    ui.key("space");
    assert_eq!(started(), [HostActionSurface::EmptyParagraph]);
    assert_eq!(ui.text("e-space"), "");
    assert!(ui.panel_shown());
    // `Escape` closes the panel, keeps the caret, and gives the focus back to the editor.
    ui.key("escape");
    assert!(!ui.panel_shown());
    ui.view(|view, window, cx| {
        assert!(view.editor_input_is_focused(window));
        let selection = view.editor_selection(cx).unwrap();
        assert_eq!(selection.focus, Some(("e-space".to_owned(), 0)));
        assert!(selection.blocks.is_empty());
    });
    ui.key("space");
    assert!(ui.panel_shown());
    // A focused view inside the panel gets `Escape` first; one that does not take it lets it
    // close the panel and focus the editor again.
    let panel = PANEL_VIEW.with(|kept| kept.borrow().clone()).unwrap();
    ui.shell(|_, window, cx| {
        let focus = panel.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    ui.key("escape");
    assert!(ui.panel_shown());
    ui.app(|cx| panel.update(cx, |panel, _| panel.swallow = false));
    ui.key("escape");
    assert!(!ui.panel_shown());
    ui.view(|view, window, _| assert!(view.editor_input_is_focused(window)));
    ui.key("space");
    assert!(ui.panel_shown());
    // A press outside closes the panel.
    ui.click("page.block.p-1");
    assert!(!ui.panel_shown());

    // `Space` during a composition and in a paragraph with text starts nothing.
    ui.select("e-space", 0, 0);
    ui.view(|view, window, cx| view.replace_and_mark_text_in_range(None, "n", None, window, cx));
    ui.key("space");
    ui.view(|view, window, cx| view.unmark_text(window, cx));
    ui.frame();
    let p1 = ui.text("p-1");
    ui.select("p-1", p1.encode_utf16().count(), p1.encode_utf16().count());
    ui.key("space");
    let space = HostActionSurface::EmptyParagraph;
    assert_eq!(started(), [space, space, space]);
    assert_eq!(ui.text("p-1"), format!("{p1} "));

    // The format toolbar button starts it over selected text.
    ui.select("p-1", 0, 4);
    assert!(!ui.has("overlay.format_toolbar.unprefixed.note"));
    ui.click(&format!("overlay.format_toolbar.{ACTION}"));
    assert_eq!(started().last(), Some(&HostActionSurface::FormatToolbar));
    assert!(ui.panel_shown());
    let panel = PANELS
        .with(|panels| panels.borrow().last().cloned())
        .unwrap();
    assert!(ui.app(|cx| panel.is_open(cx)));
    ui.app(|cx| panel.close(cx));
    assert!(!ui.panel_shown());

    // Over a whole-block selection the button anchors the panel at the selected block.
    ui.select("p-1", 0, 0);
    let editor = ui.editor();
    ui.shell(|_, window, cx| {
        editor.update(cx, |view, cx| {
            view.dispatch_overlay(OverlayEvent::SelectBlock("p-1".into()), window, cx);
        });
    });
    ui.click(&format!("overlay.format_toolbar.{ACTION}"));
    assert_eq!(started().last(), Some(&HostActionSurface::FormatToolbar));
    assert!(ui.panel_shown());
    // `Escape` gives the focus back to the editor with its block selection.
    ui.key("escape");
    assert!(!ui.panel_shown());
    ui.view(|view, window, cx| {
        assert!(view.editor_input_is_focused(window));
        assert_eq!(view.editor_selection(cx).unwrap().blocks, ["p-1"]);
    });

    // The Slash row removes the typed `/` and starts it.
    ui.add_paragraph("e-slash");
    ui.select("e-slash", 0, 0);
    ui.view(|view, window, cx| view.replace_text_in_range(None, "/", window, cx));
    ui.click(&format!("overlay.slash_menu.item.{ACTION}"));
    assert_eq!(started().last(), Some(&HostActionSurface::SlashMenu));
    assert_eq!(ui.text("e-slash"), "");
    assert!(ui.panel_shown());

    // A modal of the shell closes the panel.
    ui.shell(|shell, _, cx| {
        shell.state.quick_search.open = true;
        cx.notify();
    });
    assert!(!ui.panel_shown());
    ui.shell(|shell, _, cx| {
        shell.state.quick_search.open = false;
        cx.notify();
    });
    ui.select("e-slash", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());

    // Another document in the pane closes the panel.
    ui.shell(|shell, _, cx| {
        shell.state.navigate_active_pane(DesktopRoute::AllDocs);
        cx.notify();
    });
    assert!(!ui.panel_shown());
    assert_eq!(started().len(), 7);
}

#[test]
fn anchored_panel_closes_on_lock_visit_and_epoch() {
    use std::sync::{Arc, Mutex};

    use affine_client::{AccountAccess, HostKind, WorkspaceSession, remote::RemoteWorkspace};
    use affine_store::CanonicalOrigin;

    use crate::cloud::*;
    use crate::doc_store::*;

    let ui = Ui::new();
    ui.shell(|shell, _, _| shell.configure(configure_actions));
    ui.frame();
    ui.add_paragraph("e-close");
    let open_panel = || {
        ui.select("e-close", 0, 0);
        ui.key("space");
        assert!(ui.panel_shown());
    };

    // 1. Lock page closes the panel.
    open_panel();
    let (pane, tab) = ui.shell(|shell, _, cx| {
        let p = shell.state.split.active();
        let ids = (p.id, p.active_tab().id);
        assert!(shell.toggle_pane_lock(ids.0, ids.1, DOC));
        cx.notify();
        ids
    });
    assert!(!ui.panel_shown());
    ui.shell(|s, _, cx| {
        assert!(!s.toggle_pane_lock(pane, tab, DOC));
        cx.notify();
    });

    // 2. Navigating away and back to the same document changes `visit` and closes the panel.
    open_panel();
    ui.shell(|s, _, cx| {
        let other = (s.state.store.docs.iter())
            .find(|(id, e)| id.as_str() != DOC && !e.meta.trashed)
            .map(|(id, _)| id.clone())
            .unwrap();
        s.state.open_doc_in_active_pane(&other);
        s.state.open_doc_in_active_pane(DOC);
        cx.notify();
    });
    assert!(!ui.panel_shown());

    // 3. Changing account `session_epoch` closes the panel.
    let account = AccountScope {
        origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
        user_id: "user-epoch".into(),
    };
    ui.shell(|s, _, cx| {
        s.state.store.workspaces[s.state.store.active_workspace_idx].kind = WorkspaceKind::Cloud;
        let ws_id = s.state.store.active_workspace().id.clone();
        let session = Arc::new(Mutex::new(
            WorkspaceSession::new(&ws_id, "user-epoch", 1, HostKind::Native, "", "", 1_000)
                .unwrap(),
        ));
        s.cloud
            .access
            .insert(account.clone(), AccountAccess::Active);
        s.cloud.accounts.insert(
            account.clone(),
            DesktopCloudAccount {
                profile: None,
                workspaces: vec![RemoteWorkspace {
                    id: "remote-epoch".into(),
                    name: "R".into(),
                    read_only: false,
                }],
            },
        );
        s.cloud.session_epochs.insert(account.clone(), 1);
        s.cloud.binding = Some(CloudBinding {
            scope: account.clone(),
            remote_id: "remote-epoch".into(),
            shell_id: ws_id,
            session,
            editor_updates: PendingUpdates::default(),
            doc_id: None,
            collaborators: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web_root_revision: None,
            #[cfg(target_arch = "wasm32")]
            web_doc_revisions: Default::default(),
        });
        cx.notify();
    });
    open_panel();
    ui.shell(|s, _, cx| {
        s.cloud.session_epochs.insert(account, 2);
        cx.notify();
    });
    assert!(!ui.panel_shown());
}

#[test]
fn run_editor_action_guards_readonly_modal_and_reentrancy() {
    let ui = Ui::new();
    let (runs, mode) = (Rc::new(Cell::new(0usize)), Rc::new(Cell::new(0u8)));
    let (runs_cb, mode_cb) = (runs.clone(), mode.clone());
    let (shell_weak, pane_id, tab) = ui.shell(|s, _, cx| {
        let p = s.state.split.active();
        (cx.weak_entity(), p.id, p.active_tab().id)
    });
    let shell_weak_cb = shell_weak.clone();

    let host_event = |surface, anchor| playground::HostActionEvent {
        id: ACTION,
        surface,
        page_id: DOC.to_owned(),
        block_id: Some("e-guard".to_owned()),
        anchor,
    };

    ui.shell(|shell, _, _| {
        let mut slots = WindowContributions { shell };
        slots.add_editor_action(EditorAction {
            action: HostAction {
                id: ACTION,
                label: "N",
                description: "G",
                group: "N",
                icon: icons::INFORMATION.name,
                keywords: &[],
                ..HostAction::default()
            },
            format_toolbar: true,
            slash_menu: false,
            empty_paragraph: true,
            edgeless_selection: false,
            code_block_toolbar: false,
            image_block_toolbar: false,
            visible: None,
            run: Rc::new(move |event, cx| {
                runs_cb.set(runs_cb.get() + 1);
                match mode_cb.get() {
                    1 => {
                        let _ =
                            shell_weak_cb.update(cx, |s, _| s.toggle_pane_lock(pane_id, tab, DOC));
                    }
                    2 => {
                        let _ = shell_weak_cb.update(cx, |s, _| s.state.quick_search.open = true);
                    }
                    3 => {
                        mode_cb.set(0);
                        let ev = host_event(HostActionSurface::FormatToolbar, event.anchor);
                        editor_actions::run_editor_action(&shell_weak_cb, pane_id, ev, cx);
                    }
                    _ => {}
                }
                Some(
                    cx.new(|cx| ActionPanel {
                        focus: cx.focus_handle(),
                        swallow: true,
                    })
                    .into(),
                )
            }),
        });
    });
    ui.frame();
    ui.add_paragraph("e-guard");
    ui.select("e-guard", 0, 0);

    let dispatch = |ui: &Ui| {
        let ev = host_event(HostActionSurface::EmptyParagraph, ui::Bounds::default());
        ui.app(|cx| editor_actions::run_editor_action(&shell_weak, pane_id, ev, cx));
    };

    for (pre_lock, pre_modal, step_mode, expected_runs) in [
        (true, false, 0, 0),
        (false, true, 0, 0),
        (false, false, 1, 1),
        (false, false, 2, 2),
    ] {
        mode.set(step_mode);
        ui.shell(|s, _, cx| {
            if pre_lock {
                assert!(s.toggle_pane_lock(pane_id, tab, DOC));
            } else if pre_modal {
                s.state.quick_search.open = true;
            }
            cx.notify();
        });
        ui.frame();
        dispatch(&ui);
        assert_eq!(runs.get(), expected_runs);
        assert!(!ui.panel_shown());
        ui.shell(|s, _, cx| {
            if pre_lock || step_mode == 1 {
                assert!(!s.toggle_pane_lock(pane_id, tab, DOC));
            } else {
                s.state.quick_search.open = false;
            }
            cx.notify();
        });
        ui.frame();
    }

    // Reentrancy guard: outer `run` returning `Some(view)` does not overwrite newer panel.
    mode.set(3);
    dispatch(&ui);
    assert_eq!(runs.get(), 4);
    assert!(ui.panel_shown());
    assert!(ui.shell(|s, _, _| {
        let id = s.contributions.panel_ids;
        s.contributions.panel.as_ref().is_some_and(|p| p.id == id)
    }));
}

#[test]
fn sidebar_tab_without_editor_actions_sees_active_editor_on_first_frame() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
    state.inspector_tab = Some(crate::DocInspectorTab::Contributed("contrib.ff"));
    let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
    let saw_active = Rc::new(Cell::new(false));
    let saw_cb = saw_active.clone();
    app.update(|cx| {
        handle
            .update(cx, |shell, _, _| {
                let mut slots = WindowContributions { shell };
                let editors = slots.editors();
                slots.add_sidebar_tab(SidebarTab {
                    id: "contrib.ff",
                    label: "F",
                    label_in: None,
                    icon: icons::INFORMATION,
                    placement: SidebarTabPlacement::AfterBuiltIn,
                    visible: None,
                    build: Rc::new(move |_, cx| {
                        saw_cb.set(editors.active(cx).is_some());
                        cx.new(|cx| ActionPanel {
                            focus: cx.focus_handle(),
                            swallow: false,
                        })
                        .into()
                    }),
                });
            })
            .unwrap();
    });
    window.request_frame();
    platform.run_until_parked();
    assert!(saw_active.get());
}

#[test]
fn anchored_panel_before_dismiss_blocks_or_allows_outside_click_dismissal() {
    let ui = Ui::new();
    let allow_dismiss = Rc::new(Cell::new(false));
    let guard_calls = Rc::new(Cell::new(0usize));
    let install_guard = Rc::new(Cell::new(true));

    let allow_cb = allow_dismiss.clone();
    let calls_cb = guard_calls.clone();
    let install_cb = install_guard.clone();
    ui.shell(move |shell, _, _| {
        let mut slots = WindowContributions { shell };
        slots.add_editor_action(EditorAction {
            action: HostAction {
                id: ACTION,
                label: "Note",
                description: "Open note",
                group: "Notes",
                icon: icons::INFORMATION.name,
                keywords: &["note"],
                ..HostAction::default()
            },
            format_toolbar: false,
            slash_menu: false,
            empty_paragraph: true,
            edgeless_selection: false,
            code_block_toolbar: false,
            image_block_toolbar: false,
            visible: None,
            run: Rc::new(move |event, cx| {
                if install_cb.get() {
                    let allow = allow_cb.clone();
                    let calls = calls_cb.clone();
                    event.panel.set_before_dismiss(Some(Rc::new(move |_| {
                        calls.set(calls.get() + 1);
                        allow.get()
                    })));
                }
                Some(
                    cx.new(|cx| ActionPanel {
                        focus: cx.focus_handle(),
                        swallow: false,
                    })
                    .into(),
                )
            }),
        });
    });
    ui.frame();

    // Open panel with a guard that returns `false`: outside click is intercepted and keeps panel open.
    ui.add_paragraph("e-dismiss");
    ui.select("e-dismiss", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());
    ui.click("page.block.p-1");
    assert_eq!(guard_calls.get(), 1);
    assert!(ui.panel_shown());

    // Flip guard to return `true`: outside click now closes the panel.
    allow_dismiss.set(true);
    ui.click("page.block.p-1");
    assert_eq!(guard_calls.get(), 2);
    assert!(!ui.panel_shown());

    // Without a guard (`None`), outside click closes immediately as before.
    install_guard.set(false);
    ui.select("e-dismiss", 0, 0);
    ui.key("space");
    assert!(ui.panel_shown());
    ui.click("page.block.p-1");
    assert_eq!(guard_calls.get(), 2);
    assert!(!ui.panel_shown());
}
