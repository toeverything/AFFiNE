//! Host actions on the formatting toolbar, the Slash menu, and `Space` in an empty paragraph,
//! the read-only selection view of a host, and the paint-only block highlight.

use std::{collections::BTreeSet, rc::Rc, time::Duration};

use blocksuite_editor::{
    block_flow::{FlowKind, FlowLayout, FlowRect, PageViewport},
    overlays::HostActionRequest,
    theme::Palette,
};
use ui::{
    App, Bounds, Context, KeyDownEvent, Pixels, Task, Window, div, point, prelude::*, px, size,
};

pub use blocksuite_editor::overlays::{HostAction, HostActionSurface};

use blocksuite_playground_doc::read::PageSnapshot;

use crate::{PlaygroundMode, PlaygroundView, editor_session::DocPoint};

/// A host action that the user started on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct HostActionEvent {
    pub id: &'static str,
    pub surface: HostActionSurface,
    pub page_id: String,
    /// The block of the caret or of the selection focus.
    pub block_id: Option<String>,
    /// The selection or caret box in window coordinates, to place a panel of the action at.
    pub anchor: Bounds<Pixels>,
}

/// Runs after the view update that started the action, so it can read and update the view.
pub type HostActionHandler = Rc<dyn Fn(HostActionEvent, &mut App)>;

/// The actions that a host adds to the editor surfaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostActions {
    pub format_toolbar: Vec<HostAction>,
    pub keyboard_toolbar: Vec<HostAction>,
    pub slash_menu: Vec<HostAction>,
    /// Runs on an unmodified `Space` at the caret of an empty paragraph, when no input method
    /// composes. Without it `Space` types a space.
    pub empty_paragraph: Option<HostAction>,
    /// Leading buttons on the Edgeless element selection toolbar.
    pub edgeless_selection: Vec<HostAction>,
    /// Leading buttons on the desktop `affine:code` hover toolbar.
    pub code_block_toolbar: Vec<HostAction>,
    /// Leading buttons on the `affine:image` toolbar (`overlay.image_toolbar`).
    pub image_block_toolbar: Vec<HostAction>,
}

/// The selection of a page as a host reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorSelection {
    pub page_id: String,
    /// `(block ID, UTF-16 offset)` of the anchor and the focus, `None` without a text selection.
    pub anchor: Option<(String, u64)>,
    pub focus: Option<(String, u64)>,
    /// The whole-block selection.
    pub blocks: Vec<String>,
    pub text: String,
    /// Whether the editor currently shows the Edgeless canvas.
    pub edgeless: bool,
    /// Selected Edgeless item IDs in canvas paint order, or empty in Page mode.
    pub edgeless_selection: Vec<String>,
    pub readonly: bool,
    pub composing: bool,
}

#[derive(Default)]
pub(crate) struct HostActionState {
    pub(crate) actions: HostActions,
    handler: Option<HostActionHandler>,
    page_generation: u64,
    highlight: Option<String>,
    highlight_timer: Option<Task<()>>,
}

impl PlaygroundView {
    /// Show `actions` and report each started action to `handler`. Without a handler the
    /// editor shows no host action.
    pub fn set_host_actions(&mut self, actions: HostActions, handler: Option<HostActionHandler>) {
        let shown = if handler.is_some() {
            actions
        } else {
            HostActions::default()
        };
        self.overlays.set_host_actions(
            shown.format_toolbar.clone(),
            shown.slash_menu.clone(),
            shown.code_block_toolbar.clone(),
            shown.image_block_toolbar.clone(),
            shown.keyboard_toolbar.clone(),
        );
        self.host_actions.actions = shown;
        self.host_actions.handler = handler;
    }

    /// The host actions currently bound to this editor.
    pub fn host_actions(&self) -> &HostActions {
        &self.host_actions.actions
    }

    /// Whether a host action handler is currently bound to this editor.
    pub fn has_host_action_handler(&self) -> bool {
        self.host_actions.handler.is_some()
    }

    /// Whether the shown page is in writable Edgeless mode with at least one selected element.
    pub fn has_editable_edgeless_selection(&self) -> bool {
        self.page_id.is_some()
            && self.mode == PlaygroundMode::Edgeless
            && !self.page_readonly
            && !self.edgeless_readonly
            && !self.edgeless.authoring.selection.is_empty()
    }

    /// Changes each time the view shows another page, so a host can tell a page that it showed
    /// before from the page shown now.
    pub fn page_generation(&self) -> u64 {
        self.host_actions.page_generation
    }

    /// The shown page as the view read it last, shared without a copy.
    pub fn shared_page_snapshot(&self) -> Option<std::sync::Arc<PageSnapshot>> {
        self.snapshot.clone()
    }

    /// The number of tracked local commits applied to the shown page. A host compares two
    /// reads to tell whether a local change came between them.
    pub fn local_commits(&self) -> u64 {
        self.page().map_or(0, |page| page.local_commits())
    }

    pub(crate) fn bump_page_generation(&mut self) {
        self.host_actions.page_generation = self.host_actions.page_generation.wrapping_add(1);
        self.last_blob_ref_key = None;
        self.clear_block_highlight();
    }

    /// The selection of the shown page, or `None` without a page.
    pub fn editor_selection(&self, cx: &App) -> Option<EditorSelection> {
        let page_id = self.page_id.clone()?;
        let selection = self.editor.selection.as_ref();
        let point = |point: &DocPoint| (point.block_id.clone(), point.offset());
        let edgeless = self.mode == PlaygroundMode::Edgeless;
        let edgeless_selection = if edgeless {
            let selected = &self.edgeless.authoring.selection;
            let mut ordered = Vec::with_capacity(selected.len());
            let mut seen = BTreeSet::new();
            for item in self.edgeless.authoring.painted_items.iter() {
                if selected.contains(&item.id) && seen.insert(item.id.as_str()) {
                    ordered.push(item.id.clone());
                }
            }
            for id in selected {
                if !seen.contains(id.as_str()) {
                    ordered.push(id.clone());
                }
            }
            ordered
        } else {
            Vec::new()
        };
        Some(EditorSelection {
            page_id,
            anchor: selection.map(|sel| point(&sel.anchor)),
            focus: selection.map(|sel| point(&sel.focus)),
            blocks: self.editor.block_selection.clone(),
            text: self.selected_plain_text(),
            edgeless,
            edgeless_selection,
            readonly: self.page_readonly || (edgeless && self.edgeless_readonly),
            composing: self.has_active_ime_composition(cx),
        })
    }

    /// Scroll `block_id` into view when needed and draw a box around it for `duration_ms`
    /// without changing the document. Returns `false` when the shown page has no such block.
    pub fn highlight_block(
        &mut self,
        block_id: &str,
        duration_ms: u64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != PlaygroundMode::Page
            || self
                .snapshot
                .as_ref()
                .and_then(|s| s.block(block_id))
                .is_none()
        {
            return false;
        }
        let viewport_h = (self.window_size.1 - self.topbar_height()).max(0.0);
        let in_viewport = self
            .layout
            .as_ref()
            .filter(|(key, _)| key.doc_rev == self.doc_rev)
            .and_then(|(_, layout)| layout.block(block_id).map(|block| block.rect()))
            .is_some_and(|r| r.y >= self.scroll_y && r.bottom() <= self.scroll_y + viewport_h);
        if !in_viewport {
            let _ = self.scroll_to_block(block_id, cx);
        }
        self.host_actions.highlight = Some(block_id.to_owned());
        self.host_actions.highlight_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(duration_ms))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.host_actions.highlight = None;
                cx.notify();
            });
        }));
        cx.notify();
        true
    }

    /// Give the keyboard focus to the editor without a change of its selection.
    pub fn focus_editor(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.editor_focus, cx);
    }

    /// The block that [`Self::highlight_block`] boxes now.
    pub fn highlighted_block(&self) -> Option<&str> {
        self.host_actions.highlight.as_deref()
    }

    fn clear_block_highlight(&mut self) {
        self.host_actions.highlight = None;
        self.host_actions.highlight_timer = None;
    }

    pub(crate) fn host_highlight_element(
        &self,
        layout: &FlowLayout,
        v: PageViewport,
        palette: &Palette,
    ) -> Option<ui::AnyElement> {
        let r = layout
            .block(self.host_actions.highlight.as_deref()?)?
            .rect();
        if r.bottom() < v.scroll_y || r.y > v.scroll_y + v.height {
            return None;
        }
        Some(
            div()
                .absolute()
                .left(px(v.column_x + r.x - 4.0))
                .top(px(r.y - v.scroll_y - 2.0))
                .w(px(r.w + 8.0))
                .h(px(r.h + 4.0))
                .rounded(px(4.0))
                .border_2()
                .border_color(palette.brand)
                .bg(palette.brand.opacity(0.08))
                .snapshot(
                    ui::snap_id!("page.host_highlight"),
                    Some(ui::snap_id!("{}", crate::block_flow::PAGE_SURFACE_ID)),
                )
                .into_any_element(),
        )
    }

    /// Report a host action of the overlays.
    pub(crate) fn run_host_action_request(
        &mut self,
        request: HostActionRequest,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.dispatch_host_action(
            request.id,
            request.surface,
            request.block_id,
            Some(window),
            cx,
        );
    }

    /// Activate a keyboard toolbar action through the editor's host handler.
    pub fn dispatch_keyboard_toolbar_host_action(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_mode_readonly() {
            return false;
        }
        let Some(request) = self.overlays.take_keyboard_toolbar_host_action(id) else {
            return false;
        };
        self.dispatch_host_action(request.id, request.surface, request.block_id, None, cx);
        cx.notify();
        true
    }

    /// Bounds of a visible leading action in window coordinates.
    pub fn keyboard_toolbar_host_action_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        let rect = self.overlays.keyboard_toolbar_host_action_bounds(
            self.window_size,
            self.topbar_height(),
            self.ime_insets.last_bottom,
            index,
        )?;
        Some(Bounds::new(
            self.pane_origin() + point(px(rect.x), px(rect.y)),
            size(px(rect.w), px(rect.h)),
        ))
    }

    /// Localized fallback label for an inline `SurfaceRef` block when neither caption nor target
    /// title is available.
    pub fn surface_ref_fallback_label(ref_flavour: &str, locale: ui_i18n::Locale) -> &'static str {
        use blocksuite_editor::i18n::Key;
        match ref_flavour {
            "affine:frame" => Key::EditorSurfaceRefFrame,
            "group" => Key::EditorSurfaceRefGroup,
            "mindmap" => Key::EditorSurfaceRefMindmap,
            _ => Key::EditorSurfaceRefElement,
        }
        .t(locale)
    }

    /// Trimmed live title of a `SurfaceRef` target (Frame, Group, or Mindmap root), or empty.
    pub fn surface_ref_target_title(snapshot: &PageSnapshot, reference: &str) -> String {
        blocksuite_editor::directory::surface_ref_target_info(snapshot, reference)
            .and_then(|info| info.title)
            .unwrap_or_default()
    }

    /// Top edge (window Y coordinate, logical px) of the visible keyboard toolbar bar, or `None`
    /// when the toolbar is hidden.
    pub fn keyboard_toolbar_top(&self) -> Option<f32> {
        let bar_y = self.overlays.keyboard_toolbar_bar_y(
            self.window_size.0,
            self.window_size.1,
            self.topbar_height(),
            self.ime_insets.last_bottom,
        )?;
        let dy: f32 = self.pane_origin().y.into();
        Some(dy + bar_y)
    }

    /// Visible built-in keyboard toolbar strip buttons and docked panel tiles in window coordinates.
    pub fn keyboard_toolbar_a11y_items(
        &self,
    ) -> Vec<blocksuite_editor::overlays::KeyboardToolbarA11yItem> {
        let origin = self.pane_origin();
        let dx: f32 = origin.x.into();
        let dy: f32 = origin.y.into();
        let mut items = self.overlays.keyboard_toolbar_a11y_items(
            self.window_size,
            self.topbar_height(),
            self.ime_insets.last_bottom,
            self.locale,
            self.overlays.keyboard_toolbar_last_marks(),
            self.snapshot.as_deref(),
        );
        for item in &mut items {
            item.rect.x += dx;
            item.rect.y += dy;
        }
        items
    }

    /// Activate a visible built-in keyboard toolbar button or docked panel tile by its stable
    /// accessibility suffix (`"more_panel"`, `"bold"`, `"dismiss"`, `"panel.basic.h1"`, ...).
    pub fn activate_keyboard_toolbar_a11y(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != crate::PlaygroundMode::Page || self.page_readonly {
            return false;
        }
        self.sync_keyboard_toolbar_state();
        let Some(item) = self
            .keyboard_toolbar_a11y_items()
            .into_iter()
            .find(|item| item.id == id)
        else {
            return false;
        };
        if item.disabled {
            return false;
        }
        self.run_keyboard_toolbar_action(item.action, window, cx);
        true
    }

    /// Report a host action started from the Edgeless element selection toolbar.
    pub fn dispatch_edgeless_host_action(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let block_id = self
            .edgeless
            .authoring
            .single_selected()
            .filter(|item| item.kind.is_block())
            .map(|item| item.id.clone())
            .or_else(|| {
                self.edgeless
                    .authoring
                    .painted_items
                    .iter()
                    .find(|item| {
                        item.kind.is_block() && self.edgeless.authoring.selection.contains(&item.id)
                    })
                    .map(|item| item.id.clone())
            });
        self.dispatch_host_action(id, HostActionSurface::EdgelessSelection, block_id, None, cx);
    }

    /// Focus the first editable paragraph on a writable Page (creating an empty paragraph only
    /// when the page has none yet, with zero CRDT writes when one already exists) and build a
    /// [`HostActionEvent`] anchored at that paragraph.
    pub fn focus_first_paragraph_and_build_host_action_event(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<HostActionEvent> {
        use blocksuite_playground_doc::{
            read::{BlockContent, NoteDisplayMode},
            schema::{BlockSpec, ParagraphType},
        };

        if self.mode != PlaygroundMode::Page
            || self.page_readonly
            || self.has_active_ime_composition(cx)
        {
            return None;
        }
        let page_id = self.page_id.clone()?;
        let snapshot = self.snapshot.as_ref()?;
        let root = snapshot.root.as_ref()?;
        let root_id = root.id.clone();
        let mut first_note: Option<String> = None;
        let mut first_paragraph: Option<String> = None;
        for child in &root.children {
            if let BlockContent::Note { display_mode, .. } = &child.content
                && !matches!(display_mode, NoteDisplayMode::EdgelessOnly)
            {
                if first_note.is_none() {
                    first_note = Some(child.id.clone());
                }
                for note_child in &child.children {
                    if matches!(note_child.content, BlockContent::Paragraph { .. }) {
                        first_paragraph = Some(note_child.id.clone());
                        break;
                    }
                }
                if first_paragraph.is_some() {
                    break;
                }
            }
        }
        let para_id = if let Some(existing) = first_paragraph {
            existing
        } else {
            let new_note_id = first_note.is_none().then(|| self.fresh_block_id());
            let new_para_id = self.fresh_block_id();
            let note_target = first_note.clone().or_else(|| new_note_id.clone())?;
            let para_for_edit = new_para_id.clone();
            let root_for_edit = root_id.clone();
            let note_for_edit = new_note_id.clone();
            let now_ms = self.now_ms(cx) as u64;
            self.edit_page(cx, move |session| {
                if let Some(note_id) = note_for_edit {
                    session.add_block(
                        note_id,
                        BlockSpec::Note { xywh: None },
                        Some(&root_for_edit),
                        None,
                        now_ms,
                    )?;
                }
                session.add_block(
                    para_for_edit,
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: String::new(),
                    },
                    Some(&note_target),
                    Some(0),
                    now_ms,
                )?;
                Ok(())
            })
            .ok()?;
            new_para_id
        };
        self.select_document_range(
            crate::editor_session::DocumentSelection::caret(crate::editor_session::DocPoint::new(
                para_id.clone(),
                0,
            )),
            window,
            cx,
        );
        // Lay out immediately so a newly inserted paragraph produces its real caret anchor
        // instead of falling back to the canvas origin from a stale previous-frame layout.
        let (_, canvas_size) = self.canvas_rect(window);
        let width = self
            .current_page_geometry(f32::from(canvas_size.width))
            .column_width;
        let _ = self.ensure_layout(width, window);
        let anchor = self.host_action_anchor(
            HostActionSurface::EmptyParagraph,
            Some(&para_id),
            Some(window),
        );
        Some(HostActionEvent {
            id,
            surface: HostActionSurface::EmptyParagraph,
            page_id,
            block_id: Some(para_id),
            anchor,
        })
    }

    /// Report the Slash host action with `key`, after the typed `/filter` is removed.
    pub(crate) fn run_slash_host_action(
        &mut self,
        key: u64,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let found =
            (self.host_actions.actions.slash_menu.iter()).find(|action| action.key() == key);
        if let Some(action) = found.copied() {
            self.dispatch_host_action(
                action.id,
                HostActionSurface::SlashMenu,
                None,
                Some(window),
                cx,
            );
        }
    }

    /// Take an unmodified `Space` at the caret of an empty paragraph for the host action of
    /// [`HostActions::empty_paragraph`]. Returns whether it took the key.
    pub(crate) fn take_empty_paragraph_space(
        &mut self,
        e: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self.host_actions.actions.empty_paragraph else {
            return false;
        };
        if e.keystroke.key != "space"
            || e.keystroke.modifiers.number_of_modifiers() != 0
            || self.mode != PlaygroundMode::Page
            || self.page_readonly
            || self.has_active_ime_composition(cx)
        {
            return false;
        }
        let Some(selection) = self.editor.selection.as_ref().filter(|sel| sel.empty()) else {
            return false;
        };
        let empty_paragraph = self.flow_layout().is_some_and(|layout| {
            layout
                .block(&selection.focus.block_id)
                .is_some_and(|block| {
                    matches!(block.body.kind, FlowKind::Paragraph(_)) && block.body.plain.is_empty()
                })
        });
        if empty_paragraph {
            self.dispatch_host_action(
                action.id,
                HostActionSurface::EmptyParagraph,
                None,
                Some(window),
                cx,
            );
        }
        empty_paragraph
    }

    fn dispatch_host_action(
        &mut self,
        id: &'static str,
        surface: HostActionSurface,
        explicit_block_id: Option<String>,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let (Some(handler), Some(page_id)) =
            (self.host_actions.handler.clone(), self.page_id.clone())
        else {
            return;
        };
        let block_id = explicit_block_id
            .or_else(|| (self.editor.selection.as_ref()).map(|sel| sel.focus.block_id.clone()))
            .or_else(|| self.editor.block_selection.first().cloned());
        let anchor = self.host_action_anchor(surface, block_id.as_deref(), window);
        let event = HostActionEvent {
            id,
            surface,
            page_id,
            block_id,
            anchor,
        };
        cx.defer(move |cx| handler(event, cx));
    }

    /// The selection box, the caret box, or the box of the targeted block, in window
    /// coordinates. An edited Edgeless note or Edgeless selection maps through the camera.
    /// Without any of them it is the origin of the canvas.
    fn host_action_anchor(
        &self,
        surface: HostActionSurface,
        block_id: Option<&str>,
        window: Option<&Window>,
    ) -> Bounds<Pixels> {
        if surface == HostActionSurface::EdgelessSelection
            && let Some(sel_box) = self.edgeless.authoring.selection_world_aabb()
        {
            let origin = self.canvas_origin();
            let tl = self
                .edgeless
                .camera
                .world_to_screen(point(px(sel_box.x), px(sel_box.y)), origin);
            let br = self
                .edgeless
                .camera
                .world_to_screen(point(px(sel_box.right()), px(sel_box.bottom())), origin);
            return Bounds::new(
                tl,
                size((br.x - tl.x).max(px(2.0)), (br.y - tl.y).max(px(2.0))),
            );
        }
        if matches!(
            surface,
            HostActionSurface::CodeBlockToolbar | HostActionSurface::ImageBlockToolbar
        ) && let Some(bid) = block_id
        {
            if let (PlaygroundMode::Page, Some(layout), Some(window)) =
                (self.mode, self.flow_layout(), window)
                && let Some(block) = layout.block(bid)
            {
                let world = if surface == HostActionSurface::ImageBlockToolbar {
                    block
                        .body
                        .image_box()
                        .map(|r| r.translated(block.x, block.y))
                        .unwrap_or_else(|| block.rect())
                } else {
                    block.rect()
                };
                return self.screen_rect(world, window);
            }
            if self.mode == PlaygroundMode::Edgeless
                && let Some((_, layout, Some(transform))) = self.active_overlay_target()
                && let Some(block) = layout.block(bid)
            {
                let world = if surface == HostActionSurface::ImageBlockToolbar {
                    block
                        .body
                        .image_box()
                        .map(|r| r.translated(block.x, block.y))
                        .unwrap_or_else(|| block.rect())
                } else {
                    block.rect()
                };
                let screen = transform.rect_to_screen(&world);
                return Bounds::new(
                    point(px(screen.x), px(screen.y)),
                    size(px(screen.w), px(screen.h)),
                );
            }
        }
        let selection = self.editor.selection.as_ref();
        let anchor = match (self.mode, self.flow_layout(), window) {
            (PlaygroundMode::Page, Some(layout), Some(window)) => {
                let rects = match selection {
                    Some(sel) => {
                        let rects = Self::selection_rects_for(sel, &layout);
                        let caret = (layout.block(&sel.focus.block_id))
                            .and_then(|block| block.caret_rect(sel.focus.caret));
                        if rects.is_empty() {
                            caret.into_iter().collect()
                        } else {
                            rects
                        }
                    }
                    None => (self.editor.block_selection.iter())
                        .filter_map(|id| Some(layout.block(id)?.rect()))
                        .collect(),
                };
                (rects.into_iter().reduce(union)).map(|rect| self.screen_rect(rect, window))
            }
            (PlaygroundMode::Edgeless, _, _) => selection.and_then(|sel| {
                [&sel.anchor, &sel.focus]
                    .into_iter()
                    .filter_map(|point| {
                        self.edgeless_spatial_block_caret_bounds(&point.block_id, point.offset())
                    })
                    .reduce(|a, b| a.union(&b))
            }),
            _ => None,
        };
        anchor.unwrap_or_else(|| Bounds::new(self.canvas_origin(), size(px(0.0), px(0.0))))
    }
}

fn union(a: FlowRect, b: FlowRect) -> FlowRect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    FlowRect::new(
        x,
        y,
        a.right().max(b.right()) - x,
        a.bottom().max(b.bottom()) - y,
    )
}
