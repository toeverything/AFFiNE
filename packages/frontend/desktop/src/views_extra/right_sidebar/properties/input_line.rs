use std::ops::Range;

use blocksuite_editor::inline_input::{Utf16ImeBuffer, utf16_len, utf16_to_byte};
use ui::{
    App, Bounds, Pixels, Point, ShapedLine, TextAlign, TextRun, Window, fill, point, px, size,
};

use crate::{
    DesktopPalette,
    widgets::single_line_input::{
        paint_marked_underline, single_line_origin_x, single_line_range_bounds,
    },
};

pub(super) struct InputLine {
    line: ShapedLine,
    origin: Point<Pixels>,
    bounds: Bounds<Pixels>,
    empty: bool,
    direction: ui::Direction,
    caret_affinity: ui::CaretAffinity,
}

impl InputLine {
    pub(super) fn new(
        buffer: &Utf16ImeBuffer,
        placeholder: &str,
        bounds: Bounds<Pixels>,
        palette: DesktopPalette,
        caret_affinity: ui::CaretAffinity,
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
        let direction = window.layout_direction();
        let base_direction = if direction.is_rtl() {
            ui::BaseDirection::Rtl
        } else {
            ui::BaseDirection::Ltr
        };
        let line = window.text_system().shape_line_with_direction(
            text.into(),
            px(13.0),
            &[run],
            None,
            base_direction,
        );
        let x = if empty {
            px(0.0)
        } else {
            line.caret_x_for_index(utf16_to_byte(&line.text, caret), caret_affinity)
        };
        let origin_x = single_line_origin_x(bounds, line.width, x, empty, direction);
        let origin = point(origin_x, bounds.origin.y);
        InputLine {
            line,
            origin,
            bounds,
            empty,
            direction,
            caret_affinity,
        }
    }

    pub(super) fn index_and_affinity_at_x(&self, x: Pixels) -> (usize, ui::CaretAffinity) {
        if self.empty {
            return (0, ui::CaretAffinity::Downstream);
        }
        let (index, affinity) = ui::LineLayout::index_for_x(
            &self.line,
            x.clamp(self.bounds.left(), self.bounds.right()) - self.origin.x,
        );
        (utf16_len(&self.line.text[..index]), affinity)
    }

    pub(super) fn index_at_x(&self, x: Pixels) -> usize {
        self.index_and_affinity_at_x(x).0
    }

    pub(super) fn range_bounds(&self, range: Range<usize>) -> Bounds<Pixels> {
        single_line_range_bounds(
            &self.line,
            self.origin,
            self.bounds,
            range,
            self.empty,
            self.direction,
            self.caret_affinity,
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
            let fallback = self.range_bounds(range.clone());
            paint_marked_underline(
                &self.line,
                self.origin,
                bounds,
                &range,
                fallback,
                px(1.0),
                palette.accent,
                window,
            );
        }
        if selection.is_empty() && focused {
            window.paint_quad(fill(self.range_bounds(selection), palette.accent));
        }
    }
}
