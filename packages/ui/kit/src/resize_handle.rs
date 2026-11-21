//! Controlled, stateless drag handle on the seam between a resizable panel and its neighbor.
//!
//! The host owns the drag: [`ResizeHandle::on_start`] reports the left-button press, and the host
//! captures the pointer, computes the width with [`resolve_width`], and sets `active` while the
//! drag runs. The handle only lays out its hit area ([`hit_span`]) and paints the seam line.

use std::rc::Rc;

use ui::{
    App, CursorStyle, Direction, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, SharedString, SnapshotId, Stateful, Styled, Window, div,
    px,
};

use crate::LogicalStyled;

/// The logical edge of the panel that the handle sits on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    InlineStart,
    InlineEnd,
}

/// Where the hit area sits relative to the seam.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum HitDock {
    /// Centered on the seam (`[-hit/2, +hit/2]`).
    #[default]
    Centered,
    /// Shifted into the panel. `outside_bleed` (clamped to `0.0..=hit/2`) is how far
    /// the hit area extends past the seam toward the adjacent pane (`0.0` = zero overlap
    /// with adjacent hitbox, `2.0` = seam-centered 4px active line inside 8px hit).
    Inside { outside_bleed: f32 },
}

/// The hit area along the inline axis, and the line offset inside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeHitSpan {
    pub hit_start: f32,
    pub hit_width: f32,
    pub line_offset: f32,
}

/// Places the hit area and the seam line for a seam at `seam_inline` from the inline start of the
/// positioning container.
pub fn hit_span(
    seam_inline: f32,
    hit_width: f32,
    line_width: f32,
    edge: ResizeEdge,
    dock: HitDock,
) -> ResizeHitSpan {
    let hit = hit_width.max(0.0);
    let line = line_width.max(0.0);
    let bleed = match dock {
        HitDock::Centered => hit / 2.0,
        HitDock::Inside { outside_bleed } => outside_bleed.clamp(0.0, hit / 2.0),
    };
    let raw_start = match edge {
        ResizeEdge::InlineEnd => seam_inline - (hit - bleed),
        ResizeEdge::InlineStart => seam_inline - bleed,
    };
    let hit_start = raw_start.max(0.0);
    let line_offset = (seam_inline - hit_start - line / 2.0).clamp(0.0, (hit - line).max(0.0));
    ResizeHitSpan {
        hit_start,
        hit_width: hit,
        line_offset,
    }
}

/// Returns the panel width after the pointer moves from `start_x` to `pointer_x` (physical `x`).
/// A `max_width` below `min_width` resolves to `min_width`.
pub fn resolve_width(
    start_width: f32,
    start_x: f32,
    pointer_x: f32,
    edge: ResizeEdge,
    direction: Direction,
    min_width: f32,
    max_width: f32,
) -> f32 {
    let logical_dx = match direction {
        Direction::Ltr => pointer_x - start_x,
        Direction::Rtl => start_x - pointer_x,
    };
    let delta = match edge {
        ResizeEdge::InlineEnd => logical_dx,
        ResizeEdge::InlineStart => -logical_dx,
    };
    (start_width + delta).clamp(min_width, max_width.max(min_width))
}

type StartListener = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// A drag handle element. Build it with [`resize_handle`].
pub struct ResizeHandle {
    id: ElementId,
    edge: ResizeEdge,
    seam_inline: Pixels,
    active: bool,
    direction: Direction,
    inset: (Pixels, Pixels),
    hit_width: Pixels,
    line_widths: (Pixels, Pixels),
    dock: HitDock,
    accent: Hsla,
    snapshot: Option<(SnapshotId, Option<SnapshotId>)>,
    on_start: Option<StartListener>,
}

/// Makes a handle for the seam at `seam_inline`. Set `active` while the host drags it.
pub fn resize_handle(
    id: impl Into<ElementId>,
    edge: ResizeEdge,
    seam_inline: Pixels,
    active: bool,
) -> ResizeHandle {
    ResizeHandle {
        id: id.into(),
        edge,
        seam_inline,
        active,
        direction: Direction::Ltr,
        inset: (px(0.0), px(0.0)),
        hit_width: px(8.0),
        line_widths: (px(2.0), px(4.0)),
        dock: HitDock::Centered,
        accent: Hsla::default(),
        snapshot: None,
        on_start: None,
    }
}

impl ResizeHandle {
    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    pub fn vertical_inset(mut self, top: Pixels, bottom: Pixels) -> Self {
        self.inset = (top, bottom);
        self
    }

    pub fn hit_width(mut self, width: Pixels) -> Self {
        self.hit_width = width;
        self
    }

    pub fn line_widths(mut self, idle: Pixels, active: Pixels) -> Self {
        self.line_widths = (idle, active);
        self
    }

    pub fn dock(mut self, dock: HitDock) -> Self {
        self.dock = dock;
        self
    }

    pub fn accent(mut self, accent: Hsla) -> Self {
        self.accent = accent;
        self
    }

    pub fn snapshot(mut self, id: SnapshotId, parent: Option<SnapshotId>) -> Self {
        self.snapshot = Some((id, parent));
        self
    }

    /// Calls `listener` on a left-button press and stops the event there.
    pub fn on_start(
        mut self,
        listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_start = Some(Rc::new(listener));
        self
    }
}

impl IntoElement for ResizeHandle {
    type Element = Stateful<ui::Div>;

    fn into_element(self) -> Self::Element {
        let line_width = if self.active {
            self.line_widths.1
        } else {
            self.line_widths.0
        };
        let span = hit_span(
            self.seam_inline.into(),
            self.hit_width.into(),
            line_width.into(),
            self.edge,
            self.dock,
        );
        // The group name comes from the ID, so two handles on one screen never light together.
        let group = SharedString::from(format!("resize-handle:{}", self.id));
        let accent = self.accent;
        let line = div()
            .absolute()
            .top_0()
            .bottom(px(0.0))
            .inset_s(px(span.line_offset), self.direction)
            .w(line_width)
            .rounded(line_width);
        let line = if self.active {
            line.bg(accent)
        } else {
            line.group_hover(group.clone(), move |style| style.bg(accent))
        };
        let mut handle = div()
            .id(self.id)
            .group(group)
            .absolute()
            .top(self.inset.0)
            .bottom(self.inset.1)
            .inset_s(px(span.hit_start), self.direction)
            .w(px(span.hit_width))
            .occlude()
            .cursor(CursorStyle::ResizeColumn)
            .child(line);
        if let Some((id, parent)) = self.snapshot {
            handle = handle.snapshot(id, parent);
        }
        if let Some(listener) = self.on_start {
            handle = handle.on_mouse_down(MouseButton::Left, move |event, window, cx| {
                cx.stop_propagation();
                listener(event, window, cx);
            });
        }
        handle
    }
}
