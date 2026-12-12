//! Paint helpers of the Edgeless Note header, the Active Note frame, and the collapse fade.

use blocksuite_editor::i18n::{Key, Locale};
use blocksuite_playground_doc::read::BlockNode;
use ui::{
    AnyElement, BorderStyle, Bounds, Context, Corners, Div, Edges, ElementId, Hsla, MouseButton,
    Pixels, SharedString, Stateful, Window, canvas, div, point, prelude::*, px, size,
};

use crate::{
    PlaygroundTheme, PlaygroundView,
    edgeless::{self, SpatialItemInfo},
    theme::{IconPaint, Palette, icons},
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
    slot: usize,
    pub(super) hover_enabled: bool,
    pub(super) sx: f32,
    pub(super) sy: f32,
    pub(super) sw: f32,
    pub(super) sh: f32,
    pub(super) scale: f32,
    pub(super) zoom: f32,
    pub(super) world_h: f32,
    pub(super) radius: f32,
}

impl NoteScreenGeometry {
    pub(super) fn accepts_press(self, view: &PlaygroundView, position: ui::Point<Pixels>) -> bool {
        let camera = view.edgeless.camera;
        let world = camera.screen_to_world(position, view.canvas_origin());
        view.edgeless
            .hit_test_layers(
                self.slot + 1..view.edgeless.authoring.painted_items.len(),
                world.x.into(),
                world.y.into(),
            )
            .is_none()
    }

    pub(super) fn block_press(
        self,
        cx: &Context<PlaygroundView>,
    ) -> impl Fn(&ui::MouseDownEvent, &mut Window, &mut ui::App) + 'static {
        cx.listener(move |view, event: &ui::MouseDownEvent, _, cx| {
            if self.accepts_press(view, event.position) {
                cx.stop_propagation();
            }
        })
    }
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
    let def = if collapsed {
        &icons::ARROW_DOWN_SMALL
    } else {
        &icons::ARROW_UP_SMALL
    };
    let painter = move |bounds, (), window: &mut Window, cx: &mut ui::App| {
        IconPaint::from_def(def).paint(bounds, color, window, cx);
    };
    canvas(|_, _, _| (), painter)
        .w(px(size_px))
        .h(px(size_px))
        .flex_none()
        .into_any_element()
}

pub(super) fn header_icon_button(
    id: impl Into<ElementId>,
    geom: NoteScreenGeometry,
    icon: (&'static str, Hsla),
    palette: &Palette,
    scale: f32,
    on_click: impl Fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) + 'static,
    cx: &mut Context<PlaygroundView>,
) -> Stateful<Div> {
    let hover_bg = palette.hover;
    let listener = cx.listener(move |this, event: &ui::ClickEvent, window, cx| {
        if !geom.accepts_press(this, event.position())
            || matches!(event, ui::ClickEvent::Mouse(mouse) if !geom.accepts_press(this, mouse.down.position))
        {
            return;
        }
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
        .when(geom.hover_enabled, |btn| {
            btn.cursor_pointer().hover(move |s| s.bg(hover_bg))
        })
        // The pointer can cross a covering edge without leaving the button.
        .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()));
    btn = btn
        .child(icon_canvas(icon.0, 24.0 * scale, icon.1))
        .on_mouse_down(MouseButton::Left, geom.block_press(cx))
        .on_click(listener);
    btn
}

pub(super) fn inline_header_row(
    id: ElementId,
    (x, y, width, height): (f32, f32, f32, f32),
    unit: f32,
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(width))
        .h(px(height))
        .px(px(8.0 * unit))
        .flex()
        .items_center()
        .gap(px(4.0 * unit))
}

/// The title a header shows: the trimmed title, or `Untitled` when it is blank.
pub(super) fn header_title(title: &str, locale: Locale) -> &str {
    match title.trim() {
        "" => Key::EditorCommonUntitled.t(locale),
        trimmed => trimmed,
    }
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
                Hsla::black().opacity(alpha),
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
        slot: usize,
        hover_enabled: bool,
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
            slot,
            hover_enabled,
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
}
