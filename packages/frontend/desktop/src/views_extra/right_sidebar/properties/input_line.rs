use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, Pixels, Point, ShapedLine, TextAlign, TextRun, Window, fill, point, px, size,
};

use crate::DesktopPalette;

pub(super) struct InputLine {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    empty: bool,
}

impl InputLine {
    pub(super) fn new(
        buffer: &Utf16ImeBuffer,
        placeholder: &str,
        bounds: Bounds<Pixels>,
        palette: DesktopPalette,
        window: &Window,
    ) -> Self {
        let shown = buffer.display_text();
        let (selection, reversed) = buffer.shown_selection();
        let caret = if reversed {
            selection.start
        } else {
            selection.end
        };
        let mut font = ui::font(ui_tokens::FONT_SANS);
        font.fallbacks = Some(blocksuite_editor::default_font_fallbacks());
        let empty = shown.is_empty();
        let text = if empty { placeholder.to_owned() } else { shown };
        let run = TextRun {
            len: text.len(),
            font,
            color: if empty {
                palette.text_muted
            } else {
                palette.text_primary
            },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.into(), px(13.0), &[run], None);
        let x = if empty {
            px(0.0)
        } else {
            line.x_for_index(utf16_to_byte(&line.text, caret))
        };
        let scroll = (x - (bounds.size.width - px(1.0)).max(px(0.0))).max(px(0.0));
        let origin = point(bounds.origin.x - scroll, bounds.origin.y);
        InputLine {
            line,
            origin,
            bounds,
            empty,
        }
    }

    pub(super) fn index_at_x(&self, x: Pixels) -> usize {
        if self.empty {
            return 0;
        }
        let index = self.line.closest_index_for_x(x - self.origin.x);
        utf16_len(&self.line.text[..index])
    }

    pub(super) fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        let x_at = |index| {
            if self.empty {
                self.origin.x
            } else {
                self.origin.x + self.line.x_for_index(utf16_to_byte(&self.line.text, index))
            }
        };
        let (start, end) = (x_at(range.start), x_at(range.end));
        let right = self.bounds.right();
        let left = start.min(end).clamp(
            self.bounds.origin.x,
            (right - px(1.0)).max(self.bounds.origin.x),
        );
        let width = end.max(start).max(left + px(1.0)).min(right) - left;
        Bounds::new(
            point(left, self.bounds.origin.y),
            size(width, self.bounds.size.height),
        )
    }
    pub(super) fn paint(
        &self,
        selection: Range<usize>,
        marked: Option<Range<usize>>,
        focused: bool,
        palette: DesktopPalette,
        window: &mut Window,
        app: &mut App,
    ) {
        let bounds = self.bounds;
        if !selection.is_empty() {
            let bytes = utf16_to_byte(&self.line.text, selection.start)
                ..utf16_to_byte(&self.line.text, selection.end);
            for rect in self.line.selection_rects_for_range(bytes) {
                window.paint_quad(fill(
                    Bounds::new(
                        point(self.origin.x + rect.origin.x, bounds.origin.y),
                        size(rect.size.width, bounds.size.height),
                    ),
                    palette.accent_soft,
                ));
            }
        }
        let _ = self.line.paint(
            self.origin,
            bounds.size.height,
            TextAlign::Left,
            None,
            window,
            app,
        );
        if let Some(range) = marked {
            let mark = self.range_bounds(range);
            window.paint_quad(fill(
                Bounds::new(
                    point(mark.origin.x, mark.bottom() - px(1.0)),
                    size(mark.size.width, px(1.0)),
                ),
                palette.accent,
            ));
        }
        if selection.is_empty() && focused {
            window.paint_quad(fill(self.range_bounds(selection), palette.accent));
        }
    }
}
