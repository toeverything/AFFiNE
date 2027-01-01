//! Confirm creation before adding a document to the current collection.

use std::rc::Rc;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, FocusHandle, InteractiveElement,
    KeyDownEvent, ParentElement, SnapshotId, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px, svg,
};
use ui_tokens::ThemeMode;

use super::Controls;
use crate::{
    DesktopPalette, PLUS_ICON_SVG,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    split_view::DesktopRoute,
    views_extra::register_explorer_modal,
};

pub(super) struct CollectionCreate {
    pending: Option<(String, DocMode)>,
    focus: FocusHandle,
    buttons: ConfirmFocus,
    scroll: OverlayScroll,
}

impl CollectionCreate {
    pub(super) fn is_open(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn keyed(
        location: &super::PaneLocation,
        window: &mut Window,
        app: &mut App,
    ) -> Entity<Self> {
        window.use_keyed_state(
            location.key("desktop.explorer.collection_create"),
            app,
            |_, cx| Self {
                pending: None,
                focus: cx.focus_handle(),
                buttons: ConfirmFocus::new(cx),
                scroll: OverlayScroll::default(),
            },
        )
    }

    fn open(controls: &Controls, id: String, mode: DocMode, window: &mut Window, app: &mut App) {
        let prompt = &controls.collection_create;
        let focus = prompt.update(app, |prompt, cx| {
            prompt.pending = Some((id, mode));
            prompt.scroll = OverlayScroll::default();
            cx.notify();
            prompt.buttons.initial(true).clone()
        });
        let (weak, location) = (prompt.downgrade(), controls.location.clone());
        register_explorer_modal(
            &controls.shell,
            prompt.entity_id(),
            move |shell, app| {
                weak.upgrade()?.read(app).pending.as_ref()?;
                Some(location.pane_index(shell).is_some())
            },
            app,
        );
        window.focus(&focus, app);
    }
}

impl Controls {
    pub(super) fn new_doc(
        &self,
        mode: Option<DocMode>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let collection = match &self.location.route {
            DesktopRoute::Collection(id) => Some(id.clone()),
            _ => None,
        };
        self.create_doc(collection, mode)
    }

    pub(super) fn create_doc(
        &self,
        collection: Option<String>,
        mode: Option<DocMode>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, window, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            let shell = this.shell.read(app);
            if shell.is_workspace_readonly() {
                return;
            }
            let mode =
                mode.unwrap_or_else(|| crate::settings_modal::new_doc_default_mode(&shell.state));
            if let Some(id) = &collection {
                if this.location.pane_index(shell).is_some() {
                    CollectionCreate::open(&this, id.clone(), mode, window, app);
                }
                return;
            }
            this.shell.update(app, |shell, cx| {
                let Some(index) = this.location.pane_index(shell) else {
                    return;
                };
                shell.sync_editors(cx);
                shell.state.split.focus_pane(index);
                let doc_id = shell.state.create_new_doc(mode);
                if !doc_id.is_empty() {
                    shell.flush_persistence();
                }
                cx.notify();
            });
        }
    }

    pub(super) fn new_doc_with_tag(
        &self,
        tag_id: String,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, _, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            this.shell.update(app, |shell, cx| {
                if shell.is_workspace_readonly() {
                    return;
                }
                let Some(index) = this.location.pane_index(shell) else {
                    return;
                };
                let mode = crate::settings_modal::new_doc_default_mode(&shell.state);
                shell.sync_editors(cx);
                shell.state.split.focus_pane(index);
                let doc_id = shell.state.create_new_doc(mode);
                if !doc_id.is_empty() {
                    super::update_tag(&mut shell.state, &doc_id, &tag_id, true);
                    shell.flush_persistence();
                }
                cx.notify();
            });
        }
    }
}

fn finish(
    controls: &Controls,
    prompt: &Entity<CollectionCreate>,
    accepted: bool,
    window: &mut Window,
    app: &mut App,
) {
    let mode = prompt.update(app, |prompt, cx| {
        cx.notify();
        prompt.pending.take()
    });
    window.focus(&controls.focus, app);
    let (true, Some((collection_id, mode))) = (accepted, mode) else {
        return;
    };
    controls.shell.update(app, |shell, cx| {
        let Some(index) = controls.location.pane_index(shell) else {
            return;
        };
        if shell.is_workspace_readonly() {
            return;
        }
        shell.sync_editors(cx);
        shell.state.split.focus_pane(index);
        let id = shell.state.create_new_doc(mode);
        if id.is_empty() {
            return;
        }
        if shell
            .state
            .store
            .add_doc_to_collection(&collection_id, &id)
            .is_err()
        {
            shell.state.trash_doc(&id);
            shell
                .state
                .navigate_active_pane(controls.location.route.clone());
        }
        shell.flush_persistence();
        cx.notify();
    });
}

pub(super) fn add_doc_button(
    id: impl Into<ElementId>,
    snapshot: SnapshotId,
    controls: &Controls,
    collection_id: &str,
    palette: DesktopPalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
        .size(px(24.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .tab_stop(true)
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_overlay))
        .on_click(controls.create_doc(Some(collection_id.to_owned()), None))
        .child(
            svg()
                .data(PLUS_ICON_SVG)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
}

pub(super) fn render(
    controls: &Controls,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    window: &Window,
    app: &App,
) -> Option<AnyElement> {
    let prompt = &controls.collection_create;
    let state = prompt.read(app);
    state.pending.as_ref()?;
    let action = |accepted| -> ConfirmAction {
        let (controls, prompt) = (controls.clone(), prompt.clone());
        Rc::new(move |window, app| finish(&controls, &prompt, accepted, window, app))
    };
    let dismiss = action(false);
    let accept = action(true);
    let keys = {
        let (dismiss, accept, buttons) = (dismiss.clone(), accept.clone(), state.buttons.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| match confirm_key(
            &buttons, writable, event, window, app,
        ) {
            Some(ConfirmKey::Dismiss) => dismiss(window, app),
            Some(ConfirmKey::Confirm) => accept(window, app),
            None => {}
        }
    };
    let viewport = window.viewport_size();
    let language = &controls.shell.read(app).state.display_language;
    let locale = controls.shell.read(app).state.locale();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.explorer.collection_create",
            close: "desktop.explorer.collection_create.close",
            cancel: "desktop.explorer.collection_create.cancel",
            confirm: "desktop.explorer.collection_create.confirm",
            close_icon: ui::snap_id!("desktop.explorer.collection_create.close.icon"),
            title: ui::snap_id!("desktop.explorer.collection_create.title"),
            body: ui::snap_id!("desktop.explorer.collection_create.body"),
            description: ui::snap_id!("desktop.explorer.collection_create.description"),
        },
        title: Key::ShellWorkbenchCollectionAddDocTitle.t(locale).into(),
        description: Key::ShellWorkbenchCollectionAddDocDesc.t(locale).into(),
        confirm_label: Key::ShellWorkbenchConfirm.t(locale).into(),
        language,
        writable,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: controls.shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render_primary(Key::ShellWorkbenchCancel.t(locale), Some(window));
    let layer = div()
        .id("desktop.explorer.collection_create.layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.explorer.collection_create.backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::rc::Rc;

    use ui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
    use ui_tokens::ThemeMode;

    use super::super::tests::ExplorerTestLocalStore;
    use crate::{DesktopAppState, DesktopRoute, editor_host::tests::open_test_shell};

    #[test]
    fn collection_editor_save_and_explorer_new_doc_flush_persistence_without_frame_and_keep_modal_on_failure()
     {
        const NOW_MS: i64 = 1_796_385_600_000;
        let local = Rc::new(ExplorerTestLocalStore::default());

        let stored = local.docs.borrow().clone();
        let (state, sessions) =
            DesktopAppState::open_local(&stored, ThemeMode::Light, "2026-12-04", NOW_MS)
                .expect("open local");
        let (_platform, app, handle, window) = open_test_shell(state, 1280, 800);

        let click_without_frame = |id: &str| {
            let bounds = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| {
                        window.frame_snapshot().elements[id].bounds
                    })
                    .expect("snapshot bounds")
            });
            let pos = point(
                ui::px(bounds.x + bounds.width / 2.0),
                ui::px(bounds.y + bounds.height / 2.0),
            );
            window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }));
            window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }));
        };

        let (col_id, tag_id) = app.update(|cx| {
            handle
                .update(cx, |s, _, cx| {
                    s.bind_local_workspaces(sessions, local.clone(), NOW_MS, cx);
                    assert!(s.state.store.create_collection("Alpha"));
                    let col_id = s
                        .state
                        .store
                        .collections
                        .last()
                        .expect("collection")
                        .id
                        .clone();
                    assert!(s.state.store.create_tag("Urgent"));
                    let tag_id = s
                        .state
                        .store
                        .views()
                        .tags
                        .last()
                        .expect("tag")
                        .definition
                        .id
                        .clone();
                    s.flush_persistence();
                    assert!(s.state.open_collection_editor(&col_id, None));
                    cx.notify();
                    (col_id, tag_id)
                })
                .expect("setup")
        });
        window.request_frame();

        // 0. Saving an unchanged collection (A -> A) closes the modal without rewriting disk.
        let writes_before = local
            .docs
            .borrow()
            .values()
            .flatten()
            .map(|(_, v)| v.len())
            .sum::<usize>();
        click_without_frame("desktop.collection_editor.save");
        app.update(|cx| {
            handle
                .update(cx, |s, _, cx| {
                    assert!(
                        s.state.collection_editor.is_none(),
                        "unchanged A -> A save must close the collection editor modal"
                    );
                    assert!(s.state.open_collection_editor(&col_id, None));
                    s.state.collection_editor.as_mut().unwrap().value.name = "Beta".into();
                    cx.notify();
                })
                .expect("check unchanged save");
        });
        let writes_after_unchanged = local
            .docs
            .borrow()
            .values()
            .flatten()
            .map(|(_, v)| v.len())
            .sum::<usize>();
        assert_eq!(
            writes_after_unchanged, writes_before,
            "unchanged A -> A save must not rewrite persistence"
        );
        window.request_frame();

        // 1. Clicking Save in collection editor (A -> B) must flush immediately without waiting
        //    for another render frame.
        click_without_frame("desktop.collection_editor.save");
        app.update(|cx| {
            handle
                .update(cx, |s, _, _| {
                    assert!(s.state.collection_editor.is_none());
                })
                .expect("check closed");
        });
        let (reopened, _) = DesktopAppState::open_local(
            &local.docs.borrow().clone(),
            ThemeMode::Light,
            "2026-12-04",
            NOW_MS,
        )
        .expect("reopen after collection save");
        assert_eq!(
            reopened
                .store
                .collections
                .iter()
                .find(|c| c.id == col_id)
                .map(|c| c.name.as_str()),
            Some("Beta"),
            "collection editor Save must flush persistence immediately without a subsequent frame"
        );

        // 2. If the collection no longer exists (deleted concurrently), Save must keep the modal
        //    open and preserve the user's draft instead of silently closing it.
        app.update(|cx| {
            handle
                .update(cx, |s, _, cx| {
                    assert!(s.state.open_collection_editor(&col_id, None));
                    s.state.collection_editor.as_mut().unwrap().value.name = "Gamma".into();
                    assert!(s.state.store.delete_collection(&col_id));
                    cx.notify();
                })
                .expect("setup failed save");
        });
        window.request_frame();
        click_without_frame("desktop.collection_editor.save");
        let docs_before = app.update(|cx| {
            handle
                .update(cx, |s, _, cx| {
                    assert_eq!(
                        s.state
                            .collection_editor
                            .as_ref()
                            .map(|e| e.value.name.as_str()),
                        Some("Gamma"),
                        "failed save_collection_editor must keep the modal open and preserve draft"
                    );
                    s.state.collection_editor = None;
                    s.state.navigate_active_pane(DesktopRoute::AllDocs);
                    s.flush_persistence();
                    cx.notify();
                    s.state.store.visible_docs().len()
                })
                .expect("check failed save")
        });
        window.request_frame();

        // 3. Clicking `New doc` in AllDocs (`collection_create.rs::create_doc`) must flush
        //    persistence immediately without a subsequent frame.
        click_without_frame("desktop.explorer.new_doc");
        let (reopened, _) = DesktopAppState::open_local(
            &local.docs.borrow().clone(),
            ThemeMode::Light,
            "2026-12-04",
            NOW_MS,
        )
        .expect("reopen after create_doc");
        assert_eq!(
            reopened.store.visible_docs().len(),
            docs_before + 1,
            "collection_create::create_doc must flush persistence immediately without a frame"
        );

        // 4. Clicking `New doc` in an empty Tag view (`collection_create.rs::new_doc_with_tag`)
        //    must flush both the created doc and its tag immediately without a subsequent frame.
        app.update(|cx| {
            handle
                .update(cx, |s, _, cx| {
                    s.state
                        .navigate_active_pane(DesktopRoute::Tag(tag_id.clone()));
                    cx.notify();
                })
                .expect("navigate tag");
        });
        window.request_frame();
        click_without_frame("desktop.explorer.tag.new_doc");
        let (reopened, _) = DesktopAppState::open_local(
            &local.docs.borrow().clone(),
            ThemeMode::Light,
            "2026-12-04",
            NOW_MS,
        )
        .expect("reopen after new_doc_with_tag");
        assert_eq!(
            reopened.store.visible_docs().len(),
            docs_before + 2,
            "collection_create::new_doc_with_tag must flush the new doc immediately"
        );
        assert!(
            reopened
                .store
                .visible_docs()
                .iter()
                .any(|doc| doc.tags.contains(&tag_id)),
            "collection_create::new_doc_with_tag must flush the doc's tag immediately"
        );
    }
}
