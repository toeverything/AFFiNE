//! Full `Group` settings panel (`0.27.5` `core/group-by/setting.ts` `GroupSetting` +
//! `buildGroupSettingItems`), including `Group By`, date-column `Date by` / `Start week on` /
//! `Sort` submenus, `Hide empty groups`, `Groups` (`Hide All` / `Show All`, reorder, eye hide),
//! and Table-only `Remove Grouping`.

use blocksuite_playground_doc::read::{DatabaseView, DatabaseViewMode};
use ui::Direction;
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineAlign, InlineStyle},
    database::{
        DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit, DatabasePrim, DatabaseViewAction,
        column_icon_name, format::resolve_tag_color, resolve_effective_group_by,
    },
    i18n::Key,
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::DbRenderCtx;
pub(in crate::database) use super::group_panel_submenu::{
    clamp_group_settings_height, group_settings_scroll_limit_with_ctx,
};
pub(super) use super::group_panel_submenu::{
    content_height, date_mode_label, group_settings_scroll_limit, measure_group_settings_size,
};
pub(crate) use super::group_panel_submenu::{
    effective_hide_empty, group_partition_bounds, is_date_group_column, resolve_setting_groups,
};

pub(super) const PANEL_W: f32 = 264.0;
pub(super) const PANEL_MAX_H: f32 = 360.0;
pub(super) const SUBMENU_W: f32 = 160.0;
pub(super) const ROW_H: f32 = 28.0;
pub(super) const DIVIDER_H: f32 = 9.0;
pub(super) const HEADER_H: f32 = 30.0;
pub(super) const BOTTOM_PAD: f32 = 6.0;

/// Active floating submenu opened from a date-column row in the `Group` settings panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupSettingSubmenu {
    DateBy,
    StartWeekOn,
    Sort,
}

impl GroupSettingSubmenu {
    pub(crate) fn snapshot_segment(self) -> &'static str {
        match self {
            Self::DateBy => "date_by_menu",
            Self::StartWeekOn => "start_week_menu",
            Self::Sort => "sort_menu",
        }
    }

    pub(crate) fn snapshot_key(self) -> &'static str {
        match self {
            Self::DateBy => "date_by",
            Self::StartWeekOn => "start_week",
            Self::Sort => "sort",
        }
    }
}

pub(super) fn render_group_settings_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let rtl = ctx.direction == Direction::Rtl;
    let title_style = InlineStyle::new(
        FONT_SANS,
        TYPOGRAPHY.font_xs_px + 1.0,
        500.0,
        ctx.palette.text_primary,
    );
    let back = ctx.ui_state.authoring.toolbar_from_settings;
    if back {
        let bx = if rtl {
            rect.right() - 30.0
        } else {
            rect.x + 6.0
        };
        let back_icon = if rtl {
            &icons::ARROW_RIGHT_SMALL
        } else {
            &icons::ARROW_LEFT_SMALL
        };
        prims.push(DatabasePrim::Icon {
            rect: FlowRect::new(bx + 4.0, rect.y + 8.0, 16.0, 16.0),
            icon: IconPaint::from_def(back_icon),
            color: ctx.palette.icon,
        });
        hits.push(DatabaseAuthoringHit {
            rect: FlowRect::new(bx, rect.y + 4.0, 24.0, 24.0),
            kind: Hit::View(DatabaseViewAction::ToggleViewOptions),
            scrolls_x: false,
        });
    }
    let title_x = if back && !rtl {
        rect.x + 32.0
    } else {
        rect.x + 12.0
    };
    prims.push(ctx.single_line_clipped(
        Key::EditorDatabaseViewSettingsGroup.t(ctx.locale),
        title_style.clone(),
        title_x,
        rect.y + 4.0,
        rect.w - 44.0,
        24.0,
        if rtl {
            InlineAlign::Right
        } else {
            InlineAlign::Left
        },
    ));

    let Some(group_by) = resolve_effective_group_by(view, ctx.data) else {
        return;
    };
    let Some(col) = ctx.data.columns.iter().find(|c| c.id == group_by.column_id) else {
        return;
    };
    let groups = resolve_setting_groups(
        view,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
        &ctx.ui_state.search_query,
    );
    let top = rect.y + HEADER_H;
    let bottom = rect.bottom() - BOTTOM_PAD;
    let max_scroll = (content_height(ctx.data, view, groups.len()) - rect.h).max(0.0);
    let scroll = ctx
        .ui_state
        .authoring
        .toolbar_scroll_y
        .clamp(0.0, max_scroll);
    let mut y = top - scroll;
    let row_x = rect.x + 8.0;
    let row_w = rect.w - 16.0;
    let chevron = if rtl {
        &icons::ARROW_LEFT_SMALL
    } else {
        &icons::ARROW_RIGHT_SMALL
    };

    let push_divider = |y: &mut f32, prims: &mut Vec<DatabasePrim>| {
        let dy = *y + 4.0;
        if dy >= top && dy <= bottom {
            prims.push(DbRenderCtx::hairline(
                FlowRect::new(row_x, dy, row_w, 1.0),
                ctx.palette.border,
            ));
        }
        *y += DIVIDER_H;
    };

    let push_row_bg = |r: FlowRect, clip: FlowRect, danger: bool, prims: &mut Vec<DatabasePrim>| {
        let (bg, icon_color, ink) = ctx.menu_item_colors(r, danger);
        if let Some(fill) = bg {
            prims.push(DatabasePrim::Quad {
                rect: clip,
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        (icon_color, ink)
    };

    let push_nav_row = |y: &mut f32,
                        label: &str,
                        detail: &str,
                        detail_icon: Option<IconPaint>,
                        kind: Hit,
                        prims: &mut Vec<DatabasePrim>,
                        hits: &mut Vec<DatabaseAuthoringHit>| {
        let r = FlowRect::new(row_x, *y, row_w, ROW_H);
        *y += ROW_H;
        if r.bottom() <= top || r.y >= bottom {
            return;
        }
        let clip = FlowRect::new(
            r.x,
            r.y.max(top),
            r.w,
            r.bottom().min(bottom) - r.y.max(top),
        );
        let (_, ink) = push_row_bg(r, clip, false, prims);
        let label_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
        let detail_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px + 1.0,
            400.0,
            ctx.palette.text_secondary,
        );
        let (chev_x, label_x, detail_x, detail_icon_x) = if rtl {
            (r.x + 2.0, r.x + r.w * 0.45, r.x + 22.0, r.x + 22.0)
        } else {
            (
                r.right() - 18.0,
                r.x + 4.0,
                r.x + r.w * 0.42,
                r.right() - 18.0,
            )
        };
        if r.y + 6.0 >= top && r.y + 22.0 <= bottom {
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(chev_x, r.y + 6.0, 16.0, 16.0),
                icon: IconPaint::from_def(chevron),
                color: ctx.palette.icon,
            });
        }
        let (_, l_lay) = ctx.truncate_text(label, label_style, (r.w * 0.46).max(1.0), ROW_H);
        let lx = if rtl {
            (r.right() - 4.0 - l_lay.content_width()).max(label_x)
        } else {
            label_x
        };
        prims.push(DatabasePrim::Text {
            x: lx,
            y: r.y,
            layout: l_lay,
            clip: Some(clip),
        });
        let (_, d_lay) =
            ctx.truncate_text(detail, detail_style, (r.w * 0.50 - 22.0).max(1.0), ROW_H);
        let d_w = d_lay.content_width();
        let dx = if rtl {
            detail_x + if detail_icon.is_some() { 20.0 } else { 0.0 }
        } else {
            (r.right() - 22.0 - d_w).max(detail_x)
        };
        if let Some(icon) = detail_icon
            && r.y + 6.0 >= top
            && r.y + 22.0 <= bottom
        {
            let ix = if rtl {
                detail_icon_x
            } else {
                (dx - 20.0).max(r.x + r.w * 0.36)
            };
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(ix, r.y + 6.0, 16.0, 16.0),
                icon,
                color: ctx.palette.icon,
            });
        }
        prims.push(DatabasePrim::Text {
            x: dx,
            y: r.y,
            layout: d_lay,
            clip: Some(clip),
        });
        hits.push(DatabaseAuthoringHit {
            rect: clip,
            kind,
            scrolls_x: false,
        });
    };

    // 1. Group By row
    push_nav_row(
        &mut y,
        Key::EditorDatabaseGroupBy.t(ctx.locale),
        &col.name,
        Some(IconPaint::named(column_icon_name(&col.column_type))),
        Hit::View(DatabaseViewAction::OpenGroupSelect),
        prims,
        hits,
    );

    // 2. Date-column controls (`Date by`, optional `Start week on`, `Sort`)
    if is_date_group_column(col, &group_by) {
        push_divider(&mut y, prims);
        push_nav_row(
            &mut y,
            Key::EditorDatabaseGroupSettingsDateBy.t(ctx.locale),
            date_mode_label(&group_by.name, ctx.locale),
            None,
            Hit::View(DatabaseViewAction::ToggleGroupSubmenu {
                submenu: GroupSettingSubmenu::DateBy,
            }),
            prims,
            hits,
        );
        if group_by.name.starts_with("date-week") {
            push_divider(&mut y, prims);
            let week_label = if group_by.name == "date-week-mon" {
                Key::EditorDatabaseGroupSettingsMonday.t(ctx.locale)
            } else {
                Key::EditorDatabaseGroupSettingsSunday.t(ctx.locale)
            };
            push_nav_row(
                &mut y,
                Key::EditorDatabaseGroupSettingsStartWeekOn.t(ctx.locale),
                week_label,
                None,
                Hit::View(DatabaseViewAction::ToggleGroupSubmenu {
                    submenu: GroupSettingSubmenu::StartWeekOn,
                }),
                prims,
                hits,
            );
        }
        push_divider(&mut y, prims);
        let sort_label = if group_by.sort.as_deref() == Some("desc") {
            Key::EditorDatabaseGroupSettingsNewestFirst.t(ctx.locale)
        } else {
            Key::EditorDatabaseGroupSettingsOldestFirst.t(ctx.locale)
        };
        push_nav_row(
            &mut y,
            Key::EditorCommonSort.t(ctx.locale),
            sort_label,
            None,
            Hit::View(DatabaseViewAction::ToggleGroupSubmenu {
                submenu: GroupSettingSubmenu::Sort,
            }),
            prims,
            hits,
        );
    }

    // 3. Hide empty groups toggle
    push_divider(&mut y, prims);
    {
        let r = FlowRect::new(row_x, y, row_w, ROW_H);
        y += ROW_H;
        if r.bottom() > top && r.y < bottom {
            let clip = FlowRect::new(
                r.x,
                r.y.max(top),
                r.w,
                r.bottom().min(bottom) - r.y.max(top),
            );
            let (_, ink) = push_row_bg(r, clip, false, prims);
            let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
            let (_, lay) = ctx.truncate_text(
                Key::EditorDatabaseGroupSettingsHideEmpty.t(ctx.locale),
                style,
                (r.w - 40.0).max(1.0),
                ROW_H,
            );
            let hx = if rtl {
                (r.right() - 4.0 - lay.content_width()).max(r.x + 36.0)
            } else {
                r.x + 4.0
            };
            prims.push(DatabasePrim::Text {
                x: hx,
                y: r.y,
                layout: lay,
                clip: Some(clip),
            });
            if r.y + 6.0 >= top && r.y + 22.0 <= bottom {
                let on = effective_hide_empty(&group_by, col);
                let track_w = 28.0;
                let track_h = 16.0;
                let track_x = if rtl {
                    r.x + 4.0
                } else {
                    r.right() - track_w - 4.0
                };
                let track_y = r.y + (ROW_H - track_h) * 0.5;
                let track_fill = if on {
                    ctx.palette.brand
                } else {
                    ctx.theme
                        .css_var("--affine-v2-switch-background-inactive")
                        .unwrap_or(ctx.palette.border)
                };
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(track_x, track_y, track_w, track_h),
                    fill: Some(track_fill),
                    border: None,
                    radius: track_h * 0.5,
                    dashed: false,
                });
                let knob = 12.0;
                let knob_x = if on != rtl {
                    track_x + track_w - knob - 2.0
                } else {
                    track_x + 2.0
                };
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(knob_x, track_y + 2.0, knob, knob),
                    fill: Some(ui::white()),
                    border: None,
                    radius: knob * 0.5,
                    dashed: false,
                });
            }
            hits.push(DatabaseAuthoringHit {
                rect: clip,
                kind: Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
                scrolls_x: false,
            });
        }
    }

    // 4. Groups header (`Groups` + `Hide All` / `Show All`)
    let can_reorder = !is_date_group_column(col, &group_by);
    push_divider(&mut y, prims);
    {
        let r = FlowRect::new(row_x, y, row_w, ROW_H);
        y += ROW_H;
        if r.bottom() > top && r.y < bottom {
            let is_all_shown = groups.iter().all(|g| !g.explicit_hidden);
            let y1 = r.y.max(top);
            let h = r.bottom().min(bottom) - y1;
            let bulk_rect = FlowRect::new(if rtl { r.x } else { r.right() - 72.0 }, y1, 72.0, h);
            prims.push(ctx.single_line_clipped(
                Key::EditorDatabaseGroupSettingsGroups.t(ctx.locale),
                InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    500.0,
                    ctx.palette.text_secondary,
                ),
                if rtl { r.x + 76.0 } else { r.x + 4.0 },
                r.y,
                (r.w - 80.0).max(1.0),
                ROW_H,
                if rtl {
                    InlineAlign::Right
                } else {
                    InlineAlign::Left
                },
            ));
            if !groups.is_empty() {
                let bulk_key = if is_all_shown {
                    Key::EditorDatabaseHideAll
                } else {
                    Key::EditorDatabaseShowAll
                };
                prims.push(ctx.single_line_clipped(
                    bulk_key.t(ctx.locale),
                    InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px, 500.0, ctx.palette.brand),
                    bulk_rect.x,
                    r.y,
                    bulk_rect.w,
                    ROW_H,
                    if rtl {
                        InlineAlign::Left
                    } else {
                        InlineAlign::Right
                    },
                ));
                hits.push(DatabaseAuthoringHit {
                    rect: bulk_rect,
                    kind: Hit::View(DatabaseViewAction::SetAllGroupsHidden {
                        hidden: is_all_shown,
                    }),
                    scrolls_x: false,
                });
            }
        }
    }

    // 5. Individual group rows (drag handle + label/pill + optional up/down + eye visibility toggle)
    let group_len = groups.len();
    let visible_count = groups.iter().take_while(|g| !g.display_hidden).count();
    for (idx, g) in groups.into_iter().enumerate() {
        let r = FlowRect::new(row_x, y, row_w, ROW_H);
        y += ROW_H;
        if r.bottom() <= top || r.y >= bottom {
            continue;
        }
        let y1 = r.y.max(top);
        let y2 = r.bottom().min(bottom);
        let display_hidden = g.display_hidden;
        let (part_start, part_end) = if idx < visible_count {
            (0, visible_count.saturating_sub(1))
        } else {
            (visible_count, group_len.saturating_sub(1))
        };
        if can_reorder {
            hits.push(DatabaseAuthoringHit {
                rect: FlowRect::new(r.x, y1, r.w, y2 - y1),
                kind: Hit::View(DatabaseViewAction::DragGroupRow {
                    group_key: g.key.clone(),
                    index: idx,
                    partition_start: part_start,
                    partition_end: part_end,
                }),
                scrolls_x: false,
            });
            if r.y + 8.0 >= top && r.y + 20.0 <= bottom {
                let gx = if rtl { r.right() - 5.0 } else { r.x + 2.0 };
                prims.push(DatabasePrim::Quad {
                    rect: FlowRect::new(gx, r.y + 8.0, 3.0, 12.0),
                    fill: Some(ctx.palette.border),
                    border: None,
                    radius: 1.5,
                    dashed: false,
                });
            }
        }
        let eye_x = if rtl { r.x } else { r.right() - 26.0 };
        let down_x = if rtl { r.x + 26.0 } else { r.right() - 52.0 };
        let up_x = if rtl { r.x + 52.0 } else { r.right() - 78.0 };

        let mut push_icon_btn = |ix: f32, icon: IconPaint, kind: Hit| {
            let img = FlowRect::new(ix + 5.0, r.y + 6.0, 16.0, 16.0);
            if img.y >= top && img.bottom() <= bottom {
                prims.push(DatabasePrim::Icon {
                    rect: img,
                    icon,
                    color: ctx.palette.icon,
                });
                hits.push(DatabaseAuthoringHit {
                    rect: FlowRect::new(ix, y1, 26.0, y2 - y1),
                    kind,
                    scrolls_x: false,
                });
            }
        };

        push_icon_btn(
            eye_x,
            IconPaint::from_def(if display_hidden {
                &icons::INVISIBLE
            } else {
                &icons::VIEW
            }),
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: g.key.clone(),
                hidden: !display_hidden,
            }),
        );
        if can_reorder {
            if idx > part_start {
                push_icon_btn(
                    up_x,
                    IconPaint::from_def(&icons::ARROW_UP_SMALL),
                    Hit::View(DatabaseViewAction::ReorderGroup {
                        group_key: g.key.clone(),
                        to_index: idx - 1,
                    }),
                );
            }
            if idx < part_end {
                push_icon_btn(
                    down_x,
                    IconPaint::from_def(&icons::ARROW_DOWN_SMALL),
                    Hit::View(DatabaseViewAction::ReorderGroup {
                        group_key: g.key.clone(),
                        to_index: idx + 1,
                    }),
                );
            }
        }

        let (text_x, text_w) = if can_reorder {
            (
                if rtl { r.x + 80.0 } else { r.x + 9.0 },
                (r.w - 89.0).max(1.0),
            )
        } else {
            (
                if rtl { r.x + 28.0 } else { r.x + 4.0 },
                (r.w - 32.0).max(1.0),
            )
        };
        let g_text = g.label.text(ctx.locale);
        if let Some(color_var) = g.color.as_deref()
            && r.y + 4.0 >= top
            && r.bottom() - 4.0 <= bottom
        {
            let (fill, pill_ink) = resolve_tag_color(color_var, ctx.theme);
            let ink = if display_hidden {
                ctx.palette.text_secondary
            } else {
                pill_ink
            };
            let label_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
            let (_, lay) = ctx.truncate_text(&g_text, label_style, (text_w - 12.0).max(1.0), ROW_H);
            let pill_w = (lay.content_width() + 12.0).min(text_w);
            let pill_x = if rtl {
                text_x + text_w - pill_w
            } else {
                text_x
            };
            prims.push(DatabasePrim::Quad {
                rect: FlowRect::new(pill_x, r.y + 4.0, pill_w, ROW_H - 8.0),
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
            prims.push(DatabasePrim::Text {
                x: pill_x + 6.0,
                y: r.y,
                layout: lay,
                clip: Some(FlowRect::new(pill_x, y1, pill_w, y2 - y1)),
            });
        } else {
            let ink = if display_hidden {
                ctx.palette.text_secondary
            } else {
                ctx.palette.text_primary
            };
            let label_style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, ink);
            let (_, lay) = ctx.truncate_text(&g_text, label_style, text_w, ROW_H);
            let tx = if rtl {
                (text_x + text_w - lay.content_width()).max(text_x)
            } else {
                text_x
            };
            prims.push(DatabasePrim::Text {
                x: tx,
                y: r.y,
                layout: lay,
                clip: Some(FlowRect::new(text_x, y1, text_w, y2 - y1)),
            });
        }
    }

    // 6. Remove grouping (Table only, matching `0.27.5` `setting.ts:563`)
    if view.mode == DatabaseViewMode::Table {
        push_divider(&mut y, prims);
        let r = FlowRect::new(row_x, y, row_w, ROW_H);
        if r.bottom() > top && r.y < bottom {
            let clip = FlowRect::new(
                r.x,
                r.y.max(top),
                r.w,
                r.bottom().min(bottom) - r.y.max(top),
            );
            let (icon_color, ink) = push_row_bg(r, clip, true, prims);
            if r.y + 6.0 >= top && r.y + 22.0 <= bottom {
                let ix = if rtl { r.right() - 20.0 } else { r.x + 4.0 };
                prims.push(DatabasePrim::Icon {
                    rect: FlowRect::new(ix, r.y + 6.0, 16.0, 16.0),
                    icon: IconPaint::from_def(&icons::DELETE),
                    color: icon_color,
                });
            }
            let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 500.0, ink);
            let (_, lay) = ctx.truncate_text(
                Key::EditorDatabaseRemoveGrouping.t(ctx.locale),
                style,
                (r.w - 30.0).max(1.0),
                ROW_H,
            );
            let rx = if rtl {
                (r.right() - 26.0 - lay.content_width()).max(r.x + 4.0)
            } else {
                r.x + 26.0
            };
            prims.push(DatabasePrim::Text {
                x: rx,
                y: r.y,
                layout: lay,
                clip: Some(clip),
            });
            hits.push(DatabaseAuthoringHit {
                rect: clip,
                kind: Hit::ToolbarSetGroupBy { column_id: None },
                scrolls_x: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use blocksuite_playground_doc::{
        read::{BlockContent, DatabaseData},
        schema::{BlockSpec, DatabaseColumnSpec, DatabaseSpec, DatabaseViewSpec},
        session::PageDocSession,
    };
    use serde_json::json;

    use crate::database::{
        ActiveToolbarPanel, DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit,
        DatabaseFlowState, DatabaseViewAction, handle_authoring_hit,
    };

    use super::*;

    fn seed_grouped_db() -> PageDocSession {
        let mut page = PageDocSession::new("page-gs", 1).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page { title: "GS".into() },
            None,
            None,
            100,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 100)
            .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "Tasks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "status".into(),
                        column_type: "select".into(),
                        name: "Status".into(),
                        data: json!({
                            "options": [
                                {"id": "todo", "value": "Todo", "color": "var(--affine-tag-blue)"},
                                {"id": "doing", "value": "Doing", "color": "var(--affine-tag-yellow)"},
                                {"id": "done", "value": "Done", "color": "var(--affine-tag-green)"}
                            ]
                        }),
                    },
                    DatabaseColumnSpec {
                        id: "due".into(),
                        column_type: "date".into(),
                        name: "Due".into(),
                        data: json!({}),
                    },
                ],
                views: vec![
                    DatabaseViewSpec {
                        id: "v-kanban".into(),
                        name: "Kanban".into(),
                        mode: "kanban".into(),
                        raw: json!({
                            "id": "v-kanban",
                            "name": "Kanban",
                            "mode": "kanban",
                            "columns": [],
                            "groupBy": {"type": "groupBy", "columnId": "status", "name": "select", "hideEmpty": false},
                            "groupProperties": []
                        }),
                    },
                    DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({
                            "id": "v-table",
                            "name": "Table",
                            "mode": "table",
                            "columns": []
                        }),
                    },
                ],
                cells: BTreeMap::new(),
            }),
            Some("n1"),
            None,
            100,
        )
        .unwrap();
        page
    }

    fn db_data(page: &PageDocSession) -> DatabaseData {
        let snap = page.read_page_snapshot().unwrap();
        match &snap.block("db1").unwrap().content {
            BlockContent::Database(d) => d.clone(),
            _ => panic!("expected database"),
        }
    }

    fn dispatch(
        page: &mut PageDocSession,
        flow: &mut DatabaseFlowState,
        kind: Hit,
        now_ms: u64,
    ) -> bool {
        let data = db_data(page);
        let hit = DatabaseAuthoringHit {
            rect: FlowRect::new(0.0, 0.0, 10.0, 10.0),
            kind,
            scrolls_x: false,
        };
        let empty_titles = BTreeMap::new();
        handle_authoring_hit(
            page,
            flow,
            "db1",
            &data,
            &hit,
            &|_| 0,
            &empty_titles,
            now_ms,
        )
        .unwrap()
        .doc_mutated
    }

    #[test]
    fn group_settings_routing_date_options_visibility_and_reorder() {
        let mut page = seed_grouped_db();
        let mut flow = DatabaseFlowState::default();

        // 1. Grouped Kanban: ToolbarToggleGroupBy opens GroupSettings (not GroupBy).
        dispatch(&mut page, &mut flow, Hit::ToolbarToggleGroupBy, 200);
        assert_eq!(
            flow.state_for("db1").authoring.toolbar_panel,
            Some(ActiveToolbarPanel::GroupSettings)
        );

        // 2. GroupSettings -> OpenGroupSelect -> BackToGroupSettings round-trip.
        dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::OpenGroupSelect),
            210,
        );
        assert_eq!(
            flow.state_for("db1").authoring.toolbar_panel,
            Some(ActiveToolbarPanel::GroupBy)
        );
        assert!(flow.state_for("db1").authoring.group_by_from_settings_page);
        dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::BackToGroupSettings),
            220,
        );
        assert_eq!(
            flow.state_for("db1").authoring.toolbar_panel,
            Some(ActiveToolbarPanel::GroupSettings)
        );

        // 3. Hide empty groups, single group hide, bulk Hide All / Show All, and reorder.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            230,
        ));
        assert_eq!(
            db_data(&page).views[0]
                .group_by
                .as_ref()
                .unwrap()
                .hide_empty,
            Some(true)
        );

        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: "todo".into(),
                hidden: true,
            }),
            240,
        ));
        assert!(
            db_data(&page).views[0]
                .group_properties
                .iter()
                .find(|g| g.key == "todo")
                .unwrap()
                .hide
        );

        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: false }),
            250,
        ));
        assert!(
            db_data(&page).views[0]
                .group_properties
                .iter()
                .all(|g| !g.hide)
        );

        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ReorderGroup {
                group_key: "done".into(),
                to_index: 0,
            }),
            260,
        ));
        assert_eq!(db_data(&page).views[0].group_properties[0].key, "done");

        // 4. Ungrouped Table: ToolbarToggleGroupBy opens GroupBy directly.
        flow.set_active_view("db1", "v-table");
        flow.authoring_mut("db1").dismiss_popovers();
        dispatch(&mut page, &mut flow, Hit::ToolbarToggleGroupBy, 300);
        assert_eq!(
            flow.state_for("db1").authoring.toolbar_panel,
            Some(ActiveToolbarPanel::GroupBy)
        );

        // 5. Group Table by Date -> opens GroupSettings; test Date by / Week / Sort wire values.
        flow.authoring_mut("db1").toolbar_from_settings = true;
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("due".into()),
            },
            310,
        ));
        assert_eq!(
            flow.state_for("db1").authoring.toolbar_panel,
            Some(ActiveToolbarPanel::GroupSettings)
        );
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupDateMode {
                mode: "date-week-mon".into(),
            }),
            320,
        ));
        assert_eq!(
            db_data(&page).views[1].group_by.as_ref().unwrap().name,
            "date-week-mon"
        );
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: false }),
            330,
        ));
        assert_eq!(
            db_data(&page).views[1]
                .group_by
                .as_ref()
                .unwrap()
                .sort
                .as_deref(),
            Some("desc")
        );

        // 6. Table Remove Grouping clears group_by.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy { column_id: None },
            340,
        ));
        assert!(db_data(&page).views[1].group_by.is_none());
    }

    #[test]
    fn group_settings_clamps_to_short_360px_viewport_margin() {
        let viewport = FlowRect::new(0.0, 0.0, 800.0, 360.0);
        let anchor = FlowRect::new(500.0, 60.0, 28.0, 24.0);
        let margin = 16.0;
        let clamped_h = clamp_group_settings_height(PANEL_MAX_H, viewport.h, margin);
        let placed = crate::overlays::place_popover(
            anchor,
            (PANEL_W, clamped_h),
            viewport,
            crate::overlays::Placement::BelowStart,
            Direction::Ltr,
            4.0,
            margin,
        );
        assert!(
            placed.rect.y >= viewport.y + margin - 0.01,
            "top {:?} must respect margin",
            placed.rect
        );
        assert!(
            placed.rect.bottom() <= viewport.bottom() - margin + 0.01,
            "bottom {:?} must stay within 360px viewport margin",
            placed.rect
        );
    }

    #[test]
    fn linked_doc_richtext_groups_hide_bulk_reorder_and_reopen() {
        use blocksuite_playground_doc::schema::DatabaseCellSpec;
        use std::collections::BTreeMap;
        use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert, TypePath, TypeTarget};

        let mut page = PageDocSession::new("page-linked", 1).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Linked".into(),
            },
            None,
            None,
            10,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 10)
            .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "Linked".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "refcol".into(),
                        column_type: "rich-text".into(),
                        name: "Ref".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-t".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "id": "v-t",
                        "name": "Table",
                        "mode": "table",
                        "columns": [],
                        "groupBy": {
                            "type": "groupBy",
                            "columnId": "refcol",
                            "name": "text",
                            "hideEmpty": false
                        },
                        "groupProperties": []
                    }),
                }],
                cells: BTreeMap::new(),
            }),
            Some("n1"),
            None,
            20,
        )
        .unwrap();
        let insert_ref_row = |page: &mut PageDocSession, row_id: &str, doc_id: &str, ts: u64| {
            page.add_database_row_with_cells(
                "db1",
                row_id,
                row_id,
                vec![("refcol".into(), DatabaseCellSpec::RichText(String::new()))],
                ts,
            )
            .unwrap();
            let ref_any: Any = serde_json::from_value(json!({
                "type": "LinkedPage",
                "pageId": doc_id,
            }))
            .unwrap();
            let mut attrs = TextAttributes::new();
            attrs.insert("reference".into(), ref_any);
            let target = TypeTarget::Path(
                TypePath::root("blocks")
                    .key("db1")
                    .key("prop:cells")
                    .key(row_id)
                    .key("refcol")
                    .key("value"),
            );
            page.inner_mut()
                .text_apply_delta(
                    &target,
                    &[TextDeltaOp::Insert {
                        insert: TextInsert::Text(" ".into()),
                        format: Some(attrs),
                    }],
                )
                .unwrap();
        };
        insert_ref_row(&mut page, "r1", "doc-a", 30);
        insert_ref_row(&mut page, "r2", "doc-b", 40);

        let mut titles = BTreeMap::new();
        titles.insert("doc-a".to_string(), "Alpha Spec".to_string());
        titles.insert("doc-b".to_string(), "Beta Plan".to_string());

        let mut flow = DatabaseFlowState::default();
        let data = db_data(&page);
        let groups = resolve_setting_groups(&data.views[0], &data, 100, &|_| 0, &titles, "");
        let keys: Vec<String> = groups.iter().map(|g| g.key.clone()).collect();
        let alpha_key = groups
            .iter()
            .find(|g| g.label.text(crate::i18n::Locale::En) == "Alpha Spec")
            .unwrap()
            .key
            .clone();
        let beta_key = groups
            .iter()
            .find(|g| g.label.text(crate::i18n::Locale::En) == "Beta Plan")
            .unwrap()
            .key
            .clone();
        assert_ne!(alpha_key, beta_key);
        assert!(keys.contains(&alpha_key) && keys.contains(&beta_key));

        let hit = |kind| DatabaseAuthoringHit {
            rect: FlowRect::new(0.0, 0.0, 20.0, 20.0),
            kind,
            scrolls_x: false,
        };
        let dispatch_titles =
            |page: &mut PageDocSession, flow: &mut DatabaseFlowState, kind: Hit, now_ms: u64| {
                let d = db_data(page);
                crate::database::handle_authoring_hit(
                    page,
                    flow,
                    "db1",
                    &d,
                    &hit(kind),
                    &|_| 0,
                    &titles,
                    now_ms,
                )
                .unwrap()
                .doc_mutated
            };

        assert!(dispatch_titles(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: alpha_key.clone(),
                hidden: true,
            }),
            100,
        ));
        assert!(
            db_data(&page).views[0]
                .group_properties
                .iter()
                .find(|g| g.key == alpha_key)
                .unwrap()
                .hide
        );

        assert!(dispatch_titles(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: true }),
            110,
        ));
        assert!(
            db_data(&page).views[0]
                .group_properties
                .iter()
                .all(|g| g.hide)
        );
        assert!(dispatch_titles(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: false }),
            120,
        ));
        assert!(
            db_data(&page).views[0]
                .group_properties
                .iter()
                .all(|g| !g.hide)
        );

        assert!(dispatch_titles(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ReorderGroup {
                group_key: beta_key.clone(),
                to_index: 0,
            }),
            130,
        ));
        let reopened = db_data(&page);
        let reopened_groups =
            resolve_setting_groups(&reopened.views[0], &reopened, 200, &|_| 0, &titles, "");
        assert_eq!(reopened_groups[0].key, beta_key);
    }

    #[test]
    fn non_select_default_hide_empty_keeps_empty_groups_stably_sorted_and_bulk_hidden() {
        use blocksuite_playground_doc::schema::DatabaseCellSpec;
        use std::collections::BTreeMap;

        let mut page = PageDocSession::new("page-cb", 1).unwrap();
        page.add_block(
            "p1",
            BlockSpec::Page {
                title: "Checks".into(),
            },
            None,
            None,
            10,
        )
        .unwrap();
        page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 10)
            .unwrap();
        page.add_block(
            "db1",
            BlockSpec::Database(DatabaseSpec {
                title: "Checks".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Title".into(),
                        data: json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "done".into(),
                        column_type: "checkbox".into(),
                        name: "Done".into(),
                        data: json!({}),
                    },
                ],
                views: vec![DatabaseViewSpec {
                    id: "v-t".into(),
                    name: "Table".into(),
                    mode: "table".into(),
                    raw: json!({
                        "id": "v-t",
                        "name": "Table",
                        "mode": "table",
                        "columns": [],
                        "groupBy": {
                            "type": "groupBy",
                            "columnId": "done",
                            "name": "checkbox"
                        },
                        "groupProperties": []
                    }),
                }],
                cells: BTreeMap::new(),
            }),
            Some("n1"),
            None,
            20,
        )
        .unwrap();
        page.add_database_row_with_cells(
            "db1",
            "r1",
            "Row 1",
            vec![("done".into(), DatabaseCellSpec::Bool(false))],
            30,
        )
        .unwrap();

        let data = db_data(&page);
        let empty = BTreeMap::new();
        let groups = resolve_setting_groups(&data.views[0], &data, 100, &|_| 0, &empty, "");
        assert_eq!(groups.len(), 2, "empty group must remain in Groups list");
        assert_eq!(groups[0].key, "false");
        assert!(!groups[0].display_hidden);
        assert!(!groups[0].explicit_hidden);
        assert_eq!(groups[1].key, "true");
        assert!(groups[1].display_hidden);
        assert!(!groups[1].explicit_hidden);

        let mut flow = DatabaseFlowState::default();
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: true }),
            100,
        ));
        let updated = db_data(&page);
        assert!(
            updated.views[0]
                .group_properties
                .iter()
                .any(|g| g.key == "true" && g.hide)
        );
        assert!(
            updated.views[0]
                .group_properties
                .iter()
                .any(|g| g.key == "false" && g.hide)
        );
    }

    #[test]
    fn date_and_created_time_reject_manual_reorder_and_reselect_preserves_settings() {
        let mut page = seed_grouped_db();
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db1", "v-table");
        flow.authoring_mut("db1").toolbar_from_settings = true;

        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("due".into()),
            },
            100,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupDateMode {
                mode: "date-week-mon".into(),
            }),
            110,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: false }),
            120,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            130,
        ));
        let before_gb = db_data(&page).views[1].group_by.clone().unwrap();
        assert_eq!(before_gb.name, "date-week-mon");
        assert_eq!(before_gb.sort.as_deref(), Some("desc"));
        assert_eq!(before_gb.hide_empty, Some(false));

        // Date column ReorderGroup is a no-op with zero CRDT write.
        assert!(!dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ReorderGroup {
                group_key: "Ungroups".into(),
                to_index: 0,
            }),
            140,
        ));

        // Re-selecting the same column does NOT reset date mode / sort / hideEmpty.
        assert!(!dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("due".into()),
            },
            150,
        ));
        assert_eq!(
            db_data(&page).views[1].group_by.as_ref().unwrap(),
            &before_gb
        );

        // Switching to another column inherits sort & hideEmpty.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("status".into()),
            },
            160,
        ));
        let switched = db_data(&page).views[1].group_by.clone().unwrap();
        assert_eq!(switched.column_id, "status");
        assert_eq!(switched.sort.as_deref(), Some("desc"));
        assert_eq!(switched.hide_empty, Some(false));

        // Verify created-time is unified as a date group column.
        let ct_col = blocksuite_playground_doc::read::DatabaseColumn {
            id: "ct".into(),
            name: "Created".into(),
            column_type: "created-time".into(),
            data: serde_json::Value::Null,
        };
        assert!(is_date_group_column(&ct_col, &switched));
    }

    #[test]
    fn desc_inherited_non_date_groups_hide_and_reorder_preserve_order_and_undo() {
        let mut page = seed_grouped_db();
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db1", "v-table");
        flow.authoring_mut("db1").toolbar_from_settings = true;

        // Due desc + hideEmpty=false -> switch to Status (inherits desc + hideEmpty=false).
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("due".into()),
            },
            100,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: false }),
            110,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            120,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("status".into()),
            },
            130,
        ));

        let screen_keys = |p: &PageDocSession| -> Vec<String> {
            let d = db_data(p);
            resolve_setting_groups(&d.views[1], &d, 200, &|_| 0, &BTreeMap::new(), "")
                .into_iter()
                .map(|g| g.key)
                .collect()
        };
        // Unmaterialized groupProperties: desc screen order is [done, doing, todo, Ungroups].
        assert!(db_data(&page).views[1].group_properties.is_empty());
        assert_eq!(
            screen_keys(&page),
            vec!["done", "doing", "todo", "Ungroups"]
        );

        // 1. Hide All -> Show All on empty groupProperties must NOT flip screen order.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: true }),
            140,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: false }),
            150,
        ));
        assert_eq!(
            screen_keys(&page),
            vec!["done", "doing", "todo", "Ungroups"]
        );

        // 2. Single-group hide then unhide keeps exact order.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: "doing".into(),
                hidden: true,
            }),
            160,
        ));
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: "doing".into(),
                hidden: false,
            }),
            170,
        ));
        assert_eq!(
            screen_keys(&page),
            vec!["done", "doing", "todo", "Ungroups"]
        );

        // 3. Reorder first row `done` down 1 (to_index = 1) -> [doing, done, todo, Ungroups],
        //    and single-step Undo restores [done, doing, todo, Ungroups].
        let _ = page.stop_capturing();
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ReorderGroup {
                group_key: "done".into(),
                to_index: 1,
            }),
            180,
        ));
        let _ = page.stop_capturing();
        assert_eq!(
            screen_keys(&page),
            vec!["doing", "done", "todo", "Ungroups"]
        );
        page.undo().unwrap();
        assert_eq!(
            screen_keys(&page),
            vec!["done", "doing", "todo", "Ungroups"]
        );

        // 4. Also verify reorder starting from fresh unmaterialized groupProperties.
        let mut page2 = seed_grouped_db();
        let mut flow2 = DatabaseFlowState::default();
        flow2.set_active_view("db1", "v-table");
        dispatch(
            &mut page2,
            &mut flow2,
            Hit::ToolbarSetGroupBy {
                column_id: Some("due".into()),
            },
            100,
        );
        dispatch(
            &mut page2,
            &mut flow2,
            Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: false }),
            110,
        );
        dispatch(
            &mut page2,
            &mut flow2,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            120,
        );
        dispatch(
            &mut page2,
            &mut flow2,
            Hit::ToolbarSetGroupBy {
                column_id: Some("status".into()),
            },
            130,
        );
        assert!(db_data(&page2).views[1].group_properties.is_empty());
        assert!(dispatch(
            &mut page2,
            &mut flow2,
            Hit::View(DatabaseViewAction::ReorderGroup {
                group_key: "done".into(),
                to_index: 1,
            }),
            140,
        ));
        assert_eq!(
            screen_keys(&page2),
            vec!["doing", "done", "todo", "Ungroups"]
        );
    }

    #[test]
    fn clicking_closed_eye_on_auto_hidden_empty_group_does_not_permanently_hide() {
        use blocksuite_playground_doc::schema::DatabaseCellSpec;

        let mut page = seed_grouped_db();
        page.add_database_row_with_cells(
            "db1",
            "r-dated",
            "Dated Row",
            vec![("due".into(), DatabaseCellSpec::Integer(1_767_225_600_000))],
            110,
        )
        .unwrap();
        let mut flow = DatabaseFlowState::default();
        flow.set_active_view("db1", "v-table");
        // Group by Due -> hideEmpty defaults to true; "Ungroups" (No Due) is empty & auto-hidden.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::ToolbarSetGroupBy {
                column_id: Some("due".into()),
            },
            120,
        ));
        let d = db_data(&page);
        let groups = resolve_setting_groups(
            &d.views[1],
            &d,
            1_767_225_600_000,
            &|_| 0,
            &BTreeMap::new(),
            "",
        );
        let ungrouped = groups.iter().find(|g| g.key == "Ungroups").unwrap();
        assert!(ungrouped.display_hidden);
        assert!(!ungrouped.explicit_hidden);

        // Clicking closed eye on auto-hidden No Due sends hidden: !display_hidden (false) -> no-op.
        assert!(!dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: "Ungroups".into(),
                hidden: false,
            }),
            130,
        ));
        assert!(
            !db_data(&page).views[1]
                .group_properties
                .iter()
                .any(|gp| gp.key == "Ungroups" && gp.hide)
        );

        // Turning off Hide empty makes No Due immediately visible.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            140,
        ));
        let d2 = db_data(&page);
        let (_, visible, _) = crate::database::resolve_grouped_view_buckets(
            &d2.views[1],
            &d2,
            1_767_225_600_000,
            &|_| 0,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(visible.iter().any(|b| b.key == "Ungroups"));
    }

    #[test]
    fn dual_partition_reorder_clamps_within_partition_across_topologies_and_desc() {
        let screen_keys = |p: &PageDocSession, view_idx: usize| -> Vec<String> {
            let d = db_data(p);
            resolve_setting_groups(&d.views[view_idx], &d, 200, &|_| 0, &BTreeMap::new(), "")
                .into_iter()
                .map(|g| g.key)
                .collect()
        };

        // Table-driven partition boundary cases (visible [0..vis), hidden [vis..total)).
        struct Case {
            name: &'static str,
            hide_keys: &'static [&'static str],
            desc: bool,
            move_key: &'static str,
            to_index: usize,
            expect_mutated: bool,
            expect_order: &'static [&'static str],
        }
        let cases = [
            // Asc unpartitioned order is ["Ungroups", "todo", "doing", "done"].
            // 2 visible [Ungroups, doing] | 2 hidden [todo, done].
            Case {
                name: "2v2h_last_visible_down_clamps_no_jump_to_first",
                hide_keys: &["todo", "done"],
                desc: false,
                move_key: "doing",
                to_index: 2,
                expect_mutated: false,
                expect_order: &["Ungroups", "doing", "todo", "done"],
            },
            Case {
                name: "2v2h_first_hidden_up_clamps_no_cross_to_visible",
                hide_keys: &["todo", "done"],
                desc: false,
                move_key: "todo",
                to_index: 1,
                expect_mutated: false,
                expect_order: &["Ungroups", "doing", "todo", "done"],
            },
            Case {
                name: "2v2h_first_visible_drag_past_hidden_clamps_to_visible_end",
                hide_keys: &["todo", "done"],
                desc: false,
                move_key: "Ungroups",
                to_index: 3,
                expect_mutated: true,
                expect_order: &["doing", "Ungroups", "todo", "done"],
            },
            Case {
                name: "2v2h_last_hidden_drag_past_visible_clamps_to_hidden_start",
                hide_keys: &["todo", "done"],
                desc: false,
                move_key: "done",
                to_index: 0,
                expect_mutated: true,
                expect_order: &["Ungroups", "doing", "done", "todo"],
            },
            // 1 visible [doing] | 3 hidden [Ungroups, todo, done]
            Case {
                name: "1v3h_sole_visible_down_is_noop",
                hide_keys: &["Ungroups", "todo", "done"],
                desc: false,
                move_key: "doing",
                to_index: 1,
                expect_mutated: false,
                expect_order: &["doing", "Ungroups", "todo", "done"],
            },
            Case {
                name: "1v3h_first_hidden_up_is_noop",
                hide_keys: &["Ungroups", "todo", "done"],
                desc: false,
                move_key: "Ungroups",
                to_index: 0,
                expect_mutated: false,
                expect_order: &["doing", "Ungroups", "todo", "done"],
            },
            Case {
                name: "1v3h_hidden_reorder_within_hidden_partition",
                hide_keys: &["Ungroups", "todo", "done"],
                desc: false,
                move_key: "todo",
                to_index: 3,
                expect_mutated: true,
                expect_order: &["doing", "Ungroups", "done", "todo"],
            },
            // 3 visible [Ungroups, todo, doing] | 1 hidden [done]
            Case {
                name: "3v1h_sole_hidden_up_is_noop",
                hide_keys: &["done"],
                desc: false,
                move_key: "done",
                to_index: 2,
                expect_mutated: false,
                expect_order: &["Ungroups", "todo", "doing", "done"],
            },
            Case {
                name: "3v1h_last_visible_down_is_noop",
                hide_keys: &["done"],
                desc: false,
                move_key: "doing",
                to_index: 3,
                expect_mutated: false,
                expect_order: &["Ungroups", "todo", "doing", "done"],
            },
            // All hidden [Ungroups, todo, doing, done] -> full partition [0..3]
            Case {
                name: "0v4h_all_hidden_reorders_normally",
                hide_keys: &["Ungroups", "todo", "doing", "done"],
                desc: false,
                move_key: "todo",
                to_index: 2,
                expect_mutated: true,
                expect_order: &["Ungroups", "doing", "todo", "done"],
            },
            // Descending + 2v2h: unpartitioned desc is [done, doing, todo, Ungroups].
            // Hide done & todo -> visible [doing, Ungroups] | hidden [done, todo].
            Case {
                name: "desc_2v2h_last_visible_down_is_noop",
                hide_keys: &["done", "todo"],
                desc: true,
                move_key: "Ungroups",
                to_index: 2,
                expect_mutated: false,
                expect_order: &["doing", "Ungroups", "done", "todo"],
            },
            Case {
                name: "desc_2v2h_first_hidden_up_is_noop",
                hide_keys: &["done", "todo"],
                desc: true,
                move_key: "done",
                to_index: 1,
                expect_mutated: false,
                expect_order: &["doing", "Ungroups", "done", "todo"],
            },
            Case {
                name: "desc_2v2h_visible_swap_preserves_hidden_partition",
                hide_keys: &["done", "todo"],
                desc: true,
                move_key: "doing",
                to_index: 1,
                expect_mutated: true,
                expect_order: &["Ungroups", "doing", "done", "todo"],
            },
            Case {
                name: "desc_2v2h_hidden_swap_preserves_visible_partition",
                hide_keys: &["done", "todo"],
                desc: true,
                move_key: "done",
                to_index: 3,
                expect_mutated: true,
                expect_order: &["doing", "Ungroups", "todo", "done"],
            },
        ];

        for c in cases {
            let mut page = seed_grouped_db();
            let mut flow = DatabaseFlowState::default();
            let view_idx = if c.desc {
                flow.set_active_view("db1", "v-table");
                dispatch(
                    &mut page,
                    &mut flow,
                    Hit::ToolbarSetGroupBy {
                        column_id: Some("due".into()),
                    },
                    100,
                );
                dispatch(
                    &mut page,
                    &mut flow,
                    Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: false }),
                    110,
                );
                dispatch(
                    &mut page,
                    &mut flow,
                    Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
                    120,
                );
                dispatch(
                    &mut page,
                    &mut flow,
                    Hit::ToolbarSetGroupBy {
                        column_id: Some("status".into()),
                    },
                    130,
                );
                1
            } else {
                0
            };
            for (i, k) in c.hide_keys.iter().enumerate() {
                dispatch(
                    &mut page,
                    &mut flow,
                    Hit::View(DatabaseViewAction::SetGroupHidden {
                        group_key: (*k).into(),
                        hidden: true,
                    }),
                    200 + i as u64,
                );
            }
            let before = screen_keys(&page, view_idx);
            let _ = page.stop_capturing();
            let mutated = dispatch(
                &mut page,
                &mut flow,
                Hit::View(DatabaseViewAction::ReorderGroup {
                    group_key: c.move_key.into(),
                    to_index: c.to_index,
                }),
                300,
            );
            let _ = page.stop_capturing();
            assert_eq!(mutated, c.expect_mutated, "case {}", c.name);
            let expected: Vec<String> = c.expect_order.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(screen_keys(&page, view_idx), expected, "case {}", c.name);
            if c.expect_mutated {
                page.undo().unwrap();
                assert_eq!(screen_keys(&page, view_idx), before, "undo {}", c.name);
            }
        }
    }

    #[test]
    fn search_query_syncs_empty_groups_and_partition_in_group_settings() {
        use blocksuite_playground_doc::schema::DatabaseCellSpec;

        let mut page = seed_grouped_db();
        page.add_database_row_with_cells(
            "db1",
            "r1",
            "Alpha Spec",
            vec![("status".into(), DatabaseCellSpec::Text("todo".into()))],
            110,
        )
        .unwrap();
        page.add_database_row_with_cells(
            "db1",
            "r2",
            "Beta Plan",
            vec![("status".into(), DatabaseCellSpec::Text("doing".into()))],
            120,
        )
        .unwrap();
        let mut flow = DatabaseFlowState::default();
        // Turn on Hide empty groups on Kanban view.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            130,
        ));

        // Without search: todo & doing are non-empty (visible), done & Ungroups are empty (hidden).
        let d0 = db_data(&page);
        let g0 = resolve_setting_groups(&d0.views[0], &d0, 200, &|_| 0, &BTreeMap::new(), "");
        let vis0: Vec<&str> = g0
            .iter()
            .filter(|e| !e.display_hidden)
            .map(|e| e.key.as_str())
            .collect();
        assert_eq!(vis0, vec!["todo", "doing"]);

        // Search "Alpha": only todo matches -> doing becomes empty & display_hidden.
        flow.set_search_query("db1", "Alpha");
        let g1 = resolve_setting_groups(&d0.views[0], &d0, 200, &|_| 0, &BTreeMap::new(), "Alpha");
        let vis1: Vec<&str> = g1
            .iter()
            .filter(|e| !e.display_hidden)
            .map(|e| e.key.as_str())
            .collect();
        let hid1: Vec<&str> = g1
            .iter()
            .filter(|e| e.display_hidden)
            .map(|e| e.key.as_str())
            .collect();
        assert_eq!(vis1, vec!["todo"]);
        assert_eq!(hid1, vec!["Ungroups", "doing", "done"]);
        let doing = g1.iter().find(|e| e.key == "doing").unwrap();
        assert!(doing.display_hidden && !doing.explicit_hidden);

        // With only 1 visible group under search, moving todo down is clamped to no-op.
        assert!(!dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ReorderGroup {
                group_key: "todo".into(),
                to_index: 1,
            }),
            140,
        ));

        // Clicking closed eye on search-auto-hidden `doing` sends hidden: false -> no-op.
        assert!(!dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::SetGroupHidden {
                group_key: "doing".into(),
                hidden: false,
            }),
            150,
        ));
        assert!(
            !db_data(&page).views[0]
                .group_properties
                .iter()
                .any(|gp| gp.key == "doing" && gp.hide)
        );

        // Clearing search immediately restores `doing` to visible partition.
        flow.set_search_query("db1", "");
        let d2 = db_data(&page);
        let g2 = resolve_setting_groups(&d2.views[0], &d2, 200, &|_| 0, &BTreeMap::new(), "");
        let vis2: Vec<&str> = g2
            .iter()
            .filter(|e| !e.display_hidden)
            .map(|e| e.key.as_str())
            .collect();
        assert_eq!(vis2, vec!["todo", "doing"]);

        // With Hide empty OFF + search "Alpha", non-explicitly-hidden groups remain visible.
        assert!(dispatch(
            &mut page,
            &mut flow,
            Hit::View(DatabaseViewAction::ToggleGroupHideEmpty),
            160,
        ));
        let d3 = db_data(&page);
        let g3 = resolve_setting_groups(&d3.views[0], &d3, 200, &|_| 0, &BTreeMap::new(), "Alpha");
        assert!(g3.iter().all(|e| !e.display_hidden));
    }

    #[test]
    fn number_search_bulk_hide_preserves_out_of_scope_groups_and_undo() {
        use blocksuite_playground_doc::schema::DatabaseCellSpec;

        let seed_number_table = |group_properties: serde_json::Value| {
            let mut page = PageDocSession::new("page-num-search", 1).unwrap();
            page.add_block(
                "p1",
                BlockSpec::Page {
                    title: "Numbers".into(),
                },
                None,
                None,
                10,
            )
            .unwrap();
            page.add_block("n1", BlockSpec::Note { xywh: None }, Some("p1"), None, 10)
                .unwrap();
            page.add_block(
                "db1",
                BlockSpec::Database(DatabaseSpec {
                    title: "Metrics".into(),
                    columns: vec![
                        DatabaseColumnSpec {
                            id: "title".into(),
                            column_type: "title".into(),
                            name: "Title".into(),
                            data: json!({}),
                        },
                        DatabaseColumnSpec {
                            id: "score".into(),
                            column_type: "number".into(),
                            name: "Score".into(),
                            data: json!({}),
                        },
                    ],
                    views: vec![DatabaseViewSpec {
                        id: "v-table".into(),
                        name: "Table".into(),
                        mode: "table".into(),
                        raw: json!({
                            "id": "v-table",
                            "name": "Table",
                            "mode": "table",
                            "columns": [],
                            "groupBy": {
                                "type": "groupBy",
                                "columnId": "score",
                                "name": "number",
                                "hideEmpty": true
                            },
                            "groupProperties": group_properties
                        }),
                    }],
                    cells: BTreeMap::new(),
                }),
                Some("n1"),
                None,
                20,
            )
            .unwrap();
            page.add_database_row_with_cells(
                "db1",
                "r-alpha",
                "Alpha",
                vec![("score".into(), DatabaseCellSpec::Integer(12))],
                30,
            )
            .unwrap();
            page.add_database_row_with_cells(
                "db1",
                "r-beta",
                "Beta",
                vec![("score".into(), DatabaseCellSpec::Integer(27))],
                40,
            )
            .unwrap();
            page
        };

        // Case 1: Both visible; search "Alpha" -> panel only has ["g:1", "Ungroups"] (no "g:2").
        // Clicking Hide All must mark in-scope g:1 and Ungroups hidden, must NOT write g:2.hide = true,
        // and must preserve out-of-scope g:2's non-empty manuallyCardSort order; clearing search keeps
        // Beta visible, and single-step Undo restores prior state.
        let mut page1 = seed_number_table(json!([
            {
                "key": "g:2",
                "hide": false,
                "manuallyCardSort": ["r-beta", "r-gamma"]
            }
        ]));
        let mut flow1 = DatabaseFlowState::default();
        flow1.set_search_query("db1", "Alpha");
        let d1 = db_data(&page1);
        let panel1 =
            resolve_setting_groups(&d1.views[0], &d1, 200, &|_| 0, &BTreeMap::new(), "Alpha");
        let keys1: Vec<&str> = panel1.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys1, vec!["g:1", "Ungroups"]);
        assert!(panel1.iter().all(|e| !e.explicit_hidden));

        let _ = page1.stop_capturing();
        assert!(dispatch(
            &mut page1,
            &mut flow1,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: true }),
            200,
        ));
        let _ = page1.stop_capturing();

        // Clear search: in-scope g:1 and Ungroups are hidden; out-of-scope Beta (g:2) stays visible
        // with its manuallyCardSort order intact.
        flow1.set_search_query("db1", "");
        let after_hide = db_data(&page1);
        for key in ["g:1", "Ungroups"] {
            assert!(
                after_hide.views[0]
                    .group_properties
                    .iter()
                    .any(|gp| gp.key == key && gp.hide),
                "in-scope {key} must be marked hidden by Hide All under search"
            );
        }
        let g2_after_hide = after_hide.views[0]
            .group_properties
            .iter()
            .find(|gp| gp.key == "g:2")
            .expect("out-of-scope g:2 group property must be preserved");
        assert!(
            !g2_after_hide.hide,
            "out-of-scope g:2 must not be marked hidden by Hide All under search"
        );
        assert_eq!(
            g2_after_hide.manually_card_sort,
            vec!["r-beta".to_string(), "r-gamma".to_string()],
            "out-of-scope g:2 manuallyCardSort must remain intact after Hide All"
        );
        let (_, visible_after, _) = crate::database::resolve_grouped_view_buckets(
            &after_hide.views[0],
            &after_hide,
            200,
            &|_| 0,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(
            visible_after.iter().any(|b| b.key == "g:2"),
            "Beta (g:2) must remain visible after clearing search"
        );

        // Single-step Undo restores g:1 and Ungroups to unhidden while keeping g:2's sort order.
        page1.undo().unwrap();
        let after_undo = db_data(&page1);
        assert!(
            after_undo.views[0]
                .group_properties
                .iter()
                .all(|gp| !gp.hide)
        );
        assert_eq!(
            after_undo.views[0]
                .group_properties
                .iter()
                .find(|gp| gp.key == "g:2")
                .unwrap()
                .manually_card_sort,
            vec!["r-beta".to_string(), "r-gamma".to_string()]
        );

        // Case 2: Only g:2 is explicitly hidden beforehand (with custom card sort).
        // Searching "Alpha" keeps all in-scope panel groups unhidden -> bulk button is Hide All
        // (is_all_shown == true), and neither Hide All nor Show All alters g:2's hide or order.
        let mut page2 = seed_number_table(json!([
            {
                "key": "g:2",
                "hide": true,
                "manuallyCardSort": ["r-beta", "r-gamma"]
            }
        ]));
        let mut flow2 = DatabaseFlowState::default();
        flow2.set_search_query("db1", "Alpha");
        let d2 = db_data(&page2);
        let panel2 =
            resolve_setting_groups(&d2.views[0], &d2, 200, &|_| 0, &BTreeMap::new(), "Alpha");
        assert_eq!(
            panel2.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
            vec!["g:1", "Ungroups"]
        );
        // Bulk button predicate: is_all_shown == true -> shows "Hide All", NOT "Show All".
        assert!(panel2.iter().all(|e| !e.explicit_hidden));

        assert!(dispatch(
            &mut page2,
            &mut flow2,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: true }),
            210,
        ));
        let d2_hidden = db_data(&page2);
        for key in ["g:1", "Ungroups"] {
            assert!(
                d2_hidden.views[0]
                    .group_properties
                    .iter()
                    .any(|gp| gp.key == key && gp.hide),
                "in-scope {key} must be marked hidden by Hide All under search"
            );
        }
        let g2_hidden = d2_hidden.views[0]
            .group_properties
            .iter()
            .find(|gp| gp.key == "g:2")
            .unwrap();
        assert!(g2_hidden.hide);
        assert_eq!(
            g2_hidden.manually_card_sort,
            vec!["r-beta".to_string(), "r-gamma".to_string()],
            "out-of-scope g:2 manuallyCardSort must remain intact after Hide All"
        );
        assert!(dispatch(
            &mut page2,
            &mut flow2,
            Hit::View(DatabaseViewAction::SetAllGroupsHidden { hidden: false }),
            220,
        ));
        let d2_final = db_data(&page2);
        for key in ["g:1", "Ungroups"] {
            assert!(
                !d2_final.views[0]
                    .group_properties
                    .iter()
                    .any(|gp| gp.key == key && gp.hide),
                "in-scope {key} must be unhidden by Show All under search"
            );
        }
        let g2_final = d2_final.views[0]
            .group_properties
            .iter()
            .find(|gp| gp.key == "g:2")
            .unwrap();
        assert!(
            g2_final.hide,
            "Show All under search must NOT unhide out-of-scope g:2"
        );
        assert_eq!(
            g2_final.manually_card_sort,
            vec!["r-beta".to_string(), "r-gamma".to_string()],
            "out-of-scope g:2 manuallyCardSort must remain intact after Show All"
        );
        // Clearing search & reopening GroupSetting still shows g:2 explicitly hidden.
        flow2.set_search_query("db1", "");
        let reopened = resolve_setting_groups(
            &d2_final.views[0],
            &d2_final,
            230,
            &|_| 0,
            &BTreeMap::new(),
            "",
        );
        let g2_entry = reopened.iter().find(|e| e.key == "g:2").unwrap();
        assert!(g2_entry.explicit_hidden && g2_entry.display_hidden);
    }
}
