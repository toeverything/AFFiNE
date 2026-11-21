//! Floating 36 px Edgeless `Element Toolbar` anchored `top-start` above the selected rotated AABB
//! (flipping below while clearing south quick-connect arrows, or centered `top` when locked).

use blocksuite_playground_doc::read::PageSnapshot;
use ui::{AnyElement, Context, Window, div, point, prelude::*, px};
use ui_tokens::icons;

use crate::{
    block_flow::FlowRect,
    edgeless::{
        EdgelessCanvasState,
        canvas::{NOTE_ORDER_BADGE_GAP, NOTE_ORDER_BADGE_SIZE},
    },
    i18n::{Key, Locale},
    overlays::{PlacedPopover, PopoverSide},
    theme::{Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera, EdgelessElementAction,
    EdgelessElementToolbarHost, EdgelessMoreDocActions, ElementColorSlot, ElementSubMenu,
    SpatialItemKind,
    bar_items::append_per_type_items,
    color_popover::build_color_picker_pill,
    placement::{
        is_connector_only_selection, place_connector_toolbar_avoiding_obstacles, rects_overlap,
    },
    popovers::{build_sub_menu_pill, frame_title_clear_top, place_toolbar_rect},
    summarize_element_toolbar,
    widgets::{
        BAR_GAP, BAR_HEIGHT, BAR_PAD_X, BAR_RADIUS, BTN_SIZE, ICON_SIZE, SEP_W, custom_icon_btn,
        fit_text_btn_width, host_action_btn, icon_action_btn, isolate_floating_chrome,
        more_vertical_glyph, text_action_btn, token_icon, toolbar_chrome_tokens, toolbar_separator,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolbarTrigger {
    SubMenu(ElementSubMenu),
    Color(ElementColorSlot),
}

struct ToolbarItem {
    rect: FlowRect,
    trigger: Option<ToolbarTrigger>,
    element: AnyElement,
}

pub(super) struct ToolbarRow {
    width: f32,
    gap: f32,
    items: Vec<ToolbarItem>,
}

impl ToolbarRow {
    fn add(&mut self, width: f32, trigger: Option<ToolbarTrigger>, element: impl IntoElement) {
        let left = if self.items.is_empty() {
            0.0
        } else {
            self.width + self.gap
        };
        self.width = left + width;
        self.items.push(ToolbarItem {
            rect: FlowRect::new(left, 0.0, width, BAR_HEIGHT),
            trigger,
            element: element.into_any_element(),
        });
    }

    pub(super) fn push(&mut self, width: f32, element: impl IntoElement) {
        self.add(width, None, element);
    }

    pub(super) fn submenu(&mut self, menu: ElementSubMenu, width: f32, element: impl IntoElement) {
        self.add(width, Some(ToolbarTrigger::SubMenu(menu)), element);
    }

    pub(super) fn color(&mut self, slot: ElementColorSlot, width: f32, element: impl IntoElement) {
        self.add(width, Some(ToolbarTrigger::Color(slot)), element);
    }
}

/// Primary Page-visible root note header in screen coordinates, together with its block id.
fn primary_page_note_header(
    snapshot: &PageSnapshot,
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport: FlowRect,
) -> Option<(String, FlowRect)> {
    let note = EdgelessCanvasState::page_note(snapshot.root.as_ref()?)?;
    let item = authoring
        .painted_items
        .iter()
        .find(|item| item.kind == SpatialItemKind::Note && item.id == note.id)?;
    let origin = point(px(0.0), px(0.0));
    let tl = camera.world_to_screen(point(px(item.rect.x), px(item.rect.y)), origin);
    let w = item.rect.w * camera.zoom;
    let h = item.rect.h * camera.zoom;
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }

    let unit = item.scale * camera.zoom;
    let height = (EdgelessCanvasState::PAGE_NOTE_HEADER_HEIGHT * unit)
        .min(w)
        .min(h);
    let header = FlowRect::new(f32::from(tl.x), f32::from(tl.y), w, height);
    rects_overlap(header, viewport).then(|| (note.id.clone(), header))
}

/// The Page Note header uses the first Page-visible root note and the painted note geometry.
fn selected_page_note_header(
    snapshot: &PageSnapshot,
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport: FlowRect,
) -> Option<FlowRect> {
    let (note_id, header) = primary_page_note_header(snapshot, authoring, camera, viewport)?;
    let item = authoring
        .painted_items
        .iter()
        .find(|item| item.kind == SpatialItemKind::Note && item.id == note_id)?;
    let selected_parent = item
        .parent_group_id
        .as_deref()
        .is_some_and(|id| authoring.selection.contains(id));
    (authoring.selection.contains(&note_id) || selected_parent).then_some(header)
}

#[cfg(test)]
fn place_element_toolbar(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    anchor: FlowRect,
    header: Option<FlowRect>,
    viewport: FlowRect,
    width: f32,
    is_locked: bool,
) -> Option<PlacedPopover> {
    place_element_toolbar_inner(
        authoring, camera, anchor, header, None, viewport, width, is_locked,
    )
}

#[allow(clippy::too_many_arguments)]
fn place_element_toolbar_inner(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    anchor: FlowRect,
    header: Option<FlowRect>,
    unselected_page_note_header: Option<FlowRect>,
    viewport: FlowRect,
    width: f32,
    is_locked: bool,
) -> Option<PlacedPopover> {
    let vp_origin = point(px(0.0), px(0.0));
    let mut placed = place_toolbar_rect(
        authoring,
        camera,
        vp_origin,
        anchor,
        (width, BAR_HEIGHT),
        viewport,
        is_locked,
    );
    if is_connector_only_selection(authoring) {
        placed = place_connector_toolbar_avoiding_obstacles(
            authoring,
            camera,
            placed,
            anchor,
            viewport,
            width,
            unselected_page_note_header,
        );
    }
    let Some(header) = header.filter(|header| rects_overlap(*header, placed.rect)) else {
        return Some(placed);
    };

    const EDGE_MARGIN: f32 = 10.0;
    let top = viewport.y + EDGE_MARGIN;
    let bottom = viewport.bottom() - EDGE_MARGIN - BAR_HEIGHT;
    if top > bottom {
        return is_locked.then_some(placed);
    }

    let visible_top = header.y.max(viewport.y);
    let visible_bottom = header.bottom().min(viewport.bottom());
    let side_y = ((visible_top + visible_bottom - BAR_HEIGHT) / 2.0)
        .clamp(top, bottom)
        .round();
    let beside =
        [header.right() + EDGE_MARGIN, header.x - EDGE_MARGIN - width].map(|x| PlacedPopover {
            rect: FlowRect::new(x.round(), side_y, width, BAR_HEIGHT),
            ..placed
        });

    const BOTTOM_CONTROLS_CLEARANCE: f32 = 68.0;
    let (positions, side) = match placed.side {
        PopoverSide::Above => (
            [
                Some(viewport.bottom() - BOTTOM_CONTROLS_CLEARANCE - BAR_HEIGHT),
                Some(bottom),
            ],
            PopoverSide::Below,
        ),
        PopoverSide::Below => ([Some(top), None], PopoverSide::Above),
    };
    let opposite = positions.into_iter().flatten().map(|y| PlacedPopover {
        rect: FlowRect::new(placed.rect.x, y.round(), width, BAR_HEIGHT),
        side,
        flipped: side == PopoverSide::Below,
    });

    let mut fallback = None;
    for candidate in beside.into_iter().chain(opposite) {
        let rect = candidate.rect;
        if rect.x < viewport.x + EDGE_MARGIN
            || rect.right() > viewport.right() - EDGE_MARGIN
            || rect.y < top
            || rect.y > bottom
            || rects_overlap(header, rect)
        {
            continue;
        }
        if frame_title_clear_top(authoring, camera, vp_origin, rect).is_none() {
            return Some(candidate);
        }
        fallback.get_or_insert(candidate);
    }

    // Keep the unlock button available even when the header fills the viewport.
    fallback.or(is_locked.then_some(placed))
}

/// Build the floating Edgeless `Element Toolbar` and return `(element, hitboxes)` so the canvas
/// can isolate hover cursor and wheel/pointer events over the toolbar and any open sub-popover.
#[allow(clippy::too_many_arguments)]
pub fn build_edgeless_element_toolbar<V: EdgelessElementToolbarHost>(
    snapshot: &PageSnapshot,
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport_width: f32,
    viewport_height: f32,
    open_color_picker: Option<ElementColorSlot>,
    palette: &Palette,
    theme: PlaygroundTheme,
    can_download_blob: impl Fn(&str) -> bool,
    can_pick_attachments: bool,
    can_reload_attachment: bool,
    more_doc_actions: EdgelessMoreDocActions,
    host_actions: &[crate::overlays::HostAction],
    locale: Locale,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Option<(AnyElement, Vec<FlowRect>)> {
    if authoring.inline_edit.is_some() || authoring.gesture.is_some() {
        return None;
    }
    let sel_box = authoring.selection_world_aabb()?;
    if !sel_box
        .intersects(camera.visible_world_bounds(ui::size(px(viewport_width), px(viewport_height))))
    {
        return None;
    }
    let summary =
        summarize_element_toolbar(snapshot, authoring, theme, palette, can_download_blob)?;
    let anchor_box = summary.mindmap.as_ref().map_or(sel_box, |mm| {
        super::mindmap_toolbar_anchor_world_aabb(snapshot, authoring, mm, sel_box)
    });
    let vp_origin = point(px(0.0), px(0.0));
    let tl = camera.world_to_screen(point(px(anchor_box.x), px(anchor_box.y)), vp_origin);
    let br = camera.world_to_screen(
        point(px(anchor_box.right()), px(anchor_box.bottom())),
        vp_origin,
    );

    let single = authoring.single_selected();
    let has_quick_connect = !summary.is_locked
        && single.is_some_and(|s| s.kind == SpatialItemKind::Shape && !s.in_mindmap);
    let top_pad = if summary.is_locked {
        2.0
    } else if has_quick_connect {
        28.0
    } else if summary.has_frame_actions {
        30.0
    } else if summary.has_group_actions {
        22.0
    } else {
        2.0
    };
    let bottom_pad = if has_quick_connect { 38.0 } else { 0.0 };
    let vp_rect = FlowRect::new(0.0, 0.0, viewport_width, viewport_height);
    let header = selected_page_note_header(snapshot, authoring, camera, vp_rect);
    let unselected_note_header = if header.is_none() {
        primary_page_note_header(snapshot, authoring, camera, vp_rect).map(|(_, rect)| rect)
    } else {
        None
    };
    let anchor = FlowRect::new(
        f32::from(tl.x),
        f32::from(tl.y) - top_pad,
        (f32::from(br.x) - f32::from(tl.x)).max(2.0),
        (f32::from(br.y) - f32::from(tl.y)).max(2.0) + top_pad + bottom_pad,
    );
    let place = |width| {
        let place_for = |anchor| {
            place_element_toolbar_inner(
                authoring,
                camera,
                anchor,
                header,
                unselected_note_header,
                vp_rect,
                width,
                summary.is_locked,
            )
        };
        let mut placed = place_for(anchor)?;
        if let Some(header) = header.filter(|_| {
            authoring
                .single_selected()
                .is_some_and(|item| item.kind == SpatialItemKind::Note)
        }) {
            let badge = FlowRect::new(
                header.x,
                header.y - NOTE_ORDER_BADGE_GAP - NOTE_ORDER_BADGE_SIZE,
                NOTE_ORDER_BADGE_SIZE,
                NOTE_ORDER_BADGE_SIZE,
            );
            if rects_overlap(placed.rect, badge) {
                let shifted = FlowRect::new(
                    badge.right() + 10.0,
                    placed.rect.y,
                    placed.rect.w,
                    placed.rect.h,
                );
                let origin = point(px(0.0), px(0.0));
                if shifted.right() <= vp_rect.right() - 10.0
                    && frame_title_clear_top(authoring, camera, origin, shifted).is_none()
                {
                    placed.rect = shifted;
                } else {
                    let lifted =
                        FlowRect::new(anchor.x, badge.y, anchor.w, anchor.bottom() - badge.y);
                    placed = place_for(lifted)
                        .filter(|candidate| !rects_overlap(candidate.rect, badge))
                        .or(summary.is_locked.then_some(placed))?;
                }
            }
        }
        Some(placed)
    };

    let (panel_bg, border_col, shadows) = toolbar_chrome_tokens(palette, theme);
    let open_sub = authoring.open_sub_menu;

    let show_tooltips = open_sub.is_none() && open_color_picker.is_none();

    if summary.is_locked {
        let unlock_label = Key::EditorElementToolbarClickToUnlock.t(locale);
        let unlock_w = fit_text_btn_width(
            window,
            &unlock_label,
            &EdgelessElementAction::ToggleLock,
            false,
            118.0,
        );
        let placed = place(unlock_w + 2.0 * BAR_PAD_X + 2.0)?;
        let mut bar = isolate_floating_chrome(
            div()
                .absolute()
                .left(px(placed.rect.x))
                .top(px(placed.rect.y))
                .h(px(BAR_HEIGHT))
                .px(px(BAR_PAD_X))
                .rounded(px(BAR_RADIUS))
                .bg(panel_bg)
                .border(px(0.5))
                .border_color(border_col)
                .flex()
                .items_center(),
        )
        .snapshot(
            "chrome.edgeless_element_toolbar",
            Some(EDGELESS_VIEWPORT_ID),
        )
        .child(text_action_btn(
            "el-tb-unlock",
            ui::snap_id!("chrome.edgeless_element_toolbar.unlock"),
            unlock_label,
            unlock_w,
            false,
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::ToggleLock,
            cx,
        ));
        if !shadows.is_empty() {
            bar = bar.shadow(shadows.into());
        }
        return Some((
            div().size_full().child(bar).into_any_element(),
            vec![placed.rect],
        ));
    }

    let compact = viewport_width <= 560.0;
    let gap = if summary.has_connector_props {
        4.0
    } else if compact {
        6.0
    } else {
        BAR_GAP
    };
    let mut row = ToolbarRow {
        width: 0.0,
        gap,
        items: Vec::new(),
    };

    if !host_actions.is_empty() {
        for action in host_actions {
            let btn_w = action.toolbar_button_width(BTN_SIZE, ICON_SIZE, TYPOGRAPHY.font_xs_px);
            row.push(
                btn_w,
                host_action_btn(action, btn_w, show_tooltips, palette, cx),
            );
        }
        if summary.can_release_from_group
            || summary.can_wrap_frame
            || summary.can_group
            || summary.can_align
        {
            row.push(SEP_W, toolbar_separator(border_col));
        }
    }

    if summary.can_release_from_group {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-release-group",
                ui::snap_id!("chrome.edgeless_element_toolbar.release_from_group"),
                Key::EditorElementToolbarReleaseFromGroup.t(locale),
                icons::RELEASE_FROM_GROUP.name,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::ReleaseFromGroup,
                cx,
            ),
        );
    }
    if summary.can_wrap_frame {
        let label = Key::EditorElementToolbarFrame.t(locale);
        let width = fit_text_btn_width(
            window,
            &label,
            &EdgelessElementAction::WrapInFrame,
            false,
            66.0,
        );
        row.push(
            width,
            text_action_btn(
                "el-tb-wrap-frame",
                ui::snap_id!("chrome.edgeless_element_toolbar.frame"),
                label,
                width,
                false,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::WrapInFrame,
                cx,
            ),
        );
    }
    if summary.can_group {
        let label = Key::EditorElementToolbarGroup.t(locale);
        let width = fit_text_btn_width(window, &label, &EdgelessElementAction::Group, false, 66.0);
        row.push(
            width,
            text_action_btn(
                "el-tb-group",
                ui::snap_id!("chrome.edgeless_element_toolbar.group"),
                label,
                width,
                false,
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::Group,
                cx,
            ),
        );
    }
    if summary.can_align {
        const CHEVRON_SIZE: f32 = 16.0;
        const ALIGN_WIDTH: f32 = ICON_SIZE + CHEVRON_SIZE + 4.0;
        let color = if open_sub == Some(ElementSubMenu::Align) {
            palette.brand
        } else {
            palette.icon
        };
        row.submenu(
            ElementSubMenu::Align,
            ALIGN_WIDTH,
            custom_icon_btn(
                "el-tb-align",
                ui::snap_id!("chrome.edgeless_element_toolbar.align"),
                Key::EditorElementToolbarAlignObjects.t(locale),
                ALIGN_WIDTH,
                show_tooltips,
                palette,
                EdgelessElementAction::ToggleSubMenu(ElementSubMenu::Align),
                div()
                    .flex()
                    .items_center()
                    .child(token_icon(&icons::ALIGN_LEFT, ICON_SIZE, color))
                    .child(token_icon(&icons::ARROW_DOWN_SMALL, CHEVRON_SIZE, color)),
                cx,
            ),
        );
    }
    let start_width = row.width;
    let start_len = row.items.len();
    if start_len > 0 {
        row.push(SEP_W, toolbar_separator(border_col));
    }
    let type_start = row.items.len();
    append_per_type_items(
        &mut row,
        &summary,
        open_color_picker,
        open_sub,
        palette,
        panel_bg,
        can_pick_attachments,
        locale,
        window,
        cx,
    );
    if row.items.len() == type_start {
        row.items.truncate(start_len);
        row.width = start_width;
    }
    if !row.items.is_empty() {
        row.push(SEP_W, toolbar_separator(border_col));
    }
    if summary.can_draw_connector {
        row.push(
            BTN_SIZE,
            icon_action_btn(
                "el-tb-draw-connector",
                ui::snap_id!("chrome.edgeless_element_toolbar.draw_connector"),
                Key::EditorElementToolbarDrawConnector.t(locale),
                "ConnectorCIcon",
                false,
                show_tooltips,
                palette,
                EdgelessElementAction::DrawConnector,
                cx,
            ),
        );
    }
    row.push(
        BTN_SIZE,
        icon_action_btn(
            "el-tb-lock",
            ui::snap_id!("chrome.edgeless_element_toolbar.lock"),
            Key::EditorElementToolbarLock.t(locale),
            "LockIcon",
            false,
            show_tooltips,
            palette,
            EdgelessElementAction::ToggleLock,
            cx,
        ),
    );

    let more_width = gap * 2.0 + SEP_W + BTN_SIZE;
    let chrome_width = 2.0 * BAR_PAD_X + 1.0;
    let strip_width = row
        .width
        .min((viewport_width - 20.0 - chrome_width - more_width).max(0.0));
    let bar_width = strip_width + more_width + chrome_width;
    let placed = place(bar_width)?;
    let strip_x = placed.rect.x + 0.5 + BAR_PAD_X;
    let strip_y = placed.rect.y;
    let max_scroll = row.width - strip_width;
    let scroll = (max_scroll > 0.0).then(|| window.use_state(cx, |_, _| 0.0_f32));
    let scroll_offset = scroll
        .as_ref()
        .map_or(0.0, |position| position.read(cx).clamp(0.0, max_scroll));
    let visible =
        |rect: FlowRect| rect.x >= scroll_offset && rect.right() <= scroll_offset + strip_width;
    let active_trigger = open_color_picker.map(ToolbarTrigger::Color).or_else(|| {
        open_sub.map(|menu| {
            ToolbarTrigger::SubMenu(match menu {
                ElementSubMenu::NoteShadow => ElementSubMenu::NoteStyle,
                other => other,
            })
        })
    });
    let trigger_rect = row.items.iter().find_map(|item| {
        (active_trigger.is_some() && item.trigger == active_trigger && visible(item.rect)).then(
            || {
                FlowRect::new(
                    strip_x + item.rect.x - scroll_offset,
                    strip_y,
                    item.rect.w,
                    BAR_HEIGHT,
                )
            },
        )
    });

    let strip = div().w(px(strip_width)).flex_none();
    let strip = if let Some(scroll) = scroll {
        strip
            .h(px(BAR_HEIGHT - 1.0))
            .relative()
            .on_scroll(move |event, _, cx| {
                let delta = event.delta.pixel_delta(px(BTN_SIZE));
                let dx = if delta.x == px(0.0) && event.source == ui::ScrollSource::Pointer {
                    delta.y
                } else {
                    delta.x
                };
                scroll.update(cx, |offset, cx| {
                    let next = (*offset - f32::from(dx)).clamp(0.0, max_scroll);
                    if next != *offset {
                        *offset = next;
                        cx.notify();
                    }
                });
                cx.stop_propagation();
            })
            .children(
                row.items
                    .into_iter()
                    .filter(|item| visible(item.rect))
                    .map(|item| {
                        div()
                            .absolute()
                            .left(px(item.rect.x - scroll_offset))
                            .top(px(0.0))
                            .h(px(BAR_HEIGHT - 1.0))
                            .flex()
                            .items_center()
                            .child(item.element)
                    }),
            )
    } else {
        strip
            .flex()
            .items_center()
            .gap(px(gap))
            .children(row.items.into_iter().map(|item| item.element))
    };
    let more_trigger = FlowRect::new(
        strip_x + strip_width + gap * 2.0 + SEP_W,
        strip_y,
        BTN_SIZE,
        BAR_HEIGHT,
    );
    let mut bar = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(bar_width))
            .h(px(BAR_HEIGHT))
            .px(px(BAR_PAD_X))
            .rounded(px(BAR_RADIUS))
            .bg(panel_bg)
            .border(px(0.5))
            .border_color(border_col)
            .flex()
            .items_center()
            .gap(px(gap)),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar",
        Some(EDGELESS_VIEWPORT_ID),
    )
    .child(strip)
    .child(toolbar_separator(border_col));
    let more_icon_col = if open_sub == Some(ElementSubMenu::More) {
        palette.brand
    } else {
        palette.icon
    };
    bar = bar.child(custom_icon_btn(
        "el-tb-more",
        ui::snap_id!("chrome.edgeless_element_toolbar.more"),
        Key::EditorElementToolbarMore.t(locale),
        BTN_SIZE,
        show_tooltips,
        palette,
        EdgelessElementAction::ToggleSubMenu(ElementSubMenu::More),
        more_vertical_glyph(more_icon_col),
        cx,
    ));

    if !shadows.is_empty() {
        bar = bar.shadow(shadows.into());
    }

    let mut hitboxes = vec![placed.rect];
    let mut wrapper = div().size_full().child(bar);
    if let Some(slot) = open_color_picker
        && let Some(trigger) = trigger_rect
    {
        let (sub_el, sub_rect) = build_color_picker_pill(
            slot,
            &summary,
            authoring,
            trigger,
            viewport_width,
            viewport_height,
            palette,
            theme,
            locale,
            cx,
        );
        hitboxes.push(sub_rect);
        wrapper = wrapper.child(sub_el);
    } else if let Some(menu) = open_sub
        && let Some(trigger) = if menu == ElementSubMenu::More {
            Some(more_trigger)
        } else {
            trigger_rect
        }
        && let Some((sub_el, sub_rect)) = build_sub_menu_pill(
            menu,
            &summary,
            more_doc_actions,
            can_reload_attachment,
            trigger,
            viewport_width,
            viewport_height,
            palette,
            theme,
            locale,
            window,
            cx,
        )
    {
        hitboxes.push(sub_rect);
        wrapper = wrapper.child(sub_el);
    }
    Some((wrapper.into_any_element(), hitboxes))
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode, RichText};
    use serde_json::json;

    use crate::edgeless::{SpatialItemInfo, WorldRect};

    use super::*;

    fn painted_item(
        id: &str,
        kind: SpatialItemKind,
        rect: WorldRect,
        scale: f32,
    ) -> SpatialItemInfo {
        SpatialItemInfo {
            id: id.into(),
            kind,
            shape_type: None,
            surface_id: None,
            rect,
            rotate_deg: 0.0,
            index: String::new(),
            scale,
            stroke_width: 0.0,
            polyline: Vec::new(),
            frame_children: Vec::new(),
            group_children: Vec::new(),
            parent_group_id: None,
            title_pill_rect: None,
            locked: false,
            in_mindmap: false,
        }
    }

    fn note_snapshot(display_mode: NoteDisplayMode, collapsed_height: Option<f64>) -> PageSnapshot {
        let note = BlockNode {
            id: "note".into(),
            flavour: "affine:note".into(),
            version: None,
            props: [(
                "prop:edgeless".into(),
                json!({"collapse": collapsed_height.is_some(), "collapsedHeight": collapsed_height}),
            )]
            .into(),
            content: BlockContent::Note {
                display_mode,
                xywh: String::new(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            children: Vec::new(),
        };
        PageSnapshot {
            doc_id: "page".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "page".into(),
                flavour: "affine:page".into(),
                version: None,
                props: Default::default(),
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                children: vec![note],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn toolbar_clears_scaled_page_note_headers_and_flips_at_the_viewport_top() {
        let vp = FlowRect::new(0.0, 0.0, 800.0, 600.0);
        for ((zoom, scale, pan_y), (mode, collapsed), (header_y, toolbar_y)) in [
            (
                (0.5, 1.0, 0.0),
                (NoteDisplayMode::Both, None),
                (Some(100.0), 52.0),
            ),
            (
                (1.0, 1.0, 0.0),
                (NoteDisplayMode::Both, None),
                (Some(200.0), 152.0),
            ),
            (
                (1.5, 1.0, 0.0),
                (NoteDisplayMode::Both, None),
                (Some(300.0), 252.0),
            ),
            (
                (1.0, 1.5, 0.0),
                (NoteDisplayMode::Both, None),
                (Some(200.0), 152.0),
            ),
            (
                (1.0, 1.0, 0.0),
                (NoteDisplayMode::Both, Some(48.0)),
                (Some(200.0), 152.0),
            ),
            (
                (1.0, 1.0, 0.0),
                (NoteDisplayMode::Both, Some(90.0)),
                (Some(200.0), 152.0),
            ),
            (
                (1.0, 1.0, 0.0),
                (NoteDisplayMode::EdgelessOnly, None),
                (None, 152.0),
            ),
            (
                (1.0, 1.0, 135.0),
                (NoteDisplayMode::Both, None),
                (Some(65.0), 17.0),
            ),
            (
                (1.0, 1.0, 199.0),
                (NoteDisplayMode::Both, None),
                (Some(1.0), 131.0),
            ),
        ] {
            let camera = EdgelessCamera::new(0.0, pan_y, zoom);
            let snapshot = note_snapshot(mode, collapsed);
            let authoring = EdgelessAuthoringState {
                selection: ["note".into()].into(),
                painted_items: vec![painted_item(
                    "note",
                    SpatialItemKind::Note,
                    WorldRect::new(160.0, 200.0, 260.0, collapsed.unwrap_or(120.0) as f32),
                    scale,
                )]
                .into(),
                ..Default::default()
            };
            let bounds = authoring.selection_world_aabb().unwrap();
            let anchor = FlowRect::new(
                bounds.x * zoom,
                (bounds.y - pan_y) * zoom - 2.0,
                bounds.w * zoom,
                bounds.h * zoom + 2.0,
            );
            let header = selected_page_note_header(&snapshot, &authoring, camera, vp);
            assert_eq!(header.map(|h| h.y), header_y);
            let placed =
                place_element_toolbar(&authoring, camera, anchor, header, vp, 132.0, true).unwrap();
            assert_eq!(placed.rect.y, toolbar_y);
            assert_eq!(placed.flipped, pan_y > 150.0);
            assert!(!header.is_some_and(|header| rects_overlap(header, placed.rect)));
        }
    }

    #[test]
    fn secondary_page_note_has_no_header() {
        let mut snapshot = note_snapshot(NoteDisplayMode::Both, None);
        let children = &mut snapshot.root.as_mut().unwrap().children;
        let mut primary = children[0].clone();
        primary.id = "primary".into();
        children.insert(0, primary);

        let authoring = EdgelessAuthoringState {
            selection: ["note".into()].into(),
            painted_items: vec![painted_item(
                "note",
                SpatialItemKind::Note,
                WorldRect::new(160.0, 200.0, 260.0, 120.0),
                1.0,
            )]
            .into(),
            ..Default::default()
        };
        let vp = FlowRect::new(0.0, 0.0, 800.0, 600.0);
        assert!(
            selected_page_note_header(&snapshot, &authoring, EdgelessCamera::default(), vp)
                .is_none()
        );
    }

    #[test]
    fn mixed_selection_toolbar_uses_the_padded_selection_bounds() {
        let snapshot = note_snapshot(NoteDisplayMode::Both, None);
        let camera = EdgelessCamera::default();
        let vp = FlowRect::new(0.0, 0.0, 800.0, 600.0);
        for (other_kind, other_y, top_pad, toolbar_y) in [
            (SpatialItemKind::Shape, 240.0, 2.0, 152.0),
            (SpatialItemKind::Frame, 215.0, 30.0, 124.0),
            (SpatialItemKind::Group, 145.0, 22.0, 77.0),
            (SpatialItemKind::Shape, 130.0, 2.0, 82.0),
        ] {
            let authoring = EdgelessAuthoringState {
                selection: ["note".into(), "other".into()].into(),
                painted_items: vec![
                    painted_item(
                        "note",
                        SpatialItemKind::Note,
                        WorldRect::new(160.0, 200.0, 260.0, 120.0),
                        1.0,
                    ),
                    painted_item(
                        "other",
                        other_kind,
                        WorldRect::new(440.0, other_y, 100.0, 80.0),
                        1.0,
                    ),
                ]
                .into(),
                ..Default::default()
            };
            let bounds = authoring.selection_world_aabb().unwrap();
            let anchor = FlowRect::new(bounds.x, bounds.y - top_pad, bounds.w, bounds.h + top_pad);
            let header = selected_page_note_header(&snapshot, &authoring, camera, vp);
            let placed =
                place_element_toolbar(&authoring, camera, anchor, header, vp, 132.0, false)
                    .unwrap();
            assert_eq!(placed.rect.y, toolbar_y, "{other_kind:?}");
        }
    }
    fn place_note_toolbar(
        bounds: WorldRect,
        viewport: FlowRect,
        zoom: f32,
        collapsed_height: Option<f64>,
        locked: bool,
    ) -> (FlowRect, Option<PlacedPopover>) {
        let snapshot = note_snapshot(NoteDisplayMode::Both, collapsed_height);
        let camera = EdgelessCamera::new(0.0, 0.0, zoom);
        let authoring = EdgelessAuthoringState {
            selection: ["note".into()].into(),
            painted_items: vec![painted_item("note", SpatialItemKind::Note, bounds, 1.0)].into(),
            ..Default::default()
        };
        let header = selected_page_note_header(&snapshot, &authoring, camera, viewport).unwrap();
        let anchor = FlowRect::new(
            bounds.x * zoom,
            bounds.y * zoom - 2.0,
            bounds.w * zoom,
            bounds.h * zoom + 2.0,
        );
        let width = if locked { 132.0 } else { 283.0 };
        let placed = place_element_toolbar(
            &authoring,
            camera,
            anchor,
            Some(header),
            viewport,
            width,
            locked,
        );
        (header, placed)
    }

    fn assert_visible_toolbar(toolbar: FlowRect, header: FlowRect, viewport: FlowRect) {
        assert!(!rects_overlap(header, toolbar));
        assert!(toolbar.x >= viewport.x + 10.0);
        assert!(toolbar.y >= viewport.y + 10.0);
        assert!(toolbar.right() <= viewport.right() - 10.0);
        assert!(toolbar.bottom() <= viewport.bottom() - 10.0);
    }

    #[test]
    fn tall_note_toolbar_uses_the_top_anchor_when_the_header_is_inside() {
        for (viewport_w, viewport_h, note_y, note_h, zoom) in [
            (1280.0, 800.0, 72.0, 950.0, 1.0),
            (800.0, 600.0, 90.0, 500.0, 1.0),
            (800.0, 600.0, 90.0, 700.0, 1.0),
            (1280.0, 450.0, 64.0, 190.0, 2.0),
        ] {
            let viewport = FlowRect::new(0.0, 0.0, viewport_w, viewport_h);
            let bounds = WorldRect::new(60.0, note_y, 280.0, note_h);
            for locked in [false, true] {
                let (header, placed) = place_note_toolbar(bounds, viewport, zoom, None, locked);
                let placed = placed.unwrap();
                assert_eq!(placed.rect.bottom(), header.y - 12.0);
                assert_eq!(placed.side, PopoverSide::Above);
                assert_visible_toolbar(placed.rect, header, viewport);
            }
        }
    }

    #[test]
    fn inline_header_uses_a_side_anchor_when_vertical_space_is_blocked() {
        let viewport = FlowRect::new(0.0, 0.0, 800.0, 100.0);
        let bounds = WorldRect::new(60.0, 20.0, 280.0, 120.0);
        for locked in [false, true] {
            let (header, placed) = place_note_toolbar(bounds, viewport, 1.0, None, locked);
            let rect = placed.unwrap().rect;
            assert_eq!(rect.x, header.right() + 10.0);
            assert_visible_toolbar(rect, header, viewport);
        }
    }

    fn frame_with_title(id: &str, rect: WorldRect, title: WorldRect) -> SpatialItemInfo {
        let mut frame = painted_item(id, SpatialItemKind::Frame, rect, 1.0);
        frame.title_pill_rect = Some(title);
        frame
    }

    #[test]
    fn toolbar_skips_a_frame_title_above_the_note() {
        let authoring = EdgelessAuthoringState {
            painted_items: vec![frame_with_title(
                "frame",
                WorldRect::new(20.0, 86.0, 320.0, 70.0),
                WorldRect::new(20.0, 60.0, 160.0, 22.0),
            )]
            .into(),
            ..Default::default()
        };
        let camera = EdgelessCamera::default();
        let origin = point(px(0.0), px(0.0));
        let viewport = FlowRect::new(0.0, 0.0, 1280.0, 800.0);
        let header = FlowRect::new(60.0, 110.0, 280.0, 48.0);
        let anchor = FlowRect::new(60.0, 108.0, 280.0, 270.0);

        let placed = place_element_toolbar(
            &authoring,
            camera,
            anchor,
            Some(header),
            viewport,
            132.0,
            false,
        )
        .unwrap();
        assert_eq!(placed.rect.bottom(), 50.0);
        assert_eq!(placed.side, PopoverSide::Above);
        assert_visible_toolbar(placed.rect, header, viewport);
        assert!(frame_title_clear_top(&authoring, camera, origin, placed.rect).is_none());
    }

    #[test]
    fn toolbar_uses_the_first_clear_header_position_when_every_candidate_hits_a_frame() {
        let authoring = EdgelessAuthoringState {
            painted_items: vec![
                frame_with_title(
                    "left-frame",
                    WorldRect::new(40.0, 96.0, 150.0, 120.0),
                    WorldRect::new(40.0, 70.0, 100.0, 22.0),
                ),
                frame_with_title(
                    "right-frame",
                    WorldRect::new(440.0, 96.0, 190.0, 120.0),
                    WorldRect::new(440.0, 70.0, 100.0, 22.0),
                ),
            ]
            .into(),
            ..Default::default()
        };
        let camera = EdgelessCamera::default();
        let origin = point(px(0.0), px(0.0));
        let viewport = FlowRect::new(0.0, 0.0, 800.0, 180.0);
        let header = FlowRect::new(200.0, 0.0, 240.0, 192.0);
        let anchor = FlowRect::new(200.0, -2.0, 240.0, 194.0);
        let left = FlowRect::new(58.0, 72.0, 132.0, BAR_HEIGHT);
        assert_visible_toolbar(left, header, viewport);
        assert!(frame_title_clear_top(&authoring, camera, origin, left).is_some());

        let placed = place_element_toolbar(
            &authoring,
            camera,
            anchor,
            Some(header),
            viewport,
            132.0,
            false,
        )
        .unwrap();
        assert_eq!(placed.rect, FlowRect::new(450.0, 72.0, 132.0, BAR_HEIGHT));
        assert_visible_toolbar(placed.rect, header, viewport);
        assert!(frame_title_clear_top(&authoring, camera, origin, placed.rect).is_some());
    }

    #[test]
    fn folded_locked_note_uses_space_beside_a_viewport_height_header() {
        let viewport = FlowRect::new(0.0, 0.0, 800.0, 180.0);
        for (note_x, expected_toolbar_x) in [(50.0, 450.0), (130.0, 378.0)] {
            let bounds = WorldRect::new(note_x, 0.0, 60.0, 48.0);
            let (header, placed) = place_note_toolbar(bounds, viewport, 4.0, Some(48.0), true);
            let rect = placed.unwrap().rect;
            assert_eq!(rect.x, expected_toolbar_x);
            assert_visible_toolbar(rect, header, viewport);
        }
    }

    #[test]
    fn full_screen_header_keeps_the_unlock_action_available() {
        let viewport = FlowRect::new(0.0, 0.0, 800.0, 180.0);
        let bounds = WorldRect::new(0.0, 0.0, 200.0, 48.0);
        let (_, unlocked) = place_note_toolbar(bounds, viewport, 4.0, Some(48.0), false);
        assert!(unlocked.is_none());

        let (header, locked) = place_note_toolbar(bounds, viewport, 4.0, Some(48.0), true);
        let unlock = locked.unwrap().rect;
        assert!(rects_overlap(header, unlock));
        assert!(unlock.x >= viewport.x && unlock.right() <= viewport.right());
        assert!(unlock.y >= viewport.y && unlock.bottom() <= viewport.bottom());
    }

    #[test]
    fn selected_group_toolbar_clears_its_primary_note_header() {
        let camera = EdgelessCamera::default();
        let viewport = FlowRect::new(0.0, 0.0, 800.0, 600.0);
        let snapshot = note_snapshot(NoteDisplayMode::Both, None);
        let bounds = WorldRect::new(160.0, 200.0, 260.0, 120.0);
        let mut note = painted_item("note", SpatialItemKind::Note, bounds, 1.0);
        note.parent_group_id = Some("group".into());
        let mut group = painted_item("group", SpatialItemKind::Group, bounds, 1.0);
        group.group_children.push(note.id.clone());
        let authoring = EdgelessAuthoringState {
            selection: ["group".into()].into(),
            painted_items: vec![note, group].into(),
            ..Default::default()
        };
        let bounds = authoring.selection_world_aabb().unwrap();
        let anchor = FlowRect::new(bounds.x, bounds.y - 22.0, bounds.w, bounds.h + 22.0);
        let header = selected_page_note_header(&snapshot, &authoring, camera, viewport).unwrap();
        let placed = place_element_toolbar(
            &authoring,
            camera,
            anchor,
            Some(header),
            viewport,
            132.0,
            false,
        )
        .unwrap();
        assert_eq!(placed.rect.bottom(), header.y - 32.0);
        assert_visible_toolbar(placed.rect, header, viewport);
    }

    #[test]
    fn selected_mindmap_root_toolbar_clears_branch_children() {
        use blocksuite_playground_doc::{
            read::MindmapLayoutType,
            schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let camera = EdgelessCamera::default();
        let viewport = FlowRect::new(0.0, 0.0, 1280.0, 800.0);
        for (layout_type, layout_wire, child_rects) in [
            (
                MindmapLayoutType::Right,
                0,
                [
                    WorldRect::new(315.0, 132.5, 100.0, 35.0),
                    WorldRect::new(315.0, 182.5, 100.0, 35.0),
                    WorldRect::new(315.0, 232.5, 100.0, 35.0),
                ],
            ),
            (
                MindmapLayoutType::Left,
                1,
                [
                    WorldRect::new(80.0, 132.5, 100.0, 35.0),
                    WorldRect::new(80.0, 182.5, 100.0, 35.0),
                    WorldRect::new(80.0, 232.5, 100.0, 35.0),
                ],
            ),
            (
                MindmapLayoutType::Balance,
                2,
                [
                    WorldRect::new(560.0, 132.5, 100.0, 35.0),
                    WorldRect::new(140.0, 182.5, 100.0, 35.0),
                    WorldRect::new(560.0, 232.5, 100.0, 35.0),
                ],
            ),
        ] {
            let root_rect = WorldRect::new(300.0, 175.0, 145.0, 50.0);
            let mut page = PageDocSession::new("mm", 1).unwrap();
            page.add_block(
                "page",
                BlockSpec::Page {
                    title: String::new(),
                },
                None,
                None,
                1,
            )
            .unwrap();
            let surf = page.ensure_surface_block(2).unwrap();
            for (id, r) in [
                ("root", root_rect),
                ("c1", child_rects[0]),
                ("c2", child_rects[1]),
                ("c3", child_rects[2]),
            ] {
                page.add_surface_element(
                    &surf,
                    id,
                    "a1",
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: PageDocSession::format_xywh([
                            f64::from(r.x),
                            f64::from(r.y),
                            f64::from(r.w),
                            f64::from(r.h),
                        ]),
                        seed: 1,
                        filled: true,
                        text: None,
                    },
                    3,
                )
                .unwrap();
            }
            let node = |id: &str, idx: &str, parent: Option<&str>| {
                (
                    id.to_string(),
                    MindmapNodeSpec {
                        index: idx.into(),
                        parent: parent.map(str::to_string),
                        collapsed: false,
                    },
                )
            };
            page.add_surface_element(
                &surf,
                "mm",
                "a0",
                SurfaceElementSpec::Mindmap {
                    seed: 23,
                    style: 1,
                    layout_type: layout_wire,
                    children: vec![
                        node("root", "a0", None),
                        node("c1", "a0", Some("root")),
                        node("c2", "a1", Some("root")),
                        node("c3", "a2", Some("root")),
                    ],
                },
                4,
            )
            .unwrap();
            let snapshot = page.read_page_snapshot().unwrap();
            let authoring = EdgelessAuthoringState {
                selection: ["root".into()].into(),
                painted_items: vec![
                    painted_item("root", SpatialItemKind::Shape, root_rect, 1.0),
                    painted_item("c1", SpatialItemKind::Shape, child_rects[0], 1.0),
                    painted_item("c2", SpatialItemKind::Shape, child_rects[1], 1.0),
                    painted_item("c3", SpatialItemKind::Shape, child_rects[2], 1.0),
                ]
                .into(),
                ..Default::default()
            };
            let sel_box = authoring.selection_world_aabb().unwrap();
            let mm =
                crate::edgeless::element_toolbar::find_mindmap_for_node(&snapshot, "root").unwrap();
            let anchor_world = crate::edgeless::element_toolbar::mindmap_toolbar_anchor_world_aabb(
                &snapshot, &authoring, &mm, sel_box,
            );
            let anchor = FlowRect::new(
                anchor_world.x,
                anchor_world.y - 2.0,
                anchor_world.w,
                anchor_world.h + 2.0,
            );
            let placed =
                place_element_toolbar(&authoring, camera, anchor, None, viewport, 460.0, false)
                    .unwrap();
            for (idx, child) in child_rects.iter().enumerate() {
                let child_flow = FlowRect::new(child.x, child.y, child.w, child.h);
                assert!(
                    !rects_overlap(placed.rect, child_flow),
                    "{layout_type:?} toolbar {:?} overlapped child {idx} {:?}",
                    placed.rect,
                    child_flow
                );
            }
        }
    }
}
