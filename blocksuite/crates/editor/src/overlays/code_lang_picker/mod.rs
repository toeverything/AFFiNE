//! Searchable, pixel-scrollable code-block language selector (`overlay.code_lang_picker`)
//! aligned 1:1 with BlockSuite's `affine-filterable-list`.

mod catalog;
mod render;

pub use catalog::{
    CODE_LANGUAGE_CATALOG, CODE_LANGUAGES, CodeLanguageSpec, canonical_code_language,
    display_code_language, filter_code_languages, filter_code_languages_ordered,
};

use crate::{block_flow::FlowRect, scroll::ScrollAxis};

use super::{
    LinkBar, OverlayEvent, OverlayHost, OverlayScene, Overlays, POPOVER_EDGE_MARGIN, Placement,
    Presence, SingleLineInputSpec, TOOLBAR_RADIUS, emit_val, paint_single_line_input_inner_sized,
    place, place_popover,
};

pub(super) const PICKER_WIDTH: f32 = 230.0;
pub(super) const PICKER_PADDING: f32 = 8.0;
pub(super) const PICKER_MAX_HEIGHT: f32 = 440.0;
pub(super) const PICKER_EDGE_PAD: f32 = 12.0;
pub(super) const PICKER_ANCHOR_OFFSET: f32 = 4.0;
pub(super) const PICKER_FONT_PX: f32 = 14.0;
pub(super) const PICKER_ROW_HEIGHT_DESKTOP: f32 = 32.0;
pub(super) const PICKER_ROW_HEIGHT_TOUCH: f32 = 44.0;
pub(super) const PICKER_SEARCH_HEIGHT_DESKTOP: f32 = 32.0;
pub(super) const PICKER_SEARCH_HEIGHT_TOUCH: f32 = 40.0;
pub(super) const PICKER_SEP_MARGIN: f32 = 8.0;
pub(super) const PICKER_SEP_HEIGHT: f32 = 1.0;
pub(super) const PICKER_SCROLLBAR_WIDTH: f32 = 4.0;
pub(super) const PICKER_SCROLLBAR_GUTTER: f32 = 6.0;
pub(super) const PICKER_MIN_THUMB: f32 = 24.0;
const MAX_RECENT_LANGUAGES: usize = 16;

/// Open state of the searchable code-block language picker.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeLangPicker {
    pub block_id: String,
    pub current_lang: String,
    pub input: LinkBar,
    pub last_query: String,
    pub selected: usize,
    /// Subpixel vertical scroll offset in logical pixels (never rounded in state).
    pub scroll_offset: f32,
    /// Latest measured maximum scroll offset in logical pixels.
    pub max_scroll: f32,
    /// Latest measured list viewport height in logical pixels.
    pub list_height: f32,
    /// Active row height in logical pixels (`32.0` desktop, `44.0` touch).
    pub row_height: f32,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

impl CodeLangPicker {
    /// Keep `selected` inside the visible pixel viewport after keyboard navigation.
    pub fn ensure_selected_visible(&mut self, total: usize) {
        if total == 0 {
            self.selected = 0;
            self.scroll_offset = 0.0;
            self.max_scroll = 0.0;
            return;
        }
        self.selected = self.selected.min(total - 1);
        let row_h = self.row_height.max(1.0);
        let content_h = total as f32 * row_h;
        let list_h = self.list_height.max(row_h);
        self.max_scroll = (content_h - list_h).max(0.0);
        let row_top = self.selected as f32 * row_h;
        let row_bottom = row_top + row_h;
        if row_top < self.scroll_offset {
            self.scroll_offset = row_top;
        } else if row_bottom > self.scroll_offset + list_h {
            self.scroll_offset = row_bottom - list_h;
        }
        self.scroll_offset = self.scroll_offset.clamp(0.0, self.max_scroll);
    }

    /// Highlight the row under a resting pointer `list_y` pixels below the top of the list.
    pub fn hover_list_y(&mut self, list_y: f32) {
        let row_h = self.row_height.max(1.0);
        let rows = ((self.max_scroll + self.list_height) / row_h).round() as usize;
        let idx = ((list_y + self.scroll_offset) / row_h).floor().max(0.0) as usize;
        if idx < rows {
            self.selected = idx;
        }
    }

    /// Apply a subpixel scroll delta in logical pixels via [`ScrollAxis`].
    pub fn scroll_by_px(&mut self, delta_y: f32) -> bool {
        let mut axis = ScrollAxis::new(self.scroll_offset, self.max_scroll);
        if axis.apply(delta_y) {
            self.scroll_offset = axis.offset;
            true
        } else {
            false
        }
    }
}

impl Overlays {
    /// Active (non-closing) code language picker.
    pub fn code_lang_picker(&self) -> Option<&CodeLangPicker> {
        self.code_lang_picker
            .as_ref()
            .filter(|p| !p.presence.closing)
    }

    /// Mutable access to the open code language picker.
    pub fn code_lang_picker_mut(&mut self) -> Option<&mut CodeLangPicker> {
        self.code_lang_picker
            .as_mut()
            .filter(|p| !p.presence.closing)
    }

    fn record_recent_code_language(&mut self, raw_lang: &str) {
        let canon = canonical_code_language(raw_lang);
        self.recent_code_languages.retain(|id| id != &canon);
        self.recent_code_languages.insert(0, canon);
        self.recent_code_languages.truncate(MAX_RECENT_LANGUAGES);
    }

    /// Open (or toggle off if already open for `block_id`) the searchable code language picker.
    pub fn open_code_lang_picker(&mut self, block_id: String, current_lang: &str, now_ms: f64) {
        self.open_code_lang_picker_internal(block_id, current_lang, false, now_ms);
    }

    pub(super) fn open_code_lang_picker_internal(
        &mut self,
        block_id: String,
        current_lang: &str,
        touch: bool,
        now_ms: f64,
    ) {
        if self
            .code_lang_picker()
            .is_some_and(|p| p.block_id == block_id)
        {
            self.close_code_lang_picker(now_ms);
            return;
        }
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_field();
        self.close_equation_editor_at(now_ms);
        self.close_bookmark_prompt_at(now_ms);
        let presence = match self.code_lang_picker.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        let norm = canonical_code_language(current_lang);
        let row_h = if touch {
            PICKER_ROW_HEIGHT_TOUCH
        } else {
            PICKER_ROW_HEIGHT_DESKTOP
        };
        let items = filter_code_languages_ordered("", &norm, &self.recent_code_languages);
        let initial_idx = items.iter().position(|(id, _)| *id == norm).unwrap_or(0);
        let default_list_h = if touch { 5.0 * row_h } else { 10.0 * row_h };
        let mut picker = CodeLangPicker {
            block_id,
            current_lang: norm,
            input: LinkBar::new(String::new()),
            last_query: String::new(),
            selected: initial_idx,
            scroll_offset: 0.0,
            max_scroll: (items.len() as f32 * row_h - default_list_h).max(0.0),
            list_height: default_list_h,
            row_height: row_h,
            presence,
            rect: None,
        };
        picker.ensure_selected_visible(items.len());
        self.code_lang_picker = Some(picker);
    }

    /// Dismiss the code language picker with a fade-out transition.
    pub fn close_code_lang_picker(&mut self, now_ms: f64) -> bool {
        match self.code_lang_picker_mut() {
            Some(picker) => {
                picker.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn handle_code_and_media_event(
        &mut self,
        event: &OverlayEvent,
        scene: Option<&OverlayScene<'_>>,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) {
        match event {
            OverlayEvent::SetCodeLanguage { block_id, language } => {
                self.record_recent_code_language(language);
                self.close_code_lang_picker(now_ms);
                effects.edits.push(super::DocEdit::SetProp {
                    block_id: block_id.clone(),
                    key: "prop:language",
                    value: super::helpers::normalize_code_language(language),
                });
                effects.redraw = true;
            }
            OverlayEvent::TouchContextBarScroll(delta_x) => {
                if *delta_x != 0.0 {
                    self.touch_bar_scroll_x = (self.touch_bar_scroll_x - delta_x).max(0.0);
                    effects.redraw = true;
                }
            }
            OverlayEvent::OpenCodeLangPicker(block_id) => {
                let current_lang = scene
                    .and_then(|s| s.snapshot.block(block_id))
                    .and_then(|n| match &n.content {
                        blocksuite_playground_doc::read::BlockContent::Code {
                            language, ..
                        } => Some(language.as_str()),
                        _ => None,
                    })
                    .unwrap_or("");
                let touch = scene.is_some_and(|s| {
                    s.is_touch || s.form_factor != crate::block_flow::FormFactor::Desktop
                });
                self.hovered_tooltip = None;
                self.open_code_lang_picker_internal(block_id.clone(), current_lang, touch, now_ms);
                effects.redraw = true;
            }
            OverlayEvent::CodeLangPickerScroll { delta_y, pointer_y } => {
                if let Some(picker) = self.code_lang_picker_mut()
                    && picker.scroll_by_px(*delta_y)
                {
                    if let Some(list_y) = pointer_y {
                        picker.hover_list_y(*list_y);
                    }
                    effects.redraw = true;
                }
            }
            OverlayEvent::CodeLangPickerHover(idx) => {
                if let Some(picker) = self.code_lang_picker_mut()
                    && picker.selected != *idx
                {
                    picker.selected = *idx;
                    effects.redraw = true;
                }
            }
            OverlayEvent::SetBlockScrollX { block_id, scroll_x } => {
                self.set_code_scroll_x(block_id, *scroll_x);
                effects.redraw = true;
            }
            OverlayEvent::StartBlockHScrollDrag {
                block_id,
                pointer_x,
                scroll_x,
                track_travel,
                max_scroll_x,
            } => {
                self.start_hscroll_drag(super::scrollbar::BlockHScrollDrag {
                    block_id: block_id.clone(),
                    start_pointer_x: *pointer_x,
                    start_scroll_x: *scroll_x,
                    track_travel: *track_travel,
                    max_scroll_x: *max_scroll_x,
                });
                effects.redraw = true;
            }
            OverlayEvent::CloseCodeLangPicker => {
                effects.redraw = self.close_code_lang_picker(now_ms);
            }
            OverlayEvent::ToggleCodeLineNumber(block_id) => {
                let current = scene
                    .and_then(|s| s.snapshot.block(block_id))
                    .and_then(|n| n.props.get("prop:lineNumber").and_then(|v| v.as_bool()))
                    .unwrap_or_else(|| {
                        scene.is_none_or(|s| {
                            crate::block_flow::resolve_code_line_number_default(
                                s.default_code_line_numbers,
                                s.form_factor,
                            )
                        })
                    });
                effects.edits.push(super::DocEdit::SetProp {
                    block_id: block_id.clone(),
                    key: "prop:lineNumber",
                    value: if current {
                        y_octo::Any::False
                    } else {
                        y_octo::Any::True
                    },
                });
                effects.redraw = true;
            }
            OverlayEvent::ToggleCodeCollapsed(block_id) => {
                let current = scene
                    .and_then(|s| s.snapshot.block(block_id))
                    .and_then(|n| n.props.get("prop:collapsed").and_then(|v| v.as_bool()))
                    .unwrap_or(false);
                effects.edits.push(super::DocEdit::SetProp {
                    block_id: block_id.clone(),
                    key: "prop:collapsed",
                    value: if current {
                        y_octo::Any::False
                    } else {
                        y_octo::Any::True
                    },
                });
                effects.redraw = true;
            }
            ev if self.handle_image_lightbox_event(ev, now_ms, effects) => {}
            OverlayEvent::CalloutAction { block_id, action } => {
                self.handle_callout_action(block_id, action, effects);
            }
            OverlayEvent::CloseCalloutIconPicker => {
                effects.redraw = self.close_callout_icon_picker();
            }
            _ => {}
        }
    }

    pub(super) fn handle_code_lang_picker_key(
        &mut self,
        key: &str,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) -> bool {
        let recent = self.recent_code_languages.clone();
        let Some(picker) = self.code_lang_picker_mut() else {
            return false;
        };
        if picker.input.composing() {
            if key == "escape" {
                picker.input.cancel_preedit();
                effects.handled = true;
                effects.redraw = true;
            }
            return true;
        }
        let items =
            filter_code_languages_ordered(&picker.input.text(), &picker.current_lang, &recent);
        match key {
            "up" | "down" => {
                let len = items.len();
                if len > 0 {
                    let cur = picker.selected.min(len - 1);
                    picker.selected = if key == "down" {
                        (cur + 1) % len
                    } else {
                        (cur + len - 1) % len
                    };
                    picker.ensure_selected_visible(len);
                    effects.redraw = true;
                }
                effects.handled = true;
                true
            }
            "enter" => {
                if let Some(&(wire_id, _)) =
                    items.get(picker.selected.min(items.len().saturating_sub(1)))
                {
                    let block_id = picker.block_id.clone();
                    self.record_recent_code_language(wire_id);
                    self.close_code_lang_picker(now_ms);
                    effects.edits.push(super::DocEdit::SetProp {
                        block_id,
                        key: "prop:language",
                        value: super::helpers::normalize_code_language(wire_id),
                    });
                } else {
                    self.close_code_lang_picker(now_ms);
                }
                effects.handled = true;
                effects.redraw = true;
                true
            }
            "escape" => {
                if picker.input.composing() {
                    picker.input.cancel_preedit();
                } else {
                    self.close_code_lang_picker(now_ms);
                }
                effects.handled = true;
                effects.redraw = true;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_lang_picker_trackpad_micro_scroll_accumulates_subpixel_without_row_jumps() {
        let mut overlays = Overlays::new();
        overlays.open_code_lang_picker("b-code".into(), "rust", 0.0);
        let picker = overlays.code_lang_picker_mut().unwrap();
        picker.max_scroll = 1000.0;
        picker.scroll_offset = 0.0;
        for _ in 0..20 {
            assert!(picker.scroll_by_px(-0.25));
        }
        assert!(
            (picker.scroll_offset - 5.0).abs() < 1e-5,
            "20 x 0.25px micro-scrolls must accumulate to 5.0px (not 20 rows), got {}",
            picker.scroll_offset
        );
    }

    #[test]
    fn code_lang_picker_wheel_highlights_the_row_under_the_resting_pointer() {
        let mut overlays = Overlays::new();
        overlays.open_code_lang_picker("b-code".into(), "rust", 0.0);
        let picker = overlays.code_lang_picker_mut().unwrap();
        picker.row_height = 32.0;
        picker.list_height = 320.0;
        picker.max_scroll = 1000.0;
        picker.scroll_offset = 0.0;
        picker.selected = 0;
        // (delta, pointer, expected row): `None` keeps the highlight where it was.
        for (delta_y, pointer_y, selected) in [
            (-64.0, Some(40.0), 3),
            (-32.0, Some(40.0), 4),
            (-32.0, None, 4),
            (96.0, Some(0.0), 1),
        ] {
            let mut effects = super::super::OverlayEffects::default();
            overlays.handle_code_and_media_event(
                &OverlayEvent::CodeLangPickerScroll { delta_y, pointer_y },
                None,
                10.0,
                &mut effects,
            );
            assert!(effects.redraw);
            assert_eq!(
                overlays.code_lang_picker().unwrap().selected,
                selected,
                "scroll {delta_y} with the pointer at {pointer_y:?}"
            );
        }
    }

    #[test]
    fn code_lang_picker_hover_moves_single_focused_row_and_remembers_recent() {
        let mut overlays = Overlays::new();
        overlays.open_code_lang_picker("b-code".into(), "rust", 0.0);
        let mut effects = super::super::OverlayEffects::default();
        overlays.handle_code_and_media_event(
            &OverlayEvent::CodeLangPickerHover(4),
            None,
            10.0,
            &mut effects,
        );
        assert_eq!(overlays.code_lang_picker().unwrap().selected, 4);
        assert!(effects.redraw);

        overlays.handle_code_and_media_event(
            &OverlayEvent::SetCodeLanguage {
                block_id: "b-code".into(),
                language: "python".into(),
            },
            None,
            20.0,
            &mut effects,
        );
        assert_eq!(
            overlays.recent_code_languages.first().map(String::as_str),
            Some("python")
        );
    }

    #[test]
    fn plain_text_pins_first_ahead_of_recent_languages() {
        let recent = vec!["rust".to_string(), "python".to_string()];
        for raw in ["", "plain text", "text", "Plain"] {
            let ordered = filter_code_languages_ordered("", raw, &recent);
            assert_eq!(
                ordered.first(),
                Some(&("", "Plain Text")),
                "active {raw:?} must pin Plain Text first"
            );
            assert_eq!(ordered.get(1), Some(&("rust", "Rust")));
        }
    }

    #[test]
    fn code_lang_picker_ignores_enter_and_arrows_while_ime_composing() {
        let mut overlays = Overlays::new();
        overlays.open_code_lang_picker("b-code".into(), "rust", 0.0);
        overlays
            .code_lang_picker_mut()
            .unwrap()
            .input
            .mark(None, "py", None);
        assert!(overlays.code_lang_picker().unwrap().input.composing());

        for key in ["enter", "down", "up"] {
            let mut effects = super::super::OverlayEffects::default();
            let intercepted = overlays.handle_code_lang_picker_key(key, 10.0, &mut effects);
            assert!(intercepted, "composing {key} must be intercepted");
            assert!(
                !effects.handled,
                "composing {key} must pass through to platform IME"
            );
            assert!(
                effects.edits.is_empty(),
                "composing {key} must not commit prop:language"
            );
            assert!(
                overlays.code_lang_picker().is_some(),
                "composing {key} must keep picker open"
            );
        }

        // Escape cancels IME preedit without closing the picker.
        let mut esc_effects = super::super::OverlayEffects::default();
        assert!(overlays.handle_code_lang_picker_key("escape", 20.0, &mut esc_effects));
        assert!(esc_effects.handled);
        assert!(overlays.code_lang_picker().is_some());
        assert!(!overlays.code_lang_picker().unwrap().input.composing());
    }
}
