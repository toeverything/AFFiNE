//! Add-node buttons and collapse badges for the Edgeless mindmap.

use blocksuite_playground_doc::read::{MindmapLayoutType, MindmapStyle};
use ui::{
    AnyElement, Bounds, FontWeight, Motion, MotionCurve, Pixels, Point, canvas, div, point,
    prelude::*, px, scheduler::Instant, size,
};
use ui_tokens::icons;

use crate::theme::{IconPaint, PlaygroundTheme};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessAuthoringState, EdgelessCamera, WorldRect, rotate_point_around,
};

const ADD_SIZE: f32 = 26.0;
const BACKGROUND_HOVER_MS: f64 = 300.0;
const ICON_HOVER_MS: f64 = 200.0;

struct ButtonHover {
    epoch: Instant,
    background: Motion,
    icon: Motion,
}

impl ButtonHover {
    fn new(epoch: Instant) -> Self {
        let rest = Motion::new(0.0, 0.0, MotionCurve::Linear, 0.0, 0.0);
        Self {
            epoch,
            background: rest,
            icon: rest,
        }
    }

    fn sample(&mut self, now: Instant, hovered: bool, reduce_motion: bool) -> (f32, f32, bool) {
        let ms = now.saturating_duration_since(self.epoch).as_secs_f64() * 1000.0;
        let target = if hovered { 1.0 } else { 0.0 };
        if reduce_motion {
            self.background = Motion::new(target, target, MotionCurve::Linear, ms, 0.0);
            self.icon = self.background;
        } else if self.background.to != target {
            self.background = self.background.reanchor(ms, target, BACKGROUND_HOVER_MS);
            self.icon = self.icon.reanchor(ms, target, ICON_HOVER_MS);
        }
        (
            self.background.value_at(ms) as f32,
            self.icon.value_at(ms) as f32,
            !self.background.is_finished(ms) || !self.icon.is_finished(ms),
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct MindmapNodeControls {
    pub direction: MindmapLayoutType,
    pub root: bool,
    pub child_count: usize,
    pub collapsed: bool,
    pub style: MindmapStyle,
    pub first_branch: usize,
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddDirection {
    East,
    West,
    South,
}

fn add_positions(node: MindmapNodeControls, zoom: f32) -> impl Iterator<Item = AddDirection> {
    use AddDirection::{East, South, West};
    [
        (node.direction != MindmapLayoutType::Left).then_some(East),
        (node.direction != MindmapLayoutType::Right && zoom < 1.5).then_some(West),
        (!node.root).then_some(South),
    ]
    .into_iter()
    .flatten()
}

fn add_center(
    rect: WorldRect,
    rotate: f32,
    pos: AddDirection,
    has_children: bool,
    zoom: f32,
) -> (f32, f32) {
    let (cx, cy) = rect.center();
    let gap = if has_children { 32.0 } else { 6.0 / zoom };
    let horizontal = gap + ADD_SIZE / (2.0 * zoom);
    let (x, y) = match pos {
        AddDirection::East => (rect.right() + horizontal, cy),
        AddDirection::West => (rect.x - horizontal, cy),
        AddDirection::South => (cx, rect.bottom() + (6.0 + ADD_SIZE / 2.0) / zoom),
    };
    rotate_point_around(x, y, cx, cy, rotate)
}

fn centered_rect(x: f32, y: f32, size: f32) -> WorldRect {
    WorldRect::new(x - size / 2.0, y - size / 2.0, size, size)
}

impl EdgelessAuthoringState {
    fn mindmap_add_controls(
        &self,
        camera: EdgelessCamera,
    ) -> impl Iterator<Item = (WorldRect, AddDirection, bool)> + '_ {
        let info = self.single_selected().filter(|item| {
            !item.locked
                && self.inline_edit.is_none()
                && self.gesture.is_none()
                && !self.space_pan
                && self.tool == super::EdgelessTool::Select
        });
        info.into_iter()
            .filter_map(|item| Some((item, *self.mindmap_branches.get(&item.id)?)))
            .flat_map(move |(item, node)| {
                add_positions(node, camera.zoom).map(move |pos| {
                    let (x, y) = add_center(
                        item.rect,
                        item.rotate_deg,
                        pos,
                        node.child_count > 0,
                        camera.zoom,
                    );
                    let center =
                        camera.world_to_screen(point(px(x), px(y)), point(px(0.0), px(0.0)));
                    let rotate = pos == AddDirection::West
                        || (pos == AddDirection::South
                            && node.direction == MindmapLayoutType::Left);
                    (
                        centered_rect(center.x.into(), center.y.into(), ADD_SIZE),
                        pos,
                        rotate,
                    )
                })
            })
    }

    pub fn hit_mindmap_add(
        &self,
        screen: Point<Pixels>,
        origin: Point<Pixels>,
        camera: EdgelessCamera,
    ) -> Option<bool> {
        let x = f32::from(screen.x - origin.x);
        let y = f32::from(screen.y - origin.y);
        self.mindmap_add_controls(camera)
            .find(|(rect, ..)| super::point_in_rotated_rect(x, y, *rect, 0.0))
            .map(|(_, pos, _)| pos != AddDirection::South)
    }

    pub(super) fn mindmap_buttons(
        &self,
    ) -> impl Iterator<Item = (&str, WorldRect, MindmapNodeControls)> {
        self.painted_items.iter().filter_map(move |item| {
            let node = *self.mindmap_branches.get(&item.id)?;
            let selected = self.selection.iter().next() == Some(&item.id);
            if node.child_count == 0
                || (!node.collapsed
                    && (item.locked
                        || self.inline_edit.is_some()
                        || self.tool != super::EdgelessTool::Select
                        || self.gesture.is_some()
                        || (self.hovered_item.as_ref() != Some(&item.id) && !selected)))
            {
                return None;
            }
            let size = if node.collapsed { 24.0 } else { 16.0 };
            let x = if node.direction == MindmapLayoutType::Left {
                item.rect.x - 6.0 - size / 2.0
            } else {
                item.rect.right() + 6.0 + size / 2.0
            };
            Some((
                &*item.id,
                centered_rect(x, item.rect.center().1, size),
                node,
            ))
        })
    }

    pub fn hit_mindmap_button(&self, x: f32, y: f32) -> Option<String> {
        self.mindmap_buttons()
            .find(|(_, rect, _)| super::point_in_rotated_rect(x, y, *rect, 0.0))
            .map(|(id, ..)| id.to_owned())
    }
}

pub(super) fn mindmap_control_elements(
    authoring: &EdgelessAuthoringState,
    camera: EdgelessCamera,
    viewport: WorldRect,
    theme: PlaygroundTheme,
) -> Vec<AnyElement> {
    let mut elements = Vec::new();
    let palette = theme.palette();
    let origin = point(px(0.0), px(0.0));
    let white = theme
        .css_var("--affine-pure-white")
        .unwrap_or(palette.on_accent);
    let styled_white = theme
        .css_var("--affine-v2-edgeless-palette-white")
        .unwrap_or(palette.background);
    for (id, world, node) in authoring.mindmap_buttons() {
        let pos = camera.world_to_screen(point(px(world.x), px(world.y)), origin);
        let s = world.w * camera.zoom;
        let rect = WorldRect::new(pos.x.into(), pos.y.into(), s, s);
        if !viewport.contains_rect(rect) {
            continue;
        }
        let is_square = node.style == MindmapStyle::Two;
        let (color, _, _) = crate::surface::mindmap::mindmap_branch_style(
            node.style,
            node.first_branch,
            node.depth,
        );
        let fill = theme.resolve_color_value(&color).unwrap_or(palette.brand);
        let radius = if node.collapsed {
            if is_square { 2.0 } else { 8.0 }
        } else {
            8.0
        };
        let badge = div()
            .absolute()
            .left(pos.x)
            .top(pos.y)
            .w(px(s))
            .h(px(s))
            .rounded(px(radius * camera.zoom))
            .when(!node.collapsed, |el| {
                el.bg(if is_square { styled_white } else { white })
                    .border(px(3.0 * camera.zoom))
                    .border_color(fill)
            })
            .when(node.collapsed, |el| {
                el.bg(fill)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.0 * camera.zoom))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if is_square { styled_white } else { white })
                    .child(node.child_count.to_string())
            })
            .cursor_pointer()
            .snapshot(
                ui::snap_id!("edgeless.mindmap.toggle.{id}"),
                Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
            );
        elements.push(badge.into_any_element());
    }
    let glyph: ui::Hsla = ui::rgb(0x77757d).into();
    let ui_white = theme
        .css_var("--affine-white")
        .unwrap_or(palette.background);
    let hover_border = theme.css_var("--affine-white-10").unwrap_or(palette.border);
    for (rect, direction, flipped) in authoring.mindmap_add_controls(camera) {
        if !viewport.contains_rect(rect) {
            continue;
        }
        let sibling = direction == AddDirection::South;
        let id = match direction {
            AddDirection::East => "edgeless.mindmap.add_child_right",
            AddDirection::West => "edgeless.mindmap.add_child_left",
            AddDirection::South => "edgeless.mindmap.add_sibling",
        };
        let icon = IconPaint::from_def(if sibling {
            &icons::SIBLING_NODE
        } else {
            &icons::SUB_NODE
        });
        let icon = if flipped {
            icon.rotated(std::f32::consts::PI)
        } else {
            icon
        };
        let p = palette;
        elements.push(
            div()
                .id(id)
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(ADD_SIZE))
                .h(px(ADD_SIZE))
                .rounded(px(ADD_SIZE / 2.0))
                .bg(ui_white)
                .border_1()
                .border_color(p.border)
                .shadow(theme.shadows("--affine-shadow-1").into())
                .hover(move |style| style.border_color(hover_border))
                .cursor_pointer()
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let now = cx.background_executor().now();
                            let hovered = bounds.contains(&window.mouse_position());
                            let reduce_motion = cx.reduce_motion();
                            let state =
                                window.use_keyed_state(id, cx, |_, _| ButtonHover::new(now));
                            state.update(cx, |state, _| state.sample(now, hovered, reduce_motion))
                        },
                        move |bounds, (background, tint, running), window, cx| {
                            if background > 0.0 {
                                let body = bounds.dilate(px(-1.0));
                                window.paint_quad(
                                    ui::fill(body, p.brand.opacity(background))
                                        .corner_radii(body.size.width / 2.0),
                                );
                            }
                            let icon_bounds =
                                Bounds::centered_at(bounds.center(), size(px(16.0), px(16.0)));
                            icon.paint(icon_bounds, glyph.blend(white.opacity(tint)), window, cx);
                            if running {
                                window.request_animation_frame();
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .snapshot(
                    ui::snap_id!("{id}"),
                    Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
                )
                .into_any_element(),
        );
    }
    elements
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mindmap_add_positions_match_layout_and_child_spacing() {
        use AddDirection::{East, South, West};
        for (direction, root, expected) in [
            (MindmapLayoutType::Left, true, &[West][..]),
            (MindmapLayoutType::Right, true, &[East][..]),
            (MindmapLayoutType::Balance, true, &[East, West][..]),
            (MindmapLayoutType::Left, false, &[West, South][..]),
            (MindmapLayoutType::Right, false, &[East, South][..]),
        ] {
            let node = MindmapNodeControls {
                direction,
                root,
                child_count: 1,
                collapsed: false,
                style: MindmapStyle::One,
                first_branch: 0,
                depth: 0,
            };
            assert_eq!(add_positions(node, 1.0).collect::<Vec<_>>(), expected);
            assert!(!add_positions(node, 1.5).any(|pos| pos == West));
        }
        let rect = WorldRect::new(10.0, 20.0, 120.0, 30.0);
        assert_eq!(add_center(rect, 0.0, West, true, 2.0), (-28.5, 35.0));
        assert_eq!(add_center(rect, 0.0, East, false, 1.0), (149.0, 35.0));
        assert_eq!(add_center(rect, 0.0, South, true, 1.0), (70.0, 69.0));
    }
}
