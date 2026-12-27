use std::collections::BTreeSet;

use blocksuite_playground_doc::read::BlockNode;
use ui::{App, ScaledPixels, TransformationMatrix, Window, point, px, size};

use crate::block_flow::{BlockFlow, BlockPaint, FlowInput, FlowLayout};

use super::{WorldRect, defaults::apply_edgeless_text_style, prop_bool, prop_f32};

#[derive(Clone, Copy)]
pub(crate) struct EdgelessTextGeometry {
    pub(crate) rect: WorldRect,
    pub(crate) scale: f32,
    pub(crate) rotate_deg: f32,
    pub(super) has_max_width: bool,
}

impl EdgelessTextGeometry {
    pub(crate) fn new(node: &BlockNode, rect: WorldRect) -> Self {
        Self {
            rect,
            scale: prop_f32(node, "prop:scale", 1.0).clamp(0.1, 10.0),
            rotate_deg: prop_f32(node, "prop:rotate", 0.0),
            has_max_width: prop_bool(node, "prop:hasMaxWidth", false),
        }
    }

    pub(super) fn min_width(self) -> f32 {
        (self.rect.w / self.scale).max(60.0)
    }

    pub(crate) fn layout(
        self,
        flow: &mut BlockFlow,
        node: &BlockNode,
        input: &FlowInput<'_>,
        window: &Window,
        scope: (usize, BTreeSet<String>),
    ) -> FlowLayout {
        apply_edgeless_text_style(flow, node, input.theme);
        let min_width = self.min_width();
        let (depth, visited) = scope;
        let width = if self.has_max_width {
            min_width
        } else {
            let mut measure = BlockFlow::new();
            apply_edgeless_text_style(&mut measure, node, input.theme);
            let measured = measure.layout_nodes_nested(
                &node.children,
                &FlowInput {
                    typography: None,
                    width: 10_000.0,
                    direction: ui::Direction::Ltr,
                    ..*input
                },
                window,
                depth,
                visited.clone(),
            );
            let natural_width = measured
                .blocks
                .iter()
                .filter_map(|b| {
                    b.body
                        .text
                        .as_ref()
                        .map(|t| b.x + t.x + t.layout.natural_width())
                })
                .fold(0.0_f32, f32::max);
            (natural_width + 16.0).max(min_width)
        };
        flow.layout_nodes_nested(
            &node.children,
            &FlowInput {
                typography: None,
                width,
                ..*input
            },
            window,
            depth,
            visited,
        )
    }

    pub(crate) fn fit(mut self, layout: &FlowLayout) -> Self {
        if !self.has_max_width {
            self.rect.w = self.rect.w.max((layout.width * self.scale).max(60.0));
        }
        self.rect.h = self.rect.h.max((layout.height * self.scale).max(26.0));
        self
    }

    pub(crate) fn transform(rect: WorldRect, scale: f32, rotate_deg: f32) -> TransformationMatrix {
        let (x, y) = (rect.x, rect.y);
        let (cx, cy) = rect.center();
        let scale = TransformationMatrix::unit()
            .translate(point(ScaledPixels(x), ScaledPixels(y)))
            .scale(size(scale, scale))
            .translate(point(ScaledPixels(-x), ScaledPixels(-y)));
        TransformationMatrix::unit()
            .translate(point(ScaledPixels(cx), ScaledPixels(cy)))
            .rotate(ui::radians(rotate_deg.to_radians()))
            .translate(point(ScaledPixels(-cx), ScaledPixels(-cy)))
            .compose(scale)
    }
}

pub(crate) fn paint_edgeless_text_blocks(
    rect: WorldRect,
    layout: &FlowLayout,
    window: &mut Window,
    cx: &mut App,
) {
    let state = BlockPaint::default();
    for block in &layout.blocks {
        let origin = point(px(rect.x + block.x), px(rect.y + block.y));
        block.body.paint(origin, &state, window, cx);
    }
}
