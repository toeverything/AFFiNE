//! Paint helpers of the Edgeless Note header, the Active Note frame, and the collapse fade.

use blocksuite_playground_doc::read::BlockNode;
use ui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Div, Edges, ElementId, FontWeight, Hsla,
    MouseButton, PathBuilder, Pixels, SharedString, Stateful, Window, canvas, div, point,
    prelude::*, px, size,
};

use crate::{
    PlaygroundTheme, PlaygroundView,
    edgeless::{self, SpatialItemInfo, SpatialItemKind},
    theme::{IconPaint, Palette},
};

const PAGE_HEADER_BUTTON: f32 = 32.0;
const FADE_MASK_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy)]
pub(super) struct ActiveNoteFrameStyle {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) card_r: f32,
    pub(super) extra: f32,
    pub(super) dark: bool,
}

#[derive(Clone, Copy)]
pub(super) struct NoteScreenGeometry {
    pub(super) sx: f32,
    pub(super) sy: f32,
    pub(super) sw: f32,
    pub(super) sh: f32,
    pub(super) scale: f32,
    pub(super) zoom: f32,
    pub(super) world_h: f32,
    pub(super) radius: f32,
}

pub(super) struct HeaderBarSpec<'a> {
    pub(super) id: ElementId,
    pub(super) block_id: &'a str,
    pub(super) readonly: bool,
    pub(super) bounds: (f32, f32, f32, f32),
    pub(super) scale: f32,
    pub(super) px_pad: f32,
    pub(super) title_size: f32,
    pub(super) icon_size: f32,
    pub(super) border_col: Hsla,
    pub(super) icon_name: &'static str,
    pub(super) title: &'a str,
    pub(super) title_color: Hsla,
    pub(super) bold: bool,
    pub(super) leading: Option<AnyElement>,
    pub(super) trailing: Vec<AnyElement>,
}

/// Element id of one header control: a static prefix and the hash of the block id.
pub(super) fn header_element_id(prefix: &'static str, id_hash: u64) -> ElementId {
    ElementId::NamedInteger(SharedString::new_static(prefix), id_hash)
}

pub(super) fn icon_canvas(icon_name: &'static str, size_px: f32, color: Hsla) -> AnyElement {
    let painter = move |bounds, (), window: &mut Window, cx: &mut ui::App| {
        IconPaint::named(icon_name).paint(bounds, color, window, cx);
    };
    canvas(|_, _, _| (), painter)
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .into_any_element()
}

pub(super) fn chevron_canvas(collapsed: bool, size_px: f32, color: Hsla) -> AnyElement {
    if collapsed {
        return icon_canvas("ArrowDownSmallIcon", size_px, color);
    }
    let painter = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut ui::App| {
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let mut pb = PathBuilder::stroke(px(1.6));
        pb.move_to(point(px(ox + w * 0.28), px(oy + h * 0.62)));
        pb.line_to(point(px(ox + w * 0.50), px(oy + h * 0.36)));
        pb.line_to(point(px(ox + w * 0.72), px(oy + h * 0.62)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    };
    canvas(|_, _, _| (), painter)
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .into_any_element()
}

pub(super) fn header_icon_button(
    id: impl Into<ElementId>,
    icon: (&'static str, Hsla),
    palette: &Palette,
    scale: f32,
    on_click: impl Fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) + 'static,
    cx: &mut Context<PlaygroundView>,
) -> Stateful<Div> {
    let hover_bg = palette.hover;
    let listener = cx.listener(move |this, _, window, cx| {
        cx.stop_propagation();
        on_click(this, window, cx);
    });
    let mut btn = div()
        .id(id)
        .w(px(PAGE_HEADER_BUTTON * scale))
        .h(px(PAGE_HEADER_BUTTON * scale))
        .flex_none()
        .rounded(px(4.0 * scale));
    btn = btn
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg));
    btn = btn
        .child(icon_canvas(icon.0, 24.0 * scale, icon.1))
        .on_mouse_down(MouseButton::Left, listener);
    btn
}

/// The title a header shows: the trimmed title, or `Untitled` when it is blank.
pub(super) fn header_title(title: &str) -> &str {
    match title.trim() {
        "" => "Untitled",
        trimmed => trimmed,
    }
}

/// The docked header bar. The caller adds the harness snapshot, so that release builds keep
/// no snapshot id text.
pub(super) fn docked_header_bar(
    spec: HeaderBarSpec<'_>,
    palette: &Palette,
    cx: &mut Context<PlaygroundView>,
) -> Stateful<Div> {
    let fw = if spec.bold {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::MEDIUM
    };
    let scale = spec.scale;
    let label = div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(px(spec.title_size * scale))
        .font_weight(fw)
        .text_color(spec.title_color)
        .truncate()
        .child(SharedString::from(header_title(spec.title)));
    let left_row = div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .overflow_hidden()
        .gap(px(4.0 * scale))
        .children(spec.leading)
        .child(icon_canvas(
            spec.icon_name,
            spec.icon_size * scale,
            palette.icon,
        ))
        .child(label);
    let right_row = (!spec.trailing.is_empty()).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.0 * scale))
            .children(spec.trailing)
    });
    let (fx, fy, fw, fh) = spec.bounds;
    let mut bar = div()
        .id(spec.id)
        .absolute()
        .left(px(fx))
        .top(px(fy))
        .w(px(fw))
        .h(px(fh));
    bar = bar
        .px(px(spec.px_pad * scale))
        .rounded(px(6.0 * scale))
        .bg(palette.panel.opacity(0.95));
    bar = bar
        .border(px(scale))
        .border_color(spec.border_col)
        .flex()
        .items_center()
        .gap(px(4.0 * scale))
        .child(left_row)
        .children(right_row);
    if !spec.readonly {
        let block_id = spec.block_id.to_string();
        bar = bar.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.handle_edgeless_header_bar_mouse_down(&block_id, window, cx);
            }),
        );
    }
    bar
}

pub(super) fn full_overlay_canvas<F>(painter: F) -> AnyElement
where
    F: Fn(Bounds<Pixels>, (), &mut Window, &mut ui::App) + 'static,
{
    canvas(|_, _, _| (), painter)
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .size_full()
        .into_any_element()
}

pub(super) fn note_resolved_fill(
    node: &BlockNode,
    theme: PlaygroundTheme,
    palette: &Palette,
) -> Hsla {
    node.props
        .get("prop:background")
        .and_then(|v| edgeless::resolve_edgeless_color(v, theme))
        .filter(|c| !c.is_transparent())
        .unwrap_or(palette.background)
}

pub(super) fn paint_active_note_frame(style: ActiveNoteFrameStyle) -> AnyElement {
    let painter = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut ui::App| {
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let bx = ox + f32::from(style.bounds.origin.x);
        let by = oy + f32::from(style.bounds.origin.y);
        let bw = f32::from(style.bounds.size.width);
        let bh = f32::from(style.bounds.size.height);
        let alphas: [f32; 4] = if style.dark {
            [0.24, 0.16, 0.09, 0.04]
        } else {
            [0.045, 0.032, 0.020, 0.010]
        };
        let mut prev = 0.0_f32;
        for (idx, alpha) in alphas.into_iter().enumerate() {
            let spread = style.extra * ((idx + 1) as f32 / 4.0);
            let rb = Bounds::new(
                point(px(bx - spread), px(by - spread)),
                size(px(bw + spread * 2.0), px(bh + spread * 2.0)),
            );
            window.paint_quad(ui::quad(
                rb,
                Corners::all(px(style.card_r + spread * 0.45)),
                ui::transparent_black(),
                Edges::all(px((spread - prev).max(0.5))),
                ui::hsla(0.0, 0.0, 0.0, alpha),
                BorderStyle::Solid,
            ));
            prev = spread;
        }
    };
    full_overlay_canvas(painter)
}

pub(super) fn paint_note_collapse_fade(geom: NoteScreenGeometry, note_bg: Hsla) -> AnyElement {
    let grad_h = FADE_MASK_HEIGHT.min(geom.sh * 0.45).round();
    let gx = (geom.sx + 1.0).round();
    let gy = (geom.sy + geom.sh - grad_h - 1.0).round();
    let gw = (geom.sw - 2.0).max(1.0).round();
    let corner_r = (geom.radius * geom.scale * geom.zoom).max(2.0);
    let painter = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut ui::App| {
        let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        let steps = 8_usize;
        let step_h = (grad_h / steps as f32).max(1.0);
        for i in 0..steps {
            let t = (i + 1) as f32 / steps as f32;
            let y = oy + gy + i as f32 * step_h;
            let h = if i + 1 == steps {
                (oy + gy + grad_h - y).max(1.0)
            } else {
                step_h + 0.5
            };
            let corners = if i + 1 == steps {
                Corners {
                    top_left: px(0.0),
                    top_right: px(0.0),
                    bottom_left: px(corner_r),
                    bottom_right: px(corner_r),
                }
            } else {
                Corners::all(px(0.0))
            };
            window.paint_quad(ui::quad(
                Bounds::new(point(px(ox + gx), px(y)), size(px(gw), px(h))),
                corners,
                note_bg.opacity(t * t * 0.96),
                Edges::all(px(0.0)),
                ui::transparent_black(),
                BorderStyle::Solid,
            ));
        }
    };
    full_overlay_canvas(painter)
}

impl PlaygroundView {
    pub(super) fn note_screen_geometry(
        &self,
        item: &SpatialItemInfo,
        radius: f32,
    ) -> NoteScreenGeometry {
        let origin = point(px(0.0), px(0.0));
        let tl = self
            .edgeless
            .camera
            .world_to_screen(point(px(item.rect.x), px(item.rect.y)), origin);
        let zoom = self.edgeless.camera.zoom;
        NoteScreenGeometry {
            sx: f32::from(tl.x),
            sy: f32::from(tl.y),
            sw: item.rect.w * zoom,
            sh: item.rect.h * zoom,
            scale: item.scale,
            zoom,
            world_h: (item.rect.h / item.scale.max(0.1)).max(1.0),
            radius,
        }
    }

    /// Screen rects of the Frame title pills that a docked Page Note header steps around.
    pub(super) fn frame_title_pill_rects(&self, zoom: f32) -> Vec<(f32, f32, f32, f32)> {
        let origin = point(px(0.0), px(0.0));
        self.edgeless
            .authoring
            .painted_items
            .iter()
            .filter(|item| item.kind == SpatialItemKind::Frame)
            .filter_map(|item| {
                let pill = item.title_pill_rect?;
                let tl = self
                    .edgeless
                    .camera
                    .world_to_screen(point(px(pill.x), px(pill.y)), origin);
                Some((
                    f32::from(tl.x),
                    f32::from(tl.y),
                    pill.w * zoom,
                    pill.h * zoom,
                ))
            })
            .collect()
    }
}
