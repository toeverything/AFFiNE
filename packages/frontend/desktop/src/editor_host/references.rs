//! Document references in desktop editors.

use std::{
    cell::{Cell, RefCell},
    fmt::Write as _,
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
    peek_view::PeekSelection,
    split_view::{DesktopRoute, DocViewMode, PaneId},
    state::DesktopAppState,
    workbench::{BlockReveal, DesktopShellView},
};

use super::DesktopEditorHost;

const SPLIT_MIN_VIEWPORT_WIDTH: f32 = 640.0;

pub(crate) fn configure_open_doc_host(
    view: &mut PlaygroundView,
    pane_id: Option<PaneId>,
    shell: WeakEntity<DesktopShellView>,
) {
    let in_peek = pane_id.is_none();
    view.set_open_doc_handler(
        move |request: OpenDocRequest, window: &mut Window, app: &mut App| {
            let split_allowed = f32::from(window.viewport_size().width) >= SPLIT_MIN_VIEWPORT_WIDTH;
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
fn percent_encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn desktop_new_tab_url(
    workspace_id: &str,
    doc_id: &str,
    mode: Option<DocViewMode>,
    block_ids: &[String],
    element_ids: &[String],
) -> String {
    let ws = percent_encode_component(workspace_id);
    let doc = percent_encode_component(doc_id);
    let mut url = format!("/desktop/?workspace={ws}&doc={doc}");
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
    if event.modifiers.alt && !event.modifiers.shift {
        return split_wide.then_some(ReferenceOpenMode::SplitView);
    }
    if (event.modifiers.platform || event.modifiers.control) && !event.modifiers.shift {
        return Some(ReferenceOpenMode::NewTab);
    }
    if !is_reference {
        return None;
    }
    if event.modifiers.shift
        && !event.modifiers.alt
        && !event.modifiers.platform
        && !event.modifiers.control
    {
        Some(ReferenceOpenMode::CenterPeek)
    } else if !event.modifiers.shift
        && !event.modifiers.alt
        && !event.modifiers.platform
        && !event.modifiers.control
    {
        Some(ReferenceOpenMode::ActiveView)
    } else {
        None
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
    let split_allowed = f32::from(window.viewport_size().width) >= SPLIT_MIN_VIEWPORT_WIDTH;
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
            let split_allowed = f32::from(window.viewport_size().width) >= SPLIT_MIN_VIEWPORT_WIDTH;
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
        if !self.state.is_openable_doc(&request.doc_id)
            || self.state.store.ensure_doc_hydrated(&request.doc_id) != Ok(true)
        {
            return;
        }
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

        self.sync_editors(cx);
        match request.open_mode {
            ReferenceOpenMode::ActiveView => {
                self.state.peek_view.close();
                if from_peek {
                    self.state.peek_view.focus_pane = Some(self.state.split.active().id);
                }
                let resolved_mode =
                    target_mode.or_else(|| self.state.openable_doc_mode(&request.doc_id));
                let scope = self.state.current_scope();
                self.state.split.active_mut().navigate(
                    scope,
                    DesktopRoute::Doc(request.doc_id.clone()),
                    resolved_mode,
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
                self.state.open_header_doc_in_new_tab(&request.doc_id);
                if let Some(mode) = target_mode {
                    self.state.split.active_mut().set_mode(mode);
                }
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
                let Some(split_mode) =
                    target_mode.or_else(|| self.state.openable_doc_mode(&request.doc_id))
                else {
                    return;
                };
                self.state
                    .open_doc_in_split_with_mode(request.doc_id.clone(), split_mode);
                if let Some(rev) = reveal {
                    self.queue_block_reveal(workspace_id, request.doc_id, rev);
                }
            }
            ReferenceOpenMode::CenterPeek => {
                self.state
                    .open_peek_view_with_mode(&request.doc_id, target_mode);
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

    /// Drops the pane editors of deleted documents and the peek editor of a trashed or deleted
    /// document. A pane keeps showing a trashed document as a read-only preview.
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
        self.pane_editors.retain(|_, mounted| {
            let keep = &mounted.workspace_id != workspace
                || state.store.get_doc(&mounted.doc_id).is_some();
            if !keep {
                mounted.entity.read(cx).clear_wasm_html_embeds();
            }
            keep
        });
        if self.peek_editor.as_ref().is_some_and(|mounted| {
            &mounted.workspace_id != workspace || !state.is_openable_doc(&mounted.doc_id)
        }) && let Some(mounted) = self.peek_editor.take()
        {
            mounted.entity.read(cx).clear_wasm_html_embeds();
        }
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
}
