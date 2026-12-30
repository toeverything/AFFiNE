//! Secondary menus for `Frame` (including Native's preserved `Present` entry) and
//! narrow-viewport `More` overflow (`quick-tool-more` + folded senior tools).

use blocksuite_playground_doc::read::MindmapStyle;
use ui::{AnyElement, Context, Entity, MouseButton, canvas, div, prelude::*, px};
use ui_tokens::icons;

use crate::i18n::{Key, Locale};
use crate::overlays::toolbar_tooltip_colors;

use super::{
    BAR_PAD, BAR_RADIUS, BTN_RADIUS, EDGELESS_VIEWPORT_ID, EdgelessDefaults, EdgelessTool,
    EdgelessToolbarHost, FONT_SANS, IconPaint, Palette, ShapePreset, creation_panel,
    layout::ToolbarLayout, motion::EdgelessChromeMotionState,
};

fn menu_row<V: EdgelessToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    parent_snap: &ui::SnapshotId,
    label: &'static str,
    icon_name: &'static str,
    active: bool,
    palette: &Palette,
    on_press: impl Fn(&mut V, &mut ui::Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover = palette.hover;
    let fg = if active {
        palette.brand
    } else {
        palette.text_primary
    };
    let icon_color = if active { palette.brand } else { palette.icon };
    div()
        .id(id)
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .gap(px(8.0))
        .cursor_pointer()
        .font_family(FONT_SANS)
        .text_size(px(13.0))
        .text_color(fg)
        .when(active, |el| el.bg(hover))
        .hover(move |s| s.bg(hover))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_press(this, window, cx);
            }),
        )
        .snapshot(snap_id, Some(parent_snap.clone()))
        .snapshot_text(label)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::named(icon_name).paint(bounds, icon_color, window, cx);
                },
            )
            .size(px(18.0))
            .flex_shrink(0.0),
        )
        .child(label)
}

/// Secondary menu opened by the `Frame` quick tool.
///
/// Note: Native preserves `Start presentation` here (`chrome.edgeless_toolbar.frame_menu.present`)
/// connected to `EdgelessTool::Present` so narrow split panes without a topbar Present button keep
/// presentation reachable (in JS `0.27.5`, Present also lives in `frame-panel-header.ts:130`).
pub(super) fn build_frame_menu<V: EdgelessToolbarHost>(
    active_tool: EdgelessTool,
    viewport_width: f32,
    bottom: f32,
    motion: &Entity<EdgelessChromeMotionState>,
    palette: &Palette,
    shadows: Vec<ui::BoxShadow>,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    let parent = ui::snap_id!("chrome.edgeless_toolbar.frame_menu");
    let width = 180.0_f32.min((viewport_width - 16.0).max(120.0));
    let left = ((viewport_width - width) * 0.5).max(8.0).round();
    let m_frame = motion.clone();
    let m_present = motion.clone();

    let mut menu = div()
        .id("edgeless-frame-menu")
        .absolute()
        .left(px(left))
        .bottom(px(bottom.round()))
        .w(px(width))
        .p(px(BAR_PAD + 2.0))
        .rounded(px(BAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(2.0))
        .cursor_default()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(parent.clone(), Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")))
        .child(menu_row(
            "edgeless-frame-menu-frame",
            ui::snap_id!("chrome.edgeless_toolbar.frame_menu.frame"),
            &parent,
            Key::EditorEdgelessToolbarToolFrame.t(locale),
            icons::FRAME.name,
            active_tool == EdgelessTool::Frame,
            palette,
            move |this, window, cx| {
                m_frame.update(cx, |s, _| s.chrome.close_transient_menus());
                this.edgeless_select_tool(EdgelessTool::Frame, window, cx);
            },
            cx,
        ))
        .child(menu_row(
            "edgeless-frame-menu-present",
            ui::snap_id!("chrome.edgeless_toolbar.frame_menu.present"),
            &parent,
            Key::EditorEdgelessToolbarToolPresent.t(locale),
            icons::PRESENTATION.name,
            active_tool == EdgelessTool::Present,
            palette,
            move |this, window, cx| {
                m_present.update(cx, |s, _| s.chrome.close_transient_menus());
                this.edgeless_select_tool(EdgelessTool::Present, window, cx);
            },
            cx,
        ));

    if !shadows.is_empty() {
        menu = menu.shadow(shadows.into());
    }
    menu.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn compact_icon_btn<V: EdgelessToolbarHost>(
    id: &'static str,
    snap_id: ui::SnapshotId,
    parent_snap: &ui::SnapshotId,
    label: &'static str,
    icon_name: &'static str,
    active: bool,
    palette: &Palette,
    on_press: impl Fn(&mut V, &mut ui::Window, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> ui::Stateful<ui::Div> {
    let hover = palette.hover;
    let icon_color = if active { palette.brand } else { palette.icon };
    let (tip_bg, tip_fg) = toolbar_tooltip_colors(palette);
    let mut btn = div()
        .id(id)
        .w(px(28.0))
        .h(px(28.0))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(active, |el| el.bg(hover))
        .hover(move |s| s.bg(hover))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_press(this, window, cx);
            }),
        )
        .snapshot(snap_id, Some(parent_snap.clone()))
        .snapshot_text(label)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::named(icon_name).paint(bounds, icon_color, window, cx);
                },
            )
            .size(px(18.0)),
        );
    btn.interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            ui_kit::tooltip_bubble(label, tip_bg, tip_fg)
        }));
    btn
}

/// Narrow-viewport `More` overflow menu (`chrome.edgeless_toolbar.quick_more_menu`).
///
/// Surfaces every hidden quick tool (plus direct `Present` when `Frame` is hidden) and, on
/// ultra-narrow panes where senior pagination arrows are folded (`!layout.show_senior_nav`),
/// surfaces the senior tools so every authoring action remains reachable even at `160px`.
/// When vertical space above the toolbar/zoom stack is tight (e.g. `226x260` split panes or
/// `240x320` touch panes with a bottom safe area), switches the quick-tools section to a compact
/// single-row icon grid and caps height with vertical scroll so `Frame`/`Present` never clip.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_quick_more_menu<V: EdgelessToolbarHost>(
    active_tool: EdgelessTool,
    defaults: &EdgelessDefaults,
    layout: &ToolbarLayout,
    viewport_width: f32,
    viewport_height: f32,
    bottom: f32,
    motion: &Entity<EdgelessChromeMotionState>,
    palette: &Palette,
    shadows: Vec<ui::BoxShadow>,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    let parent = ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu");
    let width = 188.0_f32.min((viewport_width - 16.0).max(120.0));
    let left = ((viewport_width - width) * 0.5).max(8.0).round();
    let avail_h = (viewport_height - bottom.round() - 8.0).max(56.0);
    let compact_quick = avail_h < 216.0;

    let mut menu = div()
        .id("edgeless-quick-more-menu")
        .absolute()
        .left(px(left))
        .bottom(px(bottom.round()))
        .w(px(width))
        .p(px(BAR_PAD + 2.0))
        .rounded(px(BAR_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(2.0))
        .cursor_default()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(parent.clone(), Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")));
    menu.style().max_size.height = Some(px(avail_h).into());
    menu.style().overflow.y = Some(ui::Overflow::Scroll);

    // Hidden quick tools in priority order: 1=Frame (+Present), 2=Connector, 3=Link.
    let connector_icon = creation_panel::connector_mode_icon(defaults.connector.mode);
    let mut quick_items: Vec<(
        &'static str,
        ui::SnapshotId,
        &'static str,
        &'static str,
        bool,
        EdgelessTool,
    )> = Vec::with_capacity(4);
    if layout.visible_quick <= 1 {
        quick_items.push((
            "edgeless-more-frame",
            ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.frame"),
            Key::EditorEdgelessToolbarToolFrame.t(locale),
            icons::FRAME.name,
            active_tool == EdgelessTool::Frame,
            EdgelessTool::Frame,
        ));
        quick_items.push((
            "edgeless-more-present",
            ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.present"),
            Key::EditorEdgelessToolbarToolPresent.t(locale),
            icons::PRESENTATION.name,
            active_tool == EdgelessTool::Present,
            EdgelessTool::Present,
        ));
    }
    if layout.visible_quick <= 2 {
        quick_items.push((
            "edgeless-more-connector",
            ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.connector"),
            Key::EditorEdgelessToolbarToolConnector.t(locale),
            connector_icon,
            active_tool == EdgelessTool::Connector,
            EdgelessTool::Connector,
        ));
    }
    if layout.visible_quick <= 3 {
        quick_items.push((
            "edgeless-more-link",
            ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.link"),
            Key::EditorEdgelessToolbarToolLink.t(locale),
            icons::LINK.name,
            active_tool == EdgelessTool::Link,
            EdgelessTool::Link,
        ));
    }

    if compact_quick {
        let mut quick_grid = div().flex().flex_wrap().items_center().gap(px(4.0));
        for (id, snap, label, icon_name, active, target) in quick_items {
            let m = motion.clone();
            quick_grid = quick_grid.child(compact_icon_btn(
                id,
                snap,
                &parent,
                label,
                icon_name,
                active,
                palette,
                move |this, window, cx| {
                    m.update(cx, |s, _| s.chrome.close_transient_menus());
                    this.edgeless_select_tool(target, window, cx);
                },
                cx,
            ));
        }
        menu = menu.child(quick_grid);
    } else {
        for (id, snap, label, icon_name, active, target) in quick_items {
            let m = motion.clone();
            menu = menu.child(menu_row(
                id,
                snap,
                &parent,
                label,
                icon_name,
                active,
                palette,
                move |this, window, cx| {
                    m.update(cx, |s, _| s.chrome.close_transient_menus());
                    this.edgeless_select_tool(target, window, cx);
                },
                cx,
            ));
        }
    }

    // On ultra-narrow panes where senior pagination arrows were folded, expose all senior tools
    // in a compact icon grid so the overflow menu stays well within short viewport heights.
    if layout.dense_senior && !layout.show_senior_nav {
        menu = menu.child(div().my(px(2.0)).h(px(1.0)).w_full().bg(palette.border));
        let senior_items: [(
            &'static str,
            ui::SnapshotId,
            Key,
            &'static str,
            EdgelessTool,
        ); 6] = [
            (
                "edgeless-more-note",
                ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.note"),
                Key::EditorEdgelessToolbarToolNote,
                "NoteShadowDuotoneIcon",
                EdgelessTool::Note,
            ),
            (
                "edgeless-more-brush",
                ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.brush"),
                Key::EditorEdgelessToolbarToolPen,
                "PenIcon",
                EdgelessTool::Brush,
            ),
            (
                "edgeless-more-eraser",
                ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.eraser"),
                Key::EditorEdgelessToolbarToolEraser,
                icons::ERASER.name,
                EdgelessTool::Eraser,
            ),
            (
                "edgeless-more-shape",
                ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.shape"),
                Key::EditorEdgelessToolbarToolShape,
                "ShapeIcon",
                EdgelessTool::Shape(ShapePreset::Rect),
            ),
            (
                "edgeless-more-mindmap",
                ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.mindmap"),
                Key::EditorEdgelessToolbarToolOthers,
                "MindmapIcon",
                EdgelessTool::Mindmap(MindmapStyle::One),
            ),
            (
                "edgeless-more-text",
                ui::snap_id!("chrome.edgeless_toolbar.quick_more_menu.text"),
                Key::EditorEdgelessToolbarToolText,
                icons::ADD_TEXT.name,
                EdgelessTool::Text,
            ),
        ];
        let mut grid = div().flex().flex_wrap().items_center().gap(px(4.0));
        for (id, snap, key, icon_name, target) in senior_items {
            let m = motion.clone();
            let active = active_tool.lights(target);
            let label = key.t(locale);
            grid = grid.child(compact_icon_btn(
                id,
                snap,
                &parent,
                label,
                icon_name,
                active,
                palette,
                move |this, window, cx| {
                    m.update(cx, |s, _| {
                        s.chrome.close_transient_menus();
                    });
                    let chosen = match target {
                        EdgelessTool::Brush => {
                            if this.edgeless_active_tool() == EdgelessTool::Highlighter {
                                EdgelessTool::Highlighter
                            } else {
                                EdgelessTool::Brush
                            }
                        }
                        EdgelessTool::Shape(_) => {
                            EdgelessTool::Shape(this.edgeless_active_shape_type())
                        }
                        EdgelessTool::Mindmap(_) => {
                            EdgelessTool::Mindmap(this.edgeless_mindmap_style())
                        }
                        other => other,
                    };
                    this.edgeless_select_tool(chosen, window, cx);
                },
                cx,
            ));
        }
        menu = menu.child(grid);
    }

    if !shadows.is_empty() {
        menu = menu.shadow(shadows.into());
    }
    menu.into_any_element()
}
