//! `Edit Description` popover of bookmark, card embed, and linked-doc cards (AFFiNE
//! `toggleEmbedCardEditModal`): a title field, a description field, `Reset` on a linked doc,
//! and `Save`. `Save` writes the trimmed title and description in one undo step and needs a
//! title. `Reset` clears the aliases of a linked doc. `Escape` and an outside press write
//! nothing.

mod multiline;

use std::{cell::Cell, rc::Rc};

use ui::{
    AnyElement, Context, FontWeight, MouseDownEvent, SharedString, Window, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte},
    theme::{FONT_SANS, Palette, TYPOGRAPHY},
};

use super::{
    BookmarkPrompt, BookmarkPromptKind, DocEdit, LinkBar, OverlayEffects, OverlayEvent,
    OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, Placement, SingleLineInputSpec,
    chrome_border_color, chrome_panel_bg, emit, emit_val, paint_single_line_input_inner_sized,
    place, place_popover,
};

use super::input_field::single_line_scroll_x;
use multiline::{
    VisualDescLine, build_visual_desc_lines, card_alias_description_field, compute_desc_caret,
    wrap_desc_lines,
};

const CARD_EDIT_WIDTH: f32 = 421.0;
const CARD_EDIT_PAD: f32 = 12.0;
const CARD_EDIT_FIELD_H: f32 = 28.0;
const CARD_EDIT_DESCRIPTION_MIN_H: f32 = 80.0;
const CARD_EDIT_DESCRIPTION_MAX_H: f32 = 160.0;
pub(super) const CARD_EDIT_DESC_PAD_X: f32 = 10.0;
pub(super) const CARD_EDIT_DESC_PAD_Y: f32 = 4.0;
pub(super) const CARD_EDIT_DESC_LINE_H: f32 = 22.0;
const CARD_EDIT_DESCRIPTION_MAX_UTF16: usize = 500;
const CARD_EDIT_BUTTON_H: f32 = 28.0;
const CARD_EDIT_OFFSET: f32 = 8.0;

/// The field of the card edit popover that takes text input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardAliasField {
    Title,
    Description,
}

/// State of the card edit popover beside its title field ([`BookmarkPrompt::input`]).
#[derive(Clone, Debug, PartialEq)]
pub struct CardAliasEdit {
    pub description: LinkBar,
    pub focus: CardAliasField,
    /// The stored `(title, description)` properties, to skip a save that changes nothing.
    pub stored: (Option<String>, Option<String>),
    /// A linked doc card: its fields edit aliases of the document and `Reset` clears them.
    pub linked_doc: bool,
    pub reveal_caret: bool,
    pub(in crate::overlays) desc_scroll_y: f32,
    pub(in crate::overlays) desc_max_scroll_y: f32,
    pub(in crate::overlays) desc_drag_anchor: Option<usize>,
    pub(in crate::overlays) drag_active: Rc<Cell<bool>>,
    pub(in crate::overlays) desc_lines: Vec<VisualDescLine>,
}

impl CardAliasEdit {
    /// Laid-out `(start_u16, end_u16)` visual line ranges of the multiline description box.
    pub fn description_visual_line_ranges(&self) -> Vec<(usize, usize)> {
        self.desc_lines
            .iter()
            .map(|l| (l.start_u16, l.end_u16))
            .collect()
    }

    fn visual_line_index_for_u16(&self, u16_off: usize) -> usize {
        for (idx, line) in self.desc_lines.iter().enumerate() {
            let at_soft_wrap_end = line.soft_wrapped_next && u16_off == line.end_u16;
            if u16_off >= line.start_u16 && u16_off <= line.end_u16 && !at_soft_wrap_end {
                return idx;
            }
        }
        self.desc_lines.len().saturating_sub(1)
    }

    pub(in crate::overlays) fn move_vertical_line(&mut self, down: bool, shift: bool) {
        self.reveal_caret = true;
        let focus = self.description.input.focus();
        if !self.desc_lines.is_empty() {
            let cur_idx = self.visual_line_index_for_u16(focus);
            let cur_x = self.desc_lines[cur_idx].x_for_u16(focus);
            let next_off = if down {
                if cur_idx + 1 < self.desc_lines.len() {
                    self.desc_lines[cur_idx + 1].nearest_u16_for_x(cur_x)
                } else {
                    self.desc_lines.last().map_or(0, |l| l.end_u16)
                }
            } else if cur_idx > 0 {
                self.desc_lines[cur_idx - 1].nearest_u16_for_x(cur_x)
            } else {
                0
            };
            self.description.input.move_caret(next_off, shift);
            return;
        }
        let text = self.description.input.text();
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut u16_pos = 0usize;
        for part in text.split('\n') {
            let len = utf16_len(part);
            lines.push((u16_pos, u16_pos + len));
            u16_pos += len + 1;
        }
        let Some(cur_idx) = lines.iter().position(|&(s, e)| focus >= s && focus <= e) else {
            return;
        };
        let col = focus.saturating_sub(lines[cur_idx].0);
        let next_off = if down {
            if cur_idx + 1 < lines.len() {
                let (ns, ne) = lines[cur_idx + 1];
                (ns + col).min(ne)
            } else {
                lines.last().map_or(0, |&(_, e)| e)
            }
        } else if cur_idx > 0 {
            let (ps, pe) = lines[cur_idx - 1];
            (ps + col).min(pe)
        } else {
            0
        };
        self.description.input.move_caret(next_off, shift);
    }
}

impl BookmarkPrompt {
    /// The field that takes text input: the description field of a card edit popover when it
    /// has focus, else the prompt input.
    pub fn active_input(&self) -> &LinkBar {
        match &self.kind {
            BookmarkPromptKind::CardAlias(edit) if edit.focus == CardAliasField::Description => {
                &edit.description
            }
            _ => &self.input,
        }
    }

    pub fn active_input_mut(&mut self) -> &mut LinkBar {
        match &mut self.kind {
            BookmarkPromptKind::CardAlias(edit) if edit.focus == CardAliasField::Description => {
                edit.reveal_caret = true;
                &mut edit.description
            }
            _ => &mut self.input,
        }
    }
}

impl Overlays {
    /// Open the card edit popover on `block_id` with the shown `title` and `description`.
    /// `stored` holds the block's own title and description properties.
    pub fn open_card_alias_prompt(
        &mut self,
        block_id: String,
        (title, description): (String, String),
        stored: (Option<String>, Option<String>),
        linked_doc: bool,
        now_ms: f64,
    ) {
        let mut desc_input = Utf16ImeBuffer::new(description, true)
            .with_max_utf16_len(CARD_EDIT_DESCRIPTION_MAX_UTF16);
        let end = desc_input.text().encode_utf16().count();
        desc_input.select(end..end);
        let description = LinkBar {
            input: desc_input,
            bounds: None,
        };
        let edit = CardAliasEdit {
            description,
            focus: CardAliasField::Title,
            stored,
            linked_doc,
            reveal_caret: false,
            desc_scroll_y: 0.0,
            desc_max_scroll_y: 0.0,
            desc_drag_anchor: None,
            drag_active: Rc::new(Cell::new(false)),
            desc_lines: Vec::new(),
        };
        self.open_single_line_prompt(block_id, BookmarkPromptKind::CardAlias(edit), title, now_ms);
        // The title opens selected, as AFFiNE selects the title input.
        if let Some(prompt) = self.bookmark_prompt_mut() {
            prompt.input.input.select_all();
        }
    }

    /// The open card edit popover, if any.
    pub fn card_alias_prompt(&self) -> Option<(&BookmarkPrompt, &CardAliasEdit)> {
        let prompt = self.bookmark_prompt()?;
        match &prompt.kind {
            BookmarkPromptKind::CardAlias(edit) => Some((prompt, edit)),
            _ => None,
        }
    }

    /// The card that anchors the edit popover, including during its exit fade.
    pub fn painted_card_alias_id(&self) -> Option<&str> {
        let prompt = self.bookmark.as_ref()?;
        matches!(prompt.kind, BookmarkPromptKind::CardAlias(_)).then_some(prompt.block_id.as_str())
    }

    fn card_alias_edit_mut(&mut self) -> Option<&mut CardAliasEdit> {
        match &mut self.bookmark_prompt_mut()?.kind {
            BookmarkPromptKind::CardAlias(edit) => Some(edit),
            _ => None,
        }
    }

    /// Focus the clicked field and move or extend its selection to the hit UTF-16 offset.
    pub(in crate::overlays) fn click_card_alias_field(
        &mut self,
        field: CardAliasField,
        offset: usize,
        shift: bool,
    ) -> bool {
        let Some(prompt) = self.bookmark_prompt_mut() else {
            return false;
        };
        let BookmarkPromptKind::CardAlias(edit) = &mut prompt.kind else {
            return false;
        };
        prompt.input.unmark();
        edit.description.unmark();
        let same_field = edit.focus == field;
        edit.focus = field;
        if field == CardAliasField::Description {
            edit.reveal_caret = true;
            if shift && same_field {
                edit.description.input.move_caret(offset, true);
                let anchor = if edit.description.input.reversed {
                    edit.description.input.selection.end
                } else {
                    edit.description.input.selection.start
                };
                edit.desc_drag_anchor = Some(anchor);
            } else {
                edit.description.input.select(offset..offset);
                edit.desc_drag_anchor = Some(offset);
            }
            edit.drag_active.set(true);
        } else {
            edit.desc_drag_anchor = None;
            edit.drag_active.set(false);
            if shift && same_field {
                prompt.input.input.move_caret(offset, true);
            } else {
                prompt.input.input.select(offset..offset);
            }
        }
        true
    }

    pub(in crate::overlays) fn drag_card_alias_description(
        &mut self,
        screen_x: f32,
        screen_y: f32,
    ) -> bool {
        let Some(edit) = self.card_alias_edit_mut() else {
            return false;
        };
        let Some(anchor) = edit.desc_drag_anchor else {
            return false;
        };
        let Some(pos) = edit.drag_hit_description(screen_x, screen_y) else {
            return false;
        };
        edit.focus = CardAliasField::Description;
        edit.description.unmark();
        edit.description.input.selection = anchor.min(pos)..anchor.max(pos);
        edit.description.input.reversed = pos < anchor;
        edit.reveal_caret = true;
        true
    }

    pub(in crate::overlays) fn end_card_alias_drag(&mut self) {
        if let Some(edit) = self.card_alias_edit_mut() {
            edit.desc_drag_anchor = None;
            edit.drag_active.set(false);
        }
    }

    /// Move text input to the other field of the card edit popover (`Tab`).
    pub(in crate::overlays) fn toggle_card_alias_field(&mut self) -> bool {
        let Some(edit) = self.card_alias_edit_mut() else {
            return false;
        };
        edit.focus = match edit.focus {
            CardAliasField::Title => CardAliasField::Description,
            CardAliasField::Description => CardAliasField::Title,
        };
        if edit.focus == CardAliasField::Description {
            edit.reveal_caret = true;
        }
        true
    }

    pub(in crate::overlays) fn set_card_alias_reveal_caret(&mut self, reveal: bool) {
        if let Some(edit) = self.card_alias_edit_mut() {
            edit.reveal_caret = reveal;
        }
    }

    /// Scroll the multiline description viewport on wheel input without moving the caret.
    pub(in crate::overlays) fn scroll_card_alias_description(&mut self, delta_y: f32) -> bool {
        let Some(edit) = self.card_alias_edit_mut() else {
            return false;
        };
        let next = (edit.desc_scroll_y - delta_y).clamp(0.0, edit.desc_max_scroll_y);
        let changed = (next - edit.desc_scroll_y).abs() > f32::EPSILON;
        edit.desc_scroll_y = next;
        edit.reveal_caret = false;
        changed
    }

    /// `Save`: write the trimmed title and description. An empty title keeps the popover
    /// open and writes nothing. Returns `false` when the popover stays open.
    pub(in crate::overlays) fn save_card_alias(
        prompt: &BookmarkPrompt,
        edit: &CardAliasEdit,
        effects: &mut OverlayEffects,
    ) -> bool {
        let title = prompt.input.clone().into_committed_text().trim().to_owned();
        if title.is_empty() {
            return false;
        }
        let description = edit
            .description
            .clone()
            .into_committed_text()
            .trim()
            .to_owned();
        let next = (Some(title), Some(description));
        if next != edit.stored {
            effects.edits.push(DocEdit::SetCardAlias {
                block_id: prompt.block_id.clone(),
                title: next.0,
                description: next.1,
            });
        }
        true
    }

    /// `Reset`: clear the title and description aliases of a linked doc card.
    pub(in crate::overlays) fn reset_card_alias(
        &mut self,
        now_ms: f64,
        effects: &mut OverlayEffects,
    ) {
        let Some((prompt, edit)) = self.card_alias_prompt() else {
            return;
        };
        if !edit.linked_doc || edit.stored == (None, None) {
            return;
        }
        effects.edits.push(DocEdit::SetCardAlias {
            block_id: prompt.block_id.clone(),
            title: None,
            description: None,
        });
        self.close_bookmark_prompt_at(now_ms);
        effects.redraw = true;
    }

    /// Move vertical line inside the focused multiline overlay editor (`EquationEditor` or
    /// `CardAliasEdit::Description`).
    pub(in crate::overlays) fn move_active_multiline_vertical(
        &mut self,
        down: bool,
        shift: bool,
    ) -> bool {
        if let Some(editor) = self.equation_editor_mut() {
            editor.move_vertical_line(down, shift);
            return true;
        }
        if let Some(edit) = self.card_alias_edit_mut()
            && edit.focus == CardAliasField::Description
        {
            edit.move_vertical_line(down, shift);
            return true;
        }
        false
    }

    /// Hit-test a window-space coordinate against an open multiline overlay text field.
    pub fn multiline_hit_test_point(&self, screen_x: f32, screen_y: f32) -> Option<usize> {
        if let Some(editor) = self.equation_editor()
            && let Some(idx) = editor.hit_test_point(screen_x, screen_y)
        {
            return Some(idx);
        }
        if let Some((_, edit)) = self.card_alias_prompt()
            && edit.focus == CardAliasField::Description
        {
            return edit.hit_test_description(screen_x, screen_y);
        }
        None
    }

    /// Render the card edit popover above the card (below it when the card is near the top).
    pub fn render_card_alias_prompt<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        canvas_anchor: Option<FlowRect>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let prompt = self.bookmark.as_mut()?;
        prompt.rect = None;
        let progress = prompt.presence.progress(now_ms);
        if prompt.presence.closing && progress <= 0.0 {
            self.bookmark = None;
            return None;
        }
        if prompt.presence.in_flight(now_ms) {
            window.request_animation_frame();
        }
        let interactive = !prompt.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let viewport = scene.popover_viewport();
        let anchor = if let Some(anchor) = canvas_anchor {
            if !viewport
                .bounds(ui::point(px(0.0), px(0.0)))
                .intersects(&anchor.bounds(ui::point(px(0.0), px(0.0))))
            {
                self.bookmark = None;
                return None;
            }
            anchor
        } else {
            let world = scene.layout.block(&prompt.block_id)?.rect();
            if !scene.anchor_visible(&world) {
                return None;
            }
            scene.world_to_screen(&world)
        };
        let width = CARD_EDIT_WIDTH
            .min(viewport.w - 2.0 * POPOVER_EDGE_MARGIN)
            .max(200.0)
            .floor();
        let field_w = width - 2.0 * CARD_EDIT_PAD - 1.0;
        let text_room = (field_w - 2.0 * (CARD_EDIT_DESC_PAD_X + 1.0)).max(16.0);
        let base_chrome_h = 4.0 * CARD_EDIT_PAD + CARD_EDIT_FIELD_H + CARD_EDIT_BUTTON_H + 1.0;
        let max_desc_h = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN - base_chrome_h)
            .clamp(CARD_EDIT_DESCRIPTION_MIN_H, CARD_EDIT_DESCRIPTION_MAX_H);
        let mut font = ui::font(FONT_SANS);
        font.weight = FontWeight::NORMAL;
        font.fallbacks = Some(crate::default_font_fallbacks());
        let (desc_text, desc_selection, desc_reversed, desc_marked, desc_wrapped) = {
            let BookmarkPromptKind::CardAlias(edit) = &mut prompt.kind else {
                return None;
            };
            let shown = edit.description.text();
            let (sel, rev) = edit.description.shown_selection();
            let marked = edit.description.marked_range();
            let wrapped = wrap_desc_lines(&shown, text_room, &font, palette.text_primary, window);
            edit.desc_lines = build_visual_desc_lines(&wrapped);
            (shown, sel, rev, marked, wrapped)
        };
        let content_h = (desc_wrapped.len().max(1) as f32) * CARD_EDIT_DESC_LINE_H;
        let min_inner_h = CARD_EDIT_DESCRIPTION_MIN_H - 2.0 * (CARD_EDIT_DESC_PAD_Y + 1.0);
        let max_inner_h = (max_desc_h - 2.0 * (CARD_EDIT_DESC_PAD_Y + 1.0)).max(min_inner_h);
        let inner_h = content_h.clamp(min_inner_h, max_inner_h);
        let desc_h = (inner_h + 2.0 * (CARD_EDIT_DESC_PAD_Y + 1.0)).round();
        let height = base_chrome_h + desc_h;
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::AboveStart,
            scene.direction,
            CARD_EDIT_OFFSET,
            POPOVER_EDGE_MARGIN,
        );
        prompt.rect = Some(placed.rect);
        let field_x = placed.rect.x + CARD_EDIT_PAD + 0.5;
        let title_y = placed.rect.y + CARD_EDIT_PAD + 0.5;
        let description_y = title_y + CARD_EDIT_FIELD_H + CARD_EDIT_PAD;
        prompt.input.bounds = Some(FlowRect::new(field_x, title_y, field_w, CARD_EDIT_FIELD_H));
        let BookmarkPromptKind::CardAlias(edit) = &mut prompt.kind else {
            return None;
        };
        edit.description.bounds = Some(FlowRect::new(field_x, description_y, field_w, desc_h));
        let (title_ph, description_ph) = if edit.linked_doc {
            (
                Key::EditorCardEditTitleAlias,
                Key::EditorCardEditDescriptionAlias,
            )
        } else {
            (Key::EditorCardEditTitle, Key::EditorCardEditDescription)
        };
        let title_ph = title_ph.t(scene.locale);
        let description_ph = description_ph.t(scene.locale);
        let can_save = !prompt.input.text().trim().is_empty();
        let can_reset = edit.linked_doc && edit.stored != (None, None);
        let title = card_alias_title_field(
            &prompt.input,
            title_ph,
            ui::snap_id!("overlay.embed_toolbar.card_edit_prompt.title"),
            field_w,
            interactive && edit.focus == CardAliasField::Title,
            interactive,
            palette,
            window,
            cx,
        );
        let caret_u16 = if desc_reversed {
            desc_selection.start
        } else {
            desc_selection.end
        };
        let (caret_line_idx, caret_x) = compute_desc_caret(&desc_wrapped, caret_u16);
        let caret_top_y = caret_line_idx as f32 * CARD_EDIT_DESC_LINE_H;
        let max_scroll_y = (content_h - inner_h).max(0.0);
        edit.desc_max_scroll_y = max_scroll_y;
        edit.desc_scroll_y = edit.desc_scroll_y.clamp(0.0, max_scroll_y);
        if edit.focus == CardAliasField::Description && std::mem::take(&mut edit.reveal_caret) {
            if caret_top_y < edit.desc_scroll_y {
                edit.desc_scroll_y = caret_top_y;
            } else if caret_top_y + CARD_EDIT_DESC_LINE_H > edit.desc_scroll_y + inner_h {
                edit.desc_scroll_y = caret_top_y + CARD_EDIT_DESC_LINE_H - inner_h;
            }
            edit.desc_scroll_y = edit.desc_scroll_y.clamp(0.0, max_scroll_y);
        }
        let scroll_y = crate::scroll::snap_device_pixel(edit.desc_scroll_y, window.scale_factor());
        let description = card_alias_description_field(
            &desc_text,
            &desc_selection,
            desc_marked.as_ref(),
            &desc_wrapped,
            &edit.desc_lines,
            edit.drag_active.clone(),
            description_ph,
            ui::snap_id!("overlay.embed_toolbar.card_edit_prompt.description"),
            field_w,
            desc_h,
            text_room,
            inner_h,
            scroll_y,
            caret_top_y,
            caret_x,
            interactive && edit.focus == CardAliasField::Description,
            interactive,
            palette,
            cx,
        );
        let mut actions = div()
            .flex()
            .child(div().flex_1())
            .items_center()
            .gap(px(8.0));
        if edit.linked_doc {
            actions = actions.child(card_alias_button(
                "card-edit-reset",
                ui::snap_id!("overlay.embed_toolbar.card_edit_prompt.reset"),
                Key::EditorCommonReset.t(scene.locale),
                false,
                interactive && can_reset,
                OverlayEvent::CardAliasReset,
                palette,
                cx,
            ));
        }
        actions = actions.child(card_alias_button(
            "card-edit-save",
            ui::snap_id!("overlay.embed_toolbar.card_edit_prompt.save"),
            Key::EditorCommonSave.t(scene.locale),
            true,
            interactive && can_save,
            OverlayEvent::BookmarkApply,
            palette,
            cx,
        ));
        let mut root = place(placed.rect)
            .id("card-edit-prompt")
            .flex()
            .flex_col()
            .gap(px(CARD_EDIT_PAD))
            .p(px(CARD_EDIT_PAD))
            .rounded(px(4.0))
            .bg(chrome_panel_bg(palette))
            .border(px(0.5))
            .border_color(chrome_border_color(palette))
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.embed_toolbar.card_edit_prompt"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive)
            .child(title)
            .child(description)
            .child(actions);
        if interactive {
            root = root
                .occlude()
                .on_mouse_down(ui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(emit_val(cx, OverlayEvent::CloseBookmarkPrompt));
        }
        Some(root.into_any_element())
    }
}

#[allow(clippy::too_many_arguments)]
fn card_alias_title_field<V: OverlayHost>(
    bar: &LinkBar,
    placeholder: &'static str,
    snap: ui::SnapshotId,
    width: f32,
    focused: bool,
    interactive: bool,
    palette: &Palette,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement {
    let shown: SharedString = bar.text().into();
    let inner_height = CARD_EDIT_FIELD_H - 2.0;
    let empty = shown.is_empty();
    let caret_height = 16.0;
    let text_room = (width - 22.0).max(16.0);
    let input = paint_single_line_input_inner_sized(
        bar,
        &shown,
        SingleLineInputSpec {
            text_room,
            inner_height,
            caret_height,
            caret_top: ((inner_height - caret_height) * 0.5).round(),
            placeholder: "",
            focused,
        },
        TYPOGRAPHY.font_sm_px,
        palette,
        window,
    );
    let text_origin = Rc::new(Cell::new(px(0.0)));
    let mut inner = input.inner;
    if interactive {
        let text_origin = text_origin.clone();
        inner = inner.child(
            ui::canvas(
                move |bounds, _, _| text_origin.set(bounds.origin.x),
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        );
    }
    let border = if focused {
        palette.brand
    } else {
        palette.border
    };
    let mut el = div()
        .id("card-edit-title")
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(CARD_EDIT_FIELD_H))
        .px(px(10.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .overflow_hidden()
        .text_size(px(TYPOGRAPHY.font_sm_px))
        .snapshot(
            snap,
            Some(ui::snap_id!("overlay.embed_toolbar.card_edit_prompt")),
        )
        .snapshot_focused(focused)
        .snapshot_text(shown)
        .child(inner)
        .when(empty, |field| {
            field.child(
                div()
                    .absolute()
                    .inset_0()
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .line_height(px(16.0))
                    .text_color(palette.text_secondary)
                    .child(div().w_full().child(placeholder)),
            )
        });
    if interactive {
        let line = input.line;
        let (selection, reversed) = bar.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let shown = bar.text();
        let caret_byte = utf16_to_byte(&shown, caret);
        let scroll = single_line_scroll_x(
            line.width().into(),
            line.x_for_index(caret_byte).into(),
            text_room,
        );
        el = el.cursor(ui::CursorStyle::IBeam).on_mouse_down(
            ui::MouseButton::Left,
            emit(cx, move |event: &MouseDownEvent| {
                let byte =
                    line.closest_index_for_x(event.position.x - text_origin.get() + px(scroll));
                let offset = shown[..byte].encode_utf16().count();
                OverlayEvent::CardAliasClick {
                    field: CardAliasField::Title,
                    offset,
                    shift: event.modifiers.shift,
                }
            }),
        );
    }
    el.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn card_alias_button<V: OverlayHost>(
    id: &'static str,
    snap: ui::SnapshotId,
    label: &'static str,
    primary: bool,
    enabled: bool,
    event: OverlayEvent,
    palette: &Palette,
    cx: &mut Context<V>,
) -> AnyElement {
    let (bg, fg) = if primary {
        (palette.brand, palette.on_accent)
    } else {
        (palette.background, palette.text_primary)
    };
    let mut el = div()
        .id(id)
        .flex_none()
        .h(px(CARD_EDIT_BUTTON_H))
        .px(px(12.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(bg)
        .flex()
        .items_center()
        .text_size(px(TYPOGRAPHY.font_xs_px))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .snapshot(
            snap,
            Some(ui::snap_id!("overlay.embed_toolbar.card_edit_prompt")),
        )
        .snapshot_text(label)
        .child(label);
    if enabled {
        let hover = bg.opacity(0.88);
        el = el
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(emit_val(cx, event));
    } else if primary {
        el = el.opacity(0.5);
    } else {
        el = el.text_color(palette.text_secondary.opacity(0.6));
    }
    el.into_any_element()
}
