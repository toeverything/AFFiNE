//! Paint helpers of the Edgeless Note header, the Active Note frame, and the collapse fade.

use blocksuite_editor::{
    i18n::{Key, Locale},
    overlays::toolbar_tooltip_colors,
};
use blocksuite_playground_doc::read::BlockNode;
use std::{cell::OnceCell, rc::Rc};
use ui::{
    AnyElement, App, BorderStyle, Bounds, Context, Corners, Div, Edges, Element, ElementId,
    GlobalElementId, Hsla, InspectorElementId, LayoutId, MouseButton, Pixels, Point, SharedString,
    Stateful, WeakEntity, Window, canvas, div, point, prelude::*, px, size,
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
        let (wx, wy): (f32, f32) = (world.x.into(), world.y.into());
        !view.edgeless.is_occluded_above(self.slot, wx, wy)
    }

    pub(super) fn sync_hover(
        self,
        view: &PlaygroundView,
        position: Point<Pixels>,
        visible: Bounds<Pixels>,
        has_hand_cursor: bool,
        cx: &mut Context<PlaygroundView>,
    ) {
        if view.edgeless.authoring.gesture.is_none()
            && (visible.contains(&position) && self.accepts_press(view, position))
                != has_hand_cursor
        {
            cx.notify();
        }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopHit {
    Slot(usize),
    FrameTitlePill,
}

pub(super) struct HeaderHover {
    view: WeakEntity<PlaygroundView>,
    viewport: Bounds<Pixels>,
    top_hit: OnceCell<Option<TopHit>>,
}

impl HeaderHover {
    pub(super) fn new(view: WeakEntity<PlaygroundView>, viewport: Bounds<Pixels>) -> Self {
        Self {
            view,
            viewport,
            top_hit: OnceCell::new(),
        }
    }

    fn has_hand_cursor(
        &self,
        slot: usize,
        control: Bounds<Pixels>,
        pointer: Point<Pixels>,
        resolve: impl FnOnce() -> Option<TopHit>,
    ) -> bool {
        control.contains(&pointer)
            && match self.top_hit.get_or_init(resolve) {
                None => true,
                Some(TopHit::Slot(top)) => *top <= slot,
                Some(TopHit::FrameTitlePill) => false,
            }
    }

    fn top_hit(&self, pointer: Point<Pixels>, cx: &App) -> Option<TopHit> {
        let view = self.view.upgrade()?;
        // Prepaint runs after the render update ends.
        let view = view.read(cx);
        let world = view
            .edgeless
            .camera
            .screen_to_world(pointer, view.canvas_origin());
        let (wx, wy): (f32, f32) = (world.x.into(), world.y.into());
        if view
            .edgeless
            .authoring
            .hit_test_frame_title_pill(wx, wy)
            .is_some()
        {
            return Some(TopHit::FrameTitlePill);
        }
        view.edgeless
            .hit_test_layer_slot(0..view.edgeless.authoring.painted_items.len(), wx, wy)
            .map(TopHit::Slot)
    }
}

pub(super) fn header_control(
    element: Stateful<Div>,
    geom: NoteScreenGeometry,
    hover: Option<&Rc<HeaderHover>>,
    palette: &Palette,
    tooltip: Option<&'static str>,
) -> AnyElement {
    let Some(hover) = hover else {
        return element.into_any_element();
    };
    HeaderControl {
        element,
        geom,
        hover: Rc::clone(hover),
        palette: *palette,
        tooltip,
    }
    .into_any_element()
}

// Use the laid out button bounds. The hover styles do not change layout.
struct HeaderControl {
    element: Stateful<Div>,
    geom: NoteScreenGeometry,
    hover: Rc<HeaderHover>,
    palette: Palette,
    tooltip: Option<&'static str>,
}

impl InteractiveElement for &mut HeaderControl {
    fn interactivity(&mut self) -> &mut ui::Interactivity {
        self.element.interactivity()
    }
}

impl Element for HeaderControl {
    type RequestLayoutState = <Stateful<Div> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Div> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.element)
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let geom = self.geom;
        let pointer = window.mouse_position();
        let visible = bounds
            .intersect(&self.hover.viewport)
            .intersect(&window.content_mask().bounds);
        let has_hand_cursor = self.hover.has_hand_cursor(geom.slot, visible, pointer, || {
            self.hover.top_hit(pointer, cx)
        });
        // An event can use this hitbox before the next frame.
        if has_hand_cursor {
            self.element.style().mouse_cursor = Some(ui::CursorStyle::PointingHand);
        }
        if has_hand_cursor || !visible.contains(&pointer) {
            let palette = self.palette;
            (&mut *self).hover(move |s| s.bg(palette.hover));
            if let Some(label) = self.tooltip {
                let (bg, fg) = toolbar_tooltip_colors(&palette);
                self.element
                    .interactivity()
                    .tooltip(ui_kit::static_tooltip(move |_, _| {
                        ui_kit::tooltip_bubble(label, bg, fg)
                    }));
            }
        }
        let view = self.hover.view.clone();
        self.element
            .interactivity()
            .on_mouse_move(move |event, _, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |view, cx| {
                        geom.sync_hover(view, event.position, visible, has_hand_cursor, cx);
                    });
                }
            });
        self.element
            .prepaint(id, inspector, bounds, state, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, request, prepaint, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use ui::AppContext;

    #[test]
    fn note_header_hover_queries_once_only_inside_a_visible_control() {
        let app = ui::Application::with_platform(ui::HeadlessPlatform::new(128, 128, 1.0))
            .run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
        app.update(|cx| {
            let view =
                cx.new(|cx| PlaygroundView::with_options(crate::PlaygroundOptions::default(), cx));
            let bounds = |x, w| Bounds::new(point(px(x), px(0.)), size(px(w), px(32.)));
            let pointer = point(px(12.), px(16.));
            let queries = Cell::new(0);
            let resolve = || {
                queries.set(queries.get() + 1);
                Some(TopHit::Slot(2))
            };
            let hover = HeaderHover::new(view.downgrade(), bounds(0., 128.));
            assert!(!hover.has_hand_cursor(0, bounds(30., 28.), pointer, resolve));
            let clipped = HeaderHover::new(view.downgrade(), bounds(30., 98.));
            assert!(!clipped.has_hand_cursor(
                0,
                bounds(0., 28.).intersect(&clipped.viewport),
                pointer,
                resolve,
            ));
            assert_eq!(queries.get(), 0);
            for (slot, enabled) in [(0, false), (2, true), (3, true)] {
                assert_eq!(
                    hover.has_hand_cursor(slot, bounds(0., 28.), pointer, resolve),
                    enabled
                );
            }
            assert_eq!(queries.get(), 1);

            // A Frame (`slot = 0`) title pill overlapping a Note (`slot = 1`) must return
            // `Some(TopHit::FrameTitlePill)` from `top_hit` so `has_hand_cursor(1, ...)` is false.
            let pill_screen = view.update(cx, |v, _| {
                use blocksuite_editor::edgeless::{SpatialItemInfo, SpatialItemKind, WorldRect};
                let pill = WorldRect::new(0.0, 0.0, 60.0, 22.0);
                let frame = SpatialItemInfo {
                    id: "frame-0".into(),
                    surface_id: None,
                    kind: SpatialItemKind::Frame,
                    shape_type: None,
                    rect: WorldRect::new(0.0, 26.0, 200.0, 120.0),
                    rotate_deg: 0.0,
                    index: "a0".into(),
                    scale: 1.0,
                    stroke_width: 0.0,
                    polyline: Vec::new(),
                    frame_children: Vec::new(),
                    group_children: Vec::new(),
                    parent_group_id: None,
                    title_pill_rect: Some(pill),
                    locked: false,
                    in_mindmap: false,
                    is_mindmap_container: false,
                };
                let note = SpatialItemInfo {
                    id: "note-1".into(),
                    surface_id: None,
                    kind: SpatialItemKind::Note,
                    shape_type: None,
                    rect: WorldRect::new(0.0, 0.0, 200.0, 120.0),
                    rotate_deg: 0.0,
                    index: "a5".into(),
                    scale: 1.0,
                    stroke_width: 0.0,
                    polyline: Vec::new(),
                    frame_children: Vec::new(),
                    group_children: Vec::new(),
                    parent_group_id: None,
                    title_pill_rect: None,
                    locked: false,
                    in_mindmap: false,
                    is_mindmap_container: false,
                };
                v.edgeless.authoring.painted_items = vec![frame, note].into();
                v.edgeless
                    .camera
                    .world_to_screen(point(px(12.0), px(10.0)), v.canvas_origin())
            });
            let pill_hover = HeaderHover::new(view.downgrade(), bounds(0., 200.));
            assert_eq!(
                pill_hover.top_hit(pill_screen, cx),
                Some(TopHit::FrameTitlePill)
            );
            let control = Bounds::new(
                point(pill_screen.x - px(10.0), pill_screen.y - px(10.0)),
                size(px(28.0), px(28.0)),
            );
            assert!(!pill_hover.has_hand_cursor(1, control, pill_screen, || {
                pill_hover.top_hit(pill_screen, cx)
            }));
        });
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
    scale: f32,
    on_click: impl Fn(&mut PlaygroundView, &mut Window, &mut Context<PlaygroundView>) + 'static,
    cx: &mut Context<PlaygroundView>,
) -> Stateful<Div> {
    let listener = cx.listener(move |this, event: &ui::ClickEvent, window, cx| {
        if !geom.accepts_press(this, event.position())
            || matches!(event, ui::ClickEvent::Mouse(mouse) if !geom.accepts_press(this, mouse.down.position))
        {
            return;
        }
        cx.stop_propagation();
        on_click(this, window, cx);
    });
    div()
        .id(id)
        .w(px(PAGE_HEADER_BUTTON * scale))
        .h(px(PAGE_HEADER_BUTTON * scale))
        .flex_none()
        .rounded(px(4.0 * scale))
        .flex()
        .items_center()
        .justify_center()
        .child(icon_canvas(icon.0, 24.0 * scale, icon.1))
        .on_mouse_down(MouseButton::Left, geom.block_press(cx))
        .on_click(listener)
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
