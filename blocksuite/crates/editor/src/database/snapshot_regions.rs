use crate::{
    block_flow::{FlowRect, civil_from_days},
    i18n::{self, Key},
};
use std::{
    cell::{Cell, Ref, RefCell},
    collections::HashMap,
};

use blocksuite_playground_doc::read::{DatabaseRow, DatabaseViewMode};
use ui::harness::SnapshotStorage;

use super::{
    DatabaseAccessibility, DatabaseAuthoringHit, DatabaseAuthoringHitKind, DatabaseHitKind,
    DatabaseHitTarget, DatabaseTableCell, DatabaseViewAction,
    accessibility::TableAccessibility,
    days_from_civil, desktop_view_tools_hover_only, local_day_index,
    render_kanban::{KanbanLaneLayout, LANE_GAP, LANE_HEADER_HEIGHT, LANE_WIDTH},
    render_types::DbRenderCtx,
    resolve_rich_text_display, view_tabs,
};

thread_local! {
    static CAPTURE: Cell<bool> = const { Cell::new(false) };
}

pub fn database_snapshots_enabled() -> bool {
    !SnapshotStorage::<()>::default().is_empty() && CAPTURE.get()
}

/// Collect database regions for the entire lifetime of a new screenshot session.
///
/// Wrap window creation and every step in the same scope. An existing layout
/// may reuse bodies built before capture began. Reopening capture after a layout
/// outside the scope can reuse stale regions. Rebuild both the layout and its
/// cached block bodies before capturing in an existing window.
pub fn with_database_snapshots<T>(run: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.set(self.0);
        }
    }
    let _restore: SnapshotStorage<_> = std::array::from_fn(|_| Restore(CAPTURE.replace(true)));
    run()
}

pub(super) struct ViewGeometry<'a> {
    pub hits: &'a [DatabaseHitTarget],
    pub authoring_hits: &'a [DatabaseAuthoringHit],
    pub overflow_count: usize,
    pub content_top: f32,
    pub calendar_month: (i32, u32),
    pub kanban: Option<&'a KanbanLaneLayout>,
}

/// One region from the current database render, in block-local coordinates.
#[derive(Debug)]
pub struct DatabaseSnapshotRegion {
    pub suffix: String,
    pub text: String,
    pub rect: FlowRect,
    pub scrolls_x: bool,
}

/// Keep model keys distinct without letting dots add levels to a snapshot ID.
pub fn snapshot_id_component(key: &str) -> String {
    key.replace('%', "%25").replace('.', "%2E")
}

#[derive(Debug, Default)]
pub(crate) struct SnapshotCache(SnapshotStorage<RefCell<HashMap<String, DatabaseSnapshotLayout>>>);

impl SnapshotCache {
    pub(crate) fn store(&self, block: &str, snapshot: SnapshotLayout) {
        if let Some(cache) = self.0.first()
            && let Some(layout) = snapshot.0.into_iter().flatten().next()
        {
            cache.borrow_mut().insert(block.into(), layout);
        }
    }

    pub(crate) fn retain(&self, mut keep: impl FnMut(&str) -> bool) {
        if let Some(cache) = self.0.first() {
            cache.borrow_mut().retain(|id, _| keep(id));
        }
    }

    pub(super) fn get(&self, block: &str) -> Option<Ref<'_, DatabaseSnapshotLayout>> {
        Ref::filter_map(self.0.first()?.borrow(), |snapshots| snapshots.get(block)).ok()
    }
}

#[derive(Debug, Default)]
pub(crate) struct SnapshotLayout(SnapshotStorage<Option<DatabaseSnapshotLayout>>);

impl SnapshotLayout {
    pub(super) fn new() -> Self {
        Self(std::array::from_fn(|_| {
            database_snapshots_enabled().then(DatabaseSnapshotLayout::default)
        }))
    }

    pub(super) fn table_geometry(&mut self) -> Option<&mut TableAccessibility> {
        self.0.first_mut()?.as_mut().map(|layout| &mut layout.table)
    }

    pub(super) fn seal_table(
        &mut self,
        accessibility: Option<&TableAccessibility>,
        primitive_offset: usize,
    ) {
        if let Some(table) = self.table_geometry() {
            if let Some(source) = accessibility {
                table.clone_from(source);
            }
            table.primitive_offset = primitive_offset;
        }
    }

    pub(super) fn collect(&mut self, ctx: &DbRenderCtx<'_>, geometry: ViewGeometry<'_>) {
        if let Some(layout) = self.0.first_mut().and_then(Option::as_mut) {
            layout.collect(ctx, &geometry);
        }
    }

    #[cfg(test)]
    pub(super) fn regions(&self) -> Option<&[DatabaseSnapshotRegion]> {
        self.0
            .first()
            .and_then(Option::as_ref)
            .map(DatabaseSnapshotLayout::regions)
    }
}

#[derive(Debug, Default)]
pub struct DatabaseSnapshotLayout {
    table: TableAccessibility,
    regions: Vec<DatabaseSnapshotRegion>,
}

impl DatabaseSnapshotLayout {
    fn collect(&mut self, ctx: &DbRenderCtx<'_>, geometry: &ViewGeometry<'_>) {
        self.collect_chrome(ctx, geometry);
        match ctx.view.mode {
            DatabaseViewMode::Kanban => {
                if let Some(lanes) = geometry.kanban {
                    self.collect_kanban(ctx, geometry, lanes);
                }
            }
            DatabaseViewMode::Calendar => self.collect_calendar_entries(ctx, geometry),
            _ => {}
        }
    }

    pub fn regions(&self) -> &[DatabaseSnapshotRegion] {
        &self.regions
    }

    pub fn visit_table_cells(&self, viewport: FlowRect, visit: impl FnMut(DatabaseTableCell<'_>)) {
        self.table.visit_table_cells(viewport, visit);
    }

    fn collect_chrome(&mut self, ctx: &DbRenderCtx<'_>, geometry: &ViewGeometry<'_>) {
        let regions = &mut self.regions;
        let calendar = ctx.view.mode == DatabaseViewMode::Calendar;
        let locale = ctx.locale;
        let first_tab = regions.len();
        for hit in geometry.hits {
            let (suffix, text) = match &hit.kind {
                DatabaseHitKind::SwitchView { view_id } => {
                    let Some(view) = std::iter::once(ctx.view)
                        .chain(&ctx.data.views)
                        .find(|view| view.id == *view_id)
                    else {
                        continue;
                    };
                    (
                        format!("views.tab.{}", snapshot_id_component(view_id)),
                        view_tabs::tab_label_for(view, locale).into(),
                    )
                }
                DatabaseHitKind::ToggleMoreViews => (
                    "views.more".into(),
                    i18n::editor_database_view_tabs_more(locale, &geometry.overflow_count),
                ),
                DatabaseHitKind::CalendarPrevMonth => (
                    "calendar.previous_month".into(),
                    Key::EditorCommonPrevious.t(locale).into(),
                ),
                DatabaseHitKind::CalendarToday => (
                    "calendar.today".into(),
                    Key::EditorDatabaseCalendarToday.t(locale).into(),
                ),
                DatabaseHitKind::CalendarNextMonth => (
                    "calendar.next_month".into(),
                    Key::EditorCommonNext.t(locale).into(),
                ),
                DatabaseHitKind::CalendarSelectDay { day_index } => (
                    format!("calendar.day.{}", calendar_date_id(*day_index)),
                    civil_from_days(*day_index).2.to_string(),
                ),
                DatabaseHitKind::CalendarNewRow { day_index, .. } => (
                    format!("calendar.day.{}.new_record", calendar_date_id(*day_index)),
                    DatabaseAccessibility::new_record_name(&hit.kind, locale).into(),
                ),
                DatabaseHitKind::CalendarEmptyHint => (
                    "calendar.empty_hint".into(),
                    Key::EditorDatabaseCalendarEmptyTitle.t(locale).into(),
                ),
                DatabaseHitKind::CalendarEmptyHintNewRow { .. } => (
                    "calendar.empty_hint.new_record".into(),
                    DatabaseAccessibility::new_record_name(&hit.kind, locale).into(),
                ),
                DatabaseHitKind::CalendarEmptyHintDismiss { .. } => (
                    "calendar.empty_hint.dismiss".into(),
                    Key::EditorDatabaseCalendarDismiss.t(locale).into(),
                ),
                DatabaseHitKind::AddRow => (
                    "new_record".into(),
                    DatabaseAccessibility::new_record_name(&hit.kind, locale).into(),
                ),
                _ => continue,
            };
            regions.push(DatabaseSnapshotRegion {
                suffix,
                text,
                rect: hit.rect,
                scrolls_x: hit.scrolls_x || (calendar && hit.rect.y >= geometry.content_top),
            });
        }
        let mut bar: Option<(FlowRect, String)> = None;
        for tab in regions[first_tab..]
            .iter()
            .filter(|region| region.suffix.starts_with("views."))
        {
            if let Some((bounds, title)) = &mut bar {
                let x = bounds.x.min(tab.rect.x);
                let y = bounds.y.min(tab.rect.y);
                *bounds = FlowRect::new(
                    x,
                    y,
                    bounds.right().max(tab.rect.right()) - x,
                    bounds.bottom().max(tab.rect.bottom()) - y,
                );
                title.push_str(" | ");
                title.push_str(&tab.text);
            } else {
                bar = Some((tab.rect, tab.text.clone()));
            }
        }
        if let Some((rect, text)) = bar {
            regions.push(DatabaseSnapshotRegion {
                suffix: "views".into(),
                text,
                rect,
                scrolls_x: false,
            });
        }
        let tools_need_hover = !ctx.form_factor.is_touch_form_factor()
            && desktop_view_tools_hover_only(&ctx.view.mode, Some(ctx.ui_state));
        for hit in geometry.authoring_hits {
            use DatabaseAuthoringHitKind as Hit;
            let (id, label) = if let Some((_, suffix, label)) = hit.kind.view_tool_icon() {
                if tools_need_hover {
                    continue;
                }
                (suffix.into(), label)
            } else {
                match &hit.kind {
                    Hit::AddView => ("views.add".into(), Key::EditorDatabaseNewView),
                    Hit::View(DatabaseViewAction::OpenDatabaseMenu) => {
                        ("ops".into(), Key::EditorCommonMore)
                    }
                    Hit::View(DatabaseViewAction::OpenAddGroup) => {
                        ("kanban.add_group".into(), Key::EditorDatabaseKanbanAddGroup)
                    }
                    Hit::View(DatabaseViewAction::OpenCalendarSetup) => (
                        "calendar.setup".into(),
                        Key::EditorDatabaseCalendarSelectOrCreateDateProperty,
                    ),
                    Hit::CalendarAddRowOnDay { day_index } => (
                        format!("calendar.day.{}.new_record", calendar_date_id(*day_index)),
                        Key::EditorDatabaseCalendarNewRow,
                    ),
                    _ => continue,
                }
            };
            regions.push(DatabaseSnapshotRegion {
                suffix: id,
                text: label.t(locale).trim_start_matches("+ ").into(),
                rect: hit.rect,
                scrolls_x: hit.scrolls_x || (calendar && hit.rect.y >= geometry.content_top),
            });
        }
    }

    fn collect_kanban(
        &mut self,
        ctx: &DbRenderCtx<'_>,
        geometry: &ViewGeometry<'_>,
        lanes: &KanbanLaneLayout,
    ) {
        let mut x = lanes.first_x;
        if ctx.direction.is_rtl() {
            x += lanes.add_group_w;
        }
        for &index in &lanes.order {
            let bucket = &lanes.buckets[index];
            let suffix = format!("kanban.group.{}", snapshot_id_component(&bucket.key));
            self.regions.push(DatabaseSnapshotRegion {
                suffix: suffix.clone(),
                text: bucket.label.text(ctx.locale).into(),
                rect: FlowRect::new(x, geometry.content_top, LANE_WIDTH, LANE_HEADER_HEIGHT),
                scrolls_x: true,
            });
            let in_lane = |rect: FlowRect| rect.x >= x && rect.x < x + LANE_WIDTH;
            let editable = geometry.authoring_hits.iter().filter_map(|hit| {
                let DatabaseAuthoringHitKind::KanbanCardDragRegion {
                    row_id,
                    origin_bucket_key,
                    ..
                } = &hit.kind
                else {
                    return None;
                };
                (origin_bucket_key == &bucket.key).then_some((row_id, hit.rect))
            });
            let readonly = geometry.hits.iter().filter_map(|hit| {
                let DatabaseHitKind::OpenRecord { row_id } = &hit.kind else {
                    return None;
                };
                in_lane(hit.rect).then_some((row_id, hit.rect))
            });
            for (id, rect) in editable.chain(readonly) {
                if let Some(row) = bucket.rows.iter().find(|row| &row.row_id == id) {
                    self.regions.push(DatabaseSnapshotRegion {
                        suffix: format!("{suffix}.card.{}", snapshot_id_component(id)),
                        text: row_title(ctx, row),
                        rect,
                        scrolls_x: true,
                    });
                }
            }
            let show_footer = ctx.form_factor.is_touch_form_factor()
                || ctx
                    .ui_state
                    .authoring
                    .kanban_drag
                    .as_ref()
                    .is_some_and(|drag| drag.target_bucket_key == bucket.key);
            if show_footer
                && let Some(hit) = geometry.authoring_hits.iter().find(|hit| {
                    hit.rect.y >= geometry.content_top + LANE_HEADER_HEIGHT
                        && in_lane(hit.rect)
                        && matches!(
                            hit.kind,
                            DatabaseAuthoringHitKind::KanbanAddRowInGroup { .. }
                        )
                })
            {
                self.regions.push(DatabaseSnapshotRegion {
                    suffix: format!("{suffix}.new_record"),
                    text: Key::EditorCommonAdd.t(ctx.locale).into(),
                    rect: hit.rect,
                    scrolls_x: true,
                });
            }
            x += LANE_WIDTH + LANE_GAP;
        }
    }

    fn collect_calendar_entries(&mut self, ctx: &DbRenderCtx<'_>, geometry: &ViewGeometry<'_>) {
        let phone = ctx.form_factor == crate::block_flow::FormFactor::Phone;
        let (year, month) = geometry.calendar_month;
        let today = local_day_index(ctx.now_ms, ctx.offset_at_ms);
        let (today_year, today_month, _) = civil_from_days(today);
        let selected_day = ctx.ui_state.calendar_selected_day.unwrap_or_else(|| {
            if (today_year, today_month) == (i64::from(year), month) {
                today
            } else {
                days_from_civil(year, month, 1)
            }
        });
        let editable = geometry.authoring_hits.iter().filter_map(|hit| {
            let DatabaseAuthoringHitKind::CalendarDragEventStart { row_id, day_index } = &hit.kind
            else {
                return None;
            };
            Some((row_id, *day_index, hit.rect))
        });
        let records = geometry.hits.iter().filter_map(|hit| {
            let DatabaseHitKind::OpenRecord { row_id } = &hit.kind else {
                return None;
            };
            let day = if phone {
                selected_day
            } else {
                let x = if ctx.direction.is_rtl() {
                    hit.rect.right() - 0.5
                } else {
                    hit.rect.x + 0.5
                };
                let y = hit.rect.y + hit.rect.h * 0.5;
                geometry.hits.iter().find_map(|day| match day.kind {
                    DatabaseHitKind::CalendarSelectDay { day_index } if day.rect.contains(x, y) => {
                        Some(day_index)
                    }
                    _ => None,
                })?
            };
            Some((row_id, day, hit.rect))
        });
        let rows: HashMap<_, _> = ctx
            .rows
            .iter()
            .map(|row| (row.row_id.as_str(), row))
            .collect();
        let area = if phone { "agenda" } else { "day" };
        for (id, day, rect) in editable.chain(records) {
            if let Some(row) = rows.get(id.as_str()) {
                self.regions.push(DatabaseSnapshotRegion {
                    suffix: format!(
                        "calendar.{area}.{}.event.{}",
                        calendar_date_id(day),
                        snapshot_id_component(id)
                    ),
                    text: row_title(ctx, row),
                    rect,
                    scrolls_x: true,
                });
            }
        }
    }
}

/// The `YYYY-MM-DD` segment of the snapshot IDs of a calendar day.
pub fn calendar_date_id(day: i64) -> String {
    let (year, month, date) = civil_from_days(day);
    format!("{year:04}-{month:02}-{date:02}")
}

fn row_title(ctx: &DbRenderCtx<'_>, row: &DatabaseRow) -> String {
    let title = resolve_rich_text_display(&row.title, ctx.page_titles, ctx.locale);
    if title.trim().is_empty() {
        Key::EditorCommonUntitled.t(ctx.locale).into()
    } else {
        title
    }
}
