use crate::{
    block_flow::FlowRect,
    inline_input::{Utf16ImeBuffer, utf16_len},
};

use super::*;

mod layout;

use layout::WrappedLatexLine;

const EQUATION_FIELD_WIDTH: f32 = 280.0;
const EQUATION_FIELD_PAD_X: f32 = 10.0;
const EQUATION_FIELD_PAD_Y: f32 = 4.0;
const EQUATION_LINE_HEIGHT: f32 = 20.0;
const EQUATION_FIELD_MAX_HEIGHT: f32 = 400.0;
const EQUATION_DONE_SIZE: f32 = 24.0;
const EQUATION_POPOVER_PAD: f32 = 8.0;
const EQUATION_GAP: f32 = 8.0;
const EQUATION_HINT_TOP: f32 = 6.0;
const EQUATION_HINT_HEIGHT: f32 = 16.0;

/// Target block or inline equation edited by [`EquationEditor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EquationTarget {
    /// Block-level `affine:latex` block (`prop:latex`).
    Block { block_id: String },
    /// Inline latex embed space at `utf16_offset` inside `block_id`.
    Inline { block_id: String, utf16_offset: u64 },
}

impl EquationTarget {
    pub fn block_id(&self) -> &str {
        match self {
            Self::Block { block_id } | Self::Inline { block_id, .. } => block_id,
        }
    }
}

/// Cached visual soft-wrap line geometry for `Up`/`Down` navigation and pointer hit-testing.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct VisualLatexLine {
    pub(super) start_u16: usize,
    pub(super) end_u16: usize,
    /// `true` when the next visual line starts at the same UTF-16 offset (soft wrap without `\n`).
    pub(super) soft_wrapped_next: bool,
    /// `(utf16_offset, x_px)` stops across this visual line, ordered by `utf16_offset`.
    pub(super) stops: Vec<(usize, f32)>,
}

impl VisualLatexLine {
    fn x_for_u16(&self, u16_off: usize) -> f32 {
        let clamped = u16_off.clamp(self.start_u16, self.end_u16);
        self.stops
            .iter()
            .find(|&&(off, _)| off >= clamped)
            .or_else(|| self.stops.last())
            .map_or(0.0, |&(_, x)| x)
    }

    fn nearest_u16_for_x(&self, target_x: f32) -> usize {
        let max_off = if self.soft_wrapped_next && self.end_u16 > self.start_u16 {
            self.end_u16 - 1
        } else {
            self.end_u16
        };
        let mut best_off = self.start_u16;
        let mut best_dist = f32::INFINITY;
        for &(off, x) in &self.stops {
            if off > max_off {
                break;
            }
            let dist = (x - target_x).abs();
            if dist < best_dist {
                best_dist = dist;
                best_off = off;
            }
        }
        best_off
    }
}

impl EquationEditor {
    /// Returns the `(start_u16, end_u16)` span of each laid-out visual row (including soft wraps).
    pub fn visual_line_ranges(&self) -> Vec<(usize, usize)> {
        self.visual_lines
            .iter()
            .map(|l| (l.start_u16, l.end_u16))
            .collect()
    }
}

/// Multiline auto-wrapping LaTeX equation editor popover anchored to a block or inline formula
/// (matching BlockSuite `latex-editor-menu.ts`).
#[derive(Clone, Debug, PartialEq)]
pub struct EquationEditor {
    pub target: EquationTarget,
    pub input: LinkBar,
    pub(super) initial_latex: String,
    pub(super) presence: Presence,
    pub(super) rect: Option<FlowRect>,
    pub(super) scroll_y: f32,
    pub(super) visual_lines: Vec<VisualLatexLine>,
    layout_cache: EquationLayoutCache,
}

/// Every input of the shaped equation rows besides the buffer text. A new font generation
/// (fonts that load late) shapes the rows again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EquationLayoutKey {
    text_room: u32,
    scale_factor: u32,
    font_cache_key: (u64, usize),
    theme_mode: crate::theme::ThemeMode,
    text_color: [u32; 4],
}

/// The shaped rows of the last frame. Frames that keep the text and the key (caret blink,
/// hover, fades, selection changes) reuse them without shaping.
#[derive(Clone, Debug, Default)]
struct EquationLayoutCache {
    key: Option<EquationLayoutKey>,
    text: String,
    wrapped: Vec<WrappedLatexLine>,
}

/// The cache comes only from the editor input and the render environment, so it never changes
/// whether two editors are equal.
impl PartialEq for EquationLayoutCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl EquationLayoutCache {
    /// Lays the rows out again only when `key` or `text` changed. Returns `true` after a new
    /// layout.
    fn refresh(
        &mut self,
        key: EquationLayoutKey,
        text: &str,
        lay_out: impl FnOnce() -> Vec<WrappedLatexLine>,
    ) -> bool {
        if self.key == Some(key) && self.text == text {
            return false;
        }
        self.wrapped = lay_out();
        self.key = Some(key);
        text.clone_into(&mut self.text);
        true
    }
}

impl EquationEditor {
    /// Committed draft text (excluding any in-flight IME preedit so half-typed pinyin never
    /// flashes `"Error equation"` in the live preview).
    pub fn committed_draft(&self) -> &str {
        self.input.url()
    }

    fn visual_line_index_for_u16(&self, u16_off: usize) -> usize {
        for (idx, line) in self.visual_lines.iter().enumerate() {
            let at_soft_wrap_end = line.soft_wrapped_next && u16_off == line.end_u16;
            if u16_off >= line.start_u16 && u16_off <= line.end_u16 && !at_soft_wrap_end {
                return idx;
            }
        }
        self.visual_lines.len().saturating_sub(1)
    }

    /// Move the caret up or down one visual (soft-wrapped or `\n`-broken) line inside the
    /// multiline equation buffer.
    pub(super) fn move_vertical_line(&mut self, down: bool, shift: bool) {
        let focus = self.input.input.focus();
        if !self.visual_lines.is_empty() {
            let cur_idx = self.visual_line_index_for_u16(focus);
            let cur_x = self.visual_lines[cur_idx].x_for_u16(focus);
            let next_off = if down {
                if cur_idx + 1 < self.visual_lines.len() {
                    self.visual_lines[cur_idx + 1].nearest_u16_for_x(cur_x)
                } else {
                    self.visual_lines.last().map_or(0, |l| l.end_u16)
                }
            } else if cur_idx > 0 {
                self.visual_lines[cur_idx - 1].nearest_u16_for_x(cur_x)
            } else {
                0
            };
            self.input.input.move_caret(next_off, shift);
            return;
        }

        // Pre-first-frame fallback: split on explicit `\n` lines.
        let text = self.input.input.text();
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut u16_pos = 0usize;
        for part in text.split('\n') {
            let len = utf16_len(part);
            lines.push((u16_pos, u16_pos + len));
            u16_pos += len + 1;
        }
        if lines.is_empty() {
            return;
        }
        let cur_idx = lines
            .iter()
            .position(|&(s, e)| focus >= s && focus <= e)
            .unwrap_or(lines.len() - 1);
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
        self.input.input.move_caret(next_off, shift);
    }

    /// Map a window-space point `(screen_x, screen_y)` inside the multiline equation field
    /// to its nearest UTF-16 character offset across wrapped visual rows.
    pub fn hit_test_point(&self, screen_x: f32, screen_y: f32) -> Option<usize> {
        let bounds = self.input.bounds?;
        if !bounds.contains(screen_x, screen_y) || self.visual_lines.is_empty() {
            return None;
        }
        let local_x = (screen_x - (bounds.x + EQUATION_FIELD_PAD_X + 1.0)).max(0.0);
        let local_y = (screen_y - (bounds.y + EQUATION_FIELD_PAD_Y + 1.0) + self.scroll_y).max(0.0);
        let row_idx = ((local_y / EQUATION_LINE_HEIGHT).floor() as usize)
            .min(self.visual_lines.len().saturating_sub(1));
        Some(self.visual_lines[row_idx].nearest_u16_for_x(local_x))
    }

    /// Place or extend the caret at `(screen_x, screen_y)` inside the multiline equation field.
    pub(super) fn click_at(&mut self, screen_x: f32, screen_y: f32, shift: bool) -> bool {
        let Some(bounds) = self.input.bounds else {
            return false;
        };
        let local_x = (screen_x - (bounds.x + EQUATION_FIELD_PAD_X + 1.0)).max(0.0);
        let local_y = (screen_y - (bounds.y + EQUATION_FIELD_PAD_Y + 1.0) + self.scroll_y).max(0.0);
        if self.visual_lines.is_empty() {
            return false;
        }
        if self.input.composing() {
            self.input.unmark();
        }
        let row_idx = ((local_y / EQUATION_LINE_HEIGHT).floor() as usize)
            .min(self.visual_lines.len().saturating_sub(1));
        let off = self.visual_lines[row_idx].nearest_u16_for_x(local_x);
        self.input.input.move_caret(off, shift);
        true
    }
}

impl Overlays {
    /// Active equation editor popover, if open (not closing).
    pub fn equation_editor(&self) -> Option<&EquationEditor> {
        self.equation
            .as_ref()
            .filter(|editor| !editor.presence.closing)
    }

    /// Mutable access to the open equation editor popover.
    pub fn equation_editor_mut(&mut self) -> Option<&mut EquationEditor> {
        self.equation
            .as_mut()
            .filter(|editor| !editor.presence.closing)
    }

    /// Open and focus the multiline equation editor for `target`.
    pub fn open_equation_editor(&mut self, target: EquationTarget, initial: String, now_ms: f64) {
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_field();
        self.close_bookmark_prompt_at(now_ms);
        let presence = match self.equation.take() {
            Some(existing) => existing.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        self.equation = Some(EquationEditor {
            target,
            initial_latex: initial.clone(),
            input: LinkBar {
                input: Utf16ImeBuffer::new(initial, true),
                bounds: None,
            },
            presence,
            rect: None,
            scroll_y: 0.0,
            visual_lines: Vec::new(),
            layout_cache: EquationLayoutCache::default(),
        });
    }

    /// Close the equation editor without committing (immediate drop).
    pub fn close_equation_editor(&mut self) {
        self.equation = None;
    }

    /// Close the equation editor with a 150 ms fade-out transition.
    pub fn close_equation_editor_at(&mut self, now_ms: f64) -> bool {
        match self.equation_editor_mut() {
            Some(editor) => {
                editor.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn apply_equation(&mut self, now_ms: f64, effects: &mut OverlayEffects) {
        let Some(editor) = self.equation_editor_mut() else {
            return;
        };
        let latex = editor.input.clone().into_committed_text();
        if latex != editor.initial_latex {
            effects.edits.push(DocEdit::Equation {
                target: editor.target.clone(),
                latex,
            });
        }
        if let EquationTarget::Block { block_id } = &editor.target {
            effects.set_block_selection = Some(vec![block_id.clone()]);
        }
        editor.presence.close(now_ms);
        effects.restore_editor_focus = true;
        effects.redraw = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeMode;

    fn key() -> EquationLayoutKey {
        EquationLayoutKey {
            text_room: 240.0f32.to_bits(),
            scale_factor: 2.0f32.to_bits(),
            font_cache_key: (1, 0),
            theme_mode: ThemeMode::Light,
            text_color: [0.0f32, 0.0, 0.1, 1.0].map(f32::to_bits),
        }
    }

    fn rows(text: &str) -> Vec<WrappedLatexLine> {
        vec![WrappedLatexLine {
            shaped: ui::ShapedLine::default(),
            start_u16: 0,
            end_u16: utf16_len(text),
            text: text.to_owned(),
        }]
    }

    #[test]
    fn equation_layout_cache_reuses_rows_until_text_or_key_changes() {
        let base = key();
        let cases: [(&str, EquationLayoutKey, &str, bool); 8] = [
            ("cold cache", base, "x^2", true),
            ("same text and key", base, "x^2", false),
            ("text change", base, "x^3", true),
            ("steady again", base, "x^3", false),
            (
                "text room change",
                EquationLayoutKey {
                    text_room: 120.0f32.to_bits(),
                    ..base
                },
                "x^3",
                true,
            ),
            (
                "font generation change",
                EquationLayoutKey {
                    text_room: 120.0f32.to_bits(),
                    font_cache_key: (1, 1),
                    ..base
                },
                "x^3",
                true,
            ),
            (
                "scale, theme and color change",
                EquationLayoutKey {
                    scale_factor: 1.0f32.to_bits(),
                    theme_mode: ThemeMode::Dark,
                    text_color: [0.0f32, 0.0, 0.9, 1.0].map(f32::to_bits),
                    ..base
                },
                "x^3",
                true,
            ),
            ("back to the base key", base, "x^3", true),
        ];
        let mut cache = EquationLayoutCache::default();
        for (label, key, text, expect_layout) in cases {
            let mut laid_out = 0;
            let relaid = cache.refresh(key, text, || {
                laid_out += 1;
                rows(text)
            });
            assert_eq!(relaid, expect_layout, "{label}");
            assert_eq!(laid_out, usize::from(expect_layout), "{label}");
            assert_eq!(cache.wrapped.len(), 1, "{label}");
            assert_eq!(cache.wrapped[0].text, text, "{label}");
        }
    }

    #[test]
    fn equation_editor_equality_ignores_the_layout_cache() {
        let editor = || EquationEditor {
            target: EquationTarget::Block {
                block_id: "latex".to_owned(),
            },
            input: LinkBar {
                input: Utf16ImeBuffer::new("x^2".to_owned(), true),
                bounds: None,
            },
            initial_latex: "x^2".to_owned(),
            presence: Presence::opening(0.0),
            rect: None,
            scroll_y: 0.0,
            visual_lines: Vec::new(),
            layout_cache: EquationLayoutCache::default(),
        };
        let cold = editor();
        let mut warm = editor();
        assert!(warm.layout_cache.refresh(key(), "x^2", || rows("x^2")));
        assert_eq!(cold, warm);
    }
}
