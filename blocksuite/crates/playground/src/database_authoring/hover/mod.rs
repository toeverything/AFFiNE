//! Paint-only hover resolution and cursor mapping for `affine:database` (`Table`, `Kanban`,
//! `Calendar`, and open database popovers).
//!
//! Hover state lives solely on [`PlaygroundView`] and never mutates `DatabaseUiState`,
//! `DatabaseFlowState::revision`, or `env_rev`, so pointer motion causes zero block relayouts.

use blocksuite_editor::{block_flow::FlowRect, database::ROW_SELECT_GUTTER_W};
use blocksuite_playground_doc::schema::DatabaseCellSpec;
use ui::{Context, CursorStyle, Window};

use crate::{PlaygroundMode, PlaygroundView};

use super::dnd_table::{collect_table_row_rects, table_gutter_x};

mod resolve;

/// Hovered sub-control on a Table row. `S` is the string type: owned in the stored state,
/// borrowed from the hit caches while the pointer resolves.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowOpHover<S = String> {
    Grip,
    Peek,
    Menu,
    LinkEdit { column_id: S, cell_rect: FlowRect },
}

impl<S> RowOpHover<S> {
    fn map<'a, T>(&'a self, s: impl Fn(&'a S) -> T) -> RowOpHover<T> {
        match self {
            Self::Grip => RowOpHover::Grip,
            Self::Peek => RowOpHover::Peek,
            Self::Menu => RowOpHover::Menu,
            Self::LinkEdit {
                column_id,
                cell_rect,
            } => RowOpHover::LinkEdit {
                column_id: s(column_id),
                cell_rect: *cell_rect,
            },
        }
    }
}

/// Hovered sub-control on a Kanban lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KanbanLaneOpHover {
    AddStart,
    Menu,
    FooterAdd,
}

/// Hovered sub-control on a Kanban card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardOpHover {
    Peek,
    Menu,
}

/// Resolved paint-only hover target for one `affine:database` block or open database popover.
/// `S` and `C` are the string and cell value types: owned in the stored state, borrowed from the
/// hit caches while the pointer resolves ([`HoverTargetRef`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DatabaseHoverTargetKind<S = String, C = DatabaseCellSpec> {
    /// Pointer is over an item inside an open database popover (blocks underlying hover).
    PopoverItem {
        index: usize,
        rect: FlowRect,
    },
    /// Pointer is inside an open database popover's background (blocks underlying hover).
    PopoverBackground,
    TableHeader {
        column_id: S,
        rect: FlowRect,
    },
    TableResizeHandle {
        column_id: S,
        rect: FlowRect,
    },
    TableRow {
        row_id: S,
        row_rect: FlowRect,
        title_rect: Option<FlowRect>,
        link_cell: Option<(S, FlowRect)>,
        op_hover: Option<RowOpHover<S>>,
    },
    TableGroup {
        bucket_key: S,
        group_rect: FlowRect,
        op_hover: Option<KanbanLaneOpHover>,
    },
    KanbanLane {
        column_id: S,
        bucket_key: S,
        lane_rect: FlowRect,
        footer_rect: Option<FlowRect>,
        seed_value: Option<C>,
        op_hover: Option<KanbanLaneOpHover>,
    },
    KanbanCard {
        row_id: S,
        column_id: S,
        bucket_key: S,
        card_rect: FlowRect,
        lane_rect: FlowRect,
        footer_rect: Option<FlowRect>,
        seed_value: Option<C>,
        op_hover: Option<CardOpHover>,
    },
    CalendarDay {
        day_index: i64,
        day_rect: FlowRect,
        is_today: bool,
        new_row_hovered: bool,
    },
    CalendarEvent {
        row_id: S,
        day_index: i64,
        event_rect: FlowRect,
        start_handle: bool,
        end_handle: bool,
        resize_edge: Option<bool>,
    },
    ControlRect {
        rect: FlowRect,
        scrolls_x: bool,
        radius: f32,
        /// Group key when the hovered control is a Table footer `OpenCalcMenu` cell.
        calc_group: Option<S>,
    },
}

/// Hover target that borrows its strings and cell values from the hit caches.
pub(crate) type HoverTargetRef<'a> = DatabaseHoverTargetKind<&'a str, &'a DatabaseCellSpec>;

impl<S, C> DatabaseHoverTargetKind<S, C> {
    fn map<'a, T, D>(
        &'a self,
        s: impl Fn(&'a S) -> T,
        c: impl Fn(&'a C) -> D,
    ) -> DatabaseHoverTargetKind<T, D> {
        use DatabaseHoverTargetKind as K;
        match self {
            Self::PopoverItem { index, rect } => K::PopoverItem {
                index: *index,
                rect: *rect,
            },
            Self::PopoverBackground => K::PopoverBackground,
            Self::TableHeader { column_id, rect } => K::TableHeader {
                column_id: s(column_id),
                rect: *rect,
            },
            Self::TableResizeHandle { column_id, rect } => K::TableResizeHandle {
                column_id: s(column_id),
                rect: *rect,
            },
            Self::TableRow {
                row_id,
                row_rect,
                title_rect,
                link_cell,
                op_hover,
            } => K::TableRow {
                row_id: s(row_id),
                row_rect: *row_rect,
                title_rect: *title_rect,
                link_cell: link_cell.as_ref().map(|(id, r)| (s(id), *r)),
                op_hover: op_hover.as_ref().map(|o| o.map(&s)),
            },
            Self::TableGroup {
                bucket_key,
                group_rect,
                op_hover,
            } => K::TableGroup {
                bucket_key: s(bucket_key),
                group_rect: *group_rect,
                op_hover: *op_hover,
            },
            Self::KanbanLane {
                column_id,
                bucket_key,
                lane_rect,
                footer_rect,
                seed_value,
                op_hover,
            } => K::KanbanLane {
                column_id: s(column_id),
                bucket_key: s(bucket_key),
                lane_rect: *lane_rect,
                footer_rect: *footer_rect,
                seed_value: seed_value.as_ref().map(c),
                op_hover: *op_hover,
            },
            Self::KanbanCard {
                row_id,
                column_id,
                bucket_key,
                card_rect,
                lane_rect,
                footer_rect,
                seed_value,
                op_hover,
            } => K::KanbanCard {
                row_id: s(row_id),
                column_id: s(column_id),
                bucket_key: s(bucket_key),
                card_rect: *card_rect,
                lane_rect: *lane_rect,
                footer_rect: *footer_rect,
                seed_value: seed_value.as_ref().map(c),
                op_hover: *op_hover,
            },
            Self::CalendarDay {
                day_index,
                day_rect,
                is_today,
                new_row_hovered,
            } => K::CalendarDay {
                day_index: *day_index,
                day_rect: *day_rect,
                is_today: *is_today,
                new_row_hovered: *new_row_hovered,
            },
            Self::CalendarEvent {
                row_id,
                day_index,
                event_rect,
                start_handle,
                end_handle,
                resize_edge,
            } => K::CalendarEvent {
                row_id: s(row_id),
                day_index: *day_index,
                event_rect: *event_rect,
                start_handle: *start_handle,
                end_handle: *end_handle,
                resize_edge: *resize_edge,
            },
            Self::ControlRect {
                rect,
                scrolls_x,
                radius,
                calc_group,
            } => K::ControlRect {
                rect: *rect,
                scrolls_x: *scrolls_x,
                radius: *radius,
                calc_group: calc_group.as_ref().map(&s),
            },
        }
    }
}

/// Unified paint-only hover state for all `affine:database` views.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DatabaseHoverState {
    pub block_id: Option<String>,
    pub target: Option<DatabaseHoverTargetKind>,
    pub cursor: Option<CursorStyle>,
    pub last_pointer: Option<(f32, f32)>,
    pub doc_rev: u64,
    /// `DatabaseFlowState::revision()` when hover was resolved, so view-local changes (month
    /// switch, `Today`, active view, popovers) invalidate stale hover rects and cursors at once.
    pub database_rev: u64,
    /// `PlaygroundView::env_rev` when hover was resolved (read-only / environment changes).
    pub env_rev: u64,
    /// `(pan_x, pan_y, zoom)` bits in Edgeless mode so pan/zoom invalidates stale hover at once.
    pub camera_key: Option<(u32, u32, u32)>,
    /// `(block_id, row_id, column_id)` of the cell the last press landed on, so a double click
    /// counts only when both presses land on the same cell.
    pub last_press_cell: Option<(String, String, String)>,
}

impl DatabaseHoverState {
    /// Store a resolved hover for `(revs, camera_key)` and return `true` when the hover
    /// paint must refresh. A pointer move that keeps the block, the target, and the cursor
    /// copies no strings; it only records the new keys.
    fn store(
        &mut self,
        block_id: Option<&str>,
        target: Option<HoverTargetRef<'_>>,
        cursor: Option<CursorStyle>,
        revs: (u64, u64, u64),
        camera_key: Option<(u32, u32, u32)>,
    ) -> bool {
        let (doc_rev, database_rev, env_rev) = revs;
        let same_block = self.block_id.as_deref() == block_id;
        let same_target = self.target.as_ref().map(|t| t.map(String::as_str, |c| c)) == target;
        if same_block && same_target && self.cursor == cursor {
            if self.doc_rev == doc_rev
                && self.database_rev == database_rev
                && self.env_rev == env_rev
                && self.camera_key == camera_key
            {
                return false;
            }
            self.doc_rev = doc_rev;
            self.database_rev = database_rev;
            self.env_rev = env_rev;
            self.camera_key = camera_key;
            return true;
        }
        if !same_block {
            match (block_id, &mut self.block_id) {
                (Some(id), Some(stored)) => {
                    stored.clear();
                    stored.push_str(id);
                }
                (id, stored) => *stored = id.map(str::to_owned),
            }
        }
        if !same_target {
            self.target = target.map(|t| t.map(|s| (*s).to_owned(), |c| (*c).clone()));
        }
        self.cursor = cursor;
        self.doc_rev = doc_rev;
        self.database_rev = database_rev;
        self.env_rev = env_rev;
        self.camera_key = camera_key;
        true
    }
}

/// Left gutter of a Table row: the row checkbox right beside the row, the drag grip beyond it.
/// The grip ends 20 px left of the block, where the page still routes a press to the database
/// block, so the grip cursor and a press agree on every pixel.
pub(crate) const GRIP_GUTTER_W: f32 = ROW_SELECT_GUTTER_W + 10.0;

/// Shared square button size (`24×24`, `4px` padding + `16px` SVG) matching `0.27.5` `.row-op`.
pub(crate) const HOVER_BTN_H: f32 = 24.0;

/// Geometry of the `Expand` and `…` icon buttons at the top-inline-end of a Table title cell
/// (`0.27.5` `table/pc/row/row.ts`: `24×24`, `margin-top: 4px`, `gap: 4px`, `margin-right: 8px`).
pub(crate) fn table_row_ops_rects(title_rect: FlowRect) -> (FlowRect, FlowRect) {
    let h = HOVER_BTN_H.min((title_rect.h - 8.0).max(18.0));
    let y = title_rect.y + 4.0;
    let menu_x = (title_rect.right() - HOVER_BTN_H - 8.0).max(title_rect.x + 2.0);
    let peek_x = (menu_x - HOVER_BTN_H - 4.0).max(title_rect.x + 2.0);
    (
        FlowRect::new(peek_x, y, HOVER_BTN_H, h),
        FlowRect::new(menu_x, y, HOVER_BTN_H, h),
    )
}

/// Geometry of the `Expand` and `…` buttons at the top-right of a Kanban card.
pub(crate) fn kanban_card_ops_rects(card_rect: FlowRect) -> (FlowRect, FlowRect) {
    let sz = HOVER_BTN_H;
    let y = card_rect.y + 6.0;
    let menu_x = (card_rect.right() - sz - 6.0).max(card_rect.x + 2.0);
    let peek_x = (menu_x - sz - 4.0).max(card_rect.x + 2.0);
    (
        FlowRect::new(peek_x, y, sz, sz),
        FlowRect::new(menu_x, y, sz, sz),
    )
}

/// Geometry of the bottom full-width `+ New row` button inside a Desktop Calendar day cell.
pub(crate) fn calendar_day_new_row_rect(day_rect: FlowRect) -> FlowRect {
    let h = 22.0_f32.min((day_rect.h - 24.0).max(16.0));
    FlowRect::new(
        day_rect.x + 4.0,
        (day_rect.bottom() - h - 4.0).max(day_rect.y + 20.0),
        (day_rect.w - 8.0).max(16.0),
        h,
    )
}

/// Geometry of the Link cell inline-end edit icon button.
pub(crate) fn link_cell_edit_rect(cell_rect: FlowRect) -> FlowRect {
    let sz = HOVER_BTN_H;
    FlowRect::new(
        (cell_rect.right() - sz - 4.0).max(cell_rect.x + 2.0),
        cell_rect.y + (cell_rect.h - sz) * 0.5,
        sz,
        sz,
    )
}

impl PlaygroundView {
    pub(crate) fn current_database_hover_camera_key(&self) -> Option<(u32, u32, u32)> {
        (self.mode == PlaygroundMode::Edgeless).then(|| {
            let cam = self.edgeless.camera;
            (cam.pan_x.to_bits(), cam.pan_y.to_bits(), cam.zoom.to_bits())
        })
    }

    pub(crate) fn current_database_hover_revs(&self) -> (u64, u64, u64) {
        (
            self.doc_rev,
            self.flow.database_state.revision(),
            self.env_rev,
        )
    }

    pub(crate) fn database_hover_is_current(&self) -> bool {
        (
            self.database_hover.doc_rev,
            self.database_hover.database_rev,
            self.database_hover.env_rev,
        ) == self.current_database_hover_revs()
            && self.database_hover.camera_key == self.current_database_hover_camera_key()
    }

    /// Clear paint-only database hover fields without triggering a notify (for frame-stepped
    /// camera transitions).
    pub(crate) fn clear_database_hover_fields(&mut self) -> bool {
        let had = self.database_hover.block_id.is_some()
            || self.database_hover.target.is_some()
            || self.database_hover.cursor.is_some();
        if had {
            self.database_hover.block_id = None;
            self.database_hover.target = None;
            self.database_hover.cursor = None;
            self.database_hover.camera_key = None;
        }
        had
    }

    /// Active mouse cursor requested by the database hover or drag state (Page or Active Note).
    pub(crate) fn database_hover_cursor(&self) -> Option<CursorStyle> {
        if self.mode == PlaygroundMode::Edgeless
            && !self
                .edgeless
                .authoring
                .editing_spatial_block()
                .is_some_and(|(_, is_note)| is_note)
        {
            return None;
        }
        if let Some(drag) = &self.database_drag {
            return Some(drag.cursor());
        }
        self.database_hover_is_current()
            .then_some(self.database_hover.cursor)
            .flatten()
    }

    /// Clear paint-only database hover (e.g. on window leave, mode switch, pan/zoom, or modal open).
    pub(crate) fn clear_database_hover(&mut self, cx: &mut Context<Self>) {
        if self.clear_database_hover_fields() {
            cx.notify();
        }
    }

    /// Recompute database hover from the last known screen pointer position (used after scroll
    /// or pointer-down state updates).
    pub(crate) fn refresh_database_hover(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pos = self.database_hover.last_pointer;
        self.update_database_hover(pos, window, cx);
    }

    /// Ensure Page layout and cached `database_hits` match the current doc/database/env revisions
    /// before hover resolution. Steady-state `MouseMove` returns in O(1) without relayout.
    pub(super) fn sync_page_layout_for_hover(&mut self, window: &Window, cx: &Context<Self>) {
        if self
            .layout
            .as_ref()
            .is_some_and(|(key, _)| key.matches_hover_revs(self.current_database_hover_revs()))
        {
            return;
        }
        let (_, canvas_size) = self.canvas_rect(window);
        let viewport_width = f32::from(canvas_size.width);
        if viewport_width <= 0.0 {
            return;
        }
        let geometry = self.current_page_geometry(viewport_width);
        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.clock_ms = self.local_calendar_now(cx).0;
        let _ = self.ensure_layout(geometry.column_width, window);
    }

    /// True when a fullscreen modal or global command/language menu blocks underlying database hover.
    pub(crate) fn database_hover_suppressed_by_modal_or_menu(&self) -> bool {
        self.pdf_viewer.is_open()
            || self.overlays.image_lightbox().is_some()
            || self.database_record_sheet.is_some()
            || self.overlays.slash_menu().is_some()
            || self.overlays.code_lang_picker().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_store_copies_strings_only_on_change_and_tracks_doc_rev() {
        let mut state = DatabaseHoverState::default();
        let spec = DatabaseCellSpec::Text("opt-a".into());
        let row = |row_id| {
            Some(HoverTargetRef::TableRow {
                row_id,
                row_rect: FlowRect::new(0.0, 40.0, 600.0, 40.0),
                title_rect: None,
                link_cell: Some(("c-link", FlowRect::new(400.0, 40.0, 200.0, 40.0))),
                op_hover: Some(RowOpHover::LinkEdit {
                    column_id: "c-link",
                    cell_rect: FlowRect::new(400.0, 40.0, 200.0, 40.0),
                }),
            })
        };
        let lane = || {
            Some(HoverTargetRef::KanbanLane {
                column_id: "c-tags",
                bucket_key: "opt-a",
                lane_rect: FlowRect::new(0.0, 0.0, 240.0, 400.0),
                footer_rect: None,
                seed_value: Some(&spec),
                op_hover: None,
            })
        };
        let arrow = Some(CursorStyle::Arrow);
        // (block, target, cursor, doc_rev, refresh expected)
        let steps = [
            (Some("db-1"), row("r0"), arrow, 1, true),
            (Some("db-1"), row("r0"), arrow, 1, false),
            (Some("db-1"), row("r0"), arrow, 2, true),
            (Some("db-1"), row("r0"), arrow, 2, false),
            (Some("db-1"), row("r0"), Some(CursorStyle::IBeam), 2, true),
            (Some("db-1"), row("r1"), arrow, 2, true),
            (Some("db-2"), row("r1"), arrow, 2, true),
            (Some("db-2"), lane(), arrow, 2, true),
            (Some("db-2"), lane(), arrow, 2, false),
            (None, None, None, 3, true),
        ];
        for (i, (block, target, cursor, doc_rev, refresh)) in steps.into_iter().enumerate() {
            let stored_block = state.block_id.as_deref().map(str::as_ptr);
            assert_eq!(
                state.store(block, target.clone(), cursor, (doc_rev, 0, 0), None),
                refresh,
                "step {i}"
            );
            assert_eq!(state.block_id.as_deref(), block, "step {i}");
            assert_eq!(
                state.target.as_ref().map(|t| t.map(String::as_str, |c| c)),
                target,
                "step {i}"
            );
            assert_eq!((state.cursor, state.doc_rev), (cursor, doc_rev), "step {i}");
            if block.is_some() && stored_block.is_some() {
                assert_eq!(
                    state.block_id.as_deref().map(str::as_ptr),
                    stored_block,
                    "step {i} reuses the stored block ID"
                );
            }
        }
    }
}
