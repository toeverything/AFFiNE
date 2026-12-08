//! The shell, icon, and label of one sidebar row.

use std::f32::consts::FRAC_PI_2;

use ui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, RenderOnce, ScaledPixels,
    Styled, TransformationMatrix, ViewElement, Window, div, point, prelude::FluentBuilder as _, px,
    radians, svg,
};
use ui_kit::motion::CHEVRON_ROTATE;

use crate::{CHEVRON_DOWN_SVG, CHEVRON_RIGHT_SVG, DesktopFlexExt, DesktopPalette};

pub(super) fn indent(depth: usize) -> f32 {
    6.0 + depth as f32 * 20.0
}

fn disclosure(open: bool) -> &'static [u8] {
    if open {
        CHEVRON_DOWN_SVG
    } else {
        CHEVRON_RIGHT_SVG
    }
}

/// A disclosure arrow of `size` pixels. It turns from right (closed) to down (open). At rest it
/// paints the right or the down arrow without a transform.
pub(super) fn chevron(open: bool, size: f32, palette: DesktopPalette) -> AnyElement {
    ViewElement::new(Chevron {
        open,
        size,
        palette,
    })
    .into_any_element()
}

struct Chevron {
    open: bool,
    size: f32,
    palette: DesktopPalette,
}

impl RenderOnce for Chevron {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let target = if self.open { 1.0 } else { 0.0 };
        let (turn, active) = crate::motion::scalar("chevron", target, CHEVRON_ROTATE, window, app);
        if active {
            let arrow = icon_view(CHEVRON_RIGHT_SVG, self.palette).size(px(self.size));
            Rotated {
                child: arrow.into_any_element(),
                angle: turn * FRAC_PI_2,
            }
            .into_any_element()
        } else {
            icon_view(disclosure(self.open), self.palette)
                .size(px(self.size))
                .into_any_element()
        }
    }
}

/// Paints its child turned by `angle` radians around the center of the child.
struct Rotated {
    child: AnyElement,
    angle: f32,
}

impl Element for Rotated {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, app), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        self.child.prepaint(window, app);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        app: &mut App,
    ) {
        let center = bounds.center();
        let (x, y) = (f32::from(center.x), f32::from(center.y));
        let transform = TransformationMatrix::unit()
            .translate(point(ScaledPixels(x), ScaledPixels(y)))
            .rotate(radians(self.angle))
            .translate(point(ScaledPixels(-x), ScaledPixels(-y)));
        window.with_paint_transformation(transform, |window| self.child.paint(window, app));
    }
}

#[derive(Clone)]
pub(super) enum NodeIcon {
    Custom(crate::doc_store::ExplorerIconData),
    Doc(Option<crate::doc_store::ExplorerIconData>, &'static [u8]),
    Svg(&'static [u8]),
    Dot(u32),
}

/// The icon of a tree node, or its disclosure arrow when the node can expand and the pointer
/// is on its row.
pub(super) fn node_icon(
    icon: NodeIcon,
    expanded: Option<bool>,
    hovered: bool,
    palette: DesktopPalette,
) -> AnyElement {
    match (icon, expanded.filter(|_| hovered)) {
        (_, Some(open)) => chevron(open, 20.0, palette),
        (NodeIcon::Custom(icon), _) => {
            crate::workbench::page_header::doc_icon::doc_icon_or_palette(
                Some(&icon),
                crate::DOC_ICON_SVG,
                20.0,
                16.0,
                palette,
            )
        }
        (NodeIcon::Doc(c, fb), _) => crate::workbench::page_header::doc_icon::doc_icon_or_palette(
            c.as_ref(),
            fb,
            20.0,
            16.0,
            palette,
        ),
        (NodeIcon::Svg(svg), _) => icon_view(svg, palette).into_any_element(),
        (NodeIcon::Dot(color), _) => div()
            .size(px(20.0))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(10.0)).rounded(px(5.0)).bg(ui::rgb(color)))
            .into_any_element(),
    }
}

pub(super) fn icon_view(icon: &'static [u8], palette: DesktopPalette) -> ui::Svg {
    svg()
        .data(icon)
        .size(px(20.0))
        .flex_shrink(0.0)
        .text_color(palette.text_secondary)
}

pub(super) fn title_label(
    label: impl Into<ui::SharedString>,
    untitled: &'static str,
    palette: DesktopPalette,
) -> ui::Div {
    let label = label.into();
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(14.0))
        .text_color(palette.text_primary)
        .child(if label.is_empty() {
            ui::SharedString::new_static(untitled)
        } else {
            label
        })
}

/// Web paints hover and the active route with one color: `hoverOverlay` on navigation rows
/// and `--affine-hover-color` on tree nodes.
pub(super) fn row_shell(id: ui::ElementId, active: bool, highlight: Hsla) -> ui::Stateful<ui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .h(px(30.0))
        .flex_shrink(0.0)
        .px(px(6.0))
        .rounded(px(4.0))
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |s| s.bg(highlight))
        .when(active, |el| el.bg(highlight))
}

pub(crate) fn nav_row(
    id: impl Into<ui::SharedString>,
    icon: &'static [u8],
    label: impl Into<ui::SharedString>,
    active: bool,
    palette: DesktopPalette,
) -> ui::Stateful<ui::Div> {
    row_shell(id.into().into(), active, palette.hover_overlay)
        .child(icon_view(icon, palette))
        .child(title_label(label, "Untitled", palette))
}
