//! Vector live preview for the Edgeless Mind Map default style and layout card.

use blocksuite_editor::edgeless::defaults::MindmapProps;
use blocksuite_playground_doc::read::{ColorValue, ConnectorMode, MindmapLayoutType, MindmapStyle};
use ui::{Div, Hsla, ParentElement, PathBuilder, Styled, canvas, div, point, px};
use ui_tokens::ThemeMode;

use super::{edgeless_controls::playground_theme, edgeless_preview::preview_stage};
use crate::DesktopPalette;

// `DefaultTheme.StrokeColorShortMap` v2 medium palette tokens from `@blocksuite/affine-model` (`0.27.5`),
// matching `blocksuite/crates/editor/src/surface/mindmap/mod.rs` and `mindmap/style.ts`.
const PURPLE: &str = "--affine-v2-edgeless-palette-medium-purpleMedium";
const MAGENTA: &str = "--affine-v2-edgeless-palette-medium-magentaMedium";
const ORANGE: &str = "--affine-v2-edgeless-palette-medium-orangeMedium";
const YELLOW: &str = "--affine-v2-edgeless-palette-medium-yellowMedium";
const GREEN: &str = "--affine-v2-edgeless-palette-medium-greenMedium";
const BLUE: &str = "--affine-v2-edgeless-palette-medium-blueMedium";
const TEAL_STYLE_ONE: &str = "#7ae2d5";
const TEAL_STYLE_THREE: &str = "#5cc7ba";
const ROOT_STROKE_STYLE_ONE: &str = "#53b2ef";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeRenderKind {
    Outlined,
    BrutalistCard,
    HandLettered,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MindmapStyleSpec {
    pub(super) connector_mode: ConnectorMode,
    pub(super) node_kind: NodeRenderKind,
    pub(super) root_fill: Hsla,
    pub(super) root_border: Option<Hsla>,
    pub(super) node_surface: Hsla,
    pub(super) ink: Hsla,
    pub(super) shadow_color: Option<Hsla>,
    pub(super) branch_colors: [Hsla; 6],
    pub(super) depth_colors: [Hsla; 3],
    pub(super) color_by_depth: bool,
}

fn resolve_css(mode: ThemeMode, token: &str, fallback: Hsla) -> Hsla {
    playground_theme(mode).css_color(token).unwrap_or(fallback)
}

fn resolve_themed(mode: ThemeMode, light: &str, dark: &str, fallback: Hsla) -> Hsla {
    playground_theme(mode)
        .resolve_color_value(&ColorValue::Themed {
            light: light.into(),
            dark: dark.into(),
        })
        .unwrap_or(fallback)
}

pub(super) fn mindmap_style_spec(
    style: MindmapStyle,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> MindmapStyleSpec {
    let purple = resolve_css(mode, PURPLE, palette.accent);
    let magenta = resolve_css(mode, MAGENTA, palette.accent);
    let orange = resolve_css(mode, ORANGE, palette.accent);
    let yellow = resolve_css(mode, YELLOW, palette.accent);
    let green = resolve_css(mode, GREEN, palette.accent);
    let blue = resolve_css(mode, BLUE, palette.accent);
    let teal1 = resolve_css(mode, TEAL_STYLE_ONE, palette.accent);
    let teal3 = resolve_css(mode, TEAL_STYLE_THREE, palette.accent);
    let root_stroke1 = resolve_css(mode, ROOT_STROKE_STYLE_ONE, palette.accent);
    let ink = resolve_themed(mode, "#000000", "#ffffff", palette.text_primary);

    match style {
        MindmapStyle::One => MindmapStyleSpec {
            connector_mode: ConnectorMode::Curve,
            node_kind: NodeRenderKind::Outlined,
            root_fill: palette.bg_surface,
            root_border: Some(root_stroke1),
            node_surface: palette.bg_surface,
            ink,
            shadow_color: None,
            branch_colors: [purple, magenta, orange, yellow, green, teal1],
            depth_colors: [root_stroke1, purple, magenta],
            color_by_depth: false,
        },
        MindmapStyle::Two => MindmapStyleSpec {
            connector_mode: ConnectorMode::Orthogonal,
            node_kind: NodeRenderKind::BrutalistCard,
            root_fill: yellow,
            root_border: Some(ink),
            node_surface: palette.bg_surface,
            ink,
            shadow_color: Some(ink),
            branch_colors: [ink; 6],
            depth_colors: [blue, teal1, yellow],
            color_by_depth: true,
        },
        MindmapStyle::Three => MindmapStyleSpec {
            connector_mode: ConnectorMode::Curve,
            node_kind: NodeRenderKind::Outlined,
            root_fill: yellow,
            root_border: None,
            node_surface: palette.bg_surface,
            ink,
            shadow_color: None,
            branch_colors: [yellow, green, teal3, yellow, green, teal3],
            depth_colors: [yellow, green, teal3],
            color_by_depth: true,
        },
        MindmapStyle::Four => MindmapStyleSpec {
            connector_mode: ConnectorMode::Curve,
            node_kind: NodeRenderKind::HandLettered,
            root_fill: ui::transparent_black(),
            root_border: None,
            node_surface: ui::transparent_black(),
            ink,
            shadow_color: None,
            branch_colors: [purple, magenta, orange, yellow, green, blue],
            depth_colors: [purple, magenta, orange],
            color_by_depth: false,
        },
    }
}

/// How much the preview tree grows over its layout to fill the stage.
const MINDMAP_PREVIEW_SCALE: f32 = 1.5;

#[derive(Clone, Copy)]
struct BranchNode {
    x: f32,
    y: f32,
    parent_x: f32,
    parent_y: f32,
    branch_idx: usize,
    depth: usize,
    half_w: f32,
    half_h: f32,
}

fn layout_nodes(
    layout: MindmapLayoutType,
    cx: f32,
    cy: f32,
    half_span: f32,
) -> (f32, Vec<BranchNode>) {
    match layout {
        MindmapLayoutType::Right => {
            let root_x = cx - half_span * 0.72;
            let l1_x = cx - half_span * 0.04;
            let l2_x = cx + half_span * 0.68;
            let l1_ys = [cy - 24.0, cy - 8.0, cy + 8.0, cy + 24.0];
            let mut nodes = Vec::with_capacity(6);
            for (idx, &y) in l1_ys.iter().enumerate() {
                nodes.push(BranchNode {
                    x: l1_x,
                    y,
                    parent_x: root_x + 18.0,
                    parent_y: cy,
                    branch_idx: idx,
                    depth: 1,
                    half_w: 14.0,
                    half_h: 5.0,
                });
            }
            for &(branch_idx, py, y) in &[(0, l1_ys[0], cy - 17.0), (3, l1_ys[3], cy + 17.0)] {
                nodes.push(BranchNode {
                    x: l2_x,
                    y,
                    parent_x: l1_x + 14.0,
                    parent_y: py,
                    branch_idx,
                    depth: 2,
                    half_w: 12.0,
                    half_h: 4.5,
                });
            }
            (root_x, nodes)
        }
        MindmapLayoutType::Left => {
            let root_x = cx + half_span * 0.72;
            let l1_x = cx + half_span * 0.04;
            let l2_x = cx - half_span * 0.68;
            let l1_ys = [cy - 24.0, cy - 8.0, cy + 8.0, cy + 24.0];
            let mut nodes = Vec::with_capacity(6);
            for (idx, &y) in l1_ys.iter().enumerate() {
                nodes.push(BranchNode {
                    x: l1_x,
                    y,
                    parent_x: root_x - 18.0,
                    parent_y: cy,
                    branch_idx: idx,
                    depth: 1,
                    half_w: 14.0,
                    half_h: 5.0,
                });
            }
            for &(branch_idx, py, y) in &[(0, l1_ys[0], cy - 17.0), (3, l1_ys[3], cy + 17.0)] {
                nodes.push(BranchNode {
                    x: l2_x,
                    y,
                    parent_x: l1_x - 14.0,
                    parent_y: py,
                    branch_idx,
                    depth: 2,
                    half_w: 12.0,
                    half_h: 4.5,
                });
            }
            (root_x, nodes)
        }
        MindmapLayoutType::Balance => {
            let root_x = cx;
            let l1_dx = half_span * 0.48;
            let l2_dx = half_span * 0.90;
            let ys = [cy - 22.0, cy, cy + 22.0];
            let mut nodes = Vec::with_capacity(8);
            for (i, &y) in ys.iter().enumerate() {
                nodes.push(BranchNode {
                    x: cx - l1_dx,
                    y,
                    parent_x: root_x - 18.0,
                    parent_y: cy,
                    branch_idx: i,
                    depth: 1,
                    half_w: 13.0,
                    half_h: 5.0,
                });
                nodes.push(BranchNode {
                    x: cx + l1_dx,
                    y,
                    parent_x: root_x + 18.0,
                    parent_y: cy,
                    branch_idx: i + 3,
                    depth: 1,
                    half_w: 13.0,
                    half_h: 5.0,
                });
            }
            nodes.push(BranchNode {
                x: cx - l2_dx,
                y: cy - 14.0,
                parent_x: cx - l1_dx - 13.0,
                parent_y: ys[0],
                branch_idx: 0,
                depth: 2,
                half_w: 11.0,
                half_h: 4.5,
            });
            nodes.push(BranchNode {
                x: cx + l2_dx,
                y: cy + 14.0,
                parent_x: cx + l1_dx + 13.0,
                parent_y: ys[2],
                branch_idx: 5,
                depth: 2,
                half_w: 11.0,
                half_h: 4.5,
            });
            (root_x, nodes)
        }
    }
}

fn paint_connector(
    from: (f32, f32),
    to: (f32, f32),
    mode: ConnectorMode,
    color: Hsla,
    window: &mut ui::Window,
) {
    let mid_x = (from.0 + to.0) * 0.5;
    let mut b = PathBuilder::stroke(px(1.75));
    b.move_to(point(px(from.0), px(from.1)));
    match mode {
        ConnectorMode::Orthogonal => {
            b.line_to(point(px(mid_x), px(from.1)));
            b.line_to(point(px(mid_x), px(to.1)));
            b.line_to(point(px(to.0), px(to.1)));
        }
        ConnectorMode::Curve | ConnectorMode::Straight => {
            b.cubic_bezier_to(
                point(px(to.0), px(to.1)),
                point(px(mid_x), px(from.1)),
                point(px(mid_x), px(to.1)),
            );
        }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

/// Draw a borderless hand-lettered node stroke matching `mindmap_menu.rs::hand_lettered_node`.
fn paint_hand_lettered(
    cx: f32,
    cy: f32,
    half_w: f32,
    stroke_w: f32,
    color: Hsla,
    window: &mut ui::Window,
) {
    const STROKE_POINTS: [f32; 14] = [
        2.0, 0.8, -0.8, -2.7, -2.5, 0.4, 1.4, -0.2, -1.7, -0.7, 0.9, 0.2, -0.3, 0.5,
    ];
    let left = cx - half_w + 1.5;
    let span = (half_w * 2.0 - 3.0).max(4.0);
    let step = span / (STROKE_POINTS.len() - 1) as f32;
    let mut b = PathBuilder::stroke(px(stroke_w));
    for (idx, &dy) in STROKE_POINTS.iter().enumerate() {
        let pt = point(px(left + idx as f32 * step), px(cy + dy));
        if idx == 0 {
            b.move_to(pt);
        } else {
            b.line_to(pt);
        }
    }
    if let Ok(path) = b.build() {
        window.paint_path(path, color);
    }
}

fn paint_node(
    cx: f32,
    cy: f32,
    half_w: f32,
    half_h: f32,
    color: Hsla,
    spec: MindmapStyleSpec,
    window: &mut ui::Window,
) {
    match spec.node_kind {
        NodeRenderKind::HandLettered => {
            paint_hand_lettered(cx, cy, half_w, 1.5, spec.ink, window);
        }
        NodeRenderKind::Outlined => {
            let rect = ui::Bounds::from_corners(
                point(px(cx - half_w), px(cy - half_h)),
                point(px(cx + half_w), px(cy + half_h)),
            );
            window.paint_quad(
                ui::fill(rect, spec.node_surface)
                    .corner_radii(px(4.5))
                    .border_widths(px(1.5))
                    .border_color(color),
            );
        }
        NodeRenderKind::BrutalistCard => {
            let rect = ui::Bounds::from_corners(
                point(px(cx - half_w), px(cy - half_h)),
                point(px(cx + half_w), px(cy + half_h)),
            );
            if let Some(shadow) = spec.shadow_color {
                let shadow_rect = ui::Bounds::from_corners(
                    point(px(cx - half_w + 2.0), px(cy - half_h + 2.0)),
                    point(px(cx + half_w + 2.0), px(cy + half_h + 2.0)),
                );
                window.paint_quad(ui::fill(shadow_rect, shadow).corner_radii(px(3.0)));
            }
            window.paint_quad(
                ui::fill(rect, color)
                    .corner_radii(px(3.0))
                    .border_widths(px(1.5))
                    .border_color(spec.ink),
            );
        }
    }
}

pub(super) fn mindmap_preview(
    mindmap: &MindmapProps,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Div {
    let spec = mindmap_style_spec(mindmap.style, mode, palette);
    let layout = mindmap.layout_type;
    let drawing = canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            // Scale the tree about the center so that it fills the `180px` stage.
            let k = MINDMAP_PREVIEW_SCALE;
            let half_span = ((f32::from(bounds.size.width) * 0.5 - 24.0) / k).clamp(60.0, 140.0);
            let (root_x, mut nodes) = layout_nodes(layout, cx, cy, half_span);
            let root_x = cx + (root_x - cx) * k;
            for node in &mut nodes {
                node.x = cx + (node.x - cx) * k;
                node.parent_x = cx + (node.parent_x - cx) * k;
                node.y = cy + (node.y - cy) * k;
                node.parent_y = cy + (node.parent_y - cy) * k;
                node.half_w *= k;
                node.half_h *= k;
            }

            for node in &nodes {
                let edge_x = if node.x >= node.parent_x {
                    node.x - node.half_w
                } else {
                    node.x + node.half_w
                };
                let connector_color = match spec.node_kind {
                    NodeRenderKind::BrutalistCard => spec.ink,
                    _ if spec.color_by_depth => {
                        spec.depth_colors[node.depth.saturating_sub(1).min(2)]
                    }
                    _ => spec.branch_colors[node.branch_idx % spec.branch_colors.len()],
                };
                paint_connector(
                    (node.parent_x, node.parent_y),
                    (edge_x, node.y),
                    spec.connector_mode,
                    connector_color,
                    window,
                );
            }
            for node in &nodes {
                let node_color = if spec.color_by_depth {
                    spec.depth_colors[node.depth.saturating_sub(1).min(2)]
                } else {
                    spec.branch_colors[node.branch_idx % spec.branch_colors.len()]
                };
                paint_node(
                    node.x,
                    node.y,
                    node.half_w,
                    node.half_h,
                    node_color,
                    spec,
                    window,
                );
            }

            if spec.node_kind == NodeRenderKind::HandLettered {
                paint_hand_lettered(root_x, cy, 18.0 * k, 2.0, spec.ink, window);
                return;
            }
            let root_rect = ui::Bounds::from_corners(
                point(px(root_x - 19.0 * k), px(cy - 8.5 * k)),
                point(px(root_x + 19.0 * k), px(cy + 8.5 * k)),
            );
            let root_radius = match spec.node_kind {
                NodeRenderKind::BrutalistCard => 3.0,
                NodeRenderKind::Outlined | NodeRenderKind::HandLettered => 5.0,
            };
            if let Some(shadow) = spec.shadow_color {
                let shadow_rect = ui::Bounds::from_corners(
                    point(px(root_x - 19.0 * k + 2.5), px(cy - 8.5 * k + 2.5)),
                    point(px(root_x + 19.0 * k + 2.5), px(cy + 8.5 * k + 2.5)),
                );
                window.paint_quad(ui::fill(shadow_rect, shadow).corner_radii(px(root_radius)));
            }
            let mut quad = ui::fill(root_rect, spec.root_fill).corner_radii(px(root_radius));
            if let Some(border) = spec.root_border {
                quad = quad.border_widths(px(1.75)).border_color(border);
            }
            window.paint_quad(quad);
        },
    )
    .size_full();
    preview_stage(palette, div().size_full().child(drawing))
}
