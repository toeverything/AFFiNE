#![cfg(not(target_family = "wasm"))]

use std::{cell::RefCell, rc::Rc};

use blocksuite_editor::{
    block_flow::{FlowTextLayout, page_geometry_with_full_width},
    overlays::OverlayEvent,
    rich_text::DecorationKind,
};
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, DatabaseSpec, DatabaseViewSpec, ParagraphType},
};
use ui::{
    AnyWindowHandle, ApplicationHandle, Context, HeadlessPlatform, HeadlessWindow, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput,
    PlatformInputHandler, PlatformWindow, Point, Window, WindowHandle, point, px,
};
use ui_tokens::ThemeMode;

use super::{DesktopAppState, DesktopShellView, LocalDocStore, StoredWorkspaces};
use crate::{
    editor_host::tests::open_test_shell,
    split_view::{DesktopRoute, DocViewMode},
};

const SOURCE: &str = "doc-arch";
const TARGET: &str = "doc-sync";
const DATE: &str = "2026-12-02";
const NOW: i64 = 1_764_400_000_000;

struct Workbench {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Workbench {
    fn new(state: DesktopAppState) -> Self {
        let (platform, app, handle, window) = open_test_shell(state, 1440, 900);
        let view = Self {
            platform,
            app,
            handle,
            window,
        };
        view.frame();
        view
    }

    fn frame(&self) {
        self.window.request_frame();
        self.platform.run_until_parked();
    }

    fn shell<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut Window, &mut Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|app| self.handle.update(app, f).expect("desktop shell"))
    }

    fn escape(&self) {
        self.app.update(|app| {
            AnyWindowHandle::from(self.handle)
                .update(app, |_, window, cx| {
                    window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
                })
                .unwrap();
        });
        self.window.request_frame();
    }

    fn click_paragraph(&self) {
        let position = self.shell(|shell, window, cx| {
            let editor = shell
                .editor_host()
                .pane_entity(shell.state.split.active().id)
                .unwrap();
            let editor = editor.read(cx);
            let layout = editor.flow_layout().unwrap();
            let paragraph = layout.block("p-1").unwrap();
            let (origin, size) = editor.canvas_rect(window);
            let column = page_geometry_with_full_width(
                size.width.into(),
                editor.is_current_page_full_width(),
            );
            point(
                origin.x + px(column.column_x + paragraph.x + 12.0),
                origin.y + px(paragraph.y - editor.scroll_offset() + paragraph.body.height * 0.5),
            )
        });
        self.window.simulate_click(position);
        self.frame();
    }

    fn click_reference(&self, shift: bool) {
        let position = self.shell(|shell, window, cx| {
            let editor = shell.editor_host().pane_entity(shell.state.split.active().id).unwrap();
            let editor = editor.read(cx);
            let layout = editor.flow_layout().unwrap();
            let quote = layout.block("q-1").unwrap();
            let text = quote.body.text.as_ref().unwrap();
            let FlowTextLayout::Rich(rich) = &text.layout else {
                panic!("expected rich text in the reference block");
            };
            let chip = rich.inline_decorations().iter().find(|decoration| {
                matches!(&decoration.kind, DecorationKind::ReferenceChip(reference) if reference.page_id == TARGET)
            }).expect("target reference chip");
            let (origin, size) = editor.canvas_rect(window);
            let column = page_geometry_with_full_width(size.width.into(), editor.is_current_page_full_width());
            point(
                origin.x + px(column.column_x + quote.x + text.x) + chip.bounds.center().x,
                origin.y + px(quote.y + text.y - editor.scroll_offset()) + chip.bounds.center().y,
            )
        });
        let modifiers = Modifiers {
            shift,
            ..Default::default()
        };
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                modifiers,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
    }

    fn click(&self, id: &str) {
        let position: Point<Pixels> = self.shell(|_, window, _| {
            let bounds = window.frame_snapshot().elements[id].bounds;
            point(
                px(bounds.x + bounds.width / 2.0),
                px(bounds.y + bounds.height / 2.0),
            )
        });
        self.window.simulate_click(position);
        self.window.request_frame();
    }

    fn input<T>(&self, f: impl FnOnce(&mut PlatformInputHandler) -> T) -> T {
        let mut window = self.window.clone();
        let mut handler = window
            .take_input_handler()
            .expect("platform text handler for this frame");
        let result = f(&mut handler);
        window.set_input_handler(handler);
        result
    }

    fn update(&self, doc_id: &str) -> Vec<u8> {
        self.shell(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(doc_id)
                .unwrap()
                .session
                .encode_update_v1()
                .unwrap()
        })
    }

    fn has_text(&self, doc_id: &str, marker: &str) -> bool {
        self.shell(|shell, _, _| {
            shell
                .state
                .store
                .get_doc(doc_id)
                .unwrap()
                .snapshot
                .root
                .as_ref()
                .unwrap()
                .walk()
                .any(|block| {
                    matches!(&block.content,
                    BlockContent::Paragraph { text, .. } if text.plain.contains(marker))
                })
        })
    }
}

#[test]
fn shift_click_peek_owns_first_ime_input_and_close_restores_source_in_one_frame() {
    let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
    ui.click_paragraph();
    let source_focus = ui.input(|input| {
        input.replace_text_in_range(None, "SOURCE-FIRST");
        input.focus_id().expect("source editor focus")
    });
    ui.frame();
    assert!(ui.has_text(SOURCE, "SOURCE-FIRST"));
    let source = ui.update(SOURCE);
    let target = ui.update(TARGET);
    ui.input(|input| {
        input.replace_and_mark_text_in_range(None, "source-preedit", None);
        assert!(input.marked_text_range().is_some());
    });
    ui.frame();

    ui.click_reference(true);
    ui.shell(|shell, _, _| assert_eq!(shell.state.peek_view.doc_id.as_deref(), Some(TARGET)));
    ui.input(|input| {
        assert_ne!(input.focus_id(), Some(source_focus));
        assert_eq!(input.marked_text_range(), None);
        input.replace_and_mark_text_in_range(None, "目标", Some(2..2));
        assert!(input.marked_text_range().is_some());
    });
    assert_eq!(ui.update(SOURCE), source);
    assert_eq!(ui.update(TARGET), target);
    ui.frame();
    ui.input(|input| input.replace_text_in_range(None, "目标已提交"));
    ui.frame();
    assert!(ui.has_text(TARGET, "目标已提交"));
    assert_eq!(ui.update(SOURCE), source);

    ui.click("desktop.peek.close");
    ui.input(|input| {
        assert_eq!(input.focus_id(), Some(source_focus));
        assert_eq!(input.marked_text_range(), None);
        input.replace_text_in_range(None, "SOURCE-RETURN");
    });
    ui.frame();
    assert!(ui.has_text(SOURCE, "SOURCE-RETURN"));
    assert!(!ui.has_text(SOURCE, "目标已提交"));
    assert!(!ui.has_text(TARGET, "SOURCE-RETURN"));
}

#[test]
fn trashed_reference_rejects_normal_and_shift_click_without_changing_the_target() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, DATE);
    assert!(state.trash_doc(TARGET));
    assert_eq!(state.store.ensure_doc_hydrated(TARGET), Ok(true));
    let ui = Workbench::new(state);
    let target = ui.update(TARGET);
    for shift in [false, true] {
        ui.click_reference(shift);
        ui.shell(|shell, _, _| {
            assert!(!shell.state.peek_view.is_open());
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(SOURCE)
            );
            assert!(shell.editor_host().peek_entity().is_none());
        });
        assert_eq!(ui.update(TARGET), target);
    }
}

#[derive(Default)]
pub(super) struct MemoryStore(pub(super) RefCell<StoredWorkspaces>);

impl LocalDocStore for MemoryStore {
    fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
        self.0
            .borrow_mut()
            .entry(workspace_id.to_owned())
            .or_default()
            .entry(doc_id.to_owned())
            .or_default()
            .push(update);
    }

    fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
        if let Some(docs) = self.0.borrow_mut().get_mut(workspace_id) {
            docs.remove(doc_id);
        }
    }

    fn set_route(&self, _: &str, _: Option<&str>) {}
}

#[test]
fn trash_and_permanent_delete_clear_peek_panes_parked_tabs_and_history_and_survive_reopen() {
    for projected in [false, true] {
        let disk = Rc::new(MemoryStore::default());
        let (state, sessions) =
            DesktopAppState::open_local(&disk.0.borrow(), ThemeMode::Light, DATE, NOW).unwrap();
        let ui = Workbench::new(state);
        let parked = ui.shell(|shell, _, cx| {
            shell.bind_local_workspaces(sessions, disk.clone(), NOW, cx);
            let state = &mut shell.state;
            state.open_doc_in_split(TARGET);
            let parked_tab = state.split.panes[0].active_tab().id;
            let pane = state.split.active_mut();
            let scope = pane.history.current().unwrap().scope.clone();
            pane.open_tab(
                scope,
                DesktopRoute::Doc(TARGET.into()),
                DocViewMode::Edgeless,
            );
            pane.select_tab(0);
            cx.notify();
            (parked_tab, pane.id)
        });
        ui.frame();
        let visible = ui.shell(|shell, _, cx| {
            assert!(shell.editor_host().pane_entity(parked.1).is_some());
            let state = &mut shell.state;
            state.split.focus_pane(0);
            state.open_header_doc_in_new_tab(TARGET);
            state.open_doc_in_split(TARGET);
            let visible = state.split.active().id;
            state.split.focus_pane(0);
            state.open_peek_view(TARGET);
            cx.notify();
            visible
        });
        ui.frame();
        ui.shell(|shell, _, cx| {
            assert!(shell.editor_host().peek_entity().is_some());
            assert!(shell.editor_host().pane_entity(visible).is_some());
            assert_eq!(
                shell.state.split.app_tab_split_panes(parked.0)[0].id,
                parked.1
            );
            if projected {
                assert!(shell.state.store.trash_doc(TARGET, NOW));
            } else {
                assert!(shell.state.trash_doc(TARGET));
                assert!(!shell.state.peek_view.is_open());
            }
            cx.notify();
        });
        ui.frame();
        ui.shell(|shell, window, cx| {
            // Trashing closes the peek view while open panes stay on a read-only preview.
            assert!(!shell.state.peek_view.is_open());
            assert!(shell.editor_host().peek_entity().is_none());
            assert!(
                shell
                    .editor_host()
                    .pane_entity(visible)
                    .expect("visible trashed preview")
                    .read(cx)
                    .page_readonly()
            );
            assert!(shell.editor_host().pane_entity(parked.1).is_some());
            assert!(shell.focus_handle.is_focused(window));
            if projected {
                assert!(shell.state.permanently_delete_doc(TARGET));
            } else {
                shell.state.navigate_active_pane(DesktopRoute::Trash);
            }
            cx.notify();
        });
        if !projected {
            ui.frame();
            // The select mode deletes every trashed document, as the web trash does.
            ui.click(&format!("desktop.trash.select.{TARGET}"));
            ui.click("desktop.trash.select_all");
            ui.click("desktop.trash.delete_selected");
            ui.click("desktop.trash.confirm.delete");
        }
        ui.frame();
        ui.shell(|shell, _, cx| {
            assert!(shell.state.store.get_doc(TARGET).is_none());
            assert!(shell.editor_host().pane_entity(visible).is_none());
            assert!(shell.editor_host().pane_entity(parked.1).is_none());
            let parked_pane = &shell.state.split.app_tab_split_panes(parked.0)[0];
            assert!(
                parked_pane
                    .tabs
                    .iter()
                    .all(|tab| tab.route == DesktopRoute::AllDocs)
            );
            assert!(
                shell
                    .state
                    .split
                    .panes
                    .iter()
                    .all(|pane| pane.active_route().doc_id() != Some(TARGET))
            );
            assert!(
                shell
                    .state
                    .split
                    .history_entries()
                    .all(|entry| entry.target.doc_id() != Some(TARGET))
            );
            shell.state.navigate_active_pane(DesktopRoute::AllDocs);
            shell
                .state
                .navigate_active_pane(DesktopRoute::Doc(TARGET.into()));
            shell.state.open_doc_in_active_pane(TARGET);
            shell.state.open_doc_in_split(TARGET);
            shell
                .state
                .open_doc_in_split_with_mode(TARGET.into(), DocViewMode::Page);
            shell.state.open_peek_view(TARGET);
            assert!(!shell.state.peek_view.is_open());
            assert_eq!(
                shell.state.split.active().active_route(),
                &DesktopRoute::AllDocs
            );
            assert_eq!(shell.state.split.panes.len(), 2);
            shell.save_local_workspaces();
            cx.notify();
        });
        drop(ui);
        let (cold, _) =
            DesktopAppState::open_local(&disk.0.borrow(), ThemeMode::Light, DATE, NOW).unwrap();
        assert!(cold.store.get_doc(TARGET).is_none());
        let ui = Workbench::new(cold);
        ui.shell(|shell, _, _| {
            assert!(!shell.state.peek_view.is_open());
            assert!(shell.editor_host().peek_entity().is_none());
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(SOURCE)
            );
        });
    }
}

#[test]
fn peek_promotes_focus_to_the_current_or_new_split_editor() {
    for (control, split) in [
        ("desktop.peek.open_current", false),
        ("desktop.peek.open_split", true),
    ] {
        let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
        ui.click_paragraph();
        ui.click_reference(true);
        ui.click(control);
        ui.input(|input| input.replace_text_in_range(None, "AFTER-PROMOTION"));
        ui.frame();
        ui.shell(|shell, _, _| {
            assert_eq!(shell.state.split.is_split(), split);
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(TARGET)
            );
            assert!(!shell.state.peek_view.is_open());
        });
        assert!(ui.has_text(TARGET, "AFTER-PROMOTION"));
        assert!(!ui.has_text(SOURCE, "AFTER-PROMOTION"));
    }
}

#[test]
fn retargeting_peek_cancels_preedit_and_escape_restores_the_original_editor() {
    const RETARGETED: &str = "doc-journal-today";
    let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
    ui.click_paragraph();
    let source_focus = ui.input(|input| input.focus_id().unwrap());
    let source = ui.update(SOURCE);
    ui.click_reference(true);
    let first = ui.update(TARGET);
    ui.input(|input| {
        input.replace_and_mark_text_in_range(None, "discard-on-retarget", None);
        assert!(input.marked_text_range().is_some());
    });
    ui.shell(|shell, _, cx| {
        shell.state.open_peek_view(RETARGETED);
        cx.notify();
    });
    ui.frame();
    ui.input(|input| {
        assert_eq!(input.marked_text_range(), None);
        input.replace_text_in_range(None, "AFTER-RETARGET");
    });
    ui.frame();
    assert!(ui.has_text(RETARGETED, "AFTER-RETARGET"));
    assert_eq!(ui.update(TARGET), first);

    ui.escape();
    ui.shell(|shell, _, _| assert!(!shell.state.peek_view.is_open()));
    assert_eq!(ui.input(|input| input.focus_id()), Some(source_focus));
    assert_eq!(ui.update(SOURCE), source);
}

#[test]
fn escape_dismisses_ime_or_slash_before_closing_peek_and_restoring_source() {
    for slash_menu in [false, true] {
        let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
        ui.click_paragraph();
        let source_focus = ui.input(|input| input.focus_id().expect("source focus"));
        let target = ui.update(TARGET);
        ui.click_reference(true);
        let peek_focus = ui.input(|input| input.focus_id().expect("peek focus"));
        assert_ne!(peek_focus, source_focus);

        if slash_menu {
            ui.shell(|shell, window, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                peek.update(cx, |view, cx| {
                    view.dispatch_overlay(
                        OverlayEvent::OpenSlashMenu {
                            block_id: "p-sync".to_owned(),
                            utf16_offset: 0,
                            anchor: None,
                        },
                        window,
                        cx,
                    );
                    assert!(view.overlays().slash_menu().is_some());
                });
            });
        } else {
            ui.input(|input| {
                input.replace_and_mark_text_in_range(None, "編集中", Some(3..3));
                assert!(input.marked_text_range().is_some());
            });
        }
        ui.frame();

        ui.escape();
        ui.shell(|shell, _, cx| {
            assert!(shell.state.peek_view.is_open());
            let peek = shell.editor_host().peek_entity().unwrap();
            assert!(peek.read(cx).overlays().slash_menu().is_none());
        });
        ui.input(|input| {
            assert_eq!(input.marked_text_range(), None);
            assert_eq!(input.focus_id(), Some(peek_focus));
        });
        assert_eq!(ui.update(TARGET), target);

        ui.escape();
        ui.shell(|shell, _, _| assert!(!shell.state.peek_view.is_open()));
        assert_eq!(ui.input(|input| input.focus_id()), Some(source_focus));
    }
}

#[derive(Clone, Copy, Debug)]
enum PeekControl {
    MoreViews,
    CalloutPicker,
    Caption,
    CodeLanguage,
}

impl PeekControl {
    fn open(self, ui: &Workbench) {
        match self {
            Self::MoreViews => {
                ui.shell(|shell, _, cx| {
                    let peek = shell.editor_host().peek_entity().unwrap();
                    peek.update(cx, |view, cx| {
                        view.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut(TARGET).unwrap();
                            let views = (0..8)
                                .map(|index| DatabaseViewSpec {
                                    id: format!("view-{index}"),
                                    name: format!("Planning and delivery tracker {index}"),
                                    mode: "table".into(),
                                    raw: serde_json::json!({ "columns": [] }),
                                })
                                .collect();
                            page.add_block(
                                "peek-db",
                                BlockSpec::Database(DatabaseSpec {
                                    title: "Planning".into(),
                                    views,
                                    ..Default::default()
                                }),
                                Some("note-sync"),
                                Some(0),
                                70,
                            )
                            .unwrap();
                        });
                    });
                });
                ui.frame();
                let center = ui.shell(|shell, window, cx| {
                    let peek = shell.editor_host().peek_entity().unwrap();
                    let (center, open) = peek
                        .read(cx)
                        .database_view_overflow_control("peek-db", window)
                        .expect("N More trigger");
                    assert!(!open);
                    center
                });
                ui.window.simulate_click(center);
            }
            Self::CalloutPicker => {
                ui.shell(|shell, _, cx| {
                    let peek = shell.editor_host().peek_entity().unwrap();
                    peek.update(cx, |view, cx| {
                        view.edit_document(cx, |doc| {
                            let page = doc.workspace.page_mut(TARGET).unwrap();
                            page.add_block(
                                "peek-callout",
                                BlockSpec::Callout {
                                    icon: "💡".into(),
                                    background_color: None,
                                },
                                Some("note-sync"),
                                None,
                                70,
                            )
                            .unwrap();
                            page.add_block(
                                "peek-callout-text",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Project note".into(),
                                },
                                Some("peek-callout"),
                                None,
                                71,
                            )
                            .unwrap();
                        });
                    });
                });
                ui.frame();
                ui.click("page.block.peek-callout.callout_icon");
                ui.shell(|shell, _, cx| {
                    let peek = shell.editor_host().peek_entity().unwrap();
                    assert!(peek.read(cx).block_selection().is_empty());
                });
            }
            Self::Caption | Self::CodeLanguage => {
                let position = ui.shell(|shell, window, cx| {
                    let peek = shell.editor_host().peek_entity().unwrap();
                    let editor = peek.read(cx);
                    let layout = editor.flow_layout().unwrap();
                    let block = layout.block("code-sync").unwrap();
                    let (origin, size) = editor.canvas_rect(window);
                    let col = page_geometry_with_full_width(
                        size.width.into(),
                        editor.is_current_page_full_width(),
                    );
                    point(
                        origin.x + px(col.column_x + block.x + 50.0),
                        origin.y + px(block.y - editor.scroll_offset() + 24.0),
                    )
                });
                ui.window
                    .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }));
                ui.frame();
                ui.click(if matches!(self, Self::Caption) {
                    "page.block.code-sync.caption_btn"
                } else {
                    "page.block.code-sync.language"
                });
            }
        }
        ui.frame();
    }

    fn is_open(self, ui: &Workbench) -> bool {
        ui.shell(|shell, window, cx| {
            assert!(
                shell.state.peek_view.is_open(),
                "{self:?} must keep Peek open"
            );
            let peek = shell.editor_host().peek_entity().unwrap();
            let editor = peek.read(cx);
            match self {
                Self::MoreViews => {
                    editor
                        .database_view_overflow_control("peek-db", window)
                        .unwrap()
                        .1
                }
                Self::CalloutPicker => window
                    .frame_snapshot()
                    .elements
                    .contains_key("overlay.callout_icon_picker"),
                Self::Caption => editor.active_caption_editor().is_some(),
                Self::CodeLanguage => editor.overlays().code_lang_picker().is_some(),
            }
        })
    }
}

#[test]
fn escape_dismisses_clicked_control_before_closing_peek_and_restoring_source() {
    for control in [
        PeekControl::MoreViews,
        PeekControl::CalloutPicker,
        PeekControl::Caption,
        PeekControl::CodeLanguage,
    ] {
        let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
        ui.click_paragraph();
        let source_focus = ui.input(|input| input.focus_id().expect("source editor focus"));
        ui.click_reference(true);
        let peek_focus = ui.input(|input| input.focus_id().expect("Peek editor focus"));

        control.open(&ui);
        assert!(control.is_open(&ui), "{control:?} opened by click");

        ui.escape();
        ui.frame();
        assert!(!control.is_open(&ui), "Escape dismisses {control:?}");
        assert_eq!(ui.input(|input| input.focus_id()), Some(peek_focus));

        ui.escape();
        ui.frame();
        ui.shell(|shell, _, _| assert!(!shell.state.peek_view.is_open()));
        assert_eq!(ui.input(|input| input.focus_id()), Some(source_focus));
    }
}

#[test]
fn escape_cancels_callout_picker_composition_before_dismissing_the_picker() {
    let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
    ui.click_paragraph();
    let source_focus = ui.input(|input| input.focus_id());
    ui.click_reference(true);
    let peek_focus = ui.input(|input| input.focus_id());
    let control = PeekControl::CalloutPicker;
    control.open(&ui);
    let picker_focus = ui.input(|input| {
        input.replace_and_mark_text_in_range(None, "月🌙", Some(3..3));
        assert!(input.marked_text_range().is_some());
        input.focus_id().expect("picker input focus")
    });
    assert_ne!(Some(picker_focus), peek_focus);

    ui.escape();
    ui.frame();
    assert!(control.is_open(&ui));
    ui.input(|input| {
        assert_eq!(input.marked_text_range(), None);
        assert_eq!(input.focus_id(), Some(picker_focus));
    });

    ui.escape();
    ui.frame();
    assert!(!control.is_open(&ui));
    assert_eq!(ui.input(|input| input.focus_id()), peek_focus);

    ui.escape();
    ui.frame();
    ui.shell(|shell, _, _| assert!(!shell.state.peek_view.is_open()));
    assert_eq!(ui.input(|input| input.focus_id()), source_focus);
}

#[cfg(test)]
mod table_cell_escape {
    use blocksuite_editor::database::DatabaseAuthoringHitKind;
    use blocksuite_playground_doc::schema::DatabaseColumnSpec;

    use super::*;

    #[test]
    fn escape_exits_table_cell_edit_then_navigation_before_closing_peek() {
        const TABLE: &str = "peek-db";
        const ROW: &str = "peek-row";
        const COLUMN: &str = "title";

        let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
        ui.click_paragraph();
        let source_focus = ui.input(|input| input.focus_id().expect("source editor focus"));
        ui.click_reference(true);

        let peek = ui.shell(|shell, _, cx| {
            let peek = shell.editor_host().peek_entity().expect("Peek editor");
            peek.update(cx, |view, cx| {
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut(TARGET).unwrap();
                    page.add_block(
                        TABLE,
                        BlockSpec::Database(DatabaseSpec {
                            title: "Planning".into(),
                            columns: vec![DatabaseColumnSpec {
                                id: COLUMN.into(),
                                column_type: "title".into(),
                                name: "Title".into(),
                                data: serde_json::json!({}),
                            }],
                            views: vec![DatabaseViewSpec {
                                id: "table".into(),
                                name: "Table".into(),
                                mode: "table".into(),
                                raw: serde_json::json!({ "columns": [{ "id": COLUMN, "width": 160 }] }),
                            }],
                            ..Default::default()
                        }),
                        Some("note-sync"),
                        Some(0),
                        70,
                    )
                    .unwrap();
                    page.add_block(
                        ROW,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Project note".into(),
                        },
                        Some(TABLE),
                        None,
                        71,
                    )
                    .unwrap();
                });
            });
            peek
        });
        ui.frame();

        let position = ui.shell(|_, window, cx| {
            let (x, y) = peek
                .read(cx)
                .database_authoring_hit_screen_center(TABLE, window, |hit| {
                    matches!(
                        hit,
                        DatabaseAuthoringHitKind::EditCell { row_id, column_id, .. }
                            if row_id == ROW && column_id == COLUMN
                    )
                })
                .expect("Title cell hit target");
            point(px(x), px(y))
        });
        ui.window.simulate_click(position);
        ui.frame();

        for (open, editing, focused_cell) in [
            (true, true, Some((ROW, COLUMN))),
            (true, false, Some((ROW, COLUMN))),
            (true, false, None),
            (false, false, None),
        ] {
            ui.shell(|shell, window, cx| {
                assert_eq!(shell.state.peek_view.is_open(), open);
                assert_eq!(
                    window
                        .frame_snapshot()
                        .elements
                        .contains_key("page.database_cell_focus"),
                    editing,
                );
                assert_eq!(peek.read(cx).database_focused_cell(TABLE), focused_cell);
            });
            if open {
                ui.escape();
                ui.frame();
            }
        }

        assert_eq!(ui.input(|input| input.focus_id()), Some(source_focus));
    }

    #[test]
    fn escape_closes_peek_without_an_editor_transient() {
        let ui = Workbench::new(DesktopAppState::seed_showcase(ThemeMode::Light, DATE));
        ui.click_paragraph();
        let source_focus = ui.input(|input| input.focus_id().expect("source editor focus"));
        ui.click_reference(true);
        ui.shell(|shell, _, _| assert!(shell.state.peek_view.is_open()));

        ui.escape();
        ui.frame();

        ui.shell(|shell, _, _| assert!(!shell.state.peek_view.is_open()));
        assert_eq!(ui.input(|input| input.focus_id()), Some(source_focus));
    }
}

#[test]
fn center_peek_follows_page_width_changes_while_open() {
    use crate::doc_store::PageWidth;

    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, DATE);
    assert!(state.store.set_doc_page_width(TARGET, PageWidth::Full));
    state.open_peek_view(TARGET);
    let ui = Workbench::new(state);
    let assert_width = |full_width| {
        ui.shell(|shell, window, cx| {
            let entity = shell.editor_host.peek_entity().expect("Peek editor");
            let editor = entity.read(cx);
            assert_eq!(editor.is_current_page_full_width(), full_width);
            let (_, size) = editor.canvas_rect(window);
            let column = page_geometry_with_full_width(size.width.into(), full_width);
            assert_eq!(
                editor.flow_layout().expect("Peek layout").width,
                column.column_width
            );
        });
    };
    assert_width(true);
    for (setting, full_width) in [(PageWidth::Standard, false), (PageWidth::Full, true)] {
        ui.shell(|shell, _, cx| shell.apply_doc_page_width(TARGET, setting, cx));
        ui.frame();
        assert_width(full_width);
    }
}
