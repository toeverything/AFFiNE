pub(super) use super::layout::SurfaceLayout;
use super::{Contour, P, WorldBounds, connector, incremental::MindmapEdges, labels, rough, shapes};
use crate::{PlaygroundTheme, rich_text::LaidOutRichParagraph};
use blocksuite_playground_doc::read::*;
use std::rc::Rc;
use ui::{
    App, Bounds, Hsla, Path, PathBuilder, Pixels, Point, ScaledPixels, TransformationMatrix,
    Window, canvas, div, prelude::*, px,
};

pub(super) fn themed_value(theme: PlaygroundTheme, color: &ColorValue) -> &str {
    match color {
        ColorValue::Single(v) => v,
        ColorValue::Themed { light, .. } if theme == PlaygroundTheme::Light => light,
        ColorValue::Themed { dark, .. } => dark,
    }
}

pub(super) fn resolve(theme: PlaygroundTheme, color: &ColorValue) -> Hsla {
    theme
        .resolve_color_value(color)
        .unwrap_or_else(|| theme.palette().text_primary)
}

#[derive(Clone)]
pub(super) struct Label {
    pub layout: Rc<LaidOutRichParagraph>,
    pub origin: P,
    pub pill: Option<(WorldBounds, Hsla)>,
}

#[derive(Clone)]
pub(super) struct Item {
    pub(super) id: Rc<str>,
    pub(super) group: bool,
    pub(super) local_xywh: [f64; 4],
    pub(super) bounds: Bounds<Pixels>,
    pub(super) transform: TransformationMatrix,
    pub(super) path_transform: TransformationMatrix,
    pub(super) paths: Rc<Vec<(Path<Pixels>, Hsla)>>,
    pub(super) mindmap: Option<Rc<MindmapEdges>>,
    pub(super) label: Option<Label>,
    pub(super) label_clip: Option<WorldBounds>,
    pub(super) path_cutout: Option<WorldBounds>,
    pub(super) polyline: Rc<[(f32, f32)]>,
    pub(super) stroke_width: f32,
}

#[derive(Default)]
pub(super) struct ItemPaint<'a> {
    pub suppress_label: bool,
    pub label_shift: Option<(f32, f32)>,
    pub mindmap_branch: Option<&'a crate::edgeless::MindmapDragPaint>,
}

impl Item {
    pub(super) fn empty(id: Rc<str>, e: &SurfaceElement, b: WorldBounds) -> Self {
        let rotate_locally = matches!(
            &e.kind,
            SurfaceElementKind::Shape(_) | SurfaceElementKind::Text(_)
        );
        let mut transform = TransformationMatrix::unit();
        if rotate_locally && b.rotate != 0. {
            let P(x, y) = b.at(0.5, 0.5);
            let center = ui::point(ScaledPixels(x as f32), ScaledPixels(y as f32));
            transform = transform
                .translate(center)
                .rotate(ui::radians(b.rotate.to_radians() as f32))
                .translate(ui::point(
                    ScaledPixels(-center.x.0),
                    ScaledPixels(-center.y.0),
                ));
        }
        Self {
            transform,
            path_transform: transform,
            id,
            group: matches!(e.kind, SurfaceElementKind::Group { .. }),
            local_xywh: b.xywh,
            bounds: if rotate_locally {
                b.ui()
            } else {
                b.aabb().ui()
            },
            paths: Rc::default(),
            mindmap: None,
            label: None,
            label_clip: None,
            path_cutout: None,
            polyline: super::layout::empty_polyline(),
            stroke_width: 0.0,
        }
    }
    pub(super) fn path(
        &mut self,
        c: &Contour,
        color: Hsla,
        width: Option<f64>,
        style: StrokeStyle,
        roughness: f64,
        seed: i32,
    ) {
        if style == StrokeStyle::None || width.is_some_and(|w| w <= 0.) {
            return;
        }
        let make_builder = || path_builder(width, style == StrokeStyle::Dash);
        if roughness > 0. {
            let mut sink = rough::TranslatedPathSink::new(None, make_builder);
            rough::emit(c, &mut sink, seed, roughness);
            if let Some(builder) = sink.into_builder() {
                self.finish_path(builder, color);
            }
        } else {
            let mut builder = make_builder();
            c.emit(&mut builder);
            self.finish_path(builder, color);
        }
    }
    pub(super) fn finish_path(&mut self, builder: PathBuilder, color: Hsla) {
        if let Ok(path) = builder.build()
            && !path.vertices.is_empty()
        {
            self.bounds = self.bounds.union(&path.bounds);
            Rc::make_mut(&mut self.paths).push((path, color));
        }
    }
    pub(super) fn fill(&mut self, c: &Contour, color: Hsla) {
        self.path(c, color, None, StrokeStyle::Solid, 0., 1)
    }
    pub(super) fn label(&mut self, label: Label) {
        let mut b = Bounds::new(label.origin.ui(), label.layout.size());
        if let Some(clip) = self.label_clip {
            b = b.intersect(&clip.ui());
        }
        self.bounds = self.bounds.union(&b);
        if let Some((pill, _)) = &label.pill {
            self.bounds = self.bounds.union(&pill.ui());
        }
        self.label = Some(label)
    }
    pub(super) fn paint(
        &self,
        offset: TransformationMatrix,
        viewport: Option<Bounds<Pixels>>,
        paint: ItemPaint<'_>,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_paint_transformation(offset.compose(self.path_transform), |window| {
            if let Some(edges) = &self.mindmap {
                edges.paint(viewport, paint.mindmap_branch, window);
            }
            for (path, color) in self.paths.iter() {
                if let Some(mut hole) = self.path_cutout {
                    if let Some((dx, dy)) = paint.label_shift {
                        hole.xywh[0] += f64::from(dx);
                        hole.xywh[1] += f64::from(dy);
                    }
                    for bounds in outside_rect(path.bounds, hole.ui()) {
                        window.with_local_paint_mask(ui::ContentMask { bounds }, |window| {
                            window.paint_path(path, *color);
                        });
                    }
                } else {
                    window.paint_path(path, *color);
                }
            }
        });
        if !paint.suppress_label
            && let Some(label) = &self.label
        {
            let mut label_transform = offset.compose(self.transform);
            if let Some((dx, dy)) = paint.label_shift {
                label_transform =
                    label_transform.translate(ui::point(ScaledPixels(dx), ScaledPixels(dy)));
            }
            window.with_paint_transformation(label_transform, |window| {
                if let Some((pill, color)) = label.pill
                    && !color.is_transparent()
                {
                    window.paint_quad(ui::fill(pill.ui(), color).corner_radii(px(5.)));
                }
                let mut paint = |window: &mut Window| {
                    label
                        .layout
                        .paint_at(label.origin.ui(), &[], &[], None, window, cx);
                };
                if let Some(clip) = self.label_clip {
                    window.with_local_paint_mask(ui::ContentMask { bounds: clip.ui() }, paint);
                } else {
                    paint(window);
                }
            });
        }
    }
}

fn path_builder(width: Option<f64>, dash: bool) -> PathBuilder {
    let builder = width.map_or_else(
        || PathBuilder::fill().with_style(ui::PathStyle::Fill(ui::FillOptions::non_zero())),
        |w| PathBuilder::stroke(px(w as f32)),
    );
    if dash && width.is_some() {
        builder.dash_array(&[px(12.), px(12.)])
    } else {
        builder
    }
}

fn paint_rough_shape(item: &mut Item, s: &SurfaceShape, seed: i32, theme: PlaygroundTheme) {
    if s.stroke_width <= 0. {
        return;
    }
    let [x, y, _, _] = s.xywh;
    let fill_width = s.stroke_width / 2.;
    let inset = s.stroke_width.max(0.) / 2.;
    let world = Some(P(x + inset, y + inset));
    let mut fill = rough::TranslatedPathSink::new(world, || path_builder(Some(fill_width), false));
    let mut outline = rough::TranslatedPathSink::new(world, || {
        path_builder(Some(s.stroke_width), s.stroke_style == StrokeStyle::Dash)
    });
    rough::emit_shape(s, seed, &mut fill, &mut outline);
    if let Some(builder) = fill.into_builder().filter(|_| fill_width != 0.) {
        item.finish_path(builder, resolve(theme, &s.fill_color));
    }
    if let Some(builder) = outline.into_builder() {
        item.finish_path(builder, resolve(theme, &s.stroke_color));
    }
}

pub(super) fn layout_shape(
    item: &mut Item,
    s: &SurfaceShape,
    seed: i32,
    theme: PlaygroundTheme,
    ts: &ui::WindowTextSystem,
) {
    if s.shape_style == ShapeStyle::Scribbled {
        paint_rough_shape(item, s, seed, theme);
    } else {
        let contour = shapes::outline(s);
        if s.filled {
            item.fill(&contour, resolve(theme, &s.fill_color));
        }
        item.path(
            &contour,
            resolve(theme, &s.stroke_color),
            Some(s.stroke_width),
            s.stroke_style,
            0.,
            seed,
        );
    }
    labels::shape(item, s, theme, ts);
}

pub(super) fn layout_connector(
    item: &mut Item,
    c: &SurfaceConnector,
    route: &connector::Route,
    seed: i32,
    theme: PlaygroundTheme,
    window: &Window,
) {
    let color = resolve(theme, &c.stroke);
    item.path(
        &route.contour,
        color,
        Some(c.stroke_width),
        c.stroke_style,
        if c.rough { c.roughness } else { 0. },
        seed,
    );
    if c.stroke_style != StrokeStyle::None {
        let ends = route.endpoint_directions();
        for (style, (tip, prev)) in [c.front_endpoint_style, c.rear_endpoint_style]
            .into_iter()
            .zip(ends)
        {
            if let Some(head) = connector::head(style, tip, prev, c.stroke_width, c.rough) {
                if head.closed {
                    item.fill(&head, color);
                }
                item.path(
                    &head,
                    color,
                    Some(c.stroke_width),
                    StrokeStyle::Solid,
                    if c.rough { c.roughness } else { 0. },
                    seed,
                );
            }
        }
    }
    labels::connector(item, c, route, theme, window);
}

pub(super) fn layout_group(
    item: &mut Item,
    title: &RichText,
    b: WorldBounds,
    theme: PlaygroundTheme,
    window: &Window,
) {
    let palette = theme.palette();
    item.path(
        &shapes::box_outline(b, 8.),
        palette.border,
        Some(1.),
        StrokeStyle::Solid,
        0.,
        1,
    );
    labels::group(item, title, b, theme, window);
}

// Four disjoint rectangles express canvas even-odd clipping with an inner hole.
// Paint each intersecting part using the original path, preserving dash phase and curves.
fn outside_rect(outer: Bounds<Pixels>, hole: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
    if !outer.intersects(&hole) {
        return vec![outer];
    }
    let i = outer.intersect(&hole);
    let region = |x, y, w, h| Bounds::new(ui::point(x, y), ui::size(w, h));
    [
        region(
            outer.left(),
            outer.top(),
            outer.size.width,
            i.top() - outer.top(),
        ),
        region(
            outer.left(),
            i.bottom(),
            outer.size.width,
            outer.bottom() - i.bottom(),
        ),
        region(
            outer.left(),
            i.top(),
            i.left() - outer.left(),
            i.size.height,
        ),
        region(i.right(), i.top(), outer.right() - i.right(), i.size.height),
    ]
    .into_iter()
    .filter(|r| r.size.width > px(0.) && r.size.height > px(0.))
    .collect()
}

/// Paint the visible world-space geometry. Rich paragraph glyph painting uses the app's font assets.
pub fn paint_surface(
    layout: &SurfaceLayout,
    viewport_world: Bounds<Pixels>,
    camera_origin_offset: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let offset = TransformationMatrix::unit().translate(ui::point(
        ScaledPixels(f32::from(camera_origin_offset.x)),
        ScaledPixels(f32::from(camera_origin_offset.y)),
    ));
    for item in layout
        .visible_items()
        .filter(|item| item.bounds.intersects(&viewport_world))
    {
        item.paint(
            offset,
            Some(viewport_world),
            ItemPaint::default(),
            window,
            cx,
        );
    }
}

/// Paint visible items in the given range under a world-to-screen transform.
pub(crate) fn paint_surface_transformed(
    layout: &SurfaceLayout,
    items: Option<std::ops::Range<usize>>,
    matrix: TransformationMatrix,
    viewport: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = matrix
        .inverse()
        .map(|inverse| inverse.map_bounds_pixels(viewport));
    let items = items.map_or(layout.items.as_slice(), |range| &layout.items[range]);
    for item in items
        .iter()
        .filter(|item| layout.show_group_frames || !item.group)
    {
        item.paint(matrix, viewport, ItemPaint::default(), window, cx);
    }
}

/// Mount a surface in the element tree, including a snapshot region per visible element.
pub fn surface_element(
    layout: Rc<SurfaceLayout>,
    viewport: Bounds<Pixels>,
    offset: Point<Pixels>,
) -> impl IntoElement {
    let markers = ui::harness::snapshot_children(|markers| {
        for (id, b) in layout.bounds().filter(|(_, b)| b.intersects(&viewport)) {
            let p = b.origin + offset;
            markers.push(
                div()
                    .absolute()
                    .left(p.x)
                    .top(p.y)
                    .w(b.size.width)
                    .h(b.size.height)
                    .snapshot(ui::snap_id!("edgeless.surface.{id}"), None)
                    .into_any_element(),
            );
        }
    });
    div().relative().size_full().children(markers).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                paint_surface(&layout, viewport, offset + bounds.origin, window, cx)
            },
        )
        .size_full(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{labels::TextStyle, layout::layout_surface};
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;
    use ui::{Application, HeadlessPlatform, WindowTextSystem};
    use y_octo::TextDeltaOp;

    #[test]
    fn centered_shape_baselines_match_chromium_in_tall_and_short_shapes() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../../oracle/surface-baselines.json")).unwrap();
        let platform = HeadlessPlatform::new(64, 64, 1.);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
            cx.text_system()
                .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(
                    "../../../oracle/surface-metrics-test.ttf"
                ))])
                .unwrap();
        });
        for c in cases {
            let text = RichText {
                plain: "x\nx".into(),
                delta: vec![TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text("x\nx".into()),
                    format: None,
                }],
            };
            let e = SurfaceElement::from_properties(
                "s".into(),
                json!({"type":"shape","xywh":[0,0,240,c["height"]],"fontFamily":c["font"],"fontSize":c["fontSize"],"fontWeight":"400"}),
                text,
            );
            let SurfaceElementKind::Shape(s) = e.kind else {
                unreachable!()
            };
            let b = WorldBounds {
                xywh: s.xywh,
                rotate: e.rotate,
            };
            app.update(|cx| {
                let ts = WindowTextSystem::new(cx.text_system().clone());
                let mut item = Item {
                    id: Rc::from(e.id.as_str()),
                    group: false,
                    local_xywh: s.xywh,
                    bounds: b.ui(),
                    transform: TransformationMatrix::unit(),
                    path_transform: TransformationMatrix::unit(),
                    paths: Rc::default(),
                    mindmap: None,
                    label: None,
                    label_clip: None,
                    path_cutout: None,
                    polyline: Rc::from([]),
                    stroke_width: 0.0,
                };
                layout_shape(&mut item, &s, 1, PlaygroundTheme::Light, &ts);
                let label = item.label.as_ref().unwrap();
                assert_eq!(label.layout.lines().len(), 2);
                for (line, expected) in label
                    .layout
                    .lines()
                    .iter()
                    .zip(c["lines"].as_array().unwrap())
                {
                    let baseline = label.origin.1 + f64::from(f32::from(line.baseline_y));
                    // CoreText rounds the bundled font metrics to native fixed-point precision.
                    assert!(
                        (baseline - expected.as_f64().unwrap()).abs() < 1. / 1024.,
                        "{baseline} vs {expected}"
                    );
                }
            });
        }
    }

    #[test]
    fn surface_label_visibility_and_text_connector_baselines() {
        let platform = HeadlessPlatform::new(64, 64, 1.);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let text = RichText {
            plain: "Hidden".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("Hidden".into()),
                format: None,
            }],
        };
        let hidden = SurfaceElement::from_properties(
            "s-hidden".into(),
            json!({"type":"shape","xywh":[0,0,160,80],"textDisplay":false}),
            text.clone(),
        );
        let standalone = SurfaceElement::from_properties(
            "t-standalone".into(),
            json!({"type":"text","xywh":[10,20,160,30],"fontSize":16}),
            text.clone(),
        );
        let conn = SurfaceElement::from_properties(
            "c-label".into(),
            json!({"type":"connector","mode":0,"source":{"position":[0,100]},"target":{"position":[200,100]},"labelOffset":{"distance":0.5,"anchor":"center"}}),
            text,
        );
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let SurfaceElementKind::Shape(mut s) = hidden.kind else {
                unreachable!()
            };
            // `textDisplay` is `@local()` (defaults to `true` from wire); toggle locally to verify suppression.
            assert!(s.text_display);
            s.text_display = false;
            let mut item = Item {
                id: Rc::from(hidden.id.as_str()),
                group: false,
                local_xywh: s.xywh,
                bounds: Bounds::default(),
                transform: TransformationMatrix::unit(),
                path_transform: TransformationMatrix::unit(),
                paths: Rc::default(),
                mindmap: None,
                label: None,
                label_clip: None,
                path_cutout: None,
                polyline: Rc::from([]),
                stroke_width: 0.0,
            };
            layout_shape(&mut item, &s, 1, PlaygroundTheme::Light, &ts);
            assert!(
                item.label.is_none(),
                "textDisplay=false must skip shape label"
            );

            // Standalone SurfaceText baseline sits at y + ascent (0 line_gap offset).
            let SurfaceElementKind::Text(st) = standalone.kind else {
                unreachable!()
            };
            let style = TextStyle {
                color: &st.color,
                font: &st.font_family,
                size: st.font_size,
                weight: &st.font_weight,
                slant: &st.font_style,
                align: st.text_align,
            };
            let (layout, _) = style
                .layout(&st.text, st.xywh[2], PlaygroundTheme::Light, &ts)
                .unwrap();
            let line = &layout.lines()[0];
            assert!(f32::from(line.baseline_y) > 0.0);

            // Connector label vertical centering around route midpoint y = 100.
            let SurfaceElementKind::Connector(c) = conn.kind else {
                unreachable!()
            };
            let r = connector::route(&c, &BTreeMap::new(), &BTreeMap::new()).unwrap();
            let mid = r.point_at_distance(c.mode, 0.5);
            assert_eq!(mid, P(100., 100.));
        });
    }

    #[test]
    fn equal_index_shapes_paint_in_source_order_z_under_a() {
        let platform = HeadlessPlatform::new(120, 120, 1.);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let z = SurfaceElement::from_properties(
            "z".into(),
            json!({"type":"shape","shapeType":"rect","index":"a1","xywh":[10,10,80,80],"filled":true,"fillColor":"#ff0000","strokeStyle":"none"}),
            RichText::default(),
        );
        let a = SurfaceElement::from_properties(
            "a".into(),
            json!({"type":"shape","shapeType":"rect","index":"a1","xywh":[10,10,80,80],"filled":true,"fillColor":"#0000ff","strokeStyle":"none"}),
            RichText::default(),
        );
        let elements = vec![z, a];
        let win = app
            .update(|cx| {
                cx.open_window(ui::WindowOptions::default(), |_window, cx| {
                    cx.new(|_| SurfaceOrderView {
                        elements: elements.clone(),
                    })
                })
            })
            .unwrap();
        let hw = platform.windows().into_iter().next().unwrap();
        hw.request_frame();
        let img = app
            .update(|cx| win.update(cx, |_, window, _| window.render_to_image().unwrap()))
            .unwrap();
        let px_rgba = img.get_pixel(50, 50);
        let [r, g, b, _] = px_rgba.0;
        assert!(
            b > 200 && r < 40 && g < 40,
            "expected 'a' (blue) on top of 'z' (red), got rgb=({r},{g},{b})"
        );
    }

    #[test]
    fn gfx_shape_per_delta_rtl_shapes_arabic_indic_prefix_rtl_while_keeping_ltr_deltas() {
        let platform = HeadlessPlatform::new(64, 64, 1.);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let make_shape = |delta: Vec<TextDeltaOp>| {
            let plain: String = delta
                .iter()
                .map(|op| match op {
                    TextDeltaOp::Insert {
                        insert: y_octo::TextInsert::Text(s),
                        ..
                    } => s.as_str(),
                    _ => "",
                })
                .collect();
            SurfaceElement::from_properties(
                "s-rtl".into(),
                json!({"type":"shape","xywh":[0,0,220,80],"fontSize":16,"textAlign":"left"}),
                RichText { plain, delta },
            )
        };
        // "\u{0661}!" (Arabic-Indic digit 1 + neutral '!') triggers `RE_RTL_CHECK == true`
        // (`\u{0661}` is in `\u0591-\u07FF`), setting paragraph embedding level 1 (RTL) so
        // trailing neutral `'!'` resolves to level 1 on the LEFT of `\u{0661}` (`!١`). Under
        // UAX #9 `AutoFirstStrong` (`gfx_per_delta_rtl = false`), neither char is strong so P3
        // defaults to level 0 (LTR) with `'!'` on the RIGHT (`١!`).
        let rtl_elem = make_shape(vec![TextDeltaOp::Insert {
            insert: y_octo::TextInsert::Text("\u{0661}!".into()),
            format: None,
        }]);
        let multi_elem = make_shape(vec![
            TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("Hi ".into()),
                format: None,
            },
            TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text("\u{0661}!".into()),
                format: Some(y_octo::TextAttributes::from([(
                    "bold".into(),
                    y_octo::Any::True,
                )])),
            },
        ]);
        app.update(|cx| {
            let ts = WindowTextSystem::new(cx.text_system().clone());
            let SurfaceElementKind::Shape(s) = rtl_elem.kind else {
                unreachable!()
            };
            let style = TextStyle {
                color: &s.color,
                font: &s.font_family,
                size: s.font_size,
                weight: &s.font_weight,
                slant: &s.font_style,
                align: s.text_align,
            };
            let (gfx_layout, _) = style
                .layout(&s.text, 200.0, PlaygroundTheme::Light, &ts)
                .unwrap();
            let mut uax9_style =
                crate::rich_text::RichParagraphStyle::from_theme(PlaygroundTheme::Light.mode());
            uax9_style.font_size = 16.0;
            uax9_style.gfx_per_delta_rtl = false;
            let uax9_layout = crate::rich_text::RichParagraph::from_delta(s.text.delta.clone())
                .unwrap()
                .layout(&ts, &uax9_style, 200.0);
            let caret_x = |p: &crate::rich_text::LaidOutRichParagraph, off: u64| {
                f32::from(
                    p.caret_line_and_x(crate::rich_text::CaretPosition {
                        utf16_offset: off,
                        affinity: crate::rich_text::WrapAffinity::Downstream,
                    })
                    .1,
                )
            };
            let bang_x_in_gfx = caret_x(&gfx_layout, 1);
            let start_x_in_gfx = caret_x(&gfx_layout, 0);
            let bang_x_in_uax9 = caret_x(&uax9_layout, 1);
            let start_x_in_uax9 = caret_x(&uax9_layout, 0);
            assert!(
                start_x_in_gfx > 0.0 && start_x_in_uax9 == 0.0 && bang_x_in_uax9 > 0.0,
                "gfx RE_RTL_CHECK must shape '\\u{{0661}}!' with RTL paragraph level (start_x={start_x_in_gfx}, bang_x={bang_x_in_gfx}) vs UAX#9 LTR (start_x={start_x_in_uax9}, bang_x={bang_x_in_uax9})"
            );

            // Multi-delta: first delta "Hi " stays LTR on the left (`x == 0`),
            // while second delta "\u{0661}!" shapes independently with RTL paragraph level.
            let SurfaceElementKind::Shape(ms) = multi_elem.kind else {
                unreachable!()
            };
            let (multi_layout, _) = style
                .layout(&ms.text, 200.0, PlaygroundTheme::Light, &ts)
                .unwrap();
            let multi_uax9 = crate::rich_text::RichParagraph::from_delta(ms.text.delta.clone())
                .unwrap()
                .layout(&ts, &uax9_style, 200.0);
            assert_eq!(caret_x(&multi_layout, 0), 0.0);
            assert!(
                caret_x(&multi_layout, 3) > caret_x(&multi_uax9, 3),
                "second delta '\\u{{0661}}!' inside LTR line must shape with RTL base direction independently"
            );
        });
    }

    struct SurfaceOrderView {
        elements: Vec<SurfaceElement>,
    }

    impl ui::Render for SurfaceOrderView {
        fn render(&mut self, window: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            let layout = layout_surface(
                &self.elements,
                &BTreeMap::new(),
                PlaygroundTheme::Light,
                window,
            );
            surface_element(
                Rc::new(layout),
                Bounds::new(ui::point(px(0.), px(0.)), ui::size(px(120.), px(120.))),
                ui::point(px(0.), px(0.)),
            )
        }
    }

    #[test]
    fn scribbled_dashed_shape_and_rough_dashed_connector_tessellate_without_panic() {
        let platform = ui::HeadlessPlatform::new(320, 240, 1.);
        let _ = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
            let elements = vec![
                SurfaceElement::from_properties(
                    "scribbled-dash-rect".into(),
                    serde_json::json!({
                        "type": "shape",
                        "shapeType": "rect",
                        "shapeStyle": "Scribbled",
                        "strokeStyle": "dash",
                        "strokeWidth": 2.0,
                        "roughness": 1.4,
                        "filled": true,
                        "xywh": "[10,10,140,80]",
                        "index": "a0"
                    }),
                    RichText::default(),
                ),
                SurfaceElement::from_properties(
                    "rough-dash-conn".into(),
                    serde_json::json!({
                        "type": "connector",
                        "mode": 2,
                        "rough": true,
                        "roughness": 1.4,
                        "strokeStyle": "dash",
                        "strokeWidth": 2.0,
                        "source": { "position": [20.0, 120.0] },
                        "target": { "position": [240.0, 180.0] },
                        "index": "a1"
                    }),
                    RichText::default(),
                ),
            ];
            let window = cx
                .open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| SurfaceOrderView { elements })
                })
                .unwrap();
            let _ = window.update(cx, |_, window, cx| {
                window.refresh();
                let _ = cx;
            });
        });
    }

    #[test]
    fn canvas_css_font_stacks_resolve_without_panic() {
        let platform = ui::HeadlessPlatform::new(320, 200, 1.);
        let _ = ui::Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
            let ts = ui::WindowTextSystem::new(cx.text_system().clone());
            let text = RichText {
                plain: "Synthetic Mindmap Node".into(),
                delta: vec![TextDeltaOp::Insert {
                    insert: y_octo::TextInsert::Text("Synthetic Mindmap Node".into()),
                    format: None,
                }],
            };
            for font_stack in [
                "blocksuite:surface:Poppins",
                "'Kalam', cursive",
                "blocksuite:surface:BebasNeue",
                "\"UnknownCanvasFont\", sans-serif",
            ] {
                let style = TextStyle {
                    color: &ColorValue::Single("#111111".into()),
                    font: font_stack,
                    size: 16.0,
                    weight: "500",
                    slant: "normal",
                    align: TextAlign::Left,
                };
                let (layout, _) = style
                    .layout(&text, 240.0, PlaygroundTheme::Light, &ts)
                    .unwrap_or_else(|| panic!("expected layout for {font_stack}"));
                assert!(!layout.lines().is_empty(), "empty lines for {font_stack}");
            }
        });
    }

    #[test]
    fn rough_shape_paint_matches_translated_contours() {
        let theme = PlaygroundTheme::Light;
        for kind in ["rect", "rounded", "ellipse", "triangle", "diamond"] {
            for filled in [false, true] {
                for style in ["none", "solid", "dash"] {
                    for roughness in [0., 1.25] {
                        let element = SurfaceElement::from_properties(
                            "shape".into(),
                            json!({
                                "type": "shape",
                                "shapeType": kind,
                                "shapeStyle": "Scribbled",
                                "xywh": [-38.25, 91.75, 112., 72.],
                                "strokeWidth": 3.,
                                "strokeStyle": style,
                                "filled": filled,
                                "roughness": roughness,
                                "fillColor": "#ff0000",
                                "strokeColor": "#0000ff"
                            }),
                            RichText::default(),
                        );
                        let SurfaceElementKind::Shape(s) = &element.kind else {
                            unreachable!();
                        };
                        let bounds = WorldBounds {
                            xywh: s.xywh,
                            rotate: 0.,
                        };
                        let empty = Item::empty("shape".into(), &element, bounds);
                        let mut expected = empty.clone();
                        let mut actual = empty;

                        let (fill, outline) = rough::shape(s, 125);
                        let [x, y, _, _] = s.xywh;
                        let inset = s.stroke_width / 2.;
                        let world = |p: P| p.add(P(x + inset, y + inset));
                        for (contours, color, width, dash) in [
                            (fill, &s.fill_color, inset, false),
                            (outline, &s.stroke_color, s.stroke_width, style == "dash"),
                        ] {
                            let mut builder = path_builder(Some(width), dash);
                            for contour in contours {
                                if !contour.edges.is_empty() {
                                    contour.mapped(world).emit(&mut builder);
                                }
                            }
                            expected.finish_path(builder, resolve(theme, color));
                        }

                        paint_rough_shape(&mut actual, s, 125, theme);
                        let case = (kind, filled, style, roughness);
                        assert_eq!(
                            actual.paths.len(),
                            usize::from(filled) + usize::from(style != "none"),
                            "{case:?}"
                        );
                        assert_eq!(actual.paths.len(), expected.paths.len(), "{case:?}");
                        assert_eq!(actual.bounds, expected.bounds, "{case:?}");
                        for ((actual, color), (expected, expected_color)) in
                            actual.paths.iter().zip(expected.paths.iter())
                        {
                            assert_eq!(color, expected_color, "{case:?}");
                            assert_eq!(actual.bounds, expected.bounds, "{case:?}");
                            assert_eq!(&*actual.vertices, &*expected.vertices, "{case:?}");
                        }
                    }
                }
            }
        }
    }
}
