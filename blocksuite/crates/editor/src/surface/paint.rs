use super::{
    Contour, P, WorldBounds, connector,
    incremental::{CachedItem, Endpoint, MindmapEdges, patch_connector, world_override},
    labels::{self, TextStyle},
    mindmap::{MindmapTopology, mindmap_topologies, resolve_bounds},
    rough, shapes, strokes,
};
use crate::{PlaygroundTheme, rich_text::LaidOutRichParagraph};
use blocksuite_playground_doc::read::*;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};
use ui::{
    App, Bounds, Hsla, Path, PathBuilder, Pixels, Point, ScaledPixels, TransformationMatrix,
    Window, canvas, div, prelude::*, px,
};

fn themed_value(theme: PlaygroundTheme, color: &ColorValue) -> &str {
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
    id: String,
    group: bool,
    pub(super) local_xywh: [f64; 4],
    pub(super) bounds: Bounds<Pixels>,
    pub(super) transform: TransformationMatrix,
    pub(super) path_transform: TransformationMatrix,
    paths: Rc<Vec<(Path<Pixels>, Hsla)>>,
    mindmap: Option<Rc<MindmapEdges>>,
    pub(super) label: Option<Label>,
    pub(super) label_clip: Option<WorldBounds>,
    pub(super) path_cutout: Option<WorldBounds>,
    pub(super) polyline: Vec<(f32, f32)>,
    stroke_width: f32,
}
impl Item {
    fn path(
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
        let mut b = width.map_or_else(
            || PathBuilder::fill().with_style(ui::PathStyle::Fill(ui::FillOptions::non_zero())),
            |w| PathBuilder::stroke(px(w as f32)),
        );
        if style == StrokeStyle::Dash && width.is_some() {
            b = b.dash_array(&[px(12.), px(12.)]);
        }
        if roughness > 0. {
            rough::emit(c, &mut b, seed, roughness)
        } else {
            c.emit(&mut b)
        }
        self.finish_path(b, color);
    }
    fn finish_path(&mut self, builder: PathBuilder, color: Hsla) {
        if let Ok(path) = builder.build()
            && !path.vertices.is_empty()
        {
            self.bounds = self.bounds.union(&path.bounds);
            Rc::make_mut(&mut self.paths).push((path, color));
        }
    }
    fn fill(&mut self, c: &Contour, color: Hsla) {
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
}

/// Laid-out geometry, text and hit-test bounds in document coordinates.
pub struct SurfaceLayout {
    items: Vec<Rc<Item>>,
    cache: HashMap<String, Rc<CachedItem>>,
    identity: Option<(String, String)>,
    topologies: HashMap<String, Rc<MindmapTopology>>,
    pub show_group_frames: bool,
}
impl SurfaceLayout {
    pub fn bounds(&self) -> impl Iterator<Item = (&str, Bounds<Pixels>)> + '_ {
        self.visible_items().map(|e| (e.id.as_str(), e.bounds))
    }
    pub(super) fn painted_item(&self, id: &str) -> Option<&Item> {
        self.cache
            .get(id)
            .map(|cached| cached.item.as_ref())
            .or_else(|| self.visible_items().find(|item| item.id == id))
    }

    pub(crate) fn item_ids(&self) -> impl Iterator<Item = &str> {
        self.items.iter().map(|e| e.id.as_str())
    }
    pub(crate) fn item_id(&self, index: usize) -> &str {
        &self.items[index].id
    }

    pub(crate) fn item_bounds(&self, index: usize) -> Bounds<Pixels> {
        self.items[index].bounds
    }

    fn belongs_to(&self, doc_id: &str, surface_id: &str) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|(doc, surface)| doc == doc_id && surface == surface_id)
    }

    pub(crate) fn item_local_xywh(&self, index: usize) -> [f64; 4] {
        self.items[index].local_xywh
    }
    pub(crate) fn group_id(&self, index: usize) -> Option<&str> {
        self.items[index].group.then_some(&self.items[index].id)
    }
    pub(crate) fn group_pill(&self, index: usize) -> Option<Bounds<Pixels>> {
        let item = &self.items[index];
        let pill = item.label.as_ref()?.pill.as_ref()?.0.ui();
        Some(item.transform.map_bounds_pixels(pill))
    }
    pub(crate) fn item_polyline(&self, index: usize) -> &[(f32, f32)] {
        &self.items[index].polyline
    }
    pub(crate) fn item_stroke_width(&self, index: usize) -> f32 {
        self.items[index].stroke_width
    }

    pub(crate) fn paint_item(
        &self,
        index: usize,
        viewport: Bounds<Pixels>,
        editing_label_id: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let item = &self.items[index];
        if (!item.group || self.show_group_frames) && item.bounds.intersects(&viewport) {
            let suppress_label = editing_label_id.is_some_and(|id| id == item.id);
            item.paint(
                TransformationMatrix::unit(),
                Some(viewport),
                suppress_label,
                window,
                cx,
            );
        }
    }
    fn visible_items(&self) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .map(Rc::as_ref)
            .filter(|e| self.show_group_frames || !e.group)
    }
}
pub fn layout_surface(
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
    theme: PlaygroundTheme,
    window: &Window,
) -> SurfaceLayout {
    layout_surface_in_doc(None, elements, external_bounds, theme, window)
}

pub(crate) fn layout_surface_in_doc(
    doc_root: Option<&blocksuite_playground_doc::read::BlockNode>,
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
    theme: PlaygroundTheme,
    window: &Window,
) -> SurfaceLayout {
    layout_items(
        doc_root,
        elements,
        external_bounds,
        theme,
        window,
        None,
        None,
        &BTreeMap::new(),
    )
}

pub(crate) struct SurfaceSceneInput<'a> {
    pub doc_id: &'a str,
    pub root: Option<&'a BlockNode>,
    pub external: &'a BTreeMap<String, WorldBounds>,
    pub overrides: &'a BTreeMap<String, crate::edgeless::LiveGeomOverride>,
    pub theme: PlaygroundTheme,
    pub window: &'a Window,
}

impl SurfaceSceneInput<'_> {
    pub(crate) fn layout(
        &self,
        surface_id: &str,
        elements: &[SurfaceElement],
        previous: &[SurfaceLayout],
    ) -> SurfaceLayout {
        let previous = previous
            .iter()
            .find(|old| old.belongs_to(self.doc_id, surface_id));
        layout_items(
            self.root,
            elements,
            self.external,
            self.theme,
            self.window,
            Some((self.doc_id, surface_id)),
            previous,
            self.overrides,
        )
    }
}

fn layout_items(
    doc_root: Option<&BlockNode>,
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
    theme: PlaygroundTheme,
    window: &Window,
    identity: Option<(&str, &str)>,
    previous: Option<&SurfaceLayout>,
    overrides: &BTreeMap<String, crate::edgeless::LiveGeomOverride>,
) -> SurfaceLayout {
    let topologies = mindmap_topologies(elements, previous.map(|old| &old.topologies));
    let (mut bounds, collapsed_hidden) =
        resolve_bounds(elements, external_bounds, &topologies, overrides);
    let mut ordered: Vec<_> = elements
        .iter()
        .filter(|e| !e.hidden && !collapsed_hidden.contains(&e.id))
        .collect();
    let previous_mindmaps: HashMap<_, _> = previous
        .into_iter()
        .flat_map(|old| &old.items)
        .filter_map(|item| Some((item.id.as_str(), item.mindmap.as_deref()?)))
        .collect();
    if let Some(root) = doc_root {
        let layers = crate::edgeless::Layers::from_root(root);
        ordered.sort_by(|a, b| layers.cmp_ids(&a.id, &b.id));
    } else {
        super::sort_surface_elements_hierarchically(elements, &mut ordered);
    }
    let lookup: BTreeMap<&str, &SurfaceElement> =
        elements.iter().map(|e| (e.id.as_str(), e)).collect();
    let shapes = elements
        .iter()
        .filter_map(|e| match &e.kind {
            SurfaceElementKind::Shape(s) => Some((e.id.as_str(), s.shape_type)),
            _ => None,
        })
        .collect();
    let old_entry = |id: &str| previous.and_then(|layout| layout.cache.get(id));
    let mut connectors = BTreeMap::new();
    let mut routed_bounds = Vec::new();
    for e in &ordered {
        let SurfaceElementKind::Connector(connector) = &e.kind else {
            continue;
        };
        let c = overrides
            .get(&e.id)
            .map_or(Cow::Borrowed(connector), |geom| {
                patch_connector(connector, geom)
            });
        let endpoints = [
            Endpoint::resolve(&c.source, &bounds, &shapes),
            Endpoint::resolve(&c.target, &bounds, &shapes),
        ];
        let (item, entry, region) = if let Some(old) = old_entry(&e.id)
            && let Some((delta, region)) = old.connector(&c, e.seed, endpoints)
        {
            let placed = old.placed(delta, region);
            (Rc::clone(&placed.item), Some(placed), region)
        } else {
            let Some(route) = connector::route(&c, &bounds, &shapes) else {
                continue;
            };
            let region = super::extent(&route.samples).expand((c.stroke_width * 0.5).max(0.5));
            let mut item = empty_item(e, region);
            item.polyline = route
                .samples
                .iter()
                .map(|p| (p.0 as f32, p.1 as f32))
                .collect();
            item.stroke_width = c.stroke_width as f32;
            layout_connector(&mut item, &c, &route, e.seed, theme, window);
            let item = Rc::new(item);
            let entry = identity
                .filter(|_| !overrides.contains_key(&e.id))
                .map(|_| {
                    Rc::new(CachedItem::new(
                        Rc::clone(&item),
                        e,
                        region,
                        Some(endpoints),
                    ))
                });
            (item, entry, region)
        };
        connectors.insert(e.id.as_str(), (item, entry));
        routed_bounds.push((e.id.clone(), region));
    }
    bounds.extend(routed_bounds);
    let mut cache = HashMap::with_capacity(if identity.is_some() { ordered.len() } else { 0 });
    let mut items = vec![];
    for e in ordered {
        if matches!(e.kind, SurfaceElementKind::Connector(_)) {
            if let Some((item, entry)) = connectors.remove(e.id.as_str()) {
                if let Some(entry) = entry {
                    cache.insert(e.id.clone(), entry);
                }
                items.push(item);
            }
            continue;
        }
        let region = match &e.kind {
            SurfaceElementKind::Group { children, .. } => {
                strokes::group_bounds(children, &lookup, &bounds).map(|b| b.expand(12.))
            }
            SurfaceElementKind::Mindmap(mm) => mm
                .nodes
                .keys()
                .filter(|id| !collapsed_hidden.contains(*id))
                .filter_map(|id| bounds.get(id).copied())
                .reduce(WorldBounds::union)
                .map(|b| b.expand(12.)),
            _ => bounds.get(&e.id).copied(),
        };
        let Some(b) = region else { continue };
        let brush_region = match &e.kind {
            SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
                let region = WorldBounds {
                    xywh: s.xywh,
                    rotate: e.rotate,
                };
                Some(
                    overrides
                        .get(&e.id)
                        .map_or(region, |geom| world_override(region, geom)),
                )
            }
            _ => None,
        };
        let stroke_repositioned_by_mindmap = brush_region.is_some_and(|region| region != b);
        if !stroke_repositioned_by_mindmap
            && let Some(old) = old_entry(&e.id)
            && let Some(delta) = old.element(e, b)
        {
            let placed = old.placed(delta, b);
            items.push(Rc::clone(&placed.item));
            cache.insert(e.id.clone(), placed);
            continue;
        }
        let mut item = empty_item(e, b);
        match &e.kind {
            SurfaceElementKind::Shape(s) => {
                let resolved_shape;
                let shape_ref = if b.xywh != s.xywh {
                    resolved_shape = SurfaceShape {
                        xywh: b.xywh,
                        ..s.clone()
                    };
                    &resolved_shape
                } else {
                    s
                };
                layout_shape(&mut item, shape_ref, e.seed, theme, window.text_system())
            }
            SurfaceElementKind::Mindmap(_) => {
                if let Some(topology) = topologies.get(&e.id) {
                    let edges = MindmapEdges::new(
                        topology,
                        &bounds,
                        &shapes,
                        theme,
                        previous_mindmaps.get(e.id.as_str()).copied(),
                    );
                    item.bounds = edges.bounds(item.bounds);
                    item.mindmap = Some(Rc::new(edges));
                }
            }
            SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
                let region = brush_region.unwrap_or(b);
                let rotate = region.rotate;
                let patched;
                let s = if s.xywh != region.xywh {
                    patched = SurfaceStroke {
                        xywh: region.xywh,
                        ..s.clone()
                    };
                    &patched
                } else {
                    s
                };
                let half = (s.line_width * 0.5).max(0.5);
                item.bounds = b.aabb().expand(half).ui();
                let [x, y, w, h] = s.xywh;
                let cx = x + w * 0.5;
                let cy = y + h * 0.5;
                let (sin, cos) = rotate.to_radians().sin_cos();
                item.polyline = s
                    .points
                    .iter()
                    .map(|p| {
                        let dx = (x + p[0]) - cx;
                        let dy = (y + p[1]) - cy;
                        (
                            (cx + dx * cos - dy * sin) as f32,
                            (cy + dx * sin + dy * cos) as f32,
                        )
                    })
                    .collect();
                item.stroke_width = s.line_width as f32;
                let highlight = matches!(&e.kind, SurfaceElementKind::Highlighter(_));
                if let Some(path) = strokes::outline(s, rotate) {
                    let color = if highlight {
                        let value = themed_value(theme, &s.color).trim();
                        if value.is_empty() {
                            ui::rgba(0x84cfff4d).into()
                        } else {
                            theme
                                .resolve_color_value(&s.color)
                                .unwrap_or_else(Hsla::transparent_black)
                        }
                    } else {
                        resolve(theme, &s.color)
                    };
                    item.fill(&path, color);
                }
            }
            SurfaceElementKind::Text(s) => {
                let [x, y, w, _] = b.xywh;
                let style = TextStyle {
                    color: &s.color,
                    font: &s.font_family,
                    size: s.font_size,
                    weight: &s.font_weight,
                    slant: &s.font_style,
                    align: s.text_align,
                };
                if let Some((layout, _)) = style.layout(&s.text, w, theme, window.text_system()) {
                    item.label(Label {
                        layout: Rc::new(layout),
                        origin: P(x, y),
                        pill: None,
                    });
                }
            }
            SurfaceElementKind::Group { title, .. } => {
                layout_group(&mut item, title, b, theme, window)
            }
            SurfaceElementKind::Unknown { .. } | SurfaceElementKind::Connector(_) => continue,
        }
        item.bounds = item.transform.map_bounds_pixels(item.bounds);
        let item = Rc::new(item);
        if identity.is_some() && item.mindmap.is_none() && !stroke_repositioned_by_mindmap {
            cache.insert(
                e.id.clone(),
                Rc::new(CachedItem::new(Rc::clone(&item), e, b, None)),
            );
        }
        items.push(item);
    }
    SurfaceLayout {
        items,
        cache,
        topologies,
        identity: identity.map(|(doc, surface)| (doc.to_owned(), surface.to_owned())),
        show_group_frames: true,
    }
}

fn empty_item(e: &SurfaceElement, b: WorldBounds) -> Item {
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
    Item {
        transform,
        path_transform: transform,
        id: e.id.clone(),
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
        polyline: vec![],
        stroke_width: 0.0,
    }
}

fn layout_shape(
    item: &mut Item,
    s: &SurfaceShape,
    seed: i32,
    theme: PlaygroundTheme,
    ts: &ui::WindowTextSystem,
) {
    if s.shape_style == ShapeStyle::Scribbled {
        let (fill, outline) = rough::shape(s, seed);
        let [x, y, _, _] = s.xywh;
        let inset = s.stroke_width.max(0.) / 2.;
        let world = |p: P| p.add(P(x + inset, y + inset));
        for (contours, color, width, dash) in [
            (fill, &s.fill_color, s.stroke_width / 2., false),
            (
                outline,
                &s.stroke_color,
                s.stroke_width,
                s.stroke_style == StrokeStyle::Dash,
            ),
        ] {
            if contours.is_empty() || width <= 0. {
                continue;
            }
            let mut builder = PathBuilder::stroke(px(width as f32));
            if dash {
                builder = builder.dash_array(&[px(12.), px(12.)]);
            }
            for contour in contours {
                if !contour.edges.is_empty() {
                    contour.mapped(world).emit(&mut builder);
                }
            }
            item.finish_path(builder, resolve(theme, color));
        }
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
fn layout_connector(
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
fn layout_group(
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
        item.paint(offset, Some(viewport_world), false, window, cx);
    }
}

/// Paint all visible items of `layout` under an arbitrary world-to-screen `matrix`
/// (shared by `SurfaceRef` frame thumbnails in `BlockFlow`).
pub(crate) fn paint_surface_transformed(
    layout: &SurfaceLayout,
    matrix: TransformationMatrix,
    viewport: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let viewport = matrix
        .inverse()
        .map(|inverse| inverse.map_bounds_pixels(viewport));
    for item in layout.visible_items() {
        item.paint(matrix, viewport, false, window, cx);
    }
}

impl Item {
    fn paint(
        &self,
        offset: TransformationMatrix,
        viewport: Option<Bounds<Pixels>>,
        suppress_label: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_paint_transformation(offset.compose(self.path_transform), |window| {
            if let Some(edges) = &self.mindmap {
                edges.paint(viewport, window);
            }
            for (path, color) in self.paths.iter() {
                if let Some(hole) = self.path_cutout {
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
        if !suppress_label && let Some(label) = &self.label {
            window.with_paint_transformation(offset.compose(self.transform), |window| {
                if let Some((pill, color)) = label.pill {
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
                    .snapshot(format_args!("edgeless.surface.{id}"), None)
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
    use super::*;
    use serde_json::json;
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
                    id: e.id,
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
                    polyline: vec![],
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
                id: hidden.id,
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
                polyline: vec![],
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
}

#[cfg(test)]
mod incremental_tests {
    use serde_json::{Value, json};
    use ui::{Application, HeadlessPlatform};

    use super::*;
    use crate::edgeless::{
        DragItemInitial, EdgelessCanvasState, EdgelessGesture, EdgelessRenderInput,
        SpatialItemInfo, SpatialItemKind, WorldRect, prepare_edgeless_scene,
    };

    const THEME: PlaygroundTheme = PlaygroundTheme::Light;

    fn text(s: &str) -> RichText {
        RichText {
            plain: s.to_owned(),
            delta: vec![y_octo::TextDeltaOp::Insert {
                insert: y_octo::TextInsert::Text(s.to_owned()),
                format: None,
            }],
        }
    }

    fn element(id: &str, properties: Value, label: &str) -> SurfaceElement {
        SurfaceElement::from_properties(id.to_owned(), properties, text(label))
    }

    fn fixture() -> Vec<SurfaceElement> {
        vec![
            element(
                "label",
                json!({"type":"text","index":"a4","xywh":[145,92,72,28]}),
                "Label",
            ),
            element(
                "box-a",
                json!({"type":"shape","index":"a1","xywh":[30,40,88,56],
                "shapeStyle":"Scribbled","filled":true,"fillColor":"#89bbee","roughness":1}),
                "Box",
            ),
            element(
                "box-b",
                json!({"type":"shape","index":"a3","xywh":[158,64,60,48],
                "filled":true,"fillColor":"#bbaaff"}),
                "",
            ),
            element(
                "box-c",
                json!({"type":"shape","index":"a5","xywh":[240,105,50,48]}),
                "",
            ),
            element(
                "join",
                json!({"type":"connector","index":"a2","mode":1,
                "source":{"id":"box-a","position":[1,0.5]},
                "target":{"id":"box-b","position":[0,0.5]}}),
                "Join",
            ),
            element(
                "cross",
                json!({"type":"connector","index":"a7","mode":2,
                "source":{"id":"label","position":[1,0.5]},
                "target":{"id":"box-c","position":[0,0.5]}}),
                "Cross",
            ),
            element(
                "free",
                json!({"type":"connector","index":"a6","mode":0,
                "source":{"position":[90,130]},"target":{"position":[160,150]},
                "labelXYWH":[90,130,64,22]}),
                "Free",
            ),
            element(
                "group",
                json!({"type":"group","index":"a0","children":{"box-a":true,"box-c":true}}),
                "Group",
            ),
        ]
    }

    fn snapshot(doc_id: &str, elements: Vec<SurfaceElement>) -> PageSnapshot {
        fn block(
            id: &str,
            flavour: &str,
            content: BlockContent,
            children: Vec<BlockNode>,
        ) -> BlockNode {
            BlockNode {
                id: id.into(),
                flavour: flavour.into(),
                version: None,
                props: BTreeMap::new(),
                content,
                children,
            }
        }
        let surface = block(
            "surface",
            "affine:surface",
            BlockContent::Surface {
                element_count: elements.len(),
                elements,
            },
            vec![],
        );
        PageSnapshot {
            doc_id: doc_id.into(),
            surface_ref_registration: Default::default(),
            root: Some(block(
                "page",
                "affine:page",
                BlockContent::Page {
                    title: RichText::default(),
                },
                vec![surface],
            )),
            detached: vec![],
        }
    }

    fn surface(doc: &PageSnapshot) -> &[SurfaceElement] {
        doc.root
            .as_ref()
            .unwrap()
            .children
            .iter()
            .find_map(|node| match &node.content {
                BlockContent::Surface { elements, .. } => Some(elements.as_slice()),
                _ => None,
            })
            .unwrap()
    }

    fn scene(
        state: &mut EdgelessCanvasState,
        snapshot: &PageSnapshot,
        doc_rev: u64,
        window: &Window,
    ) {
        prepare_edgeless_scene(
            state,
            &EdgelessRenderInput {
                snapshot,
                doc_rev,
                env_rev: 1,
                preview_rev: 0,
                preedit_nonce: 0,
                theme: THEME,
                palette: &THEME.palette(),
                page_titles: &BTreeMap::new(),
                images: &HashMap::new(),
                pdf_previews: None,
                doc_directory: None,
                viewport_width: 400.,
                viewport_height: 240.,
                direction: ui::Direction::Ltr,
                form_factor: crate::FormFactor::Desktop,
                utc_offset_minutes: 0,
                utc_offset_at: None,
                editing_selection: None,
                local_collapsed: None,
                default_code_line_numbers: None,
            },
            window,
        );
    }

    fn drag(initial: &[SpatialItemInfo], selection: &[&str], delta: (f32, f32)) -> EdgelessGesture {
        EdgelessGesture::DragSelection {
            start_world: (0., 0.),
            current_world: delta,
            initial: initial
                .iter()
                .filter(|i| selection.contains(&i.id.as_str()))
                .map(|i| DragItemInitial {
                    id: i.id.clone(),
                    kind: i.kind,
                    surface_id: i.surface_id.clone(),
                    rect: i.rect,
                    rotate_deg: i.rotate_deg,
                    points: None,
                    connector_source: None,
                    connector_target: None,
                    connector_label_xywh: None,
                })
                .collect(),
            shift: false,
            alt_clone: false,
            pending_dblclick: None,
        }
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() <= 0.0001, "{a} != {b}");
    }

    fn same_rect(a: Bounds<Pixels>, b: Bounds<Pixels>) {
        for (a, b) in [
            (a.left(), b.left()),
            (a.top(), b.top()),
            (a.right(), b.right()),
            (a.bottom(), b.bottom()),
        ] {
            near(a.into(), b.into());
        }
    }

    fn same_layout(actual: &SurfaceLayout, full: &SurfaceLayout) {
        assert!(actual.item_ids().eq(full.item_ids()));
        for (a, b) in actual.items.iter().zip(&full.items) {
            for (x, y) in a.local_xywh.into_iter().zip(b.local_xywh) {
                assert!((x - y).abs() < 1e-8, "{}: {x} != {y}", a.id);
            }
            same_rect(a.bounds, b.bounds);
            assert_eq!(a.polyline.len(), b.polyline.len(), "{}", a.id);
            for ((ax, ay), (bx, by)) in a.polyline.iter().zip(&b.polyline) {
                near(*ax, *bx);
                near(*ay, *by);
            }
            for (a_clip, b_clip, a_transform, b_transform) in [
                (a.label_clip, b.label_clip, a.transform, b.transform),
                (
                    a.path_cutout,
                    b.path_cutout,
                    a.path_transform,
                    b.path_transform,
                ),
            ] {
                match (a_clip, b_clip) {
                    (Some(ac), Some(bc)) => same_rect(
                        a_transform.map_bounds_pixels(ac.ui()),
                        b_transform.map_bounds_pixels(bc.ui()),
                    ),
                    _ => assert_eq!(a_clip, b_clip),
                }
            }
            match (&a.label, &b.label) {
                (Some(al), Some(bl)) => {
                    assert_eq!(al.layout.size(), bl.layout.size());
                    let ap = a.transform.apply(al.origin.ui());
                    let bp = b.transform.apply(bl.origin.ui());
                    near(ap.x.into(), bp.x.into());
                    near(ap.y.into(), bp.y.into());
                }
                _ => assert_eq!(a.label.is_some(), b.label.is_some()),
            }
        }
    }

    fn same_hits(actual: &EdgelessCanvasState, full: &EdgelessCanvasState) {
        assert!(
            actual.authoring.painted_items.iter().map(|i| &i.id).eq(full
                .authoring
                .painted_items
                .iter()
                .map(|i| &i.id))
        );
        for x in (5..345).step_by(9) {
            for y in (5..205).step_by(7) {
                let hit = |state: &EdgelessCanvasState| {
                    state
                        .authoring
                        .hit_test_world(x as f32, y as f32, 1.)
                        .map(|i| i.id.clone())
                };
                assert_eq!(hit(actual), hit(full), "hit at {x},{y}");
            }
            let marquee = WorldRect::new(x as f32, 30., 80., 110.);
            let select = |state: &EdgelessCanvasState| {
                state
                    .authoring
                    .painted_items
                    .iter()
                    .filter(|i| match i.kind {
                        SpatialItemKind::Frame if !i.frame_children.is_empty() => {
                            marquee.contains_rect(i.rect)
                        }
                        SpatialItemKind::Group => false,
                        _ => marquee.intersects(i.rect),
                    })
                    .map(|i| i.id.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(select(actual), select(full), "marquee at {x}");
        }
    }

    #[test]
    fn note_only_scene_reuses_cache_until_document_or_geometry_changes() {
        let app = Application::with_platform(HeadlessPlatform::new(300, 220, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut doc = snapshot("note-board", vec![]);
                doc.root.as_mut().unwrap().children = vec![BlockNode {
                    id: "note".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: "[20,30,120,80]".into(),
                        background: Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![],
                }];
                let mut state = EdgelessCanvasState::new();
                scene(&mut state, &doc, 1, window);
                let first = Rc::clone(&state.authoring.painted_items);
                assert_eq!(first.len(), 1);
                scene(&mut state, &doc, 1, window);
                assert!(Rc::ptr_eq(&first, &state.authoring.painted_items));

                doc.doc_id = "other-note-board".into();
                scene(&mut state, &doc, 1, window);
                let switched = Rc::clone(&state.authoring.painted_items);
                assert!(!Rc::ptr_eq(&first, &switched));

                let BlockContent::Note { xywh, .. } =
                    &mut doc.root.as_mut().unwrap().children[0].content
                else {
                    unreachable!()
                };
                *xywh = "[60,30,120,80]".into();
                scene(&mut state, &doc, 1, window);
                let shifted = &state.authoring.painted_items;
                assert!(!Rc::ptr_eq(&switched, shifted));
                assert_eq!(shifted[0].rect.x, 60.);
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }

    #[test]
    fn surface_geometry_tracks_crdt_label_commit_auto_height_undo_and_redo() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec},
            session::PageDocSession,
        };
        use y_octo::{Any, SessionValue};

        let mut page = PageDocSession::new("synthetic-undo", 42).unwrap();
        page.add_block(
            "page",
            BlockSpec::Page {
                title: "Board".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        let id = page.ensure_surface_block(2).unwrap();
        page.add_surface_element(
            &id,
            "box",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[20,30,100,52]".into(),
                seed: 42,
                filled: true,
                text: Some("Hello".into()),
            },
            3,
        )
        .unwrap();
        page.add_surface_element(
            &id,
            "line",
            "a1",
            SurfaceElementSpec::Connector {
                mode: 0,
                seed: 23,
                source: ConnectorEndpointSpec::element("box", Some([0.5, 1.])),
                target: ConnectorEndpointSpec::point(215., 160.),
                text: Some("Link".into()),
                label_xywh: None,
            },
            4,
        )
        .unwrap();
        page.stop_capturing().unwrap();
        let initial = page.read_page_snapshot().unwrap();
        page.splice_surface_element_text(&id, "box", "text", 5, 0, "!", 10)
            .unwrap();
        let typed = page.read_page_snapshot().unwrap();
        page.stop_capturing().unwrap();
        page.splice_surface_element_text(&id, "box", "text", 6, 0, "\n中文", 100)
            .unwrap();
        // The host writes AUTO_HEIGHT to xywh after it lays out the inline editor.
        page.set_surface_element_field(
            &id,
            "box",
            "xywh",
            SessionValue::Any(Any::String("[20,30,100,90]".into())),
            100,
        )
        .unwrap();
        let grown = page.read_page_snapshot().unwrap();
        page.undo().unwrap().unwrap();
        let undone = page.read_page_snapshot().unwrap();
        page.redo().unwrap().unwrap();
        let redone = page.read_page_snapshot().unwrap();
        assert_eq!(undone, typed);
        assert_eq!(redone, grown);

        let app = Application::with_platform(HeadlessPlatform::new(300, 220, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut previous = Vec::new();
                let external = Rc::new(BTreeMap::new());
                let mut previous_line = None;
                for (doc, rerouted) in [
                    (&initial, true),
                    (&typed, false),
                    (&grown, true),
                    (&undone, true),
                    (&redone, true),
                ] {
                    let elements = surface(doc);
                    let actual = SurfaceSceneInput {
                        doc_id: &doc.doc_id,
                        root: doc.root.as_ref(),
                        external: &external,
                        overrides: &BTreeMap::new(),
                        theme: THEME,
                        window,
                    }
                    .layout(&id, elements, &previous);
                    same_layout(
                        &actual,
                        &layout_surface_in_doc(
                            doc.root.as_ref(),
                            elements,
                            &external,
                            THEME,
                            window,
                        ),
                    );
                    let line = Rc::clone(&actual.cache["line"].item.paths);
                    assert_eq!(
                        previous_line
                            .as_ref()
                            .is_none_or(|old| !Rc::ptr_eq(old, &line)),
                        rerouted
                    );
                    previous_line = Some(line);
                    previous = vec![actual];
                }
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }

    mod synthetic_fixture {
        include!("../../tests/fixtures/synthetic_surface.rs");
    }

    #[test]
    fn synthetic_board_reuses_drag_and_commit_geometry_and_rebuilds_only_the_edited_label() {
        let app = Application::with_platform(HeadlessPlatform::new(400, 240, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let doc = synthetic_fixture::seed_board("Attached label");
                let typed = synthetic_fixture::seed_board("Attached label!");
                let external = Rc::new(BTreeMap::new());
                let mut state = EdgelessCanvasState::new();
                scene(&mut state, &doc, 1, window);
                let ids = state
                    .authoring
                    .painted_items
                    .iter()
                    .map(|i| i.id.as_str())
                    .collect::<Vec<_>>();
                let gesture = drag(&state.authoring.painted_items, &ids, (17., 13.));
                state.authoring.gesture = Some(gesture);
                let overrides = state.authoring.live_overrides();
                let empty_overrides = BTreeMap::new();
                let mut input = SurfaceSceneInput {
                    doc_id: &doc.doc_id,
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &empty_overrides,
                    theme: THEME,
                    window,
                };
                let baseline = [input.layout("synthetic-surface", surface(&doc), &[])];
                input.overrides = &overrides;
                let moved = input.layout("synthetic-surface", surface(&doc), &baseline);
                let changed = |layout: &SurfaceLayout| {
                    layout
                        .items
                        .iter()
                        .filter_map(|item| {
                            (!Rc::ptr_eq(
                                &baseline[0].cache[item.id.as_str()].item.paths,
                                &item.paths,
                            ))
                            .then_some(item.id.clone())
                        })
                        .collect::<Vec<_>>()
                };
                assert_eq!(moved.items.len(), 250);
                assert!(changed(&moved).is_empty(), "rebuilt {:?}", changed(&moved));
                for (before, after) in baseline[0].items.iter().zip(&moved.items) {
                    if let (Some(before), Some(after)) = (&before.label, &after.label) {
                        assert!(Rc::ptr_eq(&before.layout, &after.layout));
                    }
                }

                input.overrides = &empty_overrides;
                input.root = typed.root.as_ref();
                let edited = input.layout("synthetic-surface", surface(&typed), &baseline);
                assert_eq!(changed(&edited), ["shape-0"]);

                let committed = |doc: &PageSnapshot| {
                    snapshot(
                        &doc.doc_id,
                        surface(doc)
                            .iter()
                            .map(|e| {
                                crate::surface::incremental::patch_element(e, overrides.get(&e.id))
                            })
                            .collect(),
                    )
                };
                let committed_doc = committed(&doc);
                let committed_edit = committed(&typed);
                input.root = committed_doc.root.as_ref();
                let placed =
                    [input.layout("synthetic-surface", surface(&committed_doc), &baseline)];
                assert!(
                    changed(&placed[0]).is_empty(),
                    "commit rebuilt {:?}",
                    changed(&placed[0])
                );
                input.root = committed_edit.root.as_ref();
                let reedited = input.layout("synthetic-surface", surface(&committed_edit), &placed);
                for (a, b) in reedited.items.iter().zip(&placed[0].items) {
                    assert_eq!(Rc::ptr_eq(a, b), a.id != "shape-0", "placement of {}", a.id);
                }
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }

    #[test]
    fn incremental_surfaces_match_full_layout_through_drag_edit_topology_and_document_changes() {
        let app = Application::with_platform(HeadlessPlatform::new(400, 240, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let original = fixture();
                let mut resized = original.clone();
                let SurfaceElementKind::Shape(s) = &mut resized[1].kind else {
                    unreachable!()
                };
                s.xywh[2] = 105.;
                resized[1].rotate = 25.;
                let mut typed = resized.clone();
                let SurfaceElementKind::Shape(s) = &mut typed[1].kind else {
                    unreachable!()
                };
                s.text = text("Box!");
                let mut ime = typed.clone();
                let SurfaceElementKind::Text(s) = &mut ime[0].kind else {
                    unreachable!()
                };
                s.text = text("Label中文\nSecond line");
                s.xywh[3] = 64.;
                let mut deleted = ime.clone();
                deleted.retain(|e| e.id != "box-a");
                let mut switched = original.clone();
                switched[0].hidden = true;
                let mut with_mindmap = ime.clone();
                with_mindmap.extend([
                    element("root-node", json!({"type":"shape","index":"a9","xywh":[40,140,60,30]}), ""),
                    element("child-node", json!({"type":"shape","index":"a9","xywh":[200,140,60,30]}), ""),
                    element("tree", json!({"type":"mindmap","index":"a8","children":{
                        "root-node":{"index":"a0"}, "child-node":{"index":"a1","parent":"root-node"}
                    }}), ""),
                ]);
                let mut collapsed = with_mindmap.clone();
                let SurfaceElementKind::Mindmap(tree) = &mut collapsed.last_mut().unwrap().kind else {
                    unreachable!()
                };
                tree.nodes.get_mut("root-node").unwrap().collapsed = true;
                let cases = [
                    ("start", "board", 1, &original, None),
                    ("drag", "board", 1, &original, Some((16., 10.))),
                    (
                        "fractional drag",
                        "board",
                        1,
                        &original,
                        Some((0.125, -0.125)),
                    ),
                    ("cancel", "board", 1, &original, None),
                    ("resize and rotate", "board", 2, &resized, None),
                    ("shape label", "board", 3, &typed, None),
                    ("IME and height", "board", 4, &ime, None),
                    ("undo", "board", 5, &typed, None),
                    ("redo", "board", 6, &ime, None),
                    (
                        "delete during drag",
                        "board",
                        7,
                        &deleted,
                        Some((18., -12.)),
                    ),
                    ("mindmap", "board", 8, &with_mindmap, None),
                    ("collapse", "board", 9, &collapsed, None),
                    ("frame membership", "board", 10, &collapsed, None),
                    ("change frame membership", "board", 11, &collapsed, None),
                    ("switch document", "other-board", 11, &switched, None),
                ];
                let mut state = EdgelessCanvasState::new();
                let mut previous = Vec::new();
                let external = Rc::new(BTreeMap::new());
                let mut initial: Rc<[SpatialItemInfo]> = Rc::from([]);
                for (name, id, rev, elements, delta) in cases {
                    let mut doc = snapshot(id, elements.clone());
                    if matches!(name, "frame membership" | "change frame membership") {
                        let child = if name == "frame membership" { "box-b" } else { "label" };
                        let props = BTreeMap::from([
                            ("prop:index".into(), json!("a1")),
                            ("prop:childElementIds".into(), json!({(child):true})),
                        ]);
                        doc.root.as_mut().unwrap().children[0].children.push(BlockNode {
                            id: "frame".into(),
                            flavour: "affine:frame".into(),
                            version: None,
                            content: BlockContent::Frame {
                                title: text("Frame"),
                                xywh: "[20,20,310,210]".into(),
                            },
                            props,
                            children: vec![],
                        });
                    }
                    state.authoring.gesture =
                        delta.map(|d| drag(&initial, &["box-a", "box-b", "label", "free"], d));
                    let overrides = state.authoring.live_overrides();
                    scene(&mut state, &doc, rev, window);
                    if name == "start" {
                        initial = Rc::clone(&state.authoring.painted_items);
                    }
                    let input = SurfaceSceneInput {
                        doc_id: id,
                        root: doc.root.as_ref(),
                        external: &external,
                        overrides: &overrides,
                        theme: THEME,
                        window,
                    };
                    let placed = input.layout("surface", surface(&doc), &previous);
                    let patched = elements
                        .iter()
                        .map(|e| crate::surface::incremental::patch_element(e, overrides.get(&e.id)))
                        .collect::<Vec<_>>();
                    let uncached = layout_surface_in_doc(
                        doc.root.as_ref(),
                        &patched,
                        &external,
                        THEME,
                        window,
                    );
                    same_layout(&placed, &uncached);
                    let mut fresh = EdgelessCanvasState::new();
                    fresh.authoring.gesture = state.authoring.gesture.clone();
                    scene(&mut fresh, &doc, rev, window);
                    same_hits(&state, &fresh);
                    if let Some(old) = previous.first() {
                        let same_path = |id: &str| {
                            Rc::ptr_eq(&old.cache[id].item.paths, &placed.cache[id].item.paths)
                        };
                        match name {
                            "drag" => {
                                for id in ["box-a", "box-b", "free", "join"] {
                                    assert!(same_path(id), "drag rebuilt {id}");
                                }
                                assert!(!same_path("cross"));
                            }
                            "fractional drag" => assert!(!same_path("join")),
                            "resize and rotate" => assert!(!same_path("join")),
                            "shape label" => {
                                assert!(!same_path("box-a"));
                                assert!(same_path("join"));
                            }
                            "IME and height" => assert!(!same_path("cross")),
                            "switch document" => assert!(!same_path("box-b")),
                            _ => {}
                        }
                    }
                    if overrides.is_empty() {
                        previous = vec![placed];
                    }
                }
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }

    #[test]
    fn translated_paths_glyphs_and_masks_match_full_pixels_at_both_pixel_scales() {
        let cases = [
            ((16., 10.), 0., 1., None),
            ((16.375, 10.625), 0., 1., None),
            ((16.375, 10.625), 23., 1., None),
            ((16., 10.), 23., 1., None),
            ((16.375, 10.625), 0., 2., None),
            ((180.25, -25.375), 12., 1., None),
            ((0.125, 0.375), 0., 1., None),
            ((16.375, 10.625), 0., 1., Some("label")),
            ((16.375, 10.625), 0., 1., Some("box-b")),
            ((16.375, 10.625), 0., 1., Some("free")),
        ];
        let differences =
            cases.map(|(delta, rotate, scale, only)| pixel_differences(delta, rotate, scale, only));
        assert_eq!(differences, [0; 10], "different RGBA pixels by case");
    }

    fn pixel_differences(delta: (f32, f32), rotate: f64, scale: f32, only: Option<&str>) -> usize {
        let platform = HeadlessPlatform::new(400, 240, scale);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut elements = fixture();
                elements[1].rotate = rotate;
                if let Some(id) = only {
                    elements.retain(|element| element.id == id);
                }
                let doc = snapshot("synthetic-surface-pixels", elements);
                let elements = surface(&doc);
                let external = Rc::new(BTreeMap::new());
                let mut state = EdgelessCanvasState::new();
                scene(&mut state, &doc, 1, window);
                state.authoring.gesture = Some(drag(
                    &state.authoring.painted_items,
                    &["box-a", "box-b", "label", "free"],
                    delta,
                ));
                let overrides = state.authoring.live_overrides();
                let input = SurfaceSceneInput {
                    doc_id: &doc.doc_id,
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &BTreeMap::new(),
                    theme: THEME,
                    window,
                };
                let base = input.layout("surface", elements, &[]);
                let patched = elements
                    .iter()
                    .map(|e| crate::surface::incremental::patch_element(e, overrides.get(&e.id)))
                    .collect::<Vec<_>>();
                let full =
                    layout_surface_in_doc(doc.root.as_ref(), &patched, &external, THEME, window);
                let translated = SurfaceSceneInput {
                    overrides: &overrides,
                    ..input
                }
                .layout("surface", elements, &[base]);
                cx.new(|_| PixelSurface {
                    layouts: [Rc::new(full), Rc::new(translated)],
                    active: 0,
                })
            })
            .unwrap()
        });
        let headless = platform.windows().into_iter().next().unwrap();
        headless.request_frame();
        let full = app
            .update(|cx| {
                win.update(cx, |view, window, cx| {
                    let full = window.render_to_image().unwrap();
                    view.active = 1;
                    cx.notify();
                    full
                })
            })
            .unwrap();
        headless.request_frame();
        let cached = app
            .update(|cx| win.update(cx, |_, window, _| window.render_to_image().unwrap()))
            .unwrap();
        cached
            .pixels()
            .zip(full.pixels())
            .filter(|(a, b)| a != b)
            .count()
    }

    struct PixelSurface {
        layouts: [Rc<SurfaceLayout>; 2],
        active: usize,
    }

    impl ui::Render for PixelSurface {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            surface_element(
                Rc::clone(&self.layouts[self.active]),
                Bounds::new(ui::point(px(0.), px(0.)), ui::size(px(400.), px(240.))),
                ui::point(px(0.), px(0.)),
            )
        }
    }

    struct EmptySurface;
    impl ui::Render for EmptySurface {
        fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
            div()
        }
    }
}
