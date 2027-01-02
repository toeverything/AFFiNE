//! Document references in desktop editors.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use playground::{
    PlaygroundView,
    overlays::{OpenDocRequest, ReferenceHit, ReferenceOpenMode},
};
use ui::{
    App, Context, Div, Entity, EntityId, InteractiveElement, MouseButton, MouseDownEvent,
    MouseUpEvent, WeakEntity, Window,
};

use crate::{
    open_mode::{
        OpenMode, SPLIT_BREAKPOINT, click_open_mode, percent_encode_component, route_web_tab_url,
    },
    peek_view::PeekSelection,
    split_view::{DesktopRoute, DocViewMode, PaneId},
    state::DesktopAppState,
    workbench::{BlockReveal, DesktopShellView},
};

use super::DesktopEditorHost;

pub(crate) fn configure_open_doc_host(
    view: &mut PlaygroundView,
    pane_id: Option<PaneId>,
    shell: WeakEntity<DesktopShellView>,
) {
    let in_peek = pane_id.is_none();
    view.set_open_doc_handler(
        move |request: OpenDocRequest, window: &mut Window, app: &mut App| {
            let split_allowed = window.viewport_size().width >= SPLIT_BREAKPOINT;
            let shell = shell.clone();
            app.defer(move |app| {
                let _ = shell.update(app, |shell, cx| {
                    shell.open_editor_reference_request(pane_id, request, split_allowed, cx);
                });
            });
        },
    );
    view.set_open_doc_host_caps(true, true, true, true, in_peek);
    view.set_edgeless_inside_peek(in_peek);
}

pub(crate) fn reference_modifiers<E>(
    shift: Rc<Cell<bool>>,
) -> impl Fn(&E, &mut ui::Window, &mut ui::App) {
    move |_, window, app| {
        if window.modifiers().shift {
            shift.set(true);
            let shift = shift.clone();
            app.defer(move |_| shift.set(false));
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn desktop_new_tab_url(
    workspace_id: &str,
    doc_id: &str,
    mode: Option<DocViewMode>,
    block_ids: &[String],
    element_ids: &[String],
) -> String {
    let mut url = route_web_tab_url(workspace_id, &DesktopRoute::Doc(doc_id.to_owned()))
        .expect("document route always has a web tab URL");
    if let Some(mode) = mode {
        let mode_str = match mode {
            DocViewMode::Page => "page",
            DocViewMode::Edgeless => "edgeless",
        };
        url.push_str("&mode=");
        url.push_str(mode_str);
    }
    let encode_list = |ids: &[String]| -> Option<String> {
        let encoded: Vec<String> = ids
            .iter()
            .filter(|id| !id.is_empty())
            .map(|id| percent_encode_component(id))
            .collect();
        (!encoded.is_empty()).then(|| encoded.join(","))
    };
    if let Some(encoded_blocks) = encode_list(block_ids) {
        url.push_str("&blockIds=");
        url.push_str(&encoded_blocks);
    }
    if let Some(encoded_elements) = encode_list(element_ids) {
        url.push_str("&elementIds=");
        url.push_str(&encoded_elements);
    }
    url
}

/// Middle-button press on a document reference. The reference opens in a new tab only when
/// the button is released on the same reference, like a browser `auxclick`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MiddlePress {
    editor: EntityId,
    block_id: String,
    inline_offset: Option<usize>,
}

impl MiddlePress {
    fn of(editor: EntityId, hit: &ReferenceHit) -> Self {
        Self {
            editor,
            block_id: hit.block_id.clone(),
            inline_offset: hit.inline_offset,
        }
    }
}

fn pointer_open_mode(
    event: &MouseDownEvent,
    split_wide: bool,
    is_reference: bool,
) -> Option<ReferenceOpenMode> {
    if event.button != MouseButton::Left {
        return None;
    }
    match click_open_mode(event.modifiers, true, is_reference)? {
        OpenMode::SplitView => split_wide.then_some(ReferenceOpenMode::SplitView),
        OpenMode::NewTab => Some(ReferenceOpenMode::NewTab),
        OpenMode::CenterPeek => Some(ReferenceOpenMode::CenterPeek),
        OpenMode::ActiveView => is_reference.then_some(ReferenceOpenMode::ActiveView),
    }
}

fn open_reference(
    shell: &WeakEntity<DesktopShellView>,
    pane_id: Option<PaneId>,
    mut request: OpenDocRequest,
    open_mode: ReferenceOpenMode,
    window: &mut Window,
    app: &mut App,
) {
    let split_allowed = window.viewport_size().width >= SPLIT_BREAKPOINT;
    request.open_mode = open_mode;
    let _ = shell.update(app, |shell, cx| {
        shell.open_editor_reference_request(pane_id, request, split_allowed, cx);
    });
    window.prevent_default();
    app.stop_propagation();
}

/// Pointer listeners that open `@reference` chips and `EmbedLinkedDoc` cards of `editor` with
/// the desktop modifiers. A middle-button press opens a new tab on its release over the same
/// reference.
pub(crate) fn reference_pointer_listeners(
    surface: Div,
    editor: Entity<PlaygroundView>,
    pane_id: Option<PaneId>,
    shell: WeakEntity<DesktopShellView>,
    middle: Rc<RefCell<Option<MiddlePress>>>,
) -> Div {
    let editor_id = editor.entity_id();
    let down = {
        let editor = editor.clone();
        let shell = shell.clone();
        let middle = middle.clone();
        move |event: &MouseDownEvent, window: &mut Window, app: &mut App| {
            if event.click_count != 1 {
                return;
            }
            let Some(hit) = editor.read(app).reference_hit_at(event.position, window) else {
                if event.button == MouseButton::Middle {
                    middle.replace(None);
                }
                return;
            };
            if event.button == MouseButton::Middle {
                middle.replace(Some(MiddlePress::of(editor_id, &hit)));
                window.prevent_default();
                app.stop_propagation();
                return;
            }
            let split_allowed = window.viewport_size().width >= SPLIT_BREAKPOINT;
            let is_reference = hit.inline_offset.is_some();
            if let Some(open_mode) = pointer_open_mode(event, split_allowed, is_reference) {
                open_reference(&shell, pane_id, hit.request, open_mode, window, app);
            }
        }
    };
    let up = {
        let middle = middle.clone();
        move |event: &MouseUpEvent, window: &mut Window, app: &mut App| {
            if event.button != MouseButton::Middle {
                return;
            }
            let pressed = middle.borrow().clone();
            let Some(press) = pressed.filter(|press| press.editor == editor_id) else {
                return;
            };
            middle.replace(None);
            let Some(hit) = editor.read(app).reference_hit_at(event.position, window) else {
                return;
            };
            if MiddlePress::of(editor_id, &hit) == press {
                open_reference(
                    &shell,
                    pane_id,
                    hit.request,
                    ReferenceOpenMode::NewTab,
                    window,
                    app,
                );
            }
        }
    };
    surface
        .capture_any_mouse_down(down)
        .capture_any_mouse_up(up)
        .on_mouse_up_out(MouseButton::Middle, move |_, _, _| {
            if middle
                .borrow()
                .as_ref()
                .is_some_and(|press| press.editor == editor_id)
            {
                middle.replace(None);
            }
        })
}

impl DesktopShellView {
    pub(super) fn open_editor_reference_request(
        &mut self,
        pane_id: Option<PaneId>,
        request: OpenDocRequest,
        split_allowed: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync_editors(cx);
        self.state.note_missing_target(&request.doc_id);
        let from_peek = pane_id.is_none();
        if let Some(id) = pane_id {
            let Some(index) = self.state.split.panes.iter().position(|pane| pane.id == id) else {
                return;
            };
            self.state.split.focus_pane(index);
        }
        let workspace_id = self.state.store.active_workspace().id.clone();
        let explicit_mode = request.mode.map(|mode| match mode {
            playground::directory::EditorDocMode::Page => DocViewMode::Page,
            playground::directory::EditorDocMode::Edgeless => DocViewMode::Edgeless,
        });
        let reveal =
            (!request.block_ids.is_empty() || !request.element_ids.is_empty()).then(|| {
                if !request.element_ids.is_empty() || explicit_mode == Some(DocViewMode::Edgeless) {
                    BlockReveal::Edgeless {
                        block_ids: request.block_ids.clone(),
                        element_ids: request.element_ids.clone(),
                    }
                } else {
                    BlockReveal::Page(request.block_ids.clone())
                }
            });
        let target_mode = explicit_mode.or_else(|| match &reveal {
            Some(BlockReveal::Edgeless { .. }) => Some(DocViewMode::Edgeless),
            Some(BlockReveal::Page(_) | BlockReveal::Outline(_)) => Some(DocViewMode::Page),
            None => None,
        });
        // Every target opens, as in `0.27.5` `DetailPageWrapper`. A document that still loads
        // shows the loading state until the sync fetches it. A trashed document shows a
        // read-only preview. A missing document shows `DocNotFound`.
        let doc_mode = target_mode
            .or_else(|| self.state.openable_doc_mode(&request.doc_id))
            .unwrap_or(DocViewMode::Page);

        match request.open_mode {
            ReferenceOpenMode::ActiveView => {
                self.state.peek_view.close();
                if from_peek {
                    self.state.peek_view.focus_pane = Some(self.state.split.active().id);
                }
                let scope = self.state.current_scope();
                self.state.split.active_mut().navigate(
                    scope,
                    DesktopRoute::Doc(request.doc_id.clone()),
                    Some(doc_mode),
                );
                if !self.state.web_chrome {
                    self.state.split.sync_app_tab();
                }
                if let Some(rev) = reveal {
                    self.queue_block_reveal(workspace_id, request.doc_id, rev);
                }
            }
            ReferenceOpenMode::NewTab => {
                #[cfg(target_arch = "wasm32")]
                if self.state.web_chrome {
                    let url = desktop_new_tab_url(
                        &workspace_id,
                        &request.doc_id,
                        target_mode,
                        &request.block_ids,
                        &request.element_ids,
                    );
                    self.save_local_workspaces();
                    crate::wasm_entry::open_document_tab(&url, "_blank", "noopener");
                    return;
                }
                if self.state.peek_view.is_open() {
                    self.state.peek_view.close();
                    if from_peek {
                        self.state.peek_view.focus_pane = Some(self.state.split.active().id);
                    }
                }
                self.state
                    .open_route_in_new_app_tab(DesktopRoute::Doc(request.doc_id.clone()), doc_mode);
                if let Some(rev) = reveal {
                    self.queue_block_reveal(workspace_id, request.doc_id, rev);
                }
            }
            ReferenceOpenMode::SplitView => {
                if !split_allowed {
                    return;
                }
                if self.state.peek_view.is_open() {
                    self.state.peek_view.close();
                    if from_peek {
                        self.state.peek_view.focus_pane = Some(self.state.split.active().id);
                    }
                }
                let scope = self.state.current_scope();
                self.state.split.open_in_split(
                    scope,
                    DesktopRoute::Doc(request.doc_id.clone()),
                    doc_mode,
                );
                if let Some(rev) = reveal {
                    self.queue_block_reveal(workspace_id, request.doc_id, rev);
                }
            }
            ReferenceOpenMode::CenterPeek => {
                self.state.open_peek_target(&request.doc_id, target_mode);
                if reveal.is_some()
                    && self.state.peek_view.doc_id.as_deref() == Some(request.doc_id.as_str())
                {
                    self.state.peek_view.pending_selection = Some(PeekSelection {
                        block_ids: request.block_ids,
                        element_ids: request.element_ids,
                    });
                }
            }
        }
        cx.notify();
    }

    pub(super) fn open_editor_reference(
        &mut self,
        pane_id: Option<PaneId>,
        doc_id: &str,
        mode: Option<DocViewMode>,
        peek: bool,
        cx: &mut Context<Self>,
    ) {
        self.open_editor_reference_request(
            pane_id,
            OpenDocRequest {
                doc_id: doc_id.to_owned(),
                mode: mode.map(|m| match m {
                    DocViewMode::Page => playground::directory::EditorDocMode::Page,
                    DocViewMode::Edgeless => playground::directory::EditorDocMode::Edgeless,
                }),
                block_ids: Vec::new(),
                element_ids: Vec::new(),
                open_mode: if peek {
                    ReferenceOpenMode::CenterPeek
                } else {
                    ReferenceOpenMode::ActiveView
                },
            },
            false,
            cx,
        );
    }
}

impl DesktopEditorHost {
    pub(crate) fn rendered_pane_entity(&self, id: PaneId) -> Option<Entity<PlaygroundView>> {
        if !self.rendered_panes_this_frame.contains(&id) {
            return None;
        }
        self.pane_entity(id)
    }

    /// Flush edits that an observer has not seen before replacing or dropping an editor.
    pub(crate) fn has_editor_to_flush(&self, state: &DesktopAppState) -> bool {
        let workspace = &state.store.active_workspace().id;
        self.pane_editors.iter().any(|(id, mounted)| {
            let Some(pane) = state.split.mounted_panes().find(|pane| pane.id == *id) else {
                return true;
            };
            let current_workspace = &mounted.workspace_id == workspace;
            (current_workspace
                && state
                    .store
                    .get_doc(&mounted.doc_id)
                    .is_none_or(|entry| entry.revision > mounted.last_synced_store_rev))
                || (self.rendered_panes_this_frame.contains(id)
                    && (!current_workspace
                        || pane.active_route().doc_id() != Some(mounted.doc_id.as_str())))
        }) || self.peek_editor.as_ref().is_some_and(|mounted| {
            &mounted.workspace_id != workspace
                || state.store.get_doc(&mounted.doc_id).is_none()
                || state
                    .store
                    .get_doc(&mounted.doc_id)
                    .is_some_and(|entry| entry.revision > mounted.last_synced_store_rev)
                || (self.peek_rendered_this_frame
                    && state.peek_view.doc_id.as_deref() != Some(mounted.doc_id.as_str()))
        })
    }

    /// Drops the editors of deleted documents. A pane and the peek keep showing a trashed
    /// document as a read-only preview.
    pub(crate) fn retain_openable_editors(&mut self, state: &DesktopAppState, cx: &App) {
        if self.last_state_today_text != state.today_date {
            self.last_state_today_text.clone_from(&state.today_date);
            let state_today = affine_client::domain::CivilDate::parse(&state.today_date);
            if state_today != self.last_state_today {
                self.last_state_today = state_today;
                self.today = state_today;
            }
        }
        let workspace = &state.store.active_workspace().id;
        let deferred = &mut self.deferred_local_updates;
        self.pane_editors.retain(|_, mounted| {
            let keep = &mounted.workspace_id != workspace
                || state.store.get_doc(&mounted.doc_id).is_some();
            if !keep {
                // Only deleted docs in the active workspace are dropped here; never stash edits
                // for deleted documents.
                mounted.entity.read(cx).clear_wasm_html_embeds();
            }
            keep
        });
        if self.peek_editor.as_ref().is_some_and(|mounted| {
            &mounted.workspace_id != workspace || state.store.get_doc(&mounted.doc_id).is_none()
        }) && let Some(mounted) = self.peek_editor.take()
        {
            if &mounted.workspace_id != workspace {
                Self::stash_unapplied_local_edits(deferred, &mounted, cx);
            }
            mounted.entity.read(cx).clear_wasm_html_embeds();
        }
        deferred.retain(|(ws_id, doc_id, _)| {
            ws_id != workspace || state.store.get_doc(doc_id).is_some()
        });
    }
}

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use affine_client::domain::CivilDate;
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::editor_host::tests::open_test_shell;

    #[test]
    fn editor_date_changes_at_midnight_and_keeps_the_store_date_on_an_unchanged_input() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
        let (_platform, app, _, _window) = open_test_shell(state, 800, 600);
        app.update(|cx| {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-08");
            let mut host = DesktopEditorHost::new();
            for date in ["2026-12-08", "2026-12-09", "2026-02-30"] {
                state.today_date = date.into();
                host.retain_openable_editors(&state, cx);
                assert_eq!(host.today, CivilDate::parse(date));
            }

            host.today = CivilDate::parse("2026-12-10");
            host.retain_openable_editors(&state, cx);
            assert_eq!(host.today, CivilDate::parse("2026-12-10"));
        });
    }

    #[test]
    fn pointer_open_mode_preserves_reference_and_embed_card_semantics() {
        use ui::Modifiers;

        let click = |button, modifiers| MouseDownEvent {
            button,
            modifiers,
            ..Default::default()
        };
        let none = Modifiers::default();
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let cmd_alt = Modifiers {
            platform: true,
            alt: true,
            ..Default::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };

        for (button, modifiers, split_wide, is_reference, expected) in [
            (MouseButton::Right, none, true, true, None),
            (MouseButton::Middle, none, true, true, None),
            (
                MouseButton::Left,
                none,
                true,
                true,
                Some(ReferenceOpenMode::ActiveView),
            ),
            (MouseButton::Left, none, true, false, None),
            (
                MouseButton::Left,
                cmd,
                true,
                true,
                Some(ReferenceOpenMode::NewTab),
            ),
            (
                MouseButton::Left,
                cmd,
                false,
                false,
                Some(ReferenceOpenMode::NewTab),
            ),
            (
                MouseButton::Left,
                alt,
                true,
                false,
                Some(ReferenceOpenMode::SplitView),
            ),
            (MouseButton::Left, alt, false, true, None),
            (
                MouseButton::Left,
                cmd_alt,
                true,
                true,
                Some(ReferenceOpenMode::SplitView),
            ),
            (MouseButton::Left, cmd_alt, false, false, None),
            (
                MouseButton::Left,
                shift,
                true,
                true,
                Some(ReferenceOpenMode::CenterPeek),
            ),
            (MouseButton::Left, shift, true, false, None),
            (MouseButton::Left, cmd_shift, true, true, None),
        ] {
            assert_eq!(
                pointer_open_mode(&click(button, modifiers), split_wide, is_reference),
                expected,
                "{button:?} {modifiers:?} split={split_wide} ref={is_reference}"
            );
        }
    }
}
