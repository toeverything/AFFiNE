//! Floating date-column submenus (`Date by`, `Start week on`, `Sort`) of the `Group` settings
//! panel (`0.27.5` `core/group-by/setting.ts`).

use std::collections::BTreeMap;

use blocksuite_playground_doc::read::{
    DatabaseColumn, DatabaseData, DatabaseGroupBy, DatabaseView, DatabaseViewMode,
};
use ui::Direction;
use ui_tokens::icons;

use crate::{
    block_flow::{FlowRect, InlineStyle},
    database::{
        DatabaseAuthoringHit, DatabaseAuthoringHitKind as Hit, DatabasePrim, DatabaseViewAction,
        GroupLabel, resolve_effective_group_by, resolve_panel_group_buckets,
    },
    i18n::{Key, Locale},
    theme::{FONT_SANS, IconPaint, TYPOGRAPHY},
};

use super::{
    DbRenderCtx,
    group_panel::{
        BOTTOM_PAD, DIVIDER_H, GroupSettingSubmenu, HEADER_H, PANEL_MAX_H, PANEL_W, ROW_H,
        SUBMENU_W,
    },
};

const MIN_PANEL_H: f32 = HEADER_H + ROW_H + BOTTOM_PAD;

/// Clamps `GroupSettings` panel height to fit inside `viewport_h` with `margin` on top and bottom.
pub(in crate::database) fn clamp_group_settings_height(
    measured_h: f32,
    viewport_h: f32,
    margin: f32,
) -> f32 {
    measured_h.min((viewport_h - 2.0 * margin).max(MIN_PANEL_H))
}

pub(crate) fn is_date_group_column(col: &DatabaseColumn, group_by: &DatabaseGroupBy) -> bool {
    matches!(col.column_type.as_str(), "date" | "created-time") || group_by.name.starts_with("date")
}

pub(crate) fn effective_hide_empty(group_by: &DatabaseGroupBy, col: &DatabaseColumn) -> bool {
    let default_hide_empty = !matches!(col.column_type.as_str(), "select" | "multi-select");
    group_by.hide_empty.unwrap_or(default_hide_empty)
}

pub(super) fn date_mode_label(mode: &str, locale: Locale) -> &'static str {
    match mode {
        "date-day" => Key::EditorDatabaseGroupSettingsDateDay.t(locale),
        "date-week-mon" | "date-week-sun" => Key::EditorDatabaseGroupSettingsDateWeek.t(locale),
        "date-month" => Key::EditorDatabaseGroupSettingsDateMonth.t(locale),
        "date-year" => Key::EditorDatabaseGroupSettingsDateYear.t(locale),
        _ => Key::EditorDatabaseGroupSettingsDateRelative.t(locale),
    }
}

pub(crate) struct SettingGroupEntry {
    pub key: String,
    pub label: GroupLabel,
    pub color: Option<String>,
    pub explicit_hidden: bool,
    pub display_hidden: bool,
}

/// Inclusive display-index bounds `(start, end)` of the visible (`!display_hidden`) or hidden
/// (`display_hidden`) partition containing `idx` in a partitioned [`resolve_setting_groups`] slice.
pub(crate) fn group_partition_bounds(entries: &[SettingGroupEntry], idx: usize) -> (usize, usize) {
    let visible_count = entries.iter().take_while(|e| !e.display_hidden).count();
    if idx < visible_count {
        (0, visible_count.saturating_sub(1))
    } else {
        (visible_count, entries.len().saturating_sub(1))
    }
}

/// Ordered group entries for the `Groups` section of `GroupSetting`.
/// When `hideEmpty` is active, empty groups (including those emptied by `search_query`) are stably
/// sorted after non-empty groups so they appear with hidden styling without polluting explicit
/// `gp.hide` flags.
pub(crate) fn resolve_setting_groups(
    view: &DatabaseView,
    data: &DatabaseData,
    now_ms: i64,
    offset_at_ms: &dyn Fn(i64) -> i32,
    page_titles: &BTreeMap<String, String>,
    search_query: &str,
) -> Vec<SettingGroupEntry> {
    let Some((group_by, panel_buckets)) =
        resolve_panel_group_buckets(view, data, now_ms, offset_at_ms, page_titles, search_query)
    else {
        return Vec::new();
    };
    let hide_empty = data
        .columns
        .iter()
        .find(|c| c.id == group_by.column_id)
        .is_some_and(|col| effective_hide_empty(&group_by, col));
    let mut entries: Vec<SettingGroupEntry> = panel_buckets
        .into_iter()
        .map(|bucket| {
            let explicit_hidden = view
                .group_properties
                .iter()
                .find(|gp| gp.key == bucket.key)
                .is_some_and(|gp| gp.hide);
            let display_hidden = explicit_hidden || (hide_empty && bucket.rows.is_empty());
            SettingGroupEntry {
                key: bucket.key,
                label: bucket.label,
                color: bucket.color,
                explicit_hidden,
                display_hidden,
            }
        })
        .collect();
    entries.sort_by_key(|e| e.display_hidden);
    entries
}

pub(super) fn content_height(data: &DatabaseData, view: &DatabaseView, group_count: usize) -> f32 {
    let Some(group_by) = resolve_effective_group_by(view, data) else {
        return HEADER_H + ROW_H + BOTTOM_PAD;
    };
    let is_date = data
        .columns
        .iter()
        .find(|c| c.id == group_by.column_id)
        .is_some_and(|col| is_date_group_column(col, &group_by));
    let mut h = HEADER_H + ROW_H;
    if is_date {
        h += DIVIDER_H + ROW_H;
        if group_by.name.starts_with("date-week") {
            h += DIVIDER_H + ROW_H;
        }
        h += DIVIDER_H + ROW_H;
    }
    h += DIVIDER_H + ROW_H;
    h += DIVIDER_H + ROW_H + group_count as f32 * ROW_H;
    if view.mode == DatabaseViewMode::Table {
        h += DIVIDER_H + ROW_H;
    }
    h + BOTTOM_PAD
}

pub(super) fn measure_group_settings_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
) -> (f32, f32) {
    let groups = resolve_setting_groups(
        view,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
        &ctx.ui_state.search_query,
    );
    let h = content_height(ctx.data, view, groups.len()).min(PANEL_MAX_H);
    (PANEL_W, h)
}

pub(in crate::database) fn group_settings_scroll_limit_with_ctx(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    panel_height: f32,
) -> f32 {
    let groups = resolve_setting_groups(
        view,
        ctx.data,
        ctx.now_ms,
        ctx.offset_at_ms,
        ctx.page_titles,
        &ctx.ui_state.search_query,
    );
    (content_height(ctx.data, view, groups.len()) - panel_height).max(0.0)
}

pub(super) fn group_settings_scroll_limit(
    data: &DatabaseData,
    view: &DatabaseView,
    clock_ms: i64,
    search_query: &str,
    panel_height: f32,
) -> f32 {
    let empty_titles = BTreeMap::new();
    let groups = resolve_setting_groups(view, data, clock_ms, &|_| 0, &empty_titles, search_query);
    (content_height(data, view, groups.len()) - panel_height).max(0.0)
}

pub(super) fn measure_group_submenu_size(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
) -> Option<(f32, f32)> {
    let sub = ctx.ui_state.authoring.group_submenu?;
    let group_by = resolve_effective_group_by(view, ctx.data)?;
    let col = ctx
        .data
        .columns
        .iter()
        .find(|c| c.id == group_by.column_id)?;
    if !is_date_group_column(col, &group_by) {
        return None;
    }
    let rows = match sub {
        GroupSettingSubmenu::DateBy => 5,
        GroupSettingSubmenu::StartWeekOn => {
            if !group_by.name.starts_with("date-week") {
                return None;
            }
            2
        }
        GroupSettingSubmenu::Sort => 2,
    };
    Some((SUBMENU_W, 12.0 + rows as f32 * ROW_H))
}

pub(super) fn render_group_submenu_at(
    ctx: &DbRenderCtx<'_>,
    view: &DatabaseView,
    rect: FlowRect,
    prims: &mut Vec<DatabasePrim>,
    hits: &mut Vec<DatabaseAuthoringHit>,
) {
    let Some(sub) = ctx.ui_state.authoring.group_submenu else {
        return;
    };
    let Some(group_by) = resolve_effective_group_by(view, ctx.data) else {
        return;
    };
    prims.push(DatabasePrim::Quad {
        rect,
        fill: Some(ctx.palette.panel),
        border: Some(ctx.palette.border),
        radius: 8.0,
        dashed: false,
    });
    let rtl = ctx.direction == Direction::Rtl;
    let items: Vec<(&'static str, bool, Hit)> = match sub {
        GroupSettingSubmenu::DateBy => {
            let week_key = if group_by.name == "date-week-mon" {
                "date-week-mon"
            } else {
                "date-week-sun"
            };
            [
                (
                    Key::EditorDatabaseGroupSettingsDateRelative,
                    "date-relative",
                ),
                (Key::EditorDatabaseGroupSettingsDateDay, "date-day"),
                (Key::EditorDatabaseGroupSettingsDateWeek, week_key),
                (Key::EditorDatabaseGroupSettingsDateMonth, "date-month"),
                (Key::EditorDatabaseGroupSettingsDateYear, "date-year"),
            ]
            .into_iter()
            .map(|(k, mode)| {
                let selected = if mode.starts_with("date-week") {
                    group_by.name.starts_with("date-week")
                } else {
                    group_by.name == mode
                };
                (
                    k.t(ctx.locale),
                    selected,
                    Hit::View(DatabaseViewAction::SetGroupDateMode {
                        mode: mode.to_string(),
                    }),
                )
            })
            .collect()
        }
        GroupSettingSubmenu::StartWeekOn => [
            (Key::EditorDatabaseGroupSettingsMonday, "date-week-mon"),
            (Key::EditorDatabaseGroupSettingsSunday, "date-week-sun"),
        ]
        .into_iter()
        .map(|(k, mode)| {
            (
                k.t(ctx.locale),
                group_by.name == mode,
                Hit::View(DatabaseViewAction::SetGroupDateMode {
                    mode: mode.to_string(),
                }),
            )
        })
        .collect(),
        GroupSettingSubmenu::Sort => {
            let asc = group_by.sort.as_deref() != Some("desc");
            vec![
                (
                    Key::EditorDatabaseGroupSettingsOldestFirst.t(ctx.locale),
                    asc,
                    Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: true }),
                ),
                (
                    Key::EditorDatabaseGroupSettingsNewestFirst.t(ctx.locale),
                    !asc,
                    Hit::View(DatabaseViewAction::SetGroupDateSort { ascending: false }),
                ),
            ]
        }
    };
    for (idx, (label, selected, kind)) in items.into_iter().enumerate() {
        let r = FlowRect::new(
            rect.x + 6.0,
            rect.y + 6.0 + idx as f32 * ROW_H,
            rect.w - 12.0,
            ROW_H,
        );
        let (bg, _, ink) = ctx.menu_item_colors(r, false);
        if let Some(fill) = bg {
            prims.push(DatabasePrim::Quad {
                rect: r,
                fill: Some(fill),
                border: None,
                radius: 4.0,
                dashed: false,
            });
        }
        let text_color = if selected { ctx.palette.brand } else { ink };
        let style = InlineStyle::new(FONT_SANS, TYPOGRAPHY.font_xs_px + 1.0, 400.0, text_color);
        let (_, lay) = ctx.truncate_text(label, style, (r.w - 26.0).max(1.0), ROW_H);
        prims.push(DatabasePrim::Text {
            x: if rtl { r.x + 22.0 } else { r.x + 6.0 },
            y: r.y,
            layout: lay,
            clip: Some(r),
        });
        if selected {
            let cx = if rtl { r.x + 4.0 } else { r.right() - 20.0 };
            prims.push(DatabasePrim::Icon {
                rect: FlowRect::new(cx, r.y + 6.0, 16.0, 16.0),
                icon: IconPaint::from_def(&icons::DONE),
                color: ctx.palette.brand,
            });
        }
        hits.push(DatabaseAuthoringHit {
            rect: r,
            kind,
            scrolls_x: false,
        });
    }
}
