//! Mind map style menu above `chrome.edgeless_toolbar` (BlockSuite `0.27.5` `mindmap-menu.ts`):
//! the four styles in toolbar order. A press on the canvas then places the chosen style.

use blocksuite_playground_doc::read::MindmapStyle;
use ui::{AnyElement, Context, Div, Hsla, MouseButton, canvas, div, prelude::*, px, rgb};
use ui_tokens::icons;

use crate::i18n::{Key, Locale};
use crate::overlays::anchored_tooltip_above;
use crate::theme::IconPaint;

use super::{
    BAR_INNER_INSET, BAR_PAD, BAR_RADIUS, BTN_GAP, BTN_RADIUS, EDGELESS_VIEWPORT_ID, EdgelessTool,
    EdgelessToolbarHost, Palette, active_pill_opacity,
};

/// Styles in the order of `getMindMaps` (`assets.ts`).
pub(in crate::edgeless) const MINDMAP_STYLES: [(MindmapStyle, &str, &str, Key); 4] = [
    (
        MindmapStyle::One,
        "style_1",
        "s1",
        Key::EditorMindmapStyleStyle1,
    ),
    (
        MindmapStyle::Four,
        "style_4",
        "s4",
        Key::EditorMindmapStyleStyle4,
    ),
    (
        MindmapStyle::Three,
        "style_3",
        "s3",
        Key::EditorMindmapStyleStyle3,
    ),
    (
        MindmapStyle::Two,
        "style_2",
        "s2",
        Key::EditorMindmapStyleStyle2,
    ),
];

pub(in crate::edgeless) const MINDMAP_PREVIEW_SIZE: (f32, f32) = (64.0, 48.0);

const STROKE: f32 = 1.5;

fn figure_part(x: f32, y: f32, width: f32, height: f32) -> Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(width))
        .h(px(height))
}

fn branch(y: f32, color: Hsla, rounded: bool) -> Div {
    let edge = px(STROKE);
    if y == 24.0 {
        return figure_part(22.0, y - 0.75, 24.0, STROKE).bg(color);
    }
    let radius = px(if rounded { 5.0 } else { 0.0 }).into();
    let middle = (24.0 + y) / 2.0;
    let bend_height = (middle - y).abs() + STROKE;
    let mut root_bend = figure_part(22.0, middle.min(24.0) - 0.75, 12.5, bend_height)
        .border_r(edge)
        .border_color(color);
    let mut leaf_bend = figure_part(33.0, middle.min(y) - 0.75, 13.0, bend_height)
        .border_l(edge)
        .border_color(color);
    if y < 24.0 {
        root_bend = root_bend.border_b(edge);
        root_bend.style().corner_radii.bottom_right = Some(radius);
        leaf_bend = leaf_bend.border_t(edge);
        leaf_bend.style().corner_radii.top_left = Some(radius);
    } else {
        root_bend = root_bend.border_t(edge);
        root_bend.style().corner_radii.top_right = Some(radius);
        leaf_bend = leaf_bend.border_b(edge);
        leaf_bend.style().corner_radii.bottom_left = Some(radius);
    }
    div().absolute().inset_0().child(root_bend).child(leaf_bend)
}

fn hand_lettered_node(mut node: Div, width: f32, height: f32, color: Hsla) -> Div {
    const STROKE_POINTS: [f32; 14] = [
        2.0, 0.8, -0.8, -2.7, -2.5, 0.4, 1.4, -0.2, -1.7, -0.7, 0.9, 0.2, -0.3, 0.5,
    ];
    let step = (width - 3.5) / (STROKE_POINTS.len() - 1) as f32;
    for (column, pair) in STROKE_POINTS.windows(2).enumerate() {
        let x = 1.25 + column as f32 * step;
        let y = height * 0.5 + pair[0].min(pair[1]) - STROKE * 0.5;
        node = node.child(
            figure_part(x, y, step + 0.45, (pair[1] - pair[0]).abs() + STROKE)
                .rounded(px(0.5))
                .bg(color),
        );
    }
    node
}

/// Draw the same right-facing tree for each style. The style sets the nodes and connectors.
pub(in crate::edgeless) fn mindmap_style_preview(style: MindmapStyle, palette: &Palette) -> Div {
    let pink = rgb(0xe660a4).into();
    let blue = rgb(0x84cfff);
    let yellow = rgb(0xffd338).into();
    let branch_colors = match style {
        MindmapStyle::One | MindmapStyle::Four => {
            [rgb(0x6e52df).into(), pink, rgb(0xff8c38).into()]
        }
        MindmapStyle::Two => [palette.text_primary; 3],
        MindmapStyle::Three => [yellow; 3],
    };
    let (w, h) = MINDMAP_PREVIEW_SIZE;
    let mut figure = div().relative().w(px(w)).h(px(h)).flex_shrink(0.0);
    for (y, color) in [10.0, 24.0, 38.0].into_iter().zip(branch_colors) {
        figure = figure.child(branch(y, color, style != MindmapStyle::Two));
    }
    for (index, (x, y, w, h)) in [
        (5.5, 17.0, 18.5, 14.0),
        (42.5, 5.0, 16.0, 10.0),
        (42.5, 19.0, 16.0, 10.0),
        (42.5, 33.0, 16.0, 10.0),
    ]
    .into_iter()
    .enumerate()
    {
        let root = index == 0;
        let node = figure_part(x, y, w, h).rounded(px(if root { 3.0 } else { 2.5 }));
        let node = match style {
            MindmapStyle::One => node
                .border(px(STROKE))
                .border_color(if root {
                    blue.into()
                } else {
                    branch_colors[index - 1]
                })
                .bg(palette.panel),
            MindmapStyle::Two => node
                .rounded(px(1.5))
                .border(px(STROKE))
                .border_color(palette.text_primary)
                .bg(if root { rgb(0xffc46b) } else { blue }),
            MindmapStyle::Three => node.border(px(STROKE)).border_color(yellow).bg(if root {
                yellow
            } else {
                palette.panel
            }),
            MindmapStyle::Four => {
                hand_lettered_node(node.bg(palette.panel), w, h, palette.text_primary)
            }
        };
        figure = figure.child(node);
    }
    figure
}

pub(super) fn build_mindmap_menu<V: EdgelessToolbarHost>(
    active: MindmapStyle,
    active_tool: EdgelessTool,
    viewport_width: f32,
    bottom: f32,
    palette: &Palette,
    shadows: Vec<ui::BoxShadow>,
    locale: Locale,
    cx: &mut Context<V>,
) -> AnyElement {
    let count = (MINDMAP_STYLES.len() + 1) as f32;
    let divider_w = 5.0_f32 + BTN_GAP;
    let natural_width = count * MINDMAP_PREVIEW_SIZE.0
        + (count - 1.0) * BTN_GAP
        + divider_w
        + 2.0 * BAR_INNER_INSET;
    let max_width = (viewport_width - 16.0).max(MINDMAP_PREVIEW_SIZE.0 + 2.0 * BAR_INNER_INSET);
    let width = natural_width.min(max_width);
    let left = ((viewport_width - width) * 0.5).max(8.0).round();
    let hover_bg = palette.hover;
    let active_bg = palette.brand.opacity(active_pill_opacity(palette.theme));
    let panel_bg = palette
        .theme
        .css_color("--affine-background-overlay-panel-color")
        .unwrap_or(palette.panel);
    let mut menu = div()
        .absolute()
        .left(px(left))
        .bottom(px(bottom.round()))
        .w(px(width))
        .p(px(BAR_PAD))
        .rounded(px(BAR_RADIUS))
        .bg(panel_bg)
        .border_1()
        .border_color(palette.border)
        .cursor_default()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(BTN_GAP))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .snapshot(
            ui::snap_id!("chrome.edgeless_toolbar.mindmap_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );
    if !shadows.is_empty() {
        menu = menu.shadow(shadows.into());
    }
    let mindmap_tip = Key::EditorSlashMenuMindMap.t(locale);
    for (style, id, _, label) in MINDMAP_STYLES {
        let label = label.t(locale);
        let selected = matches!(active_tool, EdgelessTool::Mindmap(_)) && style == active;
        let item = div()
            .id(id)
            .w(px(MINDMAP_PREVIEW_SIZE.0))
            .h(px(MINDMAP_PREVIEW_SIZE.1))
            .rounded(px(BTN_RADIUS))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when(selected, |el| el.bg(active_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.edgeless_select_tool(EdgelessTool::Mindmap(style), window, cx);
                }),
            )
            .snapshot(
                ui::snap_id!("chrome.edgeless_toolbar.mindmap.{id}"),
                Some(ui::snap_id!("chrome.edgeless_toolbar.mindmap_menu")),
            )
            .snapshot_text(label)
            .child(mindmap_style_preview(style, palette));
        menu = menu.child(anchored_tooltip_above(
            item,
            mindmap_tip,
            Some("M"),
            palette,
            ui::snap_id!("chrome.edgeless_toolbar.mindmap.{id}.tooltip"),
            Some(ui::snap_id!("chrome.edgeless_toolbar.mindmap_menu")),
        ));
    }

    // Thin vertical divider separating mindmap style cards from the Text tool (`mindmap-menu.ts`).
    menu = menu.child(div().w(px(1.0)).h(px(48.0)).mx(px(2.0)).bg(palette.border));

    // Text tool inside the Others/Mindmap menu (matching JS `edgeless-text-menu` slot in `Others`).
    let text_label = Key::EditorEdgelessToolbarToolEdgelessText.t(locale);
    let text_selected = active_tool == EdgelessTool::Text;
    let text_icon_color = if text_selected {
        palette.brand
    } else {
        palette.icon
    };
    let text_item = div()
        .id("edgeless-mindmap-menu-text")
        .w(px(MINDMAP_PREVIEW_SIZE.0))
        .h(px(MINDMAP_PREVIEW_SIZE.1))
        .rounded(px(BTN_RADIUS))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .when(text_selected, |el| el.bg(active_bg))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.edgeless_select_tool(EdgelessTool::Text, window, cx);
            }),
        )
        .snapshot(
            ui::snap_id!("chrome.edgeless_toolbar.mindmap.text"),
            Some(ui::snap_id!("chrome.edgeless_toolbar.mindmap_menu")),
        )
        .snapshot_text(text_label)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    IconPaint::from_def(&icons::ADD_TEXT).paint(
                        bounds,
                        text_icon_color,
                        window,
                        cx,
                    );
                },
            )
            .size(px(24.0)),
        );
    menu = menu.child(anchored_tooltip_above(
        text_item,
        text_label,
        Some("T"),
        palette,
        ui::snap_id!("chrome.edgeless_toolbar.mindmap.text.tooltip"),
        Some(ui::snap_id!("chrome.edgeless_toolbar.mindmap_menu")),
    ));

    menu.into_any_element()
}
