//! Read-only label for a date cell while its picker is open.

use blocksuite_editor::{
    block_flow::{FlowRect, InlineAlign, InlineBaseline, InlineStyle, layout_inline},
    database::format_database_date,
    theme::{FONT_SANS, Palette, TYPOGRAPHY},
};
use ui::{AnyElement, ContentMask, Window, canvas, point, prelude::*, px};

use crate::PlaygroundView;

impl PlaygroundView {
    pub(super) fn paint_database_picker_date(
        &self,
        palette: &Palette,
        window: &Window,
    ) -> Option<AnyElement> {
        let (block_id, cell) = self.flow.database_state.states().find_map(|(id, state)| {
            let cell = state.authoring.active_cell.as_ref()?;
            (cell.col_type == "date").then_some((id, cell))
        })?;
        let timestamp = self
            .database_data(block_id)?
            .cells
            .get(&(cell.row_id.clone(), cell.column_id.clone()))?
            .as_i64()?;
        let date = format_database_date(timestamp, self.utc_offset_resolver()(timestamp));
        let (local, scrolls_x) =
            self.flow
                .database_active_cell_rect_for(block_id, &cell.row_id, &cell.column_id)?;
        let full = self.database_local_rect_to_screen(block_id, local, scrolls_x, window)?;
        let visible =
            self.database_clipped_local_rect_to_screen(block_id, local, scrolls_x, window)?;
        let width = (full.w - 16.0).max(1.0);
        let align = if window.layout_direction().is_rtl() {
            InlineAlign::Right
        } else {
            InlineAlign::Left
        };
        let style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            400.0,
            palette.text_primary,
        );
        let laid = layout_inline(
            &date,
            &style,
            width,
            full.h,
            InlineBaseline::Of(&style),
            align,
            window,
        );
        let label = FlowRect::new(full.x + 8.0, full.y, width, full.h);
        Some(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    window.with_local_paint_mask(
                        ContentMask {
                            bounds: visible.bounds(point(px(0.0), px(0.0))),
                        },
                        |window| laid.paint(point(px(label.x), px(label.y)), window, cx),
                    );
                },
            )
            .absolute()
            .size_full()
            .into_any_element(),
        )
    }
}
