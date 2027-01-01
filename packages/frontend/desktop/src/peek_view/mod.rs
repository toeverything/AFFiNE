//! Center Peek shell for the live document preview.

mod controls;
mod info_modal;

use affine_i18n::Key;
use playground::PlaygroundView;
use ui::{
    AnyElement, App, Context, Entity, FocusHandle, Hsla, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, StatefulInteractiveElement, Styled, WeakFocusHandle, Window, div,
    px,
};

use crate::editor_host::DesktopEditorHost;
use crate::{
    DesktopFlexExt, DesktopPalette,
    split_view::{DocViewMode, PaneId},
    state::DesktopAppState,
    workbench::{DesktopShellView, page_header::journal_title},
};

pub(crate) use controls::{TOOLTIP_GAP, anchored_tooltip, tooltip_bubble};
pub(crate) use info_modal::render_peek_doc_info_modal;

/// Actions that promote or dismiss [`PeekViewState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeekAction {
    OpenInCurrentPane,
    OpenInNewTab,
    OpenInSplitView,
    Close,
}

/// Blocks and canvas elements of a link (`blockIds`, `elementIds`) that the peek editor
/// selects once it shows the target document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeekSelection {
    pub block_ids: Vec<String>,
    pub element_ids: Vec<String>,
}

/// State machine for the centered document `PeekView` modal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeekViewState {
    pub doc_id: Option<String>,
    pub source_doc_id: Option<String>,
    pub mode: Option<DocViewMode>,
    pub scroll_y: f32,
    pub info_open: bool,
    pub(crate) focus_pane: Option<PaneId>,
    /// Selection to apply when the peek editor mounts the target.
    pub(crate) pending_selection: Option<PeekSelection>,
    /// Selection retained after mount for Copy link and promotion into the workbench.
    pub(crate) selection: Option<PeekSelection>,
}

impl PeekViewState {
    pub fn is_open(&self) -> bool {
        self.doc_id.is_some()
    }

    pub fn open(&mut self, target_doc_id: impl Into<String>, source_doc_id: Option<String>) {
        self.open_with_mode(target_doc_id, source_doc_id, None);
    }

    pub fn open_with_mode(
        &mut self,
        target_doc_id: impl Into<String>,
        source_doc_id: Option<String>,
        mode: Option<DocViewMode>,
    ) {
        self.doc_id = Some(target_doc_id.into());
        self.source_doc_id = source_doc_id;
        self.mode = mode;
        self.scroll_y = 0.0;
        self.info_open = false;
        self.focus_pane = None;
        self.pending_selection = None;
        self.selection = None;
    }

    pub fn close(&mut self) {
        self.doc_id = None;
        self.source_doc_id = None;
        self.mode = None;
        self.scroll_y = 0.0;
        self.info_open = false;
        self.focus_pane = None;
        self.pending_selection = None;
        self.selection = None;
    }

    pub(crate) fn retained_selection(&self) -> Option<PeekSelection> {
        self.selection
            .clone()
            .or_else(|| self.pending_selection.clone())
    }
}

pub(crate) struct PeekFocus {
    pub(crate) active_pane_focus: FocusHandle,
    pub(crate) editor_scope: FocusHandle,
    pub(crate) info_focus: FocusHandle,
    pub(crate) last_active_pane: Option<PaneId>,
    session: Option<PeekFocusSession>,
}

struct PeekFocusSession {
    workspace: String,
    target: Option<String>,
    source_pane: PaneId,
    source_doc: Option<String>,
    source_focus: Option<WeakFocusHandle>,
}

impl PeekFocus {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            active_pane_focus: cx.focus_handle(),
            editor_scope: cx.focus_handle(),
            info_focus: cx.focus_handle(),
            last_active_pane: None,
            session: None,
        }
    }

    pub(crate) fn mount(
        &mut self,
        state: &mut DesktopAppState,
        host: &mut DesktopEditorHost,
        size: (f32, f32),
        readonly: bool,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) -> Option<Entity<PlaygroundView>> {
        let doc_id = state.peek_view.doc_id.as_deref()?;
        let full_width = state.effective_page_full_width(doc_id);
        let workspace = &state.store.active_workspace().id;
        let source = state.split.active();
        if self
            .session
            .as_ref()
            .is_none_or(|session| &session.workspace != workspace)
        {
            let focused_pane = self
                .last_active_pane
                .filter(|_| self.active_pane_focus.contains_focused(window, cx));
            self.session = Some(PeekFocusSession {
                workspace: workspace.clone(),
                target: None,
                source_pane: source.id,
                source_doc: source.active_route().doc_id().map(ToOwned::to_owned),
                source_focus: window
                    .focused(cx)
                    .filter(|focus| {
                        focused_pane == Some(source.id) && focus != &self.active_pane_focus
                    })
                    .map(|focus| focus.downgrade()),
            });
            cancel_composition(
                host.pane_entity(focused_pane.unwrap_or(source.id)).as_ref(),
                window,
                cx,
            );
        }
        // The session starts also for a target without an editor, so a close restores the focus.
        let session = self.session.as_mut()?;
        let changed = session.target.as_deref() != Some(doc_id);
        if changed {
            cancel_composition(host.peek_entity().as_ref(), window, cx);
            session.target = None;
        }
        let mode = state
            .peek_view
            .mode
            .or_else(|| state.openable_doc_mode(doc_id))?;
        let editor = host.ensure_peek_editor(
            doc_id,
            mode,
            state.theme,
            readonly,
            size.0,
            size.1,
            &mut state.store,
            cx,
        )?;
        let title = state
            .store
            .get_doc(doc_id)
            .filter(|_| mode == DocViewMode::Page)
            .and_then(|entry| entry.meta.journal_date.as_deref())
            .and_then(|date| {
                let column =
                    playground::block_flow::page_geometry_with_full_width(size.0, full_width);
                journal_title::slot(
                    None,
                    state,
                    date,
                    column.column_width,
                    window.layout_direction(),
                )
            });
        host.sync_page_slots(
            None, doc_id, None, title, None, None, full_width, window, cx,
        );
        if changed && !state.peek_view.info_open {
            focus_editor(&editor, window, cx);
            session.target = Some(doc_id.to_owned());
        }
        if let Some(selection) = state.peek_view.pending_selection.take() {
            state.peek_view.selection = Some(selection.clone());
            editor.update(cx, |view, cx| match mode {
                DocViewMode::Page => view.reveal_linked_blocks(selection.block_ids, cx),
                DocViewMode::Edgeless => view.reveal_linked_edgeless_selection(
                    selection.block_ids,
                    selection.element_ids,
                    cx,
                ),
            });
        }
        Some(editor)
    }

    pub(crate) fn cover(&mut self, host: &DesktopEditorHost, window: &mut Window, cx: &mut App) {
        if self
            .session
            .as_mut()
            .and_then(|session| session.target.take())
            .is_some()
        {
            cancel_composition(host.peek_entity().as_ref(), window, cx);
        }
    }

    pub(crate) fn leave(
        &mut self,
        state: &mut DesktopAppState,
        host: &DesktopEditorHost,
        shell_focus: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) {
        let destination = state.peek_view.focus_pane.take();
        let Some(session) = self.session.take() else {
            return;
        };
        cancel_composition(host.peek_entity().as_ref(), window, cx);
        let pane = state.split.panes.iter().find(|pane| {
            if let Some(id) = destination {
                pane.id == id
            } else {
                session.workspace == state.store.active_workspace().id
                    && pane.id == session.source_pane
                    && pane.active_route().doc_id() == session.source_doc.as_deref()
            }
        });
        if let Some(pane) = pane
            && let Some(doc_id) = pane.active_route().doc_id()
            && state.is_openable_doc(doc_id)
            && (destination.is_some() || !state.store.is_readonly_sqlite())
            && let Some(editor) = host.rendered_pane_entity(pane.id)
        {
            if destination.is_none()
                && state.split.active().id == pane.id
                && let Some(focus) = session.source_focus.and_then(|focus| focus.upgrade())
                && self.active_pane_focus.contains(&focus, window)
            {
                window.focus(&focus, cx);
                editor.update(cx, |_, cx| cx.notify());
            } else {
                focus_editor(&editor, window, cx);
            }
        } else {
            window.focus(shell_focus, cx);
        }
    }
}

fn cancel_composition(editor: Option<&Entity<PlaygroundView>>, window: &mut Window, cx: &mut App) {
    if let Some(editor) = editor {
        editor.update(cx, |view, cx| view.cancel_active_composition(window, cx));
    }
}

fn focus_editor(editor: &Entity<PlaygroundView>, window: &mut Window, cx: &mut App) {
    editor.update(cx, |view, cx| {
        if let Some(selection) = view.document_selection().cloned() {
            view.select_document_range(selection, window, cx);
        } else {
            view.focus_first_text_block(window, cx);
        }
    });
}

const CONTROL_SIZE: f32 = 32.0;
const CONTROL_GAP: f32 = 8.0;
const COMPACT_BREAKPOINT: f32 = 640.0;
const MEDIUM_BREAKPOINT: f32 = 1024.0;
const COMPACT_HORIZONTAL_INSET: f32 = 32.0;
const COMPACT_BOTTOM_PADDING: f32 = 32.0;
const COMPACT_CONTROLS_OFFSET: f32 = 48.0;
const MEDIUM_PADDING_RIGHT: f32 = 12.0;
const WIDE_CONTROL_GAP: f32 = 16.0;
const MAX_FIT_WIDTH: f32 = 1248.0;
const WIDE_CONTROL_COUNT: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct PeekLayout {
    compact: bool,
    card_left: f32,
    card_top: f32,
    card_width: f32,
    card_height: f32,
    controls_left: f32,
    controls_top: f32,
    controls_width: f32,
    control_gap: f32,
    controls_max_height: f32,
    scroll_controls: bool,
}

fn peek_layout(vw: f32, vh: f32) -> PeekLayout {
    let compact = vw <= COMPACT_BREAKPOINT;
    if compact {
        let card_width = (vw - COMPACT_HORIZONTAL_INSET).max(0.0).round();
        let container_height = (vh * 0.80).round();
        let card_height = (container_height - COMPACT_BOTTOM_PADDING).max(0.0);
        let card_left = ((vw - card_width) * 0.5).round();
        let card_top = (vh - container_height).max(0.0);
        return PeekLayout {
            compact,
            card_left,
            card_top,
            card_width,
            card_height,
            controls_left: card_left,
            controls_top: (card_top - COMPACT_CONTROLS_OFFSET).max(0.0),
            controls_width: card_width,
            control_gap: CONTROL_GAP,
            controls_max_height: COMPACT_CONTROLS_OFFSET,
            scroll_controls: false,
        };
    }

    let card_height = (vh * 0.90).round();
    let card_top = ((vh - card_height) * 0.5).round();
    let (card_left, card_width, controls_left) = if vw <= MEDIUM_BREAKPOINT {
        let container_width = (vw * 0.90).round();
        let card_left = ((vw - container_width) * 0.5).round();
        let card_width = (container_width - MEDIUM_PADDING_RIGHT).max(0.0);
        (card_left, card_width, card_left + container_width)
    } else {
        let card_width = (vw * 0.90).min(MAX_FIT_WIDTH).round();
        let card_left = ((vw - card_width) * 0.5).round();
        (
            card_left,
            card_width,
            card_left + card_width + WIDE_CONTROL_GAP,
        )
    };
    let preferred_top = card_top + CONTROL_GAP;
    let full_height = WIDE_CONTROL_COUNT * CONTROL_SIZE + (WIDE_CONTROL_COUNT - 1.0) * CONTROL_GAP;
    let min_height = WIDE_CONTROL_COUNT * CONTROL_SIZE;
    let (controls_top, control_gap, scroll_controls) = if preferred_top + full_height <= vh {
        (preferred_top, CONTROL_GAP, false)
    } else if vh >= min_height {
        let gap = if vh >= full_height {
            CONTROL_GAP
        } else {
            ((vh - min_height) / (WIDE_CONTROL_COUNT - 1.0))
                .floor()
                .clamp(0.0, CONTROL_GAP)
        };
        let total_height = min_height + (WIDE_CONTROL_COUNT - 1.0) * gap;
        (
            preferred_top.min((vh - total_height).max(0.0)).floor(),
            gap,
            false,
        )
    } else {
        (0.0, 0.0, true)
    };
    PeekLayout {
        compact,
        card_left,
        card_top,
        card_width,
        card_height,
        controls_left,
        controls_top,
        controls_width: CONTROL_SIZE,
        control_gap,
        controls_max_height: vh.max(0.0),
        scroll_controls,
    }
}

pub(crate) fn peek_body_size(vw: f32, vh: f32) -> (f32, f32) {
    let layout = peek_layout(vw, vh);
    (layout.card_width, layout.card_height)
}

fn overlay_over(backdrop: Hsla, overlay: Hsla) -> Hsla {
    let dst = ui::Rgba::from(backdrop);
    let src = ui::Rgba::from(overlay);
    let out_a = src.a + dst.a * (1.0 - src.a);
    if out_a <= 0.0 {
        return ui::Rgba::default().into();
    }
    let inv_a = 1.0 / out_a;
    ui::Rgba {
        r: (src.r * src.a + dst.r * dst.a * (1.0 - src.a)) * inv_a,
        g: (src.g * src.a + dst.g * dst.a * (1.0 - src.a)) * inv_a,
        b: (src.b * src.a + dst.b * dst.a * (1.0 - src.a)) * inv_a,
        a: out_a,
    }
    .into()
}

impl DesktopShellView {
    pub(crate) fn open_peek_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.peek_view.info_open = true;
        self.set_modal_focus(Some(self.peek_focus.info_focus.clone()), window, cx);
        cx.notify();
    }

    pub(crate) fn close_peek_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.peek_view.info_open {
            self.state.peek_view.info_open = false;
            self.set_modal_focus(None, window, cx);
            cx.notify();
        }
    }

    /// Closes whichever doc-info modal is open (`header_overlay` or Center Peek's `DocInfoModal`)
    /// before navigating from a link inside it.
    pub(crate) fn navigate_from_doc_info(
        &mut self,
        in_dialog: bool,
        keep_peek: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        navigate: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        if !in_dialog {
            navigate(self, cx);
            cx.notify();
            return;
        }
        self.close_header_overlay(window, cx);
        let from_peek = self.state.peek_view.info_open;
        if from_peek {
            self.close_peek_info(window, cx);
            if !keep_peek {
                self.state.peek_view.close();
            }
        }
        navigate(self, cx);
        if from_peek && !keep_peek && !self.state.peek_view.is_open() {
            self.state.peek_view.focus_pane = Some(self.state.split.active().id);
        }
        cx.notify();
    }

    pub(crate) fn capture_peek_info_key(
        &mut self,
        event: &ui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if key == "tab"
            && modifiers.number_of_modifiers() == u8::from(modifiers.shift)
            && self.move_properties_focus(
                &self.peek_focus.info_focus,
                true,
                modifiers.shift,
                window,
                cx,
            )
        {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.peek_focus.info_focus.contains_focused(window, cx)
            && !self.peek_focus.info_focus.is_focused(window)
        {
            return;
        }
        if matches!(key, "escape" | "tab" | "enter" | "space") {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    /// `Escape` in the peek: a transient of its editor closes first, else the peek closes. With
    /// the focus inside the editor but not on its text input (a table cell, a block selection),
    /// the editor keeps the key and the peek stays.
    fn escape_peek(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let escape = ui::KeyDownEvent {
            keystroke: ui::Keystroke::parse("escape").expect("escape keystroke"),
            is_held: false,
            prefer_character_input: false,
        };
        let editor_keeps_key = self.peek_editor_keeps_escape(window, cx);
        let dismissed = self.peek_editor(cx).is_some_and(|editor| {
            editor.update(cx, |view, cx| {
                view.dismiss_transient_on_escape(&escape, window, cx)
            })
        });
        if !dismissed && !editor_keeps_key {
            self.sync_editors(cx);
            self.state.apply_peek_action(PeekAction::Close);
        }
        cx.notify();
    }

    fn peek_editor(&self, cx: &App) -> Option<Entity<PlaygroundView>> {
        self.editor_host.peek_entity().filter(|editor| {
            editor.read(cx).active_doc_id() == self.state.peek_view.doc_id.as_deref()
        })
    }

    /// Whether the focus is inside the editor of the peek but not on its text input (a table
    /// cell, a picker of the editor): that element takes `Escape` before the peek.
    fn peek_editor_keeps_escape(&self, window: &Window, cx: &App) -> bool {
        self.peek_focus.editor_scope.contains_focused(window, cx)
            && self
                .peek_editor(cx)
                .is_some_and(|editor| !editor.read(cx).editor_input_is_focused(window))
    }

    pub(crate) fn render_peek_layer(
        &mut self,
        viewport: (f32, f32),
        palette: DesktopPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let readonly = self
            .state
            .peek_view
            .doc_id
            .as_deref()
            .is_some_and(|doc_id| !self.can_edit_doc(doc_id));
        let peek_entity = self.peek_focus.mount(
            &mut self.state,
            &mut self.editor_host,
            peek_body_size(viewport.0, viewport.1),
            readonly,
            window,
            cx,
        );
        self.sync_peek_surface_cards(cx);
        if peek_entity.is_none() {
            window.focus(&self.focus_handle, cx);
        }
        let peek = render_peek_view_modal(
            peek_entity,
            self.peek_focus.editor_scope.clone(),
            palette,
            cx,
        );
        let info = render_peek_doc_info_modal(self, viewport, palette, cx);
        // Keep the peek registered while its editor handles Escape for a transient.
        let shell = cx.entity();
        let keeps_escape = self.peek_editor_keeps_escape(window, cx);
        let escape = ui_kit::dismiss_layer(
            "peek-layer",
            div().absolute().size(px(0.0)),
            move |window, app| shell.update(app, |shell, cx| shell.escape_peek(window, cx)),
        )
        .focus_scope(self.peek_focus.editor_scope.clone())
        .blocking(true)
        .capture_escape(!keeps_escape)
        .close_on_escape(!keeps_escape)
        .restore_focus(false);
        div()
            .absolute()
            .inset_0()
            .child(escape)
            .child(peek)
            .children(info)
            .into_any_element()
    }
}

pub(crate) fn render_peek_view_modal(
    peek_entity: Option<Entity<PlaygroundView>>,
    editor_scope: FocusHandle,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> impl IntoElement + use<> {
    ui::ViewElement::new(PeekModal {
        editor: peek_entity,
        editor_scope,
        palette,
        shell: cx.entity(),
    })
}

struct PeekModal {
    editor: Option<Entity<PlaygroundView>>,
    editor_scope: FocusHandle,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

impl RenderOnce for PeekModal {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let theme = self.shell.read(app).state.theme;
        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        let layout = peek_layout(vw, vh);
        let palette = self.palette;
        let tokens = crate::theme_tokens_for(theme);
        let button_bg = crate::theme_color(
            tokens,
            "--affine-v2-centerPeek-buttonBackground",
            tokens.background_primary,
        );

        let body = if let Some(editor) = self.editor {
            let host = self.shell.read(app).editor_host();
            let middle = host.reference_middle_press.clone();
            crate::editor_host::reference_pointer_listeners(
                div()
                    .relative()
                    .track_focus(&self.editor_scope)
                    .w_full()
                    .h_full()
                    .bg(palette.bg_canvas),
                editor.clone(),
                None,
                self.shell.downgrade(),
                middle,
            )
            .children(host.embedded_rect_probe(None))
            .child(editor.cached(ui::StyleRefinement::default().size_full()))
            .into_any_element()
        } else {
            // A document that the sync still fetches shows its loading state, as a pane does.
            let state = &self.shell.read(app).state;
            // The read of the local database takes a frame or two: no text flashes for it,
            // while keeping the modal frame, close button, and Escape handler mounted.
            #[cfg(not(target_family = "wasm"))]
            let reading_stored = (state.peek_view.doc_id.as_deref())
                .is_some_and(|id| state.store.is_reading_stored_doc(id));
            #[cfg(target_family = "wasm")]
            let reading_stored = false;
            if reading_stored {
                div()
                    .snapshot(
                        ui::snap_id!("desktop.peek.loading"),
                        Some(ui::snap_id!("desktop.peek.card")),
                    )
                    .size_full()
                    .bg(palette.bg_canvas)
                    .into_any_element()
            } else {
                let loading = state.peek_view.doc_id.as_deref().is_some_and(|id| {
                    state
                        .store
                        .get_doc(id)
                        .is_some_and(|entry| entry.is_loading() || !entry.is_hydrated())
                });
                let message = if loading {
                    Key::ShellWorkbenchLoadingDoc
                } else {
                    Key::ShellWorkbenchDocNotFound
                };
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w_full()
                    .h_full()
                    .text_size(px(14.0))
                    .text_color(palette.text_muted)
                    .child(message.t(state.locale()))
                    .into_any_element()
            }
        };

        let controls =
            controls::render_controls(&self.shell, layout, palette, theme, button_bg, window, app);
        let (mask_style, card_style) = crate::motion::modal_enter_styles(
            "peek-modal",
            ui_kit::motion::MODAL_FADE_SCALE,
            window,
            app,
        );
        // A press beside the card closes the peek, whatever its editor shows.
        let shell = self.shell.clone();
        let mask = div()
            .id("peek-backdrop")
            .absolute()
            .inset_0()
            .snapshot(
                ui::snap_id!("desktop.peek.backdrop"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .occlude()
            .bg(palette.scrim)
            .on_mouse_down(ui::MouseButton::Left, move |_, _, app| {
                app.stop_propagation();
                shell.update(app, |shell, cx| {
                    shell.sync_editors(cx);
                    shell.state.apply_peek_action(PeekAction::Close);
                    cx.notify();
                });
            })
            .into_any_element();
        let card = div()
            .absolute()
            .left(px(layout.card_left))
            .top(px(layout.card_top))
            .id("peek-modal")
            .snapshot_surface(ui::snap_id!("peek.0"))
            .snapshot(
                ui::snap_id!("desktop.peek.modal"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .w(px(layout.card_width))
            .h(px(layout.card_height))
            .occlude()
            .on_click(|_, _, app| app.stop_propagation())
            .rounded(px(12.0))
            .child(
                div()
                    .id("peek-card")
                    .snapshot(
                        ui::snap_id!("desktop.peek.card"),
                        Some(ui::snap_id!("desktop.peek.modal")),
                    )
                    .rounded(px(12.0))
                    .overflow_hidden()
                    .bg(crate::rgba_to_hsla(tokens.background_overlay_panel))
                    .w_full()
                    .h_full()
                    .child(body),
            )
            .into_any_element();
        div()
            .absolute()
            .inset_0()
            .child(mask_style.wrap(mask, crate::motion::OverlayTransform::MASK_FADE))
            .child(card_style.wrap(card, crate::motion::OverlayTransform::MODAL_FADE_SCALE))
            .child(card_style.wrap(
                controls.into_any_element(),
                crate::motion::OverlayTransform::MASK_FADE,
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context as _, Result};
    use ui::{
        AppContext, Application, ApplicationHandle, Background, Bounds, HeadlessPlatform,
        HeadlessWindow, WindowBounds, WindowHandle, WindowOptions, point, size,
    };
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, register_desktop_fonts};

    use super::*;

    #[test]
    fn peek_body_size_matches_web_breakpoints() {
        for (vw, vh, expected) in [
            (390.0, 800.0, (358.0, 608.0)),
            (639.0, 800.0, (607.0, 608.0)),
            (640.0, 800.0, (608.0, 608.0)),
            (641.0, 800.0, (565.0, 720.0)),
            (900.0, 800.0, (798.0, 720.0)),
            (1024.0, 800.0, (910.0, 720.0)),
            (1440.0, 800.0, (1248.0, 720.0)),
            (1920.0, 800.0, (1248.0, 720.0)),
            (1920.0, 1200.0, (1248.0, 1080.0)),
            (390.0, 40.0, (358.0, 0.0)),
        ] {
            assert_eq!(peek_body_size(vw, vh), expected, "vw={vw}, vh={vh}");
        }
    }

    fn open_peek(
        width: u32,
        height: u32,
        theme: ThemeMode,
    ) -> Result<(
        ApplicationHandle,
        WindowHandle<DesktopShellView>,
        HeadlessWindow,
    )> {
        open_shell(width, height, theme, |state| {
            state.open_peek_view("doc-sync")
        })
    }

    fn open_shell(
        width: u32,
        height: u32,
        theme: ThemeMode,
        setup: impl FnOnce(&mut DesktopAppState),
    ) -> Result<(
        ApplicationHandle,
        WindowHandle<DesktopShellView>,
        HeadlessWindow,
    )> {
        let platform = HeadlessPlatform::new(width, height, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx)?;
            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            setup(&mut state);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
        })?;
        let window = platform
            .windows()
            .into_iter()
            .next()
            .context("get the headless window")?;
        window.request_frame();
        Ok((app, handle, window))
    }

    #[test]
    fn journal_title_in_reused_peek_keeps_body_input_and_restores_source_focus() -> Result<()> {
        const JOURNAL: &str = "doc-journal-today";
        const TITLE: &str = "desktop.peek.journal_title";
        let (app, handle, window) = open_shell(1280, 800, ThemeMode::Light, |state| {
            state.open_doc_in_active_pane("doc-arch");
        })?;
        let source_focus = app.update(|cx| {
            handle.update(cx, |shell, window, cx| {
                let pane = shell
                    .editor_host()
                    .pane_entity(shell.state.split.active().id)
                    .unwrap();
                focus_editor(&pane, window, cx);
                window.focused(cx).unwrap()
            })
        })?;
        let reopen = |id: &str| -> Result<()> {
            app.update(|cx| {
                handle.update(cx, |shell, _, cx| {
                    shell
                        .state
                        .open_peek_view_with_mode(id, Some(DocViewMode::Page));
                    cx.notify();
                })
            })?;
            window.request_frame();
            Ok(())
        };

        reopen("doc-sync")?;
        let first = app.update(|cx| {
            handle.update(cx, |shell, window, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert!(peek.read(cx).flow_layout().unwrap().blocks[0].is_title_block);
                assert!(!window.frame_snapshot().elements.contains_key(TITLE));
                peek
            })
        })?;

        reopen(JOURNAL)?;
        app.update(|cx| {
            handle.update(cx, |shell, window, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert_eq!(peek, first);
                assert!(
                    !peek
                        .read(cx)
                        .flow_layout()
                        .unwrap()
                        .blocks
                        .iter()
                        .any(|b| b.is_title_block)
                );
                assert_eq!(
                    window.frame_snapshot().elements[TITLE].text.as_deref(),
                    Some("Dec 2, 2026 Today")
                );
                assert!(!window.frame_snapshot().elements[TITLE].interactive);
                assert_eq!(
                    peek.read(cx).document_selection().unwrap().focus.block_id,
                    "h2-j"
                );
            })
        })?;
        {
            use ui::PlatformWindow;
            let mut window = window.clone();
            let mut input = window.take_input_handler().expect("peek body input");
            input.replace_text_in_range(None, "New ");
            window.set_input_handler(input);
        }
        window.request_frame();
        app.update(|cx| {
            handle.update(cx, |shell, _, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                let page = peek.read(cx).flow_layout().unwrap();
                assert_eq!(page.block("h2-j").unwrap().body.plain, "New Daily Focus");
                assert_eq!(
                    peek.read(cx).shared_page_snapshot().unwrap().title(),
                    "Journal 2026-12-02"
                );
            })
        })?;

        reopen("doc-sync")?;
        app.update(|cx| {
            handle.update(cx, |shell, window, cx| {
                let peek = shell.editor_host().peek_entity().unwrap();
                assert_eq!(peek, first);
                assert!(peek.read(cx).flow_layout().unwrap().blocks[0].is_title_block);
                assert!(!window.frame_snapshot().elements.contains_key(TITLE));
                shell.state.apply_peek_action(PeekAction::Close);
                cx.notify();
            })
        })?;
        window.request_frame();
        app.update(|cx| {
            handle.update(cx, |_, window, cx| {
                assert_eq!(window.focused(cx), Some(source_focus));
            })
        })?;
        Ok(())
    }

    type PeekFrame = (image::RgbaImage, Vec<ui::harness::SnapshotRect>);

    /// Renders the shell and returns the frame with the bounds of `ids` that it shows.
    fn render(
        (width, height): (u32, u32),
        theme: ThemeMode,
        setup: impl FnOnce(&mut DesktopAppState),
        ids: &[&str],
    ) -> Result<PeekFrame> {
        let (app, handle, _) = open_shell(width, height, theme, setup)?;
        app.update(|cx| {
            handle.update(cx, |_, window, _| {
                let elements = &window.frame_snapshot().elements;
                let bounds = ids
                    .iter()
                    .map(|id| elements.get(*id).map(|element| element.bounds))
                    .collect::<Option<Vec<_>>>()
                    .context("the peek view elements")?;
                Ok((window.render_to_image()?, bounds))
            })
        })?
    }

    fn pixel(image: &image::RgbaImage, x: f32, y: f32) -> [u8; 4] {
        image.get_pixel(x as u32, y as u32).0
    }

    fn check_rgb(actual: [u8; 4], expected: [u8; 3], label: &str) {
        assert_eq!(actual[3], 255, "{label}: opaque alpha");
        for (a, e) in actual.into_iter().zip(expected) {
            assert!(
                a.abs_diff(e) <= 1,
                "{label}: got {actual:?}, expected {expected:?}"
            );
        }
    }

    #[test]
    fn peek_view_paints_theme_backdrop_card_and_control_hover_tokens() -> Result<()> {
        for (theme, scrim_alpha, card_rgb, button_rgb, hover_rgb) in [
            (
                ThemeMode::Light,
                178.0 / 255.0,
                [251, 251, 252],
                [255, 255, 255],
                [242, 242, 242],
            ),
            (
                ThemeMode::Dark,
                133.0 / 255.0,
                [30, 30, 30],
                [37, 37, 37],
                [56, 56, 56],
            ),
        ] {
            let (app, handle, window) = open_peek(1440, 900, theme)?;
            let mut control_bounds = Vec::new();
            app.update(|cx| {
                handle.update(cx, |_, window, _| {
                    let frame = window.frame_snapshot();
                    let card = frame.elements["desktop.peek.card"].bounds;
                    assert_eq!(card, frame.elements["desktop.peek.modal"].bounds);
                    let backdrop = Background::from(ui::hsla(0.0, 0.0, 0.0, scrim_alpha));
                    let viewport =
                        Bounds::new(point(px(0.0), px(0.0)), window.viewport_size()).scale(1.0);
                    let card_bg = Background::from(crate::rgba_to_hsla(
                        crate::theme_tokens_for(theme).background_overlay_panel,
                    ));
                    let card_bounds = Bounds::new(
                        point(px(card.x), px(card.y)),
                        size(px(card.width), px(card.height)),
                    )
                    .scale(1.0);
                    let quads = &window.rendered_scene().quads;
                    assert!(
                        quads
                            .iter()
                            .any(|quad| quad.bounds == viewport && quad.background == backdrop),
                        "{theme:?}: missing the modal backdrop"
                    );
                    assert!(
                        quads
                            .iter()
                            .any(|quad| quad.bounds == card_bounds && quad.background == card_bg),
                        "{theme:?}: missing the overlay panel card background {card_rgb:?}"
                    );
                    for id in [
                        "desktop.peek.close",
                        "desktop.peek.open_current",
                        "desktop.peek.open_new_tab",
                        "desktop.peek.open_split",
                        "desktop.peek.copy_link",
                        "desktop.peek.open_info",
                    ] {
                        control_bounds.push((id, frame.elements[id].bounds));
                    }
                })
            })?;
            for (id, bounds) in control_bounds {
                let sample_x = bounds.x + 3.0;
                let sample_y = bounds.y + bounds.height * 0.5;
                window.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: point(px(4.0), px(4.0)),
                    ..Default::default()
                }));
                window.request_frame();
                let normal_img =
                    app.update(|cx| handle.update(cx, |_, w, _| w.render_to_image()))??;
                let normal = pixel(&normal_img, sample_x, sample_y);
                assert_eq!(
                    normal,
                    [button_rgb[0], button_rgb[1], button_rgb[2], 255],
                    "{theme:?}: {id} normal background"
                );

                window.dispatch_input(ui::PlatformInput::MouseMove(ui::MouseMoveEvent {
                    position: point(px(sample_x), px(sample_y)),
                    ..Default::default()
                }));
                window.request_frame();
                let hover_img =
                    app.update(|cx| handle.update(cx, |_, w, _| w.render_to_image()))??;
                let hovered = pixel(&hover_img, sample_x, sample_y);
                assert_ne!(
                    hovered, normal,
                    "{theme:?}: {id} hover must change button background"
                );
                check_rgb(hovered, hover_rgb, &format!("{theme:?}: {id} hover"));
            }

            // Compact controls sit above the card and use the same button background.
            let compact_ids = [
                "desktop.peek.close",
                "desktop.peek.open_current",
                "desktop.peek.open_new_tab",
                "desktop.peek.copy_link",
                "desktop.peek.open_info",
            ];
            let (compact_img, compact_bounds) = render(
                (390, 844),
                theme,
                |state| state.open_peek_view("doc-sync"),
                &compact_ids,
            )?;
            for (id, control) in compact_ids.iter().zip(&compact_bounds) {
                assert_eq!(
                    pixel(
                        &compact_img,
                        control.x + 3.0,
                        control.y + control.height * 0.5
                    ),
                    [button_rgb[0], button_rgb[1], button_rgb[2], 255],
                    "{theme:?}: compact {id} normal background"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn peek_view_leaves_pixels_outside_the_card_at_the_bare_backdrop() -> Result<()> {
        for (theme, scrim_alpha) in [(ThemeMode::Light, 178.0), (ThemeMode::Dark, 133.0)] {
            for (vw, vh) in [(1440, 900), (640, 800)] {
                let (shell, _) = render((vw, vh), theme, |_| {}, &[])?;
                let mut ids = vec![
                    "desktop.peek.card",
                    "desktop.peek.close",
                    "desktop.peek.open_current",
                    "desktop.peek.open_new_tab",
                    "desktop.peek.copy_link",
                    "desktop.peek.open_info",
                ];
                if vw > 640 {
                    ids.push("desktop.peek.open_split");
                }
                let (peek, bounds) = render(
                    (vw, vh),
                    theme,
                    |state| state.open_peek_view("doc-sync"),
                    &ids,
                )?;
                let card = bounds[0];
                let controls = &bounds[1..];
                let in_rect = |r: ui::harness::SnapshotRect, fx: f32, fy: f32| {
                    fx >= r.x && fx < r.x + r.width && fy >= r.y && fy < r.y + r.height
                };
                let changed = peek
                    .enumerate_pixels()
                    .filter(|&(x, y, pixel)| {
                        let (fx, fy) = (x as f32, y as f32);
                        let in_controls = controls.iter().any(|r| in_rect(*r, fx, fy));
                        !in_rect(card, fx, fy)
                            && !in_controls
                            && pixel.0[..3].iter().zip(&shell.get_pixel(x, y).0[..3]).any(
                                |(&actual, &base)| {
                                    let expected = f32::from(base) * (1.0 - scrim_alpha / 255.0);
                                    (f32::from(actual) - expected.round()).abs() > 1.0
                                },
                            )
                    })
                    .count();
                assert_eq!(
                    changed, 0,
                    "{theme:?} {vw}x{vh}: the card paints outside its bounds"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn peek_view_backdrop_dismisses_only_outside_the_preview() -> Result<()> {
        for (width, height) in [(1280, 800), (640, 800), (390, 844)] {
            let (app, handle, window) = open_peek(width, height, ThemeMode::Light)?;
            window.simulate_click(point(px(width as f32 / 2.0), px(height as f32 / 2.0)));
            app.update(|cx| {
                handle.update(cx, |shell, _, _| assert!(shell.state.peek_view.is_open()))
            })?;
            window.simulate_click(point(px(4.0), px(4.0)));
            window.request_frame();
            app.update(|cx| {
                handle.update(cx, |shell, window, _| {
                    assert!(!shell.state.peek_view.is_open());
                    assert!(
                        !window
                            .frame_snapshot()
                            .elements
                            .contains_key("desktop.peek.modal")
                    );
                })
            })?;
        }
        Ok(())
    }

    #[test]
    fn peek_view_responsive_breakpoints_and_control_actions() -> Result<()> {
        let assert_rect = |actual: ui::harness::SnapshotRect, exp: (f32, f32, f32, f32), label| {
            assert_eq!(
                (actual.x, actual.y, actual.width, actual.height),
                exp,
                "{label}"
            );
        };
        for (vw, vh, exp_card, exp_close, exp_expand, exp_new_tab, exp_split, exp_copy, exp_info) in [
            (
                390,
                800,
                (16.0, 160.0, 358.0, 608.0),
                (334.0, 120.0, 32.0, 32.0),
                (24.0, 120.0, 32.0, 32.0),
                (64.0, 120.0, 32.0, 32.0),
                None,
                (104.0, 120.0, 32.0, 32.0),
                (144.0, 120.0, 32.0, 32.0),
            ),
            (
                639,
                800,
                (16.0, 160.0, 607.0, 608.0),
                (583.0, 120.0, 32.0, 32.0),
                (24.0, 120.0, 32.0, 32.0),
                (64.0, 120.0, 32.0, 32.0),
                None,
                (104.0, 120.0, 32.0, 32.0),
                (144.0, 120.0, 32.0, 32.0),
            ),
            (
                640,
                800,
                (16.0, 160.0, 608.0, 608.0),
                (584.0, 120.0, 32.0, 32.0),
                (24.0, 120.0, 32.0, 32.0),
                (64.0, 120.0, 32.0, 32.0),
                None,
                (104.0, 120.0, 32.0, 32.0),
                (144.0, 120.0, 32.0, 32.0),
            ),
            (
                641,
                800,
                (32.0, 40.0, 565.0, 720.0),
                (609.0, 48.0, 32.0, 32.0),
                (609.0, 88.0, 32.0, 32.0),
                (609.0, 128.0, 32.0, 32.0),
                Some((609.0, 168.0, 32.0, 32.0)),
                (609.0, 208.0, 32.0, 32.0),
                (609.0, 248.0, 32.0, 32.0),
            ),
            (
                900,
                800,
                (45.0, 40.0, 798.0, 720.0),
                (855.0, 48.0, 32.0, 32.0),
                (855.0, 88.0, 32.0, 32.0),
                (855.0, 128.0, 32.0, 32.0),
                Some((855.0, 168.0, 32.0, 32.0)),
                (855.0, 208.0, 32.0, 32.0),
                (855.0, 248.0, 32.0, 32.0),
            ),
            (
                1440,
                800,
                (96.0, 40.0, 1248.0, 720.0),
                (1360.0, 48.0, 32.0, 32.0),
                (1360.0, 88.0, 32.0, 32.0),
                (1360.0, 128.0, 32.0, 32.0),
                Some((1360.0, 168.0, 32.0, 32.0)),
                (1360.0, 208.0, 32.0, 32.0),
                (1360.0, 248.0, 32.0, 32.0),
            ),
            (
                1920,
                800,
                (336.0, 40.0, 1248.0, 720.0),
                (1600.0, 48.0, 32.0, 32.0),
                (1600.0, 88.0, 32.0, 32.0),
                (1600.0, 128.0, 32.0, 32.0),
                Some((1600.0, 168.0, 32.0, 32.0)),
                (1600.0, 208.0, 32.0, 32.0),
                (1600.0, 248.0, 32.0, 32.0),
            ),
        ] {
            let (app, handle, window) = open_peek(vw, vh, ThemeMode::Light)?;
            let close_pt = app.update(|cx| {
                handle.update(cx, |_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    let card = els["desktop.peek.card"].bounds;
                    let modal = els["desktop.peek.modal"].bounds;
                    let close = els["desktop.peek.close"].bounds;
                    let expand = els["desktop.peek.open_current"].bounds;
                    let new_tab = els["desktop.peek.open_new_tab"].bounds;
                    let copy_link = els["desktop.peek.copy_link"].bounds;
                    let open_info = els["desktop.peek.open_info"].bounds;
                    assert_eq!(card, modal, "{vw}x{vh}: modal == card");
                    assert_rect(card, exp_card, format!("{vw}x{vh}: card"));
                    assert_rect(close, exp_close, format!("{vw}x{vh}: close"));
                    assert_rect(expand, exp_expand, format!("{vw}x{vh}: open_current"));
                    assert_rect(new_tab, exp_new_tab, format!("{vw}x{vh}: open_new_tab"));
                    assert_rect(copy_link, exp_copy, format!("{vw}x{vh}: copy_link"));
                    assert_rect(open_info, exp_info, format!("{vw}x{vh}: open_info"));
                    for b in [close, expand, new_tab, copy_link, open_info] {
                        assert!(b.x + b.width <= vw as f32 && b.y + b.height <= vh as f32);
                    }
                    if let Some(split) = exp_split {
                        let actual_split = els["desktop.peek.open_split"].bounds;
                        assert_rect(actual_split, split, format!("{vw}x{vh}: open_split"));
                        assert!(actual_split.x + actual_split.width <= vw as f32);
                    } else {
                        assert!(!els.contains_key("desktop.peek.open_split"));
                    }
                    point(
                        px(close.x + close.width * 0.5),
                        px(close.y + close.height * 0.5),
                    )
                })
            })?;
            window.simulate_click(close_pt);
            window.request_frame();
            app.update(|cx| {
                handle.update(cx, |shell, _, _| {
                    assert!(!shell.state.peek_view.is_open(), "{vw}x{vh}: close click");
                })
            })?;
        }

        for (vw, vh, control_id, expect_split, expect_tabs) in [
            (640, 800, "desktop.peek.open_current", false, 1),
            (900, 800, "desktop.peek.open_current", false, 1),
            (1440, 800, "desktop.peek.open_current", false, 1),
            (640, 800, "desktop.peek.open_new_tab", false, 2),
            (1440, 800, "desktop.peek.open_new_tab", false, 2),
            (641, 800, "desktop.peek.open_split", true, 1),
            (1440, 800, "desktop.peek.open_split", true, 1),
        ] {
            let (app, handle, window) = open_peek(vw, vh, ThemeMode::Dark)?;
            let pt = app.update(|cx| {
                handle.update(cx, |_, window, _| {
                    let b = window.frame_snapshot().elements[control_id].bounds;
                    point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5))
                })
            })?;
            window.simulate_click(pt);
            window.request_frame();
            app.update(|cx| {
                handle.update(cx, |shell, _, _| {
                    assert!(!shell.state.peek_view.is_open());
                    assert_eq!(shell.state.split.is_split(), expect_split);
                    assert_eq!(shell.state.split.panes[0].tabs.len(), expect_tabs);
                    assert_eq!(
                        shell.state.split.active().active_route().doc_id(),
                        Some("doc-sync")
                    );
                })
            })?;
        }
        Ok(())
    }

    #[test]
    fn peek_view_short_viewports_keep_all_controls_unclipped_and_audit_clean() -> Result<()> {
        for (vw, vh, ids) in [
            (
                640_u32,
                204_u32,
                &[
                    "desktop.peek.close",
                    "desktop.peek.open_current",
                    "desktop.peek.open_new_tab",
                    "desktop.peek.copy_link",
                    "desktop.peek.open_info",
                ][..],
            ),
            (
                900_u32,
                204_u32,
                &[
                    "desktop.peek.close",
                    "desktop.peek.open_current",
                    "desktop.peek.open_new_tab",
                    "desktop.peek.open_split",
                    "desktop.peek.copy_link",
                    "desktop.peek.open_info",
                ][..],
            ),
        ] {
            let (app, handle, _) = open_shell(vw, vh, ThemeMode::Light, |state| {
                if vw >= 700 {
                    state.sidebar.open = false;
                }
                state.open_peek_view("doc-sync");
            })?;
            app.update(|cx| {
                handle.update(cx, |_, window, _| {
                    let snap = window.frame_snapshot();
                    let violations = ui::audit_frame_snapshot(snap);
                    assert!(violations.is_empty(), "{vw}x{vh}: {violations:?}");
                    for id in ids {
                        let b = snap.elements[*id].bounds;
                        assert!(
                            b.x >= 0.0
                                && b.y >= 0.0
                                && b.x + b.width <= vw as f32
                                && b.y + b.height <= vh as f32,
                            "{vw}x{vh}: {id} clipped at {b:?}"
                        );
                    }
                })
            })?;
        }
        Ok(())
    }

    #[test]
    fn peek_view_loading_keeps_modal_frame_close_button_and_escape() -> Result<()> {
        use std::sync::{Arc, Mutex};

        use affine_client::{HostKind, LiveDocReader, SqliteWorkspaceStore, doc_sync::SyncWake};
        use ui::Keystroke;

        use crate::doc_store::{PendingUpdates, SessionWriter};

        let dir = std::env::temp_dir().join(format!(
            "affine-peek-loading-test-{:x}",
            blocksuite_playground_doc::try_random_client_id().unwrap()
        ));
        std::fs::create_dir_all(&dir)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (sqlite, _reader, writer) = runtime.block_on(async {
            let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", "ws-peek")
                .await
                .unwrap();
            let mut session = sqlite
                .load_workspace_session("lin", 21, HostKind::Native, "", "http://x", 1)
                .await
                .unwrap();
            let path = sqlite.storage().path();
            let reader = LiveDocReader::new(path, 2_000, runtime.handle().clone());
            session.set_live_doc_reader(reader.clone());
            let session = Arc::new(Mutex::new(session));
            let writer = SessionWriter::new("ws-peek", session, PendingUpdates::default(), 1);
            (sqlite, reader, writer)
        });
        let (app, handle, headless) = open_shell(1280, 800, ThemeMode::Light, move |state| {
            let idx = state.store.active_workspace_idx;
            state.store.workspaces[idx].id = "ws-peek".into();
            state.store.set_replica_wake(SyncWake::default());
            state.store.bind_writer(writer);
            // Mark doc-sync unhydrated so opening peek triggers a stored-doc read.
            let meta = state.store.docs["doc-sync"].meta.clone();
            let entry = crate::doc_store::unhydrated_doc_entry(meta, 42).unwrap();
            state.store.docs.insert("doc-sync".into(), entry);
            state.open_peek_view("doc-sync");
            state
                .store
                .change_shown_docs(["doc-sync".to_owned()].iter(), [].iter());
            assert!(state.store.is_reading_stored_doc("doc-sync"));
        })?;

        let close_bounds = app.update(|cx| {
            handle.update(cx, |shell, window, _| {
                assert!(shell.state.store.is_reading_stored_doc("doc-sync"));
                let els = &window.frame_snapshot().elements;
                assert!(
                    els.contains_key("desktop.peek.modal"),
                    "modal frame must stay mounted while reading stored doc"
                );
                assert!(els.contains_key("desktop.peek.card"));
                assert!(els.contains_key("desktop.peek.backdrop"));
                assert!(els.contains_key("desktop.peek.loading"));
                els.get("desktop.peek.close")
                    .expect("close button must stay mounted while reading stored doc")
                    .bounds
            })
        })?;

        // Clicking Close closes the loading peek view.
        headless.simulate_click(point(
            px(close_bounds.x + close_bounds.width * 0.5),
            px(close_bounds.y + close_bounds.height * 0.5),
        ));
        headless.request_frame();
        app.update(|cx| {
            handle.update(cx, |shell, _, _| {
                assert!(!shell.state.peek_view.is_open());
            })
        })?;

        // Reopen in loading state and verify Escape closes it.
        app.update(|cx| {
            handle.update(cx, |shell, _, cx| {
                shell.state.open_peek_view("doc-sync");
                cx.notify();
            })
        })?;
        headless.request_frame();
        app.update(|cx| {
            ui::AnyWindowHandle::from(handle).update(cx, |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
            })
        })?;
        headless.request_frame();
        app.update(|cx| {
            handle.update(cx, |shell, _, _| {
                assert!(!shell.state.peek_view.is_open());
            })
        })?;

        drop(sqlite);
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
