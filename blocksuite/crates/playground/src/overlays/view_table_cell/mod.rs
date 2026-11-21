//! In-place live `Y.Text` editing glue for `affine:table` cells on [`PlaygroundView`].

mod area;
mod axis_drag;
mod format_bar;
mod navigation;
mod paint;
mod pointer;
mod rich_edit;
mod structure;
mod tail_cache;
mod toolbar;
mod toolbar_popovers;
mod touch_bar;

#[cfg(test)]
mod controls_tests;

pub(crate) use pointer::TablePaintFrame;
pub(crate) use tail_cache::TableEmptyTailCache;
pub(crate) use touch_bar::TouchTableAxisScroll;

use std::{ops::Range, rc::Rc};

use blocksuite_editor::inline_input::{TextSplice, Utf16ImeBuffer, utf16_len};
use blocksuite_playground_doc::read::{BlockContent, TableData};
use ui::{Context, Window};

use crate::{
    PlaygroundView,
    block_flow::{FlowLayout, PageViewport},
    edgeless::EdgelessInlineEdit,
    overlays::{InlineTableCell, KEYBOARD_TOOLBAR_HEIGHT, TableAddDragKind, TableCellDragMode},
};

/// How [`PlaygroundView::finish_inline_targets`] handles any in-flight IME preedit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlineTargetEnd {
    /// Commit any active IME preedit into the CRDT document before closing.
    CommitPreedit,
    /// Drop any active IME preedit without writing (e.g. document switch or remote delete).
    DiscardPreedit,
}

pub(crate) struct TableCellEdit<'a> {
    pub(crate) input: TableCellEditInput<'a>,
}

pub(crate) struct TableCellEditInput<'a> {
    buffer: &'a mut Utf16ImeBuffer,
    wrap: Option<(String, &'static str)>,
}

impl TableCellEditInput<'_> {
    pub(crate) fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
    ) -> Option<TextSplice> {
        if range.is_none()
            && !self.buffer.composing()
            && !self.buffer.selection.is_empty()
            && let Some(close) = rich_edit::closing_bracket(text)
        {
            self.wrap = Some((text.to_owned(), close));
            return None;
        }
        self.buffer.replace(range, text)
    }

    pub(crate) fn unmark(&mut self) -> Option<TextSplice> {
        self.buffer.unmark()
    }
}

impl PlaygroundView {
    pub(crate) fn uses_touch_table_bar(&self, viewport_width: f32) -> bool {
        self.is_touch_host() || (!self.hide_chrome && viewport_width < 600.0)
    }

    /// Active in-place table cell editor, if a cell is currently focused.
    pub fn active_table_cell(&self) -> Option<&InlineTableCell> {
        self.table_cell.as_ref()
    }

    /// Unified exit path for all anchored inline targets (in-place table cells and Edgeless
    /// label editors). Always closes the 500 ms undo capture window when a target was active,
    /// and suppresses unselected root-title input whenever no body selection remains.
    pub(crate) fn finish_inline_targets(
        &mut self,
        end: InlineTargetEnd,
        window: Option<&mut Window>,
        mut cx: Option<&mut Context<Self>>,
    ) -> bool {
        let mut closed = false;

        if let Some(mut cell) = self.table_cell.take() {
            if end == InlineTargetEnd::CommitPreedit
                && !self.table_is_readonly()
                && let Some((start, del, insert)) = cell.input.unmark()
            {
                let now_ms = cx.as_ref().map(|cx| self.now_ms(cx) as u64).unwrap_or(0);
                let commit = self.page_mut().ok().and_then(|page| {
                    page.splice_table_cell_text(
                        &cell.block_id,
                        &cell.row_id,
                        &cell.column_id,
                        start as u64,
                        del as u64,
                        &insert,
                        now_ms,
                    )
                    .ok()
                    .flatten()
                });
                if let Some(commit) = commit {
                    self.did_table_cell_commit(&cell.block_id, commit);
                }
            }
            closed = true;
        }

        if self.finish_database_inline_session(end, cx.as_deref_mut()) {
            closed = true;
        }

        if self.finish_caption_editor(end, cx.as_deref_mut()) {
            closed = true;
        }

        if matches!(
            self.edgeless.authoring.inline_edit,
            Some(EdgelessInlineEdit::Label(_))
        ) {
            match (end, window.as_deref(), cx.as_deref_mut()) {
                (InlineTargetEnd::CommitPreedit, w, Some(cx_ref)) => {
                    self.edgeless_flush_label_edit(w, cx_ref);
                }
                _ => {
                    self.edgeless.authoring.inline_edit = None;
                }
            }
            closed = true;
        }

        if !closed {
            return false;
        }

        if let Ok(page) = self.page_mut() {
            let _ = page.stop_capturing();
        }
        if let Some(w) = window {
            w.notify_text_input_changed(&self.editor_focus);
            w.notify_text_selection_changed(&self.editor_focus);
        }
        if let Some(cx_ref) = cx {
            self.reset_caret_blink(cx_ref);
            cx_ref.notify();
        }
        true
    }

    /// Focus an `affine:table` cell in place with zero document writeback.
    pub(crate) fn focus_table_cell(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        screen_pos: Option<(f32, f32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_table_cell_pointer(
            block_id, row_id, column_id, screen_pos, 1, false, window, cx,
        );
    }

    /// Focus an `affine:table` cell from a pointer event (supports single click, double-click
    /// word selection, triple-click full-cell selection, Shift+click range extension, and drag).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn focus_table_cell_pointer(
        &mut self,
        block_id: String,
        row_id: String,
        column_id: String,
        screen_pos: Option<(f32, f32)>,
        click_count: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if shift
            && self.table_cell.as_ref().is_some_and(|cell| {
                cell.block_id == block_id
                    && (cell.area.is_some() || cell.row_id != row_id || cell.column_id != column_id)
            })
            && self.select_table_area(&row_id, &column_id, window, cx)
        {
            if let Some(cell) = self.table_cell.as_mut() {
                cell.dragging = screen_pos.is_some();
            }
            return;
        }
        if let Some(cell) = self.table_cell.as_mut() {
            cell.area = None;
        }
        let same_cell = self.table_cell.as_ref().is_some_and(|c| {
            c.block_id == block_id && c.row_id == row_id && c.column_id == column_id
        });
        let apply_pointer_sel = |cell: &mut InlineTableCell, off: usize, allow_shift: bool| {
            if click_count >= 3 {
                let len = utf16_len(&cell.input.text);
                cell.input.select(0..len);
                cell.drag_mode = TableCellDragMode::All;
            } else if click_count == 2 {
                let r = crate::editor_session::word_range(&cell.input.text, off as u64);
                let (s, e) = (r.start as usize, r.end as usize);
                cell.input.select(s..e);
                cell.drag_mode = TableCellDragMode::Word(s, e);
            } else if allow_shift && shift {
                cell.input.move_caret(off, true);
                cell.drag_mode = TableCellDragMode::Character;
            } else {
                cell.input.select(off..off);
                cell.drag_mode = TableCellDragMode::Character;
            }
            cell.dragging = true;
            cell.goal_x = None;
        };
        if same_cell {
            if self
                .table_cell
                .as_ref()
                .is_some_and(|c| c.input.composing())
            {
                let _ = self.table_cell_edit(window, cx, |cell| cell.input.unmark());
            }
            if let Ok(page) = self.page_mut() {
                let _ = page.stop_capturing();
            }
            if let Some((sx, sy)) = screen_pos {
                let target = match self.active_note_table_target() {
                    Some((layout, t)) => Some((layout, Some(t))),
                    None => {
                        let (_, canvas_size) = self.canvas_rect(window);
                        let geom = self.current_page_geometry(f32::from(canvas_size.width));
                        self.ensure_layout(geom.column_width, window)
                            .map(|layout| (layout, None))
                    }
                };
                if let Some((layout, transform)) = target
                    && let Some((bx, by, hit)) =
                        Self::find_table_cell_hit(&layout, &block_id, &row_id, &column_id)
                {
                    let (local_x, local_y) =
                        self.table_cell_local_point(transform, &block_id, (bx, by), sx, sy, window);
                    if let Some(cell) = self.table_cell.as_mut() {
                        let off = hit
                            .hit_text(local_x, local_y, &cell.input.text)
                            .utf16_offset as usize;
                        apply_pointer_sel(cell, off, true);
                    }
                }
            } else if let Some(cell) = self.table_cell.as_mut() {
                cell.dragging = false;
            }
        } else {
            self.finish_inline_targets(InlineTargetEnd::CommitPreedit, Some(window), Some(cx));
            let live = self
                .page()
                .and_then(|page| {
                    page.resolve_live_table_cell(&block_id, &row_id, &column_id)
                        .ok()
                })
                .flatten();
            if live.is_none() {
                return;
            }
            let now_ms = self.now_ms(cx);
            self.overlays.pointer_pressed(now_ms);
            self.equation_snapshot = None;
            self.clear_body_selection(window, cx);

            let initial = self
                .snapshot
                .as_ref()
                .and_then(|snap| snap.block(&block_id))
                .and_then(|node| match &node.content {
                    BlockContent::Table(t) => t
                        .cells
                        .get(&(row_id.clone(), column_id.clone()))
                        .map(|c| c.text.plain.clone()),
                    _ => None,
                })
                .unwrap_or_default();

            let mut cell = InlineTableCell::new(block_id, row_id, column_id, initial.clone());
            let target = match self.active_note_table_target() {
                Some((layout, t)) => Some((layout, Some(t))),
                None => self.flow_layout().map(|layout| (layout, None)),
            };
            if let Some((sx, sy)) = screen_pos
                && let Some((layout, transform)) = target
                && let Some((bx, by, hit)) = Self::find_table_cell_hit(
                    &layout,
                    &cell.block_id,
                    &cell.row_id,
                    &cell.column_id,
                )
            {
                let (local_x, local_y) = self.table_cell_local_point(
                    transform,
                    &cell.block_id,
                    (bx, by),
                    sx,
                    sy,
                    window,
                );
                let off = hit.hit_text(local_x, local_y, &initial).utf16_offset as usize;
                apply_pointer_sel(&mut cell, off, false);
            }
            self.table_cell = Some(cell);
        }
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        self.editor_focus.focus(window, cx);
        if self.table_is_readonly() {
            window.notify_text_selection_changed(&self.editor_focus);
        } else {
            self.restore_software_keyboard(window);
        }
        window.notify_text_input_changed(&self.editor_focus);
        cx.notify();
    }

    /// Apply a live UTF-16 splice on the focused table cell directly into `PageDocSession`,
    /// broadcasting the CRDT update and relayouting only the single table block.
    pub(crate) fn table_cell_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut TableCellEdit<'_>) -> Option<TextSplice>,
    ) -> Option<()> {
        if self.table_is_readonly() || self.has_table_area() {
            return None;
        }
        let (block_id, row_id, column_id, splice, cancelled) = {
            let cell = self.table_cell.as_mut()?;
            cell.goal_x = None;
            let was_composing = cell.input.composing();
            let mut edit = TableCellEdit {
                input: TableCellEditInput {
                    buffer: &mut cell.input,
                    wrap: None,
                },
            };
            let splice = f(&mut edit);
            if let Some((open, close)) = edit.input.wrap {
                self.wrap_table_cell_selection(&open, close, window, cx);
                return Some(());
            }
            let cancelled = splice.is_none() && was_composing && !cell.input.composing();
            (
                cell.block_id.clone(),
                cell.row_id.clone(),
                cell.column_id.clone(),
                splice,
                cancelled,
            )
        };
        if cancelled {
            if let Some(dirty) = &mut self.dirty_text {
                dirty.insert(block_id.clone());
            }
            self.doc_rev += 1;
        }
        if let Some((start, del, ref insert)) = splice {
            let now_ms = self.now_ms(cx) as u64;
            let commit = self.page_mut().ok().and_then(|page| {
                page.splice_table_cell_text(
                    &block_id,
                    &row_id,
                    &column_id,
                    start as u64,
                    del as u64,
                    insert,
                    now_ms,
                )
                .ok()
                .flatten()
            });
            if let Some(commit) = commit {
                self.did_table_cell_commit(&block_id, commit);
            }
        }
        self.handle_table_cell_at_trigger(&block_id, &row_id, &column_id, splice, cx);
        self.reveal_table_cell();
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Some(())
    }

    /// Update local selection or IME preedit state on the focused table cell without writing
    /// to the CRDT document.
    pub(crate) fn table_cell_input<R>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut InlineTableCell) -> R,
    ) -> Option<R> {
        if self.has_table_area() {
            return None;
        }
        let (out, block_id, composing_changed) = {
            let cell = self.table_cell.as_mut()?;
            let was_composing = cell.input.composing();
            let before_pre = cell.input.preedit.clone();
            let out = f(cell);
            let changed =
                was_composing != cell.input.composing() || before_pre != cell.input.preedit;
            (out, cell.block_id.clone(), changed)
        };
        if composing_changed {
            if let Some(dirty) = &mut self.dirty_text {
                dirty.insert(block_id);
            }
            self.doc_rev += 1;
            self.sync_table_cell_linked_doc_trigger(cx);
        }
        self.table_cell_update_anchors();
        self.reset_caret_blink(cx);
        window.notify_text_input_changed(&self.editor_focus);
        window.notify_text_selection_changed(&self.editor_focus);
        cx.notify();
        Some(out)
    }

    pub(crate) fn did_table_cell_commit(
        &mut self,
        block_id: &str,
        commit: y_octo::SessionCommit<blocksuite_playground_doc::session::SelectionSnapshot>,
    ) {
        if let Some(page_id) = self.page_id.clone() {
            self.send_page_update(&page_id, commit.update);
        }
        if !self.refresh_table_block(block_id) {
            self.refresh_document();
        }
    }

    /// Incrementally refresh only a single `affine:table` block in `self.snapshot` via
    /// O(1) `PageDocSession::read_table_block` and zero-clone `Option::take`, marking
    /// only `block_id` in `self.dirty_text` so sibling blocks are reused untouched.
    fn refresh_table_block(&mut self, block_id: &str) -> bool {
        let Some(page) = self.page() else {
            return false;
        };
        let Ok(Some(fresh_table)) = page.read_table_block(block_id) else {
            return false;
        };
        let Some(root) = self
            .snapshot
            .as_mut()
            .and_then(|s| Rc::make_mut(s).root.as_mut())
        else {
            return false;
        };
        fn replace_table(
            node: &mut blocksuite_playground_doc::read::BlockNode,
            id: &str,
            table: &mut Option<TableData>,
        ) -> bool {
            if node.id == id {
                if let Some(t) = table.take() {
                    node.content = BlockContent::Table(t);
                }
                return true;
            }
            for child in &mut node.children {
                if replace_table(child, id, table) {
                    return true;
                }
            }
            false
        }
        let mut slot = Some(fresh_table);
        if !replace_table(root, block_id, &mut slot) {
            return false;
        }
        if let Some(changed) = &mut self.dirty_text {
            changed.insert(block_id.to_owned());
        }
        self.doc_rev += 1;
        true
    }

    pub(crate) fn table_cell_update_anchors(&mut self) {
        let Some(mut cell) = self.table_cell.take() else {
            return;
        };
        match self.page() {
            Some(page) => cell.anchored.update_anchors(|off| {
                page.encode_table_cell_relative_position(
                    &cell.block_id,
                    &cell.row_id,
                    &cell.column_id,
                    off as u64,
                )
                .ok()
                .flatten()
            }),
            None => {
                cell.anchored.anchors = None;
                cell.anchored.preedit_anchors = None;
            }
        }
        self.table_cell = Some(cell);
    }

    /// Reconcile an open in-place table cell focus after a remote update or Undo/Redo.
    pub(crate) fn sync_table_cell_from_snapshot(&mut self) {
        let Some(mut cell) = self.table_cell.take() else {
            return;
        };
        let live = self
            .page()
            .and_then(|p| {
                p.resolve_live_table_cell(&cell.block_id, &cell.row_id, &cell.column_id)
                    .ok()
            })
            .flatten();
        if live.is_none() {
            self.table_cell = Some(cell);
            self.finish_inline_targets(InlineTargetEnd::DiscardPreedit, None, None);
            return;
        }
        let latest = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(&cell.block_id))
            .and_then(|n| match &n.content {
                BlockContent::Table(t) => t
                    .cells
                    .get(&(cell.row_id.clone(), cell.column_id.clone()))
                    .map(|c| c.text.plain.clone()),
                _ => None,
            })
            .unwrap_or_default();
        cell.anchored.reconcile_from_text(latest, |pos| {
            self.page()
                .and_then(|p| {
                    p.resolve_table_cell_relative_position(
                        &cell.block_id,
                        &cell.row_id,
                        &cell.column_id,
                        pos,
                    )
                    .ok()
                    .flatten()
                })
                .map(|off| off as usize)
        });
        self.table_cell = Some(cell);
        self.table_cell_update_anchors();
    }

    fn find_table_cell_hit<'a>(
        layout: &'a FlowLayout,
        block_id: &str,
        row_id: &str,
        column_id: &str,
    ) -> Option<(f32, f32, &'a crate::block_flow::TableCellHit)> {
        let block = layout.block(block_id)?;
        let hit = block
            .body
            .table_cells
            .iter()
            .find(|c| c.row_id == row_id && c.column_id == column_id)?;
        Some((block.x, block.y, hit))
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ListType};
    use ui::{AppContext, KeyDownEvent, Keystroke, Modifiers};
    use y_octo::{Any, SessionValue};

    use crate::{
        PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
        overlays::OverlayEvent,
        room_client::DocState,
    };

    fn key_down(key: &str, shift: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                key: key.to_string(),
                modifiers: Modifiers {
                    shift,
                    ..Default::default()
                },
                ..Default::default()
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn table_cell_consumes_tab_and_inserts_newline_on_enter() {
        let mut state = DocState::new("table-keys", 41).unwrap();
        state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Table", 1)
            .unwrap();
        {
            let page = state.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Table".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "tbl",
                BlockSpec::Table {
                    rows: vec![vec!["A".into(), "B".into()]],
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_w, cx| {
                cx.new(|cx| {
                    let mut v = PlaygroundView::new(cx);
                    v.set_document(state, cx);
                    v
                })
            })
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                view.focus_table_cell(
                    "tbl".into(),
                    "row-0".into(),
                    "col-0".into(),
                    None,
                    window,
                    cx,
                );
                assert!(view.table_cell.is_some());
                assert!(
                    view.caret_blink_task.is_some(),
                    "focusing a table cell must start the caret blink task"
                );
                // Tab and Shift+Tab must be consumed without exiting the cell.
                assert!(view.table_cell_key_down(&key_down("tab", false), window, cx));
                assert!(view.table_cell.is_some());
                assert!(view.table_cell_key_down(&key_down("tab", true), window, cx));
                assert!(view.table_cell.is_some());
                // Plain Enter inserts a newline and stays focused in the cell.
                assert!(view.table_cell_key_down(&key_down("enter", false), window, cx));
                assert!(view.table_cell.is_some());
                assert_eq!(view.table_cell.as_ref().unwrap().input.text, "A\n");
                // Escape exits the cell.
                assert!(view.table_cell_key_down(&key_down("escape", false), window, cx));
                assert!(view.table_cell.is_none());
            })
            .unwrap();
        });
    }

    #[test]
    fn code_block_tab_outdent_and_bulleted_list_collapse_chevron() {
        let mut state = DocState::new("code-list-parity", 42).unwrap();
        state
            .workspace
            .create_page(crate::HOME_PAGE_ID, "Parity", 1)
            .unwrap();
        {
            let page = state.workspace.ensure_page(crate::HOME_PAGE_ID).unwrap();
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Parity".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )
            .unwrap();
            page.add_block(
                "code1",
                BlockSpec::Code {
                    language: Some("rust".into()),
                    text: "a()\nb()\nc()".into(),
                    caption: String::new(),
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
            page.add_block(
                "b1",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "Parent bullet".into(),
                    checked: false,
                    order: None,
                },
                Some("note"),
                None,
                4,
            )
            .unwrap();
            page.add_block(
                "b1c",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "Hidden child".into(),
                    checked: false,
                    order: None,
                },
                Some("b1"),
                None,
                5,
            )
            .unwrap();
            page.set_block_prop("b1", "prop:collapsed", SessionValue::Any(Any::True), 6)
                .unwrap();
        }
        let platform = ui::HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_w, cx| {
                cx.new(|cx| {
                    let mut v = PlaygroundView::new(cx);
                    v.set_document(state, cx);
                    v
                })
            })
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();

        app.update(|cx| {
            win.update(cx, |view, window, cx| {
                // Multi-line Tab indents all 3 lines instead of replacing selection with "  ".
                view.editor.selection = Some(DocumentSelection {
                    anchor: DocPoint::new("code1", 0),
                    focus: DocPoint::new("code1", 11),
                });
                view.edit_key("tab", false, window, cx).unwrap();
                assert_eq!(view.block_text("code1"), Some("  a()\n  b()\n  c()"));
                // Single-step Shift+Tab restores all 3 lines.
                view.edit_key("tab", true, window, cx).unwrap();
                assert_eq!(view.block_text("code1"), Some("a()\nb()\nc()"));
                // Single-step undo restores indented text.
                view.history(false, window, cx).unwrap();
                assert_eq!(view.block_text("code1"), Some("  a()\n  b()\n  c()"));

                // Collapsed bulleted list renders its collapse chevron and clicking expands it.
                let snap = window.frame_snapshot();
                assert!(
                    snap.elements.contains_key("page.block.b1.collapse"),
                    "collapsed bulleted list must expose .collapse control"
                );
                assert!(
                    !snap.elements.contains_key("page.block.b1c"),
                    "collapsed bulleted list child must be hidden"
                );
                view.dispatch_overlay(OverlayEvent::ToggleCollapsed("b1".into()), window, cx);
            })
            .unwrap();
        });
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |_view, window, _cx| {
                let snap = window.frame_snapshot();
                assert!(
                    snap.elements.contains_key("page.block.b1c"),
                    "clicking .collapse on collapsed bulleted list must expand its child"
                );
            })
            .unwrap();
        });
    }
}

#[cfg(test)]
mod toolbar_tests;
#[cfg(test)]
use crate::overlays::{
    FormatAction, HighlightColor, OverlayEvent, link_spans_in_range, tests::Session,
};
