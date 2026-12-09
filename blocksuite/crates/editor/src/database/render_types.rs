//! Shared render primitive, layout output, and rendering context types for `affine:database`.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use blocksuite_playground_doc::read::{DatabaseData, DatabaseRow, DatabaseView};
use ui::{Hsla, Pixels, Point, Window};

use crate::{
    block_flow::{
        CodeScroll, FlowRect, InlineAlign, InlineBaseline, InlineLayout, InlineStyle, TableCellHit,
        layout_inline,
    },
    rich_text::LaidOutRichParagraph,
    theme::{IconPaint, Palette, PlaygroundTheme},
};

use super::{DatabaseAuthoringHit, DatabaseHitTarget, DatabasePopoverAnchor, DatabaseUiState};

/// Paint primitives emitted by the database renderer and converted into `block_flow::Prim`.
#[derive(Clone)]
pub enum DatabasePrim {
    Quad {
        rect: FlowRect,
        fill: Option<Hsla>,
        border: Option<Hsla>,
        radius: f32,
        dashed: bool,
    },
    Text {
        x: f32,
        y: f32,
        layout: Rc<InlineLayout>,
        clip: Option<FlowRect>,
    },
    Rich {
        x: f32,
        y: f32,
        layout: Arc<LaidOutRichParagraph>,
        clip: Option<FlowRect>,
    },
    Icon {
        rect: FlowRect,
        icon: IconPaint,
        color: Hsla,
    },
    Chevron {
        rect: FlowRect,
        collapsed: bool,
        color: Hsla,
    },
}

/// Block-local geometry and optional laid-out rich paragraph for the currently focused
/// inline-edited database cell (`LiveRichCell` or `ScalarCell`).
#[derive(Clone)]
pub struct DatabaseActiveCellLayout {
    pub rect: FlowRect,
    pub scrolls_x: bool,
    pub rich_hit: Option<TableCellHit>,
}

/// Complete laid-out database block ready to wrap in `BlockBody`.
pub struct DatabaseLayoutOutput {
    pub height: f32,
    pub plain: String,
    pub prims: Vec<DatabasePrim>,
    pub code_scroll: Option<CodeScroll>,
    pub hits: Vec<DatabaseHitTarget>,
    pub authoring_hits: Vec<DatabaseAuthoringHit>,
    pub popover_anchor: Option<DatabasePopoverAnchor>,
    pub active_cell: Option<DatabaseActiveCellLayout>,
    pub overflow_tabs: Vec<usize>,
    pub view_tabs_scroll_px: f32,
    pub view_tabs_max_scroll_px: f32,
}

/// Shared rendering context passed into Table / Kanban / Calendar view painters.
pub(super) struct DbRenderCtx<'a> {
    pub data: &'a DatabaseData,
    pub view: &'a DatabaseView,
    pub rows: &'a [DatabaseRow],
    /// The rows that select-all and the selection bar of a Table act on.
    pub selectable_rows: &'a [String],
    pub ui_state: &'a DatabaseUiState,
    pub theme: PlaygroundTheme,
    pub palette: Palette,
    pub direction: ui::Direction,
    pub form_factor: crate::block_flow::FormFactor,
    pub width: f32,
    pub mobile_readonly: bool,
    pub now_ms: i64,
    pub offset_at_ms: &'a dyn Fn(i64) -> i32,
    pub page_titles: &'a BTreeMap<String, String>,
    pub pointer_in_view: Point<Pixels>,
    pub window: &'a Window,
}

impl DbRenderCtx<'_> {
    /// Resolve `(row_bg, icon_color, label_color)` for a database context menu item, matching
    /// BlockSuite `0.27.5` `MenuButton` / `MobileMenuButton`:
    /// - Desktop (`!touch`): destructive items stay neutral at rest and switch to
    ///   `--affine-background-error-color` + `--affine-v2-status-error` icon & text on hover.
    /// - Touch (`touch`): destructive items show `--affine-v2-status-error` on the icon at rest
    ///   while keeping primary label color and no hover background.
    pub(super) fn menu_item_colors(
        &self,
        rect: FlowRect,
        is_destructive: bool,
    ) -> (Option<Hsla>, Hsla, Hsla) {
        if !is_destructive {
            return (None, self.palette.icon, self.palette.text_primary);
        }
        let error_ink = self
            .theme
            .css_var("--affine-v2-status-error")
            .unwrap_or(self.palette.error);
        if self.form_factor.is_touch_form_factor() {
            (None, error_ink, self.palette.text_primary)
        } else if rect.contains(self.pointer_in_view.x.into(), self.pointer_in_view.y.into()) {
            let error_bg = self
                .theme
                .css_var("--affine-background-error-color")
                .unwrap_or(self.palette.error_background);
            (Some(error_bg), error_ink, error_ink)
        } else {
            (None, self.palette.icon, self.palette.text_primary)
        }
    }
    pub(super) fn inside_border(&self) -> Hsla {
        self.theme
            .css_var("--affine-v2-layer-insideBorder-border")
            .unwrap_or(self.palette.border)
    }

    pub(super) fn hairline(rect: FlowRect, color: Hsla) -> DatabasePrim {
        DatabasePrim::Quad {
            rect,
            fill: Some(color),
            border: None,
            radius: 0.0,
            dashed: false,
        }
    }

    /// Pushes the 8 px progress track, and the brand fill when `ratio` is above zero.
    pub(super) fn push_progress_bar(
        &self,
        prims: &mut Vec<DatabasePrim>,
        x: f32,
        y: f32,
        width: f32,
        ratio: f32,
    ) {
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(x, y, width, 8.0),
            fill: Some(self.palette.background_secondary),
            border: Some(self.palette.border),
            radius: 4.0,
            dashed: false,
        });
        if ratio > 0.0 {
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(x, y, (width * ratio).max(4.0), 8.0),
                fill: Some(self.palette.brand),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
    }

    pub(super) fn inline(
        &self,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
        align: InlineAlign,
    ) -> Rc<InlineLayout> {
        Rc::new(layout_inline(
            text,
            &style,
            max_width.max(1.0),
            line_height,
            InlineBaseline::Of(&style),
            align,
            self.window,
        ))
    }

    /// Truncate `text` to fit within `max_width`, appending `…` (trimming trailing whitespace
    /// before `…`) while preserving any outer `\u{2066}...\u{2069}` `BidiIsolation::LtrIsolate`
    /// wrapper.
    pub(super) fn truncate_text(
        &self,
        text: &str,
        style: InlineStyle,
        max_width: f32,
        line_height: f32,
    ) -> (String, Rc<InlineLayout>) {
        let max_width = max_width.max(1.0);
        let full = self.inline(
            text,
            style.clone(),
            f32::MAX,
            line_height,
            InlineAlign::Left,
        );
        if full.content_width() <= max_width + 0.25 {
            return (text.to_string(), full);
        }
        let (is_isolated, inner) = match text
            .strip_prefix('\u{2066}')
            .and_then(|s| s.strip_suffix('\u{2069}'))
        {
            Some(stripped) => (true, stripped),
            None => (false, text),
        };
        let wrap = |candidate: &str| {
            if is_isolated {
                format!("\u{2066}{candidate}\u{2069}")
            } else {
                candidate.to_string()
            }
        };
        let boundaries: Vec<usize> = inner.char_indices().map(|(i, _)| i).collect();
        let (mut lo, mut hi) = (0usize, boundaries.len());
        let mut best_text = wrap("\u{2026}");
        let mut best_layout = self.inline(
            &best_text,
            style.clone(),
            f32::MAX,
            line_height,
            InlineAlign::Left,
        );
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let cut = if mid == boundaries.len() {
                inner.len()
            } else {
                boundaries[mid]
            };
            let prefix = inner[..cut].trim_end();
            let candidate = wrap(&format!("{prefix}\u{2026}"));
            let layout = self.inline(
                &candidate,
                style.clone(),
                f32::MAX,
                line_height,
                InlineAlign::Left,
            );
            if layout.content_width() <= max_width + 0.25 {
                best_text = candidate;
                best_layout = layout;
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        (best_text, best_layout)
    }

    pub(super) fn single_line_clipped(
        &self,
        text: &str,
        style: InlineStyle,
        x: f32,
        y: f32,
        max_width: f32,
        line_height: f32,
        align: InlineAlign,
    ) -> DatabasePrim {
        let (_, layout) = self.truncate_text(text, style, max_width, line_height);
        let draw_x = match align {
            InlineAlign::Left => x,
            InlineAlign::Center => x + ((max_width - layout.content_width()) * 0.5).max(0.0),
            InlineAlign::Right => x + (max_width - layout.content_width()).max(0.0),
        };
        DatabasePrim::Text {
            x: draw_x,
            y,
            layout,
            clip: Some(FlowRect::new(x, y, max_width.max(1.0), line_height)),
        }
    }
}
