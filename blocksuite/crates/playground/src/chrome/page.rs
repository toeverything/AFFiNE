use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::BlockContent;
use ui::{AnyElement, FontWeight, MouseButton, Window, canvas, div, point, prelude::*, px};

use crate::{
    FormFactor, PlaygroundView, block_flow,
    block_flow::{FlowKind, PAGE_SURFACE_ID, PageViewport, RemotePresence, page_elements},
    database::{DatabaseAuthoringHitKind, DatabaseViewAction},
    overlays,
    theme::Palette,
};

use super::active_note;

impl PlaygroundView {
    pub(crate) fn page_bottom_occlusion(
        &self,
        layout: &crate::block_flow::FlowLayout,
        viewport_width: f32,
    ) -> f32 {
        let bottom_inset = self.ime_insets.last_bottom;
        let is_touch_or_mobile = self.is_touch_host()
            || matches!(self.form_factor, FormFactor::Phone | FormFactor::Tablet);
        let has_focused_code = self.focused_code_block_id(layout).is_some();
        let code_toolbar_reserved = self
            .overlays
            .touch_code_toolbar_reserved_height(is_touch_or_mobile, has_focused_code);
        if self.table_bar_owns_keyboard_slot(viewport_width) {
            bottom_inset + overlays::KEYBOARD_TOOLBAR_HEIGHT
        } else {
            self.overlays.keyboard_toolbar_bottom_occlusion(
                self.window_size.1,
                self.topbar_height(),
                bottom_inset,
            ) + code_toolbar_reserved
        }
    }

    pub(super) fn render_page(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        viewport_height: f32,
        presences: &[RemotePresence],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let geometry = self.current_page_geometry(viewport_width);
        let surface = div()
            .id("page-viewport")
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .when_some(self.database_hover_cursor(), |el, c| el.cursor(c))
            .track_focus(&self.editor_focus)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::page_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::page_right_mouse_down))
            .on_key_down(cx.listener(Self::editor_key_down))
            .on_scroll(cx.listener(|this, event, window, cx| {
                let now_ms = this.now_ms(cx);
                this.overlays.close_context_menu(now_ms);
                this.on_scroll(event, window, cx);
                this.refresh_database_hover(window, cx);
            }))
            .snapshot(
                ui::snap_id!("{PAGE_SURFACE_ID}"),
                Some(ui::snap_id!("root.canvas")),
            );

        self.flow.database_state.mobile_readonly = self.database_readonly;
        self.flow.database_state.clock_ms = self.local_calendar_now(cx).0;
        let Some(layout) = self.ensure_layout(geometry.column_width, window) else {
            self.max_scroll = 0.0;
            self.scroll_y = 0.0;
            return surface
                .child(self.render_status(palette, &geometry))
                .into_any_element();
        };
        let was_panel_open = self.overlays.keyboard_toolbar_active_panel().is_some();
        self.sync_keyboard_toolbar_visible(viewport_width, window);
        if !was_panel_open && self.overlays.keyboard_toolbar_active_panel().is_some() {
            self.editor.reveal = true;
        }
        let bottom_occlusion = self.page_bottom_occlusion(&layout, viewport_width);
        let effective_viewport_height = (viewport_height - bottom_occlusion).max(40.0);
        self.max_scroll = (layout.height + bottom_occlusion - viewport_height)
            .max(0.0)
            .ceil();
        let now_ms = self.now_ms(cx);
        self.step_page_flings(now_ms, window);
        if let Some((id, screen_y)) = self.reading_anchor.take()
            && let Some(block) = layout.block(&id)
        {
            self.scroll_y = (block.y - screen_y).round();
        }
        let reveal_margin = if bottom_occlusion > 0.0 { 10.0 } else { 0.0 };
        self.reveal_caret(&layout, effective_viewport_height, reveal_margin);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
        self.tick_edge_auto_scroll(&layout, now_ms, window);
        if self.page_find.is_some() {
            self.prepare_page_find(&layout, window, cx);
            self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);
        }
        self.settle_outline_pin();
        if self.database_readonly && !self.database_readonly_toast_shown {
            let vis_top = self.scroll_y;
            let vis_bot = self.scroll_y + effective_viewport_height;
            if layout.blocks.iter().any(|b| {
                b.body.kind == crate::block_flow::FlowKind::Database
                    && b.y + b.body.height > vis_top
                    && b.y < vis_bot
            }) {
                self.show_database_readonly_toast_once(cx);
            }
        }
        let paint_scroll_y =
            blocksuite_editor::scroll::snap_device_pixel(self.scroll_y, window.scale_factor());
        let viewport = PageViewport {
            column_x: geometry.column_x,
            height: viewport_height,
            scroll_y: paint_scroll_y,
        };
        let caret_alpha = self.caret_blink_alpha(self.now_ms(cx));
        let mut local = if self.page_find_has_focus(window, cx) {
            Vec::new()
        } else {
            self.local_selection_elements(&layout, viewport, palette, caret_alpha)
        };
        local.extend(self.database_inline_selection_elements(
            &layout,
            viewport,
            palette,
            caret_alpha,
            window,
        ));
        let focus = self.editor_focus.clone();
        let entity = cx.entity();
        let preedit_shift = (!presences.is_empty())
            .then(|| self.preedit_presence_shift())
            .flatten();
        let marks = layout.presence_marks(presences, preedit_shift.as_ref(), palette, window);
        let (paint, controls) = self.overlay_page_layer(&layout, palette, window, cx);
        let table_toolbar =
            self.render_table_toolbar(&layout, viewport, viewport_width, palette, cx);
        let scrollbar = overlays::ScrollbarMetrics::compute(
            viewport_width,
            viewport_height,
            self.scroll_y,
            self.max_scroll,
            window.layout_direction(),
            self.form_factor.is_touch_form_factor(),
        )
        .map(|metrics| {
            overlays::build_page_scrollbar(
                metrics,
                self.scrollbar_drag.is_some(),
                palette,
                Self::on_scrollbar_mouse_down,
                cx,
            )
        });
        let modal_blocks_input = self.has_non_text_modal_open();
        let calc_hover = self.database_calc_hover_labels(palette, window);
        let find_bar = self.render_page_find(viewport_width, palette, window, cx);
        let slots = self.page_slot_elements(&layout, viewport, window, cx);
        surface
            .snapshot_scroll_range(
                point(px(0.0), px(paint_scroll_y)),
                point(px(0.0), px(self.max_scroll)),
            )
            .children(page_elements(&layout, marks, viewport, &paint))
            .children(self.page_find_highlights(&layout, viewport, &paint, palette))
            .children(local)
            .when(!modal_blocks_input, |el| {
                el.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            window.handle_input(
                                &focus,
                                ui::ElementInputHandler::new(bounds, entity),
                                cx,
                            )
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .children(slots)
            .children(controls)
            .children(calc_hover)
            .child(self.content_marker(cx))
            .children(table_toolbar)
            .children(scrollbar)
            .children(find_bar)
            .into_any_element()
    }

    /// The cached table body paints configured stats. Empty footers use the same hit
    /// rectangles as the menu, so mouse hover does not invalidate the block layout.
    pub(super) fn database_calc_hover_labels(
        &self,
        palette: &Palette,
        window: &Window,
    ) -> Vec<AnyElement> {
        if self.is_database_write_readonly()
            || self.is_touch_host()
            || self.database_hover_suppressed_by_modal_or_menu()
            || self.database_drag.is_some()
        {
            return Vec::new();
        }
        let Some(target) = self.active_overlay_target_with_bounds() else {
            return Vec::new();
        };
        let (snapshot, layout, content_bounds) =
            (target.snapshot, target.layout, target.content_bounds);
        let scale = target.transform.map_or(1.0, |t| t.scale);
        let (origin, size) = self.canvas_rect(window);
        let (ox, oy) = (f32::from(origin.x), f32::from(origin.y));
        let mut labels = Vec::new();
        for block in layout
            .blocks
            .iter()
            .filter(|b| b.body.kind == FlowKind::Database)
        {
            if self.is_database_block_write_readonly(&block.block_id) {
                continue;
            }
            let Some(BlockContent::Database(data)) =
                snapshot.block(&block.block_id).map(|n| &n.content)
            else {
                continue;
            };
            let state = self.flow.database_state.state_for(&block.block_id);
            let view = state
                .active_view_id
                .as_deref()
                .and_then(|id| data.views.iter().find(|v| v.id == id))
                .or_else(|| data.views.first());
            let hovered_group = self.hovered_calc_footer_group(&block.block_id);
            for hit in self.flow.database_authoring_hits(&block.block_id) {
                let DatabaseAuthoringHitKind::View(DatabaseViewAction::OpenCalcMenu {
                    column_id,
                    group_key,
                }) = &hit.kind
                else {
                    continue;
                };
                if view.is_some_and(|view| {
                    view.columns.iter().any(|column| {
                        column.id == *column_id
                            && column
                                .stat_calc_type
                                .as_deref()
                                .is_some_and(|calc| calc != "none")
                    })
                }) || state.authoring.calc_menu.is_some()
                {
                    continue;
                }
                if content_bounds.is_some_and(|cb| {
                    let lr = hit.rect.translated(block.x, block.y);
                    lr.bottom() <= cb.y || lr.y >= cb.bottom() || lr.x >= cb.right()
                }) {
                    continue;
                }
                let Some(rect) = self.database_clipped_local_rect_to_screen(
                    &block.block_id,
                    hit.rect,
                    hit.scrolls_x,
                    window,
                ) else {
                    continue;
                };
                let rect = rect.translated(-ox, -oy);
                if !active_note::intersects_viewport(&rect, size.width.into(), size.height.into()) {
                    continue;
                }
                let hovered = hovered_group == Some(group_key.as_str());
                labels.push(crate::database_authoring::paint_calc_footer_hover_label(
                    rect,
                    ui::SharedString::from(format!(
                        "calc-footer:{}:{column_id}:{group_key}",
                        block.block_id
                    )),
                    Key::EditorDatabaseCalculate.t(self.locale),
                    hovered,
                    scale,
                    palette,
                ));
            }
        }
        labels
    }

    /// Shown while a live room has not delivered a page yet.
    fn render_status(
        &self,
        palette: &Palette,
        geometry: &block_flow::PageGeometry,
    ) -> impl IntoElement + use<> {
        fn no_page(locale: ui_i18n::Locale) -> (String, String) {
            (
                Key::EditorRoomStatusNoRoot.t(locale).to_string(),
                Key::EditorRoomStatusNoRootDetail.t(locale).to_string(),
            )
        }
        #[cfg(any(not(target_arch = "wasm32"), feature = "standalone-web"))]
        let (headline, detail) = self.room.as_ref().map_or_else(
            || no_page(self.locale),
            |room| room.status_text(self.locale),
        );
        #[cfg(all(target_arch = "wasm32", not(feature = "standalone-web")))]
        let (headline, detail) = no_page(self.locale);
        div()
            .absolute()
            .left(px(geometry.column_x))
            .top(px(block_flow::TITLE_PADDING_Y))
            .w(px(geometry.column_width))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .snapshot(
                ui::snap_id!("page.status"),
                Some(ui::snap_id!("{PAGE_SURFACE_ID}")),
            )
            .snapshot_text(headline.clone())
            .child(
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(headline),
            )
            .child(
                div()
                    .text_size(px(14.0))
                    .text_color(palette.text_secondary)
                    .child(detail),
            )
    }
}
