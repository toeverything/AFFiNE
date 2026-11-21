//! World-space geometry and paint layout for BlockSuite surface elements.
mod commit_patch;
mod connector;
mod incremental;
mod labels;
mod layout;
pub mod mindmap;
#[cfg(test)]
mod oracle;
mod orthogonal;
mod paint;
mod rough;
pub mod rtl;
mod shapes;
mod strokes;

pub(crate) use commit_patch::SurfaceShapeCommitPatch;

pub(crate) use connector::drag_indicator_path;
pub use connector::{preview_connector_polyline, preview_curve_cubic, snap_connector_endpoint};
pub use layout::{SurfaceLayout, layout_surface};
pub(crate) use layout::{SurfaceSceneInput, layout_surface_in_doc};
pub use mindmap::{
    MindmapTree, MindmapTreeNode, build_mindmap_tree, collapsed_descendant_ids,
    compute_mindmap_layout, mindmap_connectors, resolve_surface_element_bounds,
};
pub(crate) use paint::paint_surface_transformed;
pub use paint::{paint_surface, surface_element};
pub use rtl::is_gfx_text_rtl;
use ui::{Bounds, Pixels, Point, point, px, size};

/// Icon for the whiteboard target of a surface reference.
pub(crate) fn surface_ref_icon(flavour: &str) -> &'static ui_tokens::IconDef {
    use ui_tokens::icons;

    match flavour {
        "affine:frame" => &icons::FRAME,
        "group" => &icons::GROUP,
        "mindmap" => &icons::MINDMAP,
        _ => &icons::EDGELESS,
    }
}

/// Resolves layout bounds for all visible surface elements, including mindmap-positioned
/// child nodes and routed connector polylines (so bound endpoint `[u, v]` port ratios are
/// never mistaken for world-space coordinates near the origin).
pub(crate) fn resolve_surface_scene_bounds(
    elements: &[blocksuite_playground_doc::read::SurfaceElement],
    external_bounds: &std::collections::BTreeMap<String, WorldBounds>,
) -> (
    std::collections::BTreeMap<String, WorldBounds>,
    std::collections::BTreeSet<String>,
) {
    let (mut bounds, collapsed_hidden) = resolve_surface_element_bounds(elements, external_bounds);
    // Only connectors read the shape types, so a scene without one builds no map.
    let mut shapes: Option<
        std::collections::BTreeMap<&str, blocksuite_playground_doc::read::ShapeType>,
    > = None;
    for e in elements
        .iter()
        .filter(|e| !e.hidden && !collapsed_hidden.contains(&e.id))
    {
        match &e.kind {
            blocksuite_playground_doc::read::SurfaceElementKind::Connector(c) => {
                let shapes = shapes.get_or_insert_with(|| {
                    elements
                        .iter()
                        .filter_map(|e| match &e.kind {
                            blocksuite_playground_doc::read::SurfaceElementKind::Shape(s) => {
                                Some((e.id.as_str(), s.shape_type))
                            }
                            _ => None,
                        })
                        .collect()
                });
                if let Some(route) = connector::route(c, &bounds, shapes) {
                    let half = (c.stroke_width * 0.5).max(0.5);
                    bounds.insert(e.id.clone(), extent(&route.samples).expand(half));
                }
            }
            blocksuite_playground_doc::read::SurfaceElementKind::Brush(s)
            | blocksuite_playground_doc::read::SurfaceElementKind::Highlighter(s) => {
                let half = (s.line_width * 0.5).max(0.5);
                bounds.insert(
                    e.id.clone(),
                    WorldBounds {
                        xywh: s.xywh,
                        rotate: e.rotate,
                    }
                    .aabb()
                    .expand(half),
                );
            }
            _ => {}
        }
    }
    (bounds, collapsed_hidden)
}

/// Sorts surface elements in hierarchical z-order matching `edgeless::order::Layers`:
/// every `Group` / `Mindmap` container sits at its own `index` relative to sibling
/// elements, while its member nodes immediately follow it (painting above mindmap branch
/// connectors without lifting earlier unrelated shapes above later mindmap branches).
pub(super) fn sort_surface_elements_hierarchically<'a>(
    all_elements: &'a [blocksuite_playground_doc::read::SurfaceElement],
    ordered: &mut [&'a blocksuite_playground_doc::read::SurfaceElement],
) {
    use blocksuite_playground_doc::read::SurfaceElementKind;
    use std::collections::HashMap;
    let mut indices: HashMap<&'a str, &'a str> = HashMap::with_capacity(all_elements.len());
    let mut parents: HashMap<&'a str, &'a str> = HashMap::new();
    let set_parent = |parents: &mut HashMap<&'a str, &'a str>, id: &'a str, parent: &'a str| {
        let mut anc = parent;
        loop {
            if anc == id {
                return;
            }
            match parents.get(anc) {
                Some(next) => anc = next,
                None => break,
            }
        }
        parents.entry(id).or_insert(parent);
    };
    for e in all_elements {
        indices.insert(e.id.as_str(), e.index.as_str());
        match &e.kind {
            SurfaceElementKind::Group { children, .. } => {
                for child in children {
                    set_parent(&mut parents, child.as_str(), e.id.as_str());
                }
            }
            SurfaceElementKind::Mindmap(mm) => {
                for child in mm.nodes.keys() {
                    set_parent(&mut parents, child.as_str(), e.id.as_str());
                }
            }
            _ => {}
        }
    }
    let index_of = |id: &str| indices.get(id).copied().unwrap_or(DEFAULT_INDEX);
    if parents.is_empty() {
        // Fractional indices are strings, so this comparison is a total order.
        ordered.sort_by(|a, b| index_of(a.id.as_str()).cmp(index_of(b.id.as_str())));
        return;
    }
    let path_of = |id: &'a str| {
        let mut path = LayerPath::Inline {
            buf: [("", ""); INLINE_DEPTH],
            len: 0,
        };
        let mut node = id;
        loop {
            path.push((node, index_of(node)));
            match parents.get(node) {
                Some(&parent) => node = parent,
                None => break,
            }
        }
        path.steps_mut().reverse();
        path
    };
    let paths: Vec<_> = ordered.iter().map(|e| path_of(e.id.as_str())).collect();
    let mut keyed: Vec<_> = paths.iter().zip(ordered.iter().copied()).collect();
    stable_sort(&mut keyed, |a, b| cmp_paths(a.0, b.0));
    for (slot, (_, e)) in ordered.iter_mut().zip(keyed) {
        *slot = e;
    }
}

const DEFAULT_INDEX: &str = "a0";
const INLINE_DEPTH: usize = 8;

/// The `(id, index)` steps from the topmost ancestor down to an element.
/// Up to `INLINE_DEPTH` steps stay on the stack; deeper paths move to the heap.
enum LayerPath<'s> {
    Inline {
        buf: [(&'s str, &'s str); INLINE_DEPTH],
        len: u8,
    },
    Heap(Vec<(&'s str, &'s str)>),
}

impl<'s> LayerPath<'s> {
    fn push(&mut self, step: (&'s str, &'s str)) {
        match self {
            Self::Inline { buf, len } => match buf.get_mut(usize::from(*len)) {
                Some(slot) => {
                    *slot = step;
                    *len += 1;
                }
                None => {
                    let mut steps = Vec::with_capacity(INLINE_DEPTH * 2);
                    steps.extend_from_slice(buf);
                    steps.push(step);
                    *self = Self::Heap(steps);
                }
            },
            Self::Heap(steps) => steps.push(step),
        }
    }

    fn steps(&self) -> &[(&'s str, &'s str)] {
        match self {
            Self::Inline { buf, len } => buf.get(..usize::from(*len)).unwrap_or_default(),
            Self::Heap(steps) => steps,
        }
    }

    fn steps_mut(&mut self) -> &mut [(&'s str, &'s str)] {
        match self {
            Self::Inline { buf, len } => buf.get_mut(..usize::from(*len)).unwrap_or_default(),
            Self::Heap(steps) => steps,
        }
    }
}

/// Compares the indices at the first step where the two paths differ.
/// Two different nodes with equal indices are equal, whatever follows them.
/// If one path is a prefix of the other, the shorter path is first.
fn cmp_paths(a: &LayerPath<'_>, b: &LayerPath<'_>) -> std::cmp::Ordering {
    let (a, b) = (a.steps(), b.steps());
    for (&(left_id, left_idx), &(right_id, right_idx)) in a.iter().zip(b) {
        if left_id != right_id {
            return left_idx.cmp(right_idx);
        }
    }
    a.len().cmp(&b.len())
}

/// Stable bottom-up merge sort. `cmp_paths` is not a total order (a member can tie
/// with an element that also ties with its group), and `slice::sort_by` may panic on
/// such input. This sort gives the stable order for every total order and a
/// deterministic permutation of the input otherwise.
fn stable_sort<T: Copy>(items: &mut Vec<T>, cmp: impl Fn(&T, &T) -> std::cmp::Ordering) {
    let mut scratch = Vec::with_capacity(items.len());
    let mut width = 1;
    while width < items.len() {
        scratch.clear();
        for pair in items.chunks(width * 2) {
            let (left, right) = pair.split_at_checked(width).unwrap_or((pair, &[]));
            let (mut left, mut right) = (left.iter().peekable(), right.iter().peekable());
            while let (Some(&&l), Some(&&r)) = (left.peek(), right.peek()) {
                if cmp(&r, &l) == std::cmp::Ordering::Less {
                    scratch.push(r);
                    right.next();
                } else {
                    scratch.push(l);
                    left.next();
                }
            }
            scratch.extend(left.chain(right).copied());
        }
        std::mem::swap(items, &mut scratch);
        width *= 2;
    }
}

/// Returns `true` when any routed branch connector of `mindmap` intersects `(fx, fy, fw, fh)`.
pub(crate) fn mindmap_intersects_rect(
    mindmap: &blocksuite_playground_doc::read::SurfaceMindmap,
    bounds: &std::collections::BTreeMap<String, WorldBounds>,
    shapes: &std::collections::BTreeMap<&str, blocksuite_playground_doc::read::ShapeType>,
    frect: (f32, f32, f32, f32),
) -> bool {
    mindmap_connectors(mindmap, bounds)
        .iter()
        .any(|conn| connector_intersects_rect(conn, bounds, shapes, frect))
}

/// Returns `true` when the routed polyline of `connector` (resolved against `bounds` and `shapes`)
/// has at least one segment intersecting the world-space axis-aligned rectangle `(fx, fy, fw, fh)`.
pub(crate) fn connector_intersects_rect(
    connector: &blocksuite_playground_doc::read::SurfaceConnector,
    bounds: &std::collections::BTreeMap<String, WorldBounds>,
    shapes: &std::collections::BTreeMap<&str, blocksuite_playground_doc::read::ShapeType>,
    (fx, fy, fw, fh): (f32, f32, f32, f32),
) -> bool {
    let Some(route) = connector::route(connector, bounds, shapes) else {
        return false;
    };
    let (x0, y0, x1, y1) = (
        f64::from(fx),
        f64::from(fy),
        f64::from(fx + fw),
        f64::from(fy + fh),
    );
    route
        .samples
        .windows(2)
        .any(|seg| segment_intersects_aabb(seg[0], seg[1], x0, y0, x1, y1))
}

fn segment_intersects_aabb(a: P, b: P, x0: f64, y0: f64, x1: f64, y1: f64) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a.0 - x0),
        (dx, x1 - a.0),
        (-dy, a.1 - y0),
        (dy, y1 - a.1),
    ] {
        if p.abs() < 1e-12 {
            if q < 0.0 {
                return false;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                t0 = t0.max(r);
            } else {
                t1 = t1.min(r);
            }
            if t0 > t1 {
                return false;
            }
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldBounds {
    pub xywh: [f64; 4],
    pub rotate: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct P(f64, f64);
impl P {
    fn add(self, p: Self) -> Self {
        Self(self.0 + p.0, self.1 + p.1)
    }
    fn sub(self, p: Self) -> Self {
        Self(self.0 - p.0, self.1 - p.1)
    }
    fn scale(self, k: f64) -> Self {
        Self(self.0 * k, self.1 * k)
    }
    fn length(self) -> f64 {
        self.0.hypot(self.1)
    }
    fn unit(self) -> Self {
        self.scale(1. / self.length().max(1e-12))
    }
    fn rotate(self, degrees: f64) -> Self {
        let (s, c) = degrees.to_radians().sin_cos();
        Self(c * self.0 - s * self.1, s * self.0 + c * self.1)
    }
    fn ui(self) -> Point<Pixels> {
        point(px(self.0 as f32), px(self.1 as f32))
    }
    fn lerp(self, q: Self, t: f64) -> Self {
        self.add(q.sub(self).scale(t))
    }
}
impl WorldBounds {
    fn at(self, nx: f64, ny: f64) -> P {
        let [x, y, w, h] = self.xywh;
        P(x + w / 2., y + h / 2.).add(P((nx - 0.5) * w, (ny - 0.5) * h).rotate(self.rotate))
    }
    pub(crate) fn aabb(self) -> Self {
        extent(&[
            self.at(0., 0.),
            self.at(1., 0.),
            self.at(1., 1.),
            self.at(0., 1.),
        ])
    }
    fn contains(self, p: P, tolerance: f64) -> bool {
        let [x, y, w, h] = self.xywh;
        p.0 > x + tolerance
            && p.0 < x + w - tolerance
            && p.1 > y + tolerance
            && p.1 < y + h - tolerance
    }
    pub(crate) fn expand(self, m: f64) -> Self {
        let [x, y, w, h] = self.xywh;
        Self {
            xywh: [x - m, y - m, w + 2. * m, h + 2. * m],
            rotate: 0.,
        }
    }
    fn union(self, b: Self) -> Self {
        let a = self.aabb();
        let b = b.aabb();
        extent(&[a.at(0., 0.), a.at(1., 1.), b.at(0., 0.), b.at(1., 1.)])
    }
    pub(crate) fn ui(self) -> Bounds<Pixels> {
        let [x, y, w, h] = self.xywh;
        Bounds::new(P(x, y).ui(), size(px(w as f32), px(h as f32)))
    }
}
// ECMAScript toFixed(2) rounds a tie away from zero. FMA preserves the
// residual when multiplying by 100 rounded the exact product to a half.
fn hundredths(x: f64) -> f64 {
    let a = x.abs();
    let product = a * 100.;
    let rounded = if product.fract() == 0.5 && a.mul_add(100., -product) < 0. {
        product.floor()
    } else {
        product.round()
    };
    (rounded / 100.).copysign(x)
}
fn extent(points: &[P]) -> WorldBounds {
    let Some(&P(mut x, mut y)) = points.first() else {
        return WorldBounds::default();
    };
    let (mut right, mut bottom) = (x, y);
    for &P(px, py) in points {
        x = x.min(px);
        y = y.min(py);
        right = right.max(px);
        bottom = bottom.max(py);
    }
    WorldBounds {
        xywh: [x, y, right - x, bottom - y],
        rotate: 0.,
    }
}
/// Contours retain the Bézier controls until GPU path tessellation.
#[derive(Clone, Copy, Debug)]
enum Edge {
    Line(P),
    Quad(P, P),
    Cubic(P, P, P),
}
#[derive(Clone)]
struct Contour {
    start: P,
    edges: Vec<Edge>,
    closed: bool,
}
impl Contour {
    fn polygon(points: &[P], closed: bool) -> Self {
        // An empty outline must not close a subpath at the origin.
        let Some(&start) = points.first() else {
            return Self {
                start: P::default(),
                edges: Vec::new(),
                closed: false,
            };
        };
        Self {
            start,
            edges: points.iter().skip(1).copied().map(Edge::Line).collect(),
            closed,
        }
    }
    fn emit(&self, b: &mut ui::PathBuilder) {
        b.move_to(self.start.ui());
        for &e in &self.edges {
            match e {
                Edge::Quad(c, p) => b.curve_to(p.ui(), c.ui()),
                Edge::Line(p) => b.line_to(p.ui()),
                Edge::Cubic(c, d, p) => b.cubic_bezier_to(p.ui(), c.ui(), d.ui()),
            }
        }
        if self.closed {
            b.close();
        }
    }
    fn mapped(mut self, f: impl Fn(P) -> P) -> Self {
        self.start = f(self.start);
        for e in &mut self.edges {
            *e = match *e {
                Edge::Quad(c, p) => Edge::Quad(f(c), f(p)),
                Edge::Line(p) => Edge::Line(f(p)),
                Edge::Cubic(c, d, p) => Edge::Cubic(f(c), f(d), f(p)),
            }
        }
        self
    }
}

pub(crate) fn parse_css_font_stack(raw: &str) -> (String, Vec<String>) {
    let stripped = raw.trim().trim_start_matches("blocksuite:surface:");
    let mut families: Vec<String> = stripped
        .split(',')
        .map(|s| s.trim().trim_matches(['\'', '"']).trim())
        .filter(|s| !s.is_empty())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "sans-serif" | "cursive" | "system-ui" => crate::theme::FONT_SANS.to_string(),
            "monospace" => crate::theme::FONT_CODE.to_string(),
            _ => s.to_string(),
        })
        .collect();
    let primary = if families.is_empty() {
        crate::theme::FONT_SANS.to_string()
    } else {
        families.remove(0)
    };
    (primary, families)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::{SurfaceElement, SurfaceElementKind};
    use std::{cmp::Ordering, collections::BTreeMap};

    /// An element whose `seed` records its position in the input, so that tests can
    /// read the sorted order back.
    fn element(seed: i32, id: &str, index: &str, children: Option<&[&str]>) -> SurfaceElement {
        SurfaceElement {
            id: id.into(),
            index: index.into(),
            hidden: false,
            locked_by_self: false,
            seed,
            rotate: 0.,
            props: BTreeMap::new(),
            kind: match children {
                Some(children) => SurfaceElementKind::Group {
                    title: Default::default(),
                    children: children.iter().map(|&c| c.into()).collect(),
                },
                None => SurfaceElementKind::Unknown {
                    element_type: "shape".into(),
                },
            },
        }
    }

    fn sorted_seeds(elements: &[SurfaceElement]) -> Vec<i32> {
        let mut ordered: Vec<_> = elements.iter().collect();
        sort_surface_elements_hierarchically(elements, &mut ordered);
        ordered.iter().map(|e| e.seed).collect()
    }

    /// The previous comparator: `BTreeMap` lookups, heap paths, and an insertion sort
    /// that never panics.
    struct Reference<'a> {
        indices: BTreeMap<&'a str, &'a str>,
        parents: BTreeMap<&'a str, &'a str>,
    }

    impl<'a> Reference<'a> {
        fn new(elements: &'a [SurfaceElement]) -> Self {
            let mut reference = Self {
                indices: BTreeMap::new(),
                parents: BTreeMap::new(),
            };
            for e in elements {
                reference.indices.insert(&e.id, &e.index);
                if let SurfaceElementKind::Group { children, .. } = &e.kind {
                    for child in children {
                        reference.set_parent(child, &e.id);
                    }
                }
            }
            reference
        }

        fn set_parent(&mut self, id: &'a str, parent: &'a str) {
            let mut ancestor = parent;
            while ancestor != id {
                match self.parents.get(ancestor) {
                    Some(next) => ancestor = next,
                    None => {
                        self.parents.entry(id).or_insert(parent);
                        return;
                    }
                }
            }
        }

        fn path(&self, mut node: &'a str) -> Vec<&'a str> {
            let mut path = vec![node];
            while let Some(&parent) = self.parents.get(node) {
                path.push(parent);
                node = parent;
            }
            path.reverse();
            path
        }

        fn cmp(&self, a: &[&'a str], b: &[&'a str]) -> Ordering {
            let index = |id| self.indices.get(id).copied().unwrap_or("a0");
            for (&left, &right) in a.iter().zip(b) {
                if left != right {
                    return index(left).cmp(index(right));
                }
            }
            a.len().cmp(&b.len())
        }

        fn is_strict_weak_order(&self, paths: &[Vec<&'a str>]) -> bool {
            paths.iter().all(|a| {
                paths.iter().all(|b| {
                    paths.iter().all(|c| {
                        let (ab, bc, ac) = (self.cmp(a, b), self.cmp(b, c), self.cmp(a, c));
                        !(ab == Ordering::Less && bc == Ordering::Less && ac != Ordering::Less)
                            && !(ab == Ordering::Equal
                                && bc == Ordering::Equal
                                && ac != Ordering::Equal)
                    })
                })
            })
        }

        fn sort(&self, elements: &'a [SurfaceElement]) -> Vec<i32> {
            let mut items: Vec<_> = elements
                .iter()
                .map(|e| (self.path(&e.id), e.seed))
                .collect();
            for end in 1..items.len() {
                let mut k = end;
                while k > 0 && self.cmp(&items[k].0, &items[k - 1].0) == Ordering::Less {
                    items.swap(k, k - 1);
                    k -= 1;
                }
            }
            items.into_iter().map(|(_, seed)| seed).collect()
        }
    }

    #[test]
    fn hierarchical_sort_matches_the_reference_on_random_trees() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |bound: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % bound as u64).unwrap()
        };
        let names: Vec<String> = (0..24).map(|i| format!("n{i}")).collect();
        let index_pool = ["a0", "a1", "a2", "a3", "Zz"];
        let (mut compared, mut not_total, mut nested) = (0, 0, 0);
        for case in 0..500 {
            let group_bias = [0, 1, 3, 5][case % 4];
            let elements: Vec<SurfaceElement> = (0..next(40))
                .map(|k| {
                    let children: Vec<&str> = (0..next(4))
                        .map(|_| names[next(names.len())].as_str())
                        .collect();
                    element(
                        i32::try_from(k).unwrap(),
                        &names[next(names.len())],
                        index_pool[next(index_pool.len())],
                        (next(6) < group_bias).then_some(children.as_slice()),
                    )
                })
                .collect();
            let reference = Reference::new(&elements);
            nested += usize::from(!reference.parents.is_empty());
            let sorted = sorted_seeds(&elements);
            let paths: Vec<_> = elements.iter().map(|e| reference.path(&e.id)).collect();
            if reference.is_strict_weak_order(&paths) {
                compared += 1;
                assert_eq!(sorted, reference.sort(&elements), "case {case}");
            } else {
                not_total += 1;
                let mut seeds = sorted.clone();
                seeds.sort_unstable();
                assert!(
                    seeds.into_iter().eq(0..elements.len() as i32),
                    "case {case}"
                );
            }
        }
        assert!(
            compared > 150 && not_total > 100 && nested > 300,
            "{compared} {not_total} {nested}"
        );
    }

    #[test]
    fn hierarchical_sort_handles_duplicates_deep_chains_and_cycles() {
        let deep: Vec<String> = (0..12).map(|i| format!("d{i}")).collect();
        let mut chain: Vec<SurfaceElement> = deep
            .windows(2)
            .zip(1..)
            .map(|(pair, seed)| element(seed, &pair[0], "a5", Some(&[pair[1].as_str()])))
            .collect();
        chain.extend([
            element(20, &deep[11], "a5", Some(&["leaf", "sibling"])),
            element(21, "leaf", "a0", None),
            element(22, "sibling", "a1", None),
            element(23, "x", "a6", None),
        ]);
        let cases: [(&str, Vec<SurfaceElement>, Vec<i32>); 5] = [
            (
                "flat elements by index",
                vec![
                    element(0, "x", "a2", None),
                    element(1, "y", "a1", None),
                    element(2, "z", "a3", None),
                ],
                vec![1, 0, 2],
            ),
            (
                "a duplicate id takes the index of its last entry",
                vec![
                    element(0, "x", "a9", None),
                    element(1, "y", "a5", None),
                    element(2, "x", "a1", None),
                ],
                vec![0, 2, 1],
            ),
            (
                "members follow their group",
                vec![
                    element(0, "m1", "a9", None),
                    element(1, "x", "a3", None),
                    element(2, "g", "a2", Some(&["m1", "m2"])),
                    element(3, "m2", "a0", None),
                    element(4, "y", "a1", None),
                ],
                vec![4, 2, 3, 0, 1],
            ),
            (
                "a cycle keeps the first parent",
                vec![
                    element(0, "a", "a3", Some(&["b"])),
                    element(1, "b", "a2", Some(&["a"])),
                    element(2, "c", "a1", None),
                ],
                vec![2, 0, 1],
            ),
            (
                "paths deeper than the inline buffer",
                chain,
                (1..12).chain([20, 21, 22, 23]).collect(),
            ),
        ];
        for (name, elements, expected) in cases {
            assert_eq!(sorted_seeds(&elements), expected, "{name}");
            assert_eq!(
                Reference::new(&elements).sort(&elements),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn empty_polygon_is_an_open_contour() {
        let contour = Contour::polygon(&[], true);
        assert!(!contour.closed);
        assert!(contour.edges.is_empty());
        assert_eq!(contour.start, P::default());
    }

    #[test]
    fn union_encloses_all_corners_of_rotated_rectangles() {
        let a = WorldBounds {
            xywh: [-10., -10., 20., 20.],
            rotate: 45.,
        };
        let b = WorldBounds {
            xywh: [28., 10., 20., 4.],
            rotate: 90.,
        };
        let radius = 10. * 2.0_f64.sqrt();
        for r in [a.union(b), b.union(a)] {
            let expected = [-radius, -radius, 40. + radius, 22. + radius];
            assert_eq!(r.rotate, 0.);
            for (v, expected) in r.xywh.into_iter().zip(expected) {
                assert!((v - expected).abs() < 1e-9, "{:?}", r.xywh);
            }
        }
    }
}
