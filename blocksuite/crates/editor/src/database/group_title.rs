//! Shared `GroupTitle` primitive for Table group headers and Kanban lane headers, aligned with
//! `0.27.5` `core/group-by/group-title.ts` and `core/group-by/renderer/boolean-group.ts`.

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseGroupBucket, column_icon_name,
    group::UNGROUPS_KEY,
    render::{DatabasePrim, DbRenderCtx},
    resolve_tag_color,
};

const GROUP_OP_SIZE: f32 = 24.0;
const GROUP_OP_GAP: f32 = 4.0;
const GROUP_OP_EDGE_INSET: f32 = 8.0;
const CHECKBOX_SOLID_BRAND: u32 = 0x1E96EB;

/// Geometry of the `+` (add in group) and `⋯` (group menu) action buttons inside a group header.
pub fn group_header_ops_rects(header_rect: FlowRect, rtl: bool) -> (FlowRect, FlowRect) {
    let sz = GROUP_OP_SIZE.min(header_rect.h.max(16.0));
    let y = header_rect.y + ((header_rect.h - sz) * 0.5).max(0.0);
    if rtl {
        let menu_x = header_rect.x + GROUP_OP_EDGE_INSET;
        let add_x = (menu_x + sz + GROUP_OP_GAP).min((header_rect.right() - sz).max(menu_x));
        (
            FlowRect::new(add_x, y, sz, sz),
            FlowRect::new(menu_x, y, sz, sz),
        )
    } else {
        let menu_x = (header_rect.right() - sz - GROUP_OP_EDGE_INSET).max(header_rect.x + 2.0);
        let add_x = (menu_x - sz - GROUP_OP_GAP).max(header_rect.x + 2.0);
        (
            FlowRect::new(add_x, y, sz, sz),
            FlowRect::new(menu_x, y, sz, sz),
        )
    }
}

/// Inputs describing one Table group header or Kanban lane header.
pub(super) struct GroupTitleSpec<'a> {
    pub bucket: &'a DatabaseGroupBucket,
    pub group_column_id: &'a str,
    pub group_column_type: &'a str,
    pub group_column_name: &'a str,
    pub rect: FlowRect,
    /// `Some(collapsed)` for collapsible Table group headers; `None` for Kanban lane headers.
    pub collapsible: Option<bool>,
    /// Horizontal padding from the inline-start and inline-end edges of `rect`.
    pub pad_x: f32,
    /// Visual height of the group value pill (`20px` in Table, `22px` in Kanban).
    pub value_h: f32,
    /// Font size of the group value label.
    pub value_font_px: f32,
    /// Inline-end width reserved for hover/touch `+` and `⋯` buttons.
    pub ops_reserved_w: f32,
    /// Whether to paint `+` and `⋯` inline (touch form factor or active drag target).
    pub paint_inline_ops: bool,
}

/// Computed trailing action rects of a rendered group header.
pub(super) struct GroupTitleLayout {
    pub menu_rect: FlowRect,
}

struct InlineCursor {
    rtl: bool,
    pos: f32,
    limit: f32,
}

impl InlineCursor {
    fn new(rect: FlowRect, pad_x: f32, ops_reserved_w: f32, rtl: bool) -> Self {
        if rtl {
            Self {
                rtl: true,
                pos: rect.right() - pad_x,
                limit: rect.x + pad_x + ops_reserved_w,
            }
        } else {
            Self {
                rtl: false,
                pos: rect.x + pad_x,
                limit: rect.right() - pad_x - ops_reserved_w,
            }
        }
    }

    fn remaining(&self) -> f32 {
        if self.rtl {
            (self.pos - self.limit).max(0.0)
        } else {
            (self.limit - self.pos).max(0.0)
        }
    }

    fn place(&mut self, w: f32) -> f32 {
        if self.rtl {
            self.pos -= w;
            self.pos
        } else {
            let x = self.pos;
            self.pos += w;
            x
        }
    }

    fn advance(&mut self, gap: f32) {
        if self.rtl {
            self.pos -= gap;
        } else {
            self.pos += gap;
        }
    }
}

/// Render one unified `GroupTitle` (`[chevron] + 16px property icon + group value + 20x20 count
/// badge + optional inline `+`/`⋯` ops`) into `prims` and `authoring_hits`.
pub(super) fn render_group_title(
    ctx: &DbRenderCtx<'_>,
    spec: &GroupTitleSpec<'_>,
    prims: &mut Vec<DatabasePrim>,
    authoring_hits: &mut Vec<DatabaseAuthoringHit>,
) -> GroupTitleLayout {
    let rtl = ctx.direction.is_rtl();
    let rect = spec.rect;
    let mut cur = InlineCursor::new(rect, spec.pad_x, spec.ops_reserved_w, rtl);

    // 1. Optional collapse chevron (Table group headers).
    if let Some(collapsed) = spec.collapsible {
        let chev_x = cur.place(14.0);
        prims.push(DatabasePrim::Chevron {
            rect: FlowRect::new(chev_x, rect.y + (rect.h - 14.0) * 0.5, 14.0, 14.0),
            collapsed,
            color: ctx.palette.icon,
        });
        cur.advance(6.0);
    }

    // 2. Leading 16x16 group property icon (`groupData.property.icon`, `margin-right: -4px`
    //    inside an `8px` flex gap -> `4px` gap to the group value).
    if cur.remaining() >= 16.0 {
        let icon_x = cur.place(16.0);
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(icon_x, rect.y + (rect.h - 16.0) * 0.5, 16.0, 16.0),
            icon: IconPaint::named(column_icon_name(spec.group_column_type)),
            color: ctx.palette.icon,
        });
        cur.advance(4.0);
    }

    // Reserve space for the independent 20x20 count badge when the group has at least one row.
    let show_count = !spec.bucket.rows.is_empty();
    let count_reserve = if show_count { 8.0 + 20.0 } else { 0.0 };
    let value_budget = (cur.remaining() - count_reserve).max(16.0);

    // 3. Group value (`BooleanGroupView` for `checkbox`, colored tag pill or neutral label for
    //    other column types).
    let is_checkbox = spec.group_column_type == "checkbox";
    if is_checkbox && matches!(spec.bucket.key.as_str(), "true" | "false") {
        let checked = spec.bucket.key == "true";
        let cb_x = cur.place(20.0);
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(cb_x, rect.y + (rect.h - 20.0) * 0.5, 20.0, 20.0),
            icon: IconPaint::from_def(if checked {
                &ui_tokens::icons::CHECKBOX_CHECKED_SOLID
            } else {
                &ui_tokens::icons::CHECKBOX_UNCHECKED
            }),
            color: if checked {
                ui::rgb(CHECKBOX_SOLID_BRAND).into()
            } else {
                ctx.palette.icon
            },
        });
        if !spec.group_column_name.is_empty() {
            cur.advance(4.0);
            let name_budget = (cur.remaining() - count_reserve).max(1.0);
            let title_style = InlineStyle::new(
                FONT_SANS,
                spec.value_font_px,
                500.0,
                ctx.palette.text_primary,
            );
            let (_, name_layout) = ctx.truncate_text(
                spec.group_column_name,
                title_style,
                name_budget,
                spec.value_h,
            );
            let name_w = name_layout.content_width().ceil().min(name_budget);
            let name_x = cur.place(name_w);
            let name_y = rect.y + (rect.h - spec.value_h) * 0.5;
            prims.push(DatabasePrim::Text {
                x: name_x,
                y: name_y,
                layout: name_layout,
                clip: Some(FlowRect::new(name_x, name_y, name_w.max(1.0), spec.value_h)),
            });
        }
    } else if is_checkbox && spec.bucket.key == UNGROUPS_KEY {
        let label = spec.bucket.label.text(ctx.locale);
        let title_style = InlineStyle::new(
            FONT_SANS,
            spec.value_font_px,
            500.0,
            ctx.palette.text_primary,
        );
        let (_, label_layout) = ctx.truncate_text(&label, title_style, value_budget, spec.value_h);
        let label_w = label_layout.content_width().ceil().min(value_budget);
        let label_x = cur.place(label_w);
        let label_y = rect.y + (rect.h - spec.value_h) * 0.5;
        prims.push(DatabasePrim::Text {
            x: label_x,
            y: label_y,
            layout: label_layout,
            clip: Some(FlowRect::new(
                label_x,
                label_y,
                label_w.max(1.0),
                spec.value_h,
            )),
        });
    } else {
        let label = spec.bucket.label.text(ctx.locale);
        let (pill_bg, pill_ink) = spec
            .bucket
            .color
            .as_deref()
            .map_or((ctx.palette.hover, ctx.palette.text_primary), |c| {
                resolve_tag_color(c, ctx.theme)
            });
        let pill_style = InlineStyle::new(FONT_SANS, spec.value_font_px, 500.0, pill_ink);
        let (_, pill_layout) = ctx.truncate_text(
            &label,
            pill_style,
            (value_budget - 14.0).max(1.0),
            spec.value_h,
        );
        let pill_w = (pill_layout.content_width().ceil() + 14.0).min(value_budget);
        let pill_x = cur.place(pill_w);
        let pill_y = rect.y + (rect.h - spec.value_h) * 0.5;
        prims.push(DatabasePrim::Quad {
            rect: FlowRect::new(pill_x, pill_y, pill_w, spec.value_h),
            fill: Some(pill_bg),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(DatabasePrim::Text {
            x: pill_x + 7.0,
            y: pill_y,
            layout: pill_layout,
            clip: Some(FlowRect::new(
                pill_x + 4.0,
                pill_y,
                (pill_w - 8.0).max(1.0),
                spec.value_h,
            )),
        });
    }

    // 4. Independent 20x20 rounded count badge (`GroupHeaderCount`, hidden when `rows.is_empty()`).
    if show_count && cur.remaining() >= 28.0 {
        cur.advance(8.0);
        let count_x = cur.place(20.0);
        let count_rect = FlowRect::new(count_x, rect.y + (rect.h - 20.0) * 0.5, 20.0, 20.0);
        let count_str = spec.bucket.rows.len().to_string();
        prims.push(DatabasePrim::Quad {
            rect: count_rect,
            fill: Some(ctx.palette.background_secondary),
            border: None,
            radius: 4.0,
            dashed: false,
        });
        prims.push(ctx.single_line_clipped(
            &count_str,
            InlineStyle::new(
                FONT_SANS,
                TYPOGRAPHY.font_xs_px,
                500.0,
                ctx.palette.text_secondary,
            ),
            count_rect.x,
            count_rect.y,
            count_rect.w,
            count_rect.h,
            InlineAlign::Center,
        ));
    }

    // 5. Trailing `+` and `⋯` group header operations (always visible on touch form factors;
    //    on desktop pointer devices they are revealed on hover without relayout).
    let (add_rect, menu_rect) = group_header_ops_rects(rect, rtl);
    if !ctx.mobile_readonly && spec.paint_inline_ops {
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                add_rect.x + (add_rect.w - 14.0) * 0.5,
                add_rect.y + (add_rect.h - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::PLUS),
            color: ctx.palette.icon,
        });
        let add_kind = if spec.collapsible.is_some() {
            DatabaseAuthoringHitKind::KanbanLaneMenuAddCard {
                column_id: spec.group_column_id.to_string(),
                bucket_key: spec.bucket.key.clone(),
            }
        } else {
            DatabaseAuthoringHitKind::KanbanAddRowAtStart {
                column_id: spec.group_column_id.to_string(),
                seed_value: spec.bucket.seed_value.clone(),
            }
        };
        authoring_hits.push(DatabaseAuthoringHit {
            rect: add_rect,
            kind: add_kind,
            scrolls_x: true,
        });
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(
                menu_rect.x + (menu_rect.w - 14.0) * 0.5,
                menu_rect.y + (menu_rect.h - 14.0) * 0.5,
                14.0,
                14.0,
            ),
            icon: IconPaint::from_def(&ui_tokens::icons::MORE_HORIZONTAL),
            color: ctx.palette.icon,
        });
        authoring_hits.push(DatabaseAuthoringHit {
            rect: menu_rect,
            kind: DatabaseAuthoringHitKind::KanbanLaneMenu {
                column_id: spec.group_column_id.to_string(),
                bucket_key: spec.bucket.key.clone(),
            },
            scrolls_x: true,
        });
    }

    GroupTitleLayout { menu_rect }
}
