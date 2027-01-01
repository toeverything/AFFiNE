use ui::Keystroke;

use crate::block_flow::{CodeScroll, FlowLayout, ScrolledCode};

use super::{BookmarkPrompt, LinkBar, LinkEditField, Overlays, SlashMenu};

/// Text a keystroke types, if it types any. `secondary` is the platform's command
/// modifier.
pub(super) fn typed_text(keystroke: &Keystroke, secondary: bool) -> Option<String> {
    let modifiers = &keystroke.modifiers;
    if secondary || modifiers.function {
        return None;
    }
    if let Some(text) = keystroke
        .key_char
        .as_ref()
        .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
    {
        return Some(text.clone());
    }
    let mut chars = keystroke.key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if !modifiers.alt => Some(if modifiers.shift {
            ch.to_uppercase().collect()
        } else {
            ch.to_string()
        }),
        _ => None,
    }
}

pub(super) fn push_toggle_code_wrap(
    block_id: String,
    scene: Option<&super::OverlayScene<'_>>,
    effects: &mut super::OverlayEffects,
) {
    if let Some(scene) = scene
        && let Some(blocksuite_playground_doc::read::BlockContent::Code { wrap, .. }) =
            scene.snapshot.block(&block_id).map(|node| &node.content)
    {
        effects.edits.push(super::DocEdit::SetProp {
            block_id,
            key: "prop:wrap",
            value: if *wrap {
                y_octo::Any::False
            } else {
                y_octo::Any::True
            },
        });
        effects.redraw = true;
    }
}

pub(super) fn place_touch_docked_toolbar(
    vp: crate::block_flow::FlowRect,
    width: f32,
    height: f32,
) -> crate::block_flow::FlowRect {
    let clamped_w = width.min((vp.w - 2.0 * super::POPOVER_EDGE_MARGIN).max(width.min(200.0)));
    crate::block_flow::FlowRect::new(
        (vp.x + (vp.w - clamped_w) * 0.5).round(),
        (vp.bottom() - height - super::POPOVER_EDGE_MARGIN)
            .max(vp.y + super::POPOVER_EDGE_MARGIN)
            .round(),
        clamped_w,
        height,
    )
}

pub(super) fn normalize_code_language(language: &str) -> y_octo::Any {
    let trimmed = language.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("plain")
        || trimmed.eq_ignore_ascii_case("plain text")
    {
        y_octo::Any::Null
    } else {
        y_octo::Any::String(trimmed.to_string())
    }
}

impl Overlays {
    /// The slash menu, while it is open.
    pub fn slash_menu(&self) -> Option<&SlashMenu> {
        self.slash.as_ref().filter(|menu| !menu.presence.closing)
    }

    /// Whether the formatting toolbar is open.
    pub fn format_toolbar_open(&self) -> bool {
        self.open_toolbar().is_some()
    }

    /// Text of the toolbar's link field, while that field is open.
    pub fn link_url(&self) -> Option<&str> {
        self.link_field().map(LinkBar::url)
    }

    /// The toolbar's link field, while it is open.
    pub fn link_field(&self) -> Option<&LinkBar> {
        self.open_toolbar()?.link.as_ref()
    }

    pub fn link_field_mut(&mut self) -> Option<&mut LinkBar> {
        self.open_toolbar_mut()?.link.as_mut()
    }

    /// Whichever overlay text field currently owns text input (equation, bookmark, code lang search, or link).
    pub fn active_text_field(&self) -> Option<&LinkBar> {
        self.active_text_field_with_link_kind()
            .map(|(input, _)| input)
    }

    /// The current overlay text input and its field kind if it is a link input.
    pub fn active_text_field_with_link_kind(&self) -> Option<(&LinkBar, Option<LinkEditField>)> {
        let other = self
            .equation_editor()
            .map(|editor| &editor.input)
            .or_else(|| self.bookmark_prompt().map(BookmarkPrompt::active_input))
            .or_else(|| self.code_lang_picker().map(|picker| &picker.input));
        if let Some(input) = other {
            return Some((input, None));
        }
        let toolbar = self.open_toolbar()?;
        if toolbar.active_link_field == LinkEditField::Text
            && let Some(input) = toolbar.link_text.as_ref()
        {
            return Some((input, Some(LinkEditField::Text)));
        }
        Some((toolbar.link.as_ref()?, Some(LinkEditField::Url)))
    }

    pub fn active_text_field_mut(&mut self) -> Option<&mut LinkBar> {
        if self.equation_editor().is_some() {
            return self.equation_editor_mut().map(|editor| &mut editor.input);
        }
        if self.bookmark_prompt().is_some() {
            return self
                .bookmark_prompt_mut()
                .map(BookmarkPrompt::active_input_mut);
        }
        if self.code_lang_picker().is_some() {
            return self.code_lang_picker_mut().map(|picker| &mut picker.input);
        }
        let tb = self.open_toolbar_mut()?;
        if tb.active_link_field == LinkEditField::Text && tb.link_text.is_some() {
            tb.link_text.as_mut()
        } else {
            tb.link.as_mut()
        }
    }

    /// Sideways scroll of a code/table/database block.
    pub fn code_scroll_x(&self, block_id: &str) -> f32 {
        self.code_scroll.get(block_id).copied().unwrap_or(0.0)
    }

    /// Explicitly stored sideways scroll of a block (`None` when using its layout default).
    pub fn explicit_code_scroll_x(&self, block_id: &str) -> Option<f32> {
        self.code_scroll.get(block_id).copied()
    }

    /// Effective sideways scroll of a block, falling back to `code.initial_x` until the user
    /// scrolls it manually.
    pub fn code_scroll_x_for(&self, block_id: &str, code: CodeScroll) -> f32 {
        self.code_scroll
            .get(block_id)
            .copied()
            .unwrap_or(code.initial_x)
    }

    /// The code blocks of `layout` that are scrolled sideways.
    pub fn scrolled_code(&self, layout: &FlowLayout) -> Vec<ScrolledCode> {
        self.code_scroll
            .iter()
            .filter_map(|(block_id, scroll)| {
                ScrolledCode::of_block(layout.block(block_id)?, *scroll)
            })
            .collect()
    }

    /// Scroll a code block sideways so the caret at `caret_x` (relative to its code area,
    /// unscrolled) is in view.
    pub fn reveal_code_x(&mut self, block_id: &str, caret_x: f32, code: CodeScroll) {
        let current = self.code_scroll_x(block_id);
        let next = if caret_x < current {
            caret_x
        } else if caret_x > current + code.area.w - 2.0 {
            caret_x - code.area.w + 2.0
        } else {
            current
        };
        let next = next.clamp(0.0, code.max_x).round();
        if next > 0.0 {
            self.code_scroll.insert(block_id.to_string(), next);
        } else {
            self.code_scroll.remove(block_id);
        }
    }

    /// Scroll a wide table sideways so the active cell `[cell_left, cell_right]` and its
    /// caret at `caret_x` (all relative to `code.area.x`, unscrolled) stay inside the viewport.
    pub fn reveal_table_cell_x(
        &mut self,
        block_id: &str,
        cell_left: f32,
        cell_right: f32,
        caret_x: f32,
        code: CodeScroll,
    ) {
        let current = self.code_scroll_x_for(block_id, code);
        let view_w = code.area.w;
        let mut next = current;
        if cell_right - cell_left <= view_w {
            if cell_left < next {
                next = cell_left;
            } else if cell_right > next + view_w {
                next = cell_right - view_w;
            }
        } else if caret_x < next + 8.0 {
            next = (caret_x - 8.0).max(0.0);
        } else if caret_x > next + view_w - 8.0 {
            next = caret_x - view_w + 8.0;
        }
        let next = next.clamp(0.0, code.max_x).round();
        if next > 0.0 {
            self.code_scroll.insert(block_id.to_string(), next);
        } else {
            self.code_scroll.remove(block_id);
        }
    }

    /// Begin dragging one or more blocks from a gutter drag handle.
    pub fn start_drag(&mut self, block_id: String, dragged_ids: Vec<String>, now_ms: f64) {
        self.start_drag_with_anchor(block_id, dragged_ids, None, now_ms);
    }

    /// Begin a drag-handle press at optional screen-space `anchor`. When `anchor` is `Some`,
    /// a release before the drag threshold selects the block.
    pub fn start_drag_with_anchor(
        &mut self,
        block_id: String,
        dragged_ids: Vec<String>,
        anchor: Option<(f32, f32)>,
        now_ms: f64,
    ) {
        self.close_slash(now_ms);
        self.close_link_field();
        let ids = if dragged_ids.is_empty() {
            vec![block_id.clone()]
        } else {
            dragged_ids
        };
        self.drag = Some(super::BlockDrag {
            block_id,
            dragged_ids: ids,
            start_screen: anchor,
            pointer_screen: anchor,
            moved: anchor.is_none(),
            slot: None,
            press_rect_anim: super::EaseOut::with_duration(
                0.0,
                1.0,
                now_ms,
                super::HANDLE_STRETCH_MS,
            ),
        });
        self.drop_indicator_motion = None;
    }

    pub(super) fn handle_marquee_start(
        &mut self,
        scene: &super::OverlayScene<'_>,
        x: f32,
        y: f32,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) {
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_popup(now_ms);
        self.close_context_menu(now_ms);
        self.drag = None;
        self.drop_indicator_motion = None;
        let world = scene.screen_to_world(x, y);
        self.marquee = Some(super::PageMarquee {
            start_world: world,
            current_world: world,
            start_screen: (x, y),
            pointer_screen: (x, y),
            active: false,
        });
        effects.redraw = true;
    }

    pub(super) fn handle_marquee_move(
        &mut self,
        scene: &super::OverlayScene<'_>,
        x: f32,
        y: f32,
        effects: &mut super::OverlayEffects,
    ) {
        let Some(marquee) = self.marquee.as_mut() else {
            return;
        };
        marquee.pointer_screen = (x, y);
        marquee.current_world = scene.screen_to_world(x, y);
        if !marquee.active
            && (x - marquee.start_screen.0).hypot(y - marquee.start_screen.1)
                > super::MARQUEE_START_THRESHOLD_PX
        {
            marquee.active = true;
        }
        if marquee.active
            && let Some(root) = scene.snapshot.root.as_ref()
        {
            let selected =
                super::resolve_marquee_selection(root, scene.layout, marquee.world_rect());
            effects.set_block_selection = Some(selected);
            effects.redraw = true;
        }
    }

    /// Recompute pure drop-target or marquee-selection geometry after a per-frame edge auto-scroll
    /// step, without dispatching overlay events or triggering re-entrant notifications during render.
    pub fn refresh_edge_scroll_geometry(
        &mut self,
        scene: &super::OverlayScene<'_>,
        now_ms: f64,
    ) -> Option<Vec<String>> {
        if let Some(marquee) = self.marquee.as_mut().filter(|m| m.active) {
            let (px, py) = marquee.pointer_screen;
            marquee.current_world = scene.screen_to_world(px, py);
            let root = scene.snapshot.root.as_ref()?;
            return Some(super::resolve_marquee_selection(
                root,
                scene.layout,
                marquee.world_rect(),
            ));
        }
        if let Some(drag) = self.drag.as_mut().filter(|d| d.moved)
            && let Some((px, py)) = drag.pointer_screen
        {
            let (world_x, world_y) = scene.screen_to_world(px, py);
            let slot = super::resolve_tree_drop_target(scene, &drag.dragged_ids, world_x, world_y);
            let visible_slot = slot
                .as_ref()
                .filter(|s| {
                    !scene
                        .snapshot
                        .root
                        .as_ref()
                        .is_some_and(|root| s.is_noop_for(root, &drag.dragged_ids))
                })
                .cloned();
            drag.slot = slot;
            self.update_drop_indicator_motion(visible_slot.as_ref(), now_ms);
        }
        None
    }

    /// Hide the hovered gutter handle (e.g. when typing or scrolling).
    pub fn hide_hover(&mut self) {
        self.hovered = None;
        self.hscroll_hovered = None;
        self.hscroll_drag = None;
        self.handle_hot = false;
        self.handle_stretch = None;
    }

    /// Whether a Page-margin marquee drag (`PageDraggingArea`) is currently in progress.
    pub fn marquee_active(&self) -> bool {
        self.marquee.is_some()
    }

    /// Screen-space Y coordinate of the active pointer when an edge-scrollable gesture
    /// (`BlockDrag` after threshold or `PageMarquee` after threshold) is running.
    pub fn edge_scroll_pointer(&self) -> Option<(f32, f32)> {
        if let Some(drag) = self.drag.as_ref().filter(|d| d.moved) {
            return drag.pointer_screen;
        }
        if let Some(marquee) = self.marquee.as_ref().filter(|m| m.active) {
            return Some(marquee.pointer_screen);
        }
        None
    }

    /// Current grabber hover-stretch progress in `[0.0, 1.0]`.
    pub fn handle_stretch_progress(&self, now_ms: f64) -> f32 {
        if self.drag.is_some() {
            return 1.0;
        }
        self.handle_stretch
            .map_or(if self.handle_hot { 1.0 } else { 0.0 }, |m| {
                m.value_at(now_ms) as f32
            })
    }

    pub(super) fn set_handle_hot(&mut self, hot: bool, now_ms: f64) {
        if hot == self.handle_hot {
            return;
        }
        let from = self.handle_stretch_progress(now_ms) as f64;
        let to = if hot { 1.0 } else { 0.0 };
        self.handle_hot = hot;
        self.handle_stretch = Some(super::EaseOut::with_duration(
            from,
            to,
            now_ms,
            super::HANDLE_STRETCH_MS,
        ));
    }

    pub(super) fn update_drop_indicator_motion(
        &mut self,
        slot: Option<&super::TreeDropTarget>,
        now_ms: f64,
    ) {
        let Some(slot) = slot else {
            self.drop_indicator_motion = None;
            return;
        };
        let to = (
            slot.indicator_world_x,
            slot.indicator_world_y,
            slot.indicator_world_width,
        );
        if let Some(prev) = self.drop_indicator_motion {
            if (prev.to.0 - to.0).abs() < 0.5
                && (prev.to.1 - to.1).abs() < 0.5
                && (prev.to.2 - to.2).abs() < 0.5
            {
                return;
            }
            let from = prev.value_at(now_ms);
            self.drop_indicator_motion = Some(super::DropIndicatorMotion {
                from,
                to,
                progress: super::EaseOut::with_duration(
                    0.0,
                    1.0,
                    now_ms,
                    super::DROP_INDICATOR_MOTION_MS,
                ),
            });
        } else {
            self.drop_indicator_motion = Some(super::DropIndicatorMotion {
                from: to,
                to,
                progress: super::EaseOut::with_duration(
                    1.0,
                    1.0,
                    now_ms,
                    super::DROP_INDICATOR_MOTION_MS,
                ),
            });
        }
    }

    /// Whether database creation/editing is restricted (e.g. mobile read-only mode).
    pub fn set_database_readonly(&mut self, readonly: bool) {
        self.database_readonly = readonly;
    }

    /// Whether a block's disclosure chevron is turning between its two states.
    pub fn chevron_turning(&self, block_id: &str) -> bool {
        self.chevrons.contains_key(block_id)
    }

    /// Code block whose copy button currently reads `Copied`.
    pub fn copied_block(&self) -> Option<&str> {
        self.copied.as_ref().map(|(block_id, _)| block_id.as_str())
    }

    /// The `Copied` timer of `generation` ran out. Returns whether a label went away.
    pub fn copied_expired(&mut self, generation: u64) -> bool {
        if let Some((block_id, current)) = self.copied.as_ref()
            && *current == generation
        {
            let expired_block = block_id.clone();
            self.copied = None;
            self.clear_expired_copied_tooltip(&expired_block);
            return true;
        }
        false
    }

    /// Whether the pointer is on the drag handle itself, not just on its block's row.
    pub fn drag_handle_hot(&self) -> bool {
        self.handle_hot
    }

    /// Block whose row the pointer is on.
    pub fn hovered_block(&self) -> Option<&str> {
        self.hovered.as_deref()
    }

    /// Block being dragged by its handle.
    pub fn dragged_block(&self) -> Option<&str> {
        self.drag.as_ref().map(|drag| drag.block_id.as_str())
    }

    /// Clear the editor's landing and scroll targets while the host owns the pointer.
    /// The next move in the editor recomputes both for the same block drag.
    pub fn suspend_block_drop(&mut self) {
        if let Some(drag) = self.drag.as_mut() {
            drag.slot = None;
            drag.pointer_screen = None;
            self.drop_indicator_motion = None;
        }
    }

    /// Where the dragged block would land.
    pub fn tree_drop_target(&self) -> Option<&super::TreeDropTarget> {
        self.drag.as_ref()?.slot.as_ref()
    }

    /// Whether a to-do checkbox radial pulse is currently in flight for `block_id`.
    pub fn todo_pulse_active(&self, block_id: &str) -> bool {
        self.todo_pulses.contains_key(block_id)
    }

    /// Drop every popover, hover and gesture at once, e.g. when the page is hidden or
    /// replaced.
    pub fn reset(&mut self) {
        self.reset_generation = self.reset_generation.wrapping_add(1);
        self.toolbar_bounds = Default::default();
        self.table_axis_scroll.set(0.0);
        self.hovered = None;
        self.hscroll_hovered = None;
        self.hscroll_drag = None;
        self.handle_hot = false;
        self.handle_stretch = None;
        self.slash = None;
        self.toolbar = None;
        self.drag = None;
        self.drop_indicator_motion = None;
        self.marquee = None;
        self.last_scroll_y = None;
        self.chevrons.clear();
        self.todo_pulses.clear();
        self.linked_doc = None;
        self.linked_doc_date_picker = None;
        self.link_popup = None;
        self.equation = None;
        self.bookmark = None;
        self.code_lang_picker = None;
        self.code_toolbar_hover = None;
        self.code_toolbar_rect = None;
        self.touch_code_more_anchor = None;
        self.code_more_menu = None;
        self.image_lightbox = None;
        self.image_toolbar_rect = None;
        self.attachment_toolbar_rect = None;
        self.bookmark_toolbar_rect = None;
        self.embed_toolbar_rect = None;
        self.callout_toolbar_rect = None;
        self.block_submenu = None;
        self.block_submenu_measure
            .set(super::MeasuredOverlayRect::Hidden);
        self.trigger_bounds.clear();
        self.callout_icon_picker_block = None;
        self.callout_icon_picker_rect = None;
        self.context_menu = None;
        self.context_toast = None;
        self.keyboard_toolbar.visible = false;
        self.keyboard_toolbar.close_transient();
        self.format_cache = None;
        self.block_selection_rects_cache = None;
        self.text_selection_rects_cache = None;
        self.block_format_cache = None;
    }

    pub(super) fn in_flight(&self, now_ms: f64) -> bool {
        !self.chevrons.is_empty()
            || !self.todo_pulses.is_empty()
            || self.handle_stretch.is_some_and(|m| !m.is_finished(now_ms))
            || self
                .drop_indicator_motion
                .is_some_and(|m| !m.progress.is_finished(now_ms))
            || self
                .drag
                .as_ref()
                .is_some_and(|d| !d.press_rect_anim.is_finished(now_ms))
            || self
                .slash
                .as_ref()
                .is_some_and(|menu| menu.presence.in_flight(now_ms) || menu.presence.closing)
            || self
                .linked_doc
                .as_ref()
                .is_some_and(|menu| menu.presence.in_flight(now_ms) || menu.presence.closing)
            || self
                .linked_doc_date_picker
                .as_ref()
                .is_some_and(|picker| picker.presence.in_flight(now_ms) || picker.presence.closing)
            || self
                .link_popup
                .as_ref()
                .is_some_and(|popup| popup.presence.in_flight(now_ms) || popup.presence.closing)
            || self.toolbar.as_ref().is_some_and(|toolbar| {
                toolbar.presence.in_flight(now_ms) || toolbar.presence.closing
            })
            || self.link_create_in_flight(now_ms)
            || self
                .equation
                .as_ref()
                .is_some_and(|editor| editor.presence.in_flight(now_ms) || editor.presence.closing)
            || self
                .bookmark
                .as_ref()
                .is_some_and(|prompt| prompt.presence.in_flight(now_ms) || prompt.presence.closing)
            || self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.presence.in_flight(now_ms) || menu.presence.closing)
            || self
                .code_lang_picker
                .as_ref()
                .is_some_and(|p| p.presence.in_flight(now_ms) || p.presence.closing)
            || self
                .code_toolbar_hover
                .as_ref()
                .is_some_and(|h| h.in_flight(now_ms))
            || self
                .code_more_menu
                .as_ref()
                .is_some_and(|m| m.presence.in_flight(now_ms) || m.presence.closing)
            || self
                .image_lightbox
                .as_ref()
                .is_some_and(|lb| lb.presence.in_flight(now_ms) || lb.presence.closing)
            || self.image_hover.next_deadline_ms().is_some()
            || self.surface_ref_hover.next_deadline_ms().is_some()
    }
}

impl Overlays {
    /// Drop state that no longer matches the page, and finished transitions.
    pub(super) fn reconcile(&mut self, scene: &super::OverlayScene<'_>, now_ms: f64) {
        let layout = scene.layout;
        if self
            .last_scroll_y
            .is_some_and(|prev| (scene.scroll_y - prev).abs() > 0.5)
            && self.drag.is_none()
            && self.marquee.is_none()
        {
            self.hide_hover();
        }
        self.last_scroll_y = Some(scene.scroll_y);
        if self.handle_stretch.is_some_and(|m| m.is_finished(now_ms)) {
            self.handle_stretch = None;
        }
        let _ = self.image_hover.tick(now_ms);
        let _ = self.surface_ref_hover.tick(now_ms);
        if self
            .surface_ref_hover
            .active_target()
            .is_some_and(|bid| layout.block(bid).is_none())
        {
            self.surface_ref_hover.reset();
        }
        if self
            .image_hover
            .active_target()
            .is_some_and(|bid| layout.block(bid).is_none())
        {
            self.image_hover.reset();
        }
        self.retain_block_submenu(scene);
        if self
            .table_hover
            .block_id
            .as_deref()
            .is_some_and(|bid| layout.block(bid).is_none())
        {
            self.table_hover = super::TableHoverState::default();
        }
        if self
            .drop_indicator_motion
            .is_some_and(|m| m.progress.is_finished(now_ms))
            && self.drag.is_none()
        {
            self.drop_indicator_motion = None;
        }
        self.chevrons.retain(|block_id, motion| {
            !motion.is_finished(now_ms) && layout.block(block_id).is_some()
        });
        self.todo_pulses.retain(|block_id, motion| {
            !motion.is_finished(now_ms) && layout.block(block_id).is_some()
        });
        self.code_scroll.retain(|block_id, scroll| {
            match layout
                .block(block_id)
                .and_then(|block| block.body.code_scroll)
            {
                Some(code) => {
                    *scroll = scroll.clamp(0.0, code.max_x);
                    (*scroll - code.initial_x).abs() > f32::EPSILON
                }
                None => false,
            }
        });
        if self
            .hovered
            .as_ref()
            .is_some_and(|block_id| layout.block(block_id).is_none())
        {
            self.hovered = None;
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| layout.block(&drag.block_id).is_none())
        {
            self.drag = None;
        }
        if self
            .copied
            .as_ref()
            .is_some_and(|(block_id, _)| layout.block(block_id).is_none())
        {
            self.copied = None;
        }
        if self.slash.as_ref().is_some_and(|menu| {
            menu.presence.gone(now_ms) || layout.block(&menu.block_id).is_none()
        }) {
            self.slash = None;
        }
        if self.linked_doc.as_ref().is_some_and(|menu| {
            menu.presence.gone(now_ms) || layout.block(&menu.block_id).is_none()
        }) {
            self.linked_doc = None;
        }
        if self.linked_doc_date_picker.as_ref().is_some_and(|picker| {
            picker.presence.gone(now_ms) || layout.block(&picker.block_id).is_none()
        }) {
            self.linked_doc_date_picker = None;
        }
        if self.link_popup.as_ref().is_some_and(|popup| {
            popup.presence.gone(now_ms) || layout.block(popup.target.block_id()).is_none()
        }) {
            self.link_popup = None;
        }
        self.sync_toolbar(scene.selection, now_ms);
        if self
            .toolbar
            .as_ref()
            .is_some_and(|toolbar| toolbar.presence.gone(now_ms))
        {
            self.toolbar = None;
        }
        if self.equation.as_ref().is_some_and(|editor| {
            editor.presence.gone(now_ms) || layout.block(editor.target.block_id()).is_none()
        }) {
            self.equation = None;
        }
        if self.bookmark.as_ref().is_some_and(|prompt| {
            prompt.presence.gone(now_ms) || layout.block(&prompt.block_id).is_none()
        }) {
            self.bookmark = None;
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.presence.gone(now_ms))
        {
            self.context_menu = None;
        }
        if self
            .code_lang_picker
            .as_ref()
            .is_some_and(|p| p.presence.gone(now_ms) || layout.block(&p.block_id).is_none())
        {
            self.code_lang_picker = None;
        }
        if self
            .code_more_menu
            .as_ref()
            .is_some_and(|m| m.presence.gone(now_ms) || layout.block(&m.block_id).is_none())
        {
            self.code_more_menu = None;
        }
        self.sync_code_toolbar_hover(scene, now_ms);
        if self
            .image_lightbox
            .as_ref()
            .is_some_and(|lb| lb.presence.gone(now_ms) || layout.block(&lb.block_id).is_none())
        {
            self.image_lightbox = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{BlockToolbarSubmenu, Overlays};
    use crate::block_flow::FlowRect;

    #[test]
    fn reset_drops_block_toolbar_rects_submenus_and_table_axis_scroll() {
        let mut overlays = Overlays::default();
        let rect = Some(FlowRect::new(10.0, 10.0, 20.0, 20.0));
        overlays.table_axis_scroll.set(48.0);
        overlays.block_submenu = Some(BlockToolbarSubmenu::ImageMore("image".into()));
        overlays
            .block_submenu_measure
            .set(super::super::MeasuredOverlayRect::Visible(FlowRect::new(
                10.0, 10.0, 20.0, 20.0,
            )));
        assert!(overlays.shields_point(15.0, 15.0));
        overlays.reset();
        assert!(!overlays.shields_point(15.0, 15.0));
        assert!(overlays.block_submenu.is_none());
        assert_eq!(
            overlays.block_submenu_measure.get(),
            super::super::MeasuredOverlayRect::Hidden
        );
        let rects: [fn(&mut Overlays) -> &mut Option<FlowRect>; 5] = [
            |o| &mut o.image_toolbar_rect,
            |o| &mut o.bookmark_toolbar_rect,
            |o| &mut o.embed_toolbar_rect,
            |o| &mut o.callout_toolbar_rect,
            |o| &mut o.attachment_toolbar_rect,
        ];
        for slot in rects {
            *slot(&mut overlays) = rect;
            assert!(overlays.shields_point(15.0, 15.0));
            overlays.reset();
            assert!(!overlays.shields_point(15.0, 15.0));
        }
        assert!(overlays.block_submenu.is_none());
        assert_eq!(overlays.table_axis_scroll.get(), 0.0);
    }
}
