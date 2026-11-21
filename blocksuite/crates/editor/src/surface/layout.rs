use super::{
    P, WorldBounds,
    connector::layout_connector_item,
    incremental::{
        CacheEntry, CachedItem, CleanBase, ItemEnv, MindmapEdges, SurfaceStructure, world_override,
    },
    labels::TextStyle,
    mindmap::{
        LayeredBounds, WorldBoundsLookup, external_bounds_fingerprint, mindmap_topologies,
        resolve_bounds_with_flag,
    },
    paint::{Item, ItemPaint, Label, layout_group, layout_shape},
    strokes,
};
use crate::PlaygroundTheme;
use blocksuite_playground_doc::read::*;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};
use ui::{App, Bounds, Pixels, TransformationMatrix, Window};

thread_local! {
    static EMPTY_POLYLINE: Rc<[(f32, f32)]> = Rc::from([]);
}

pub(super) fn empty_polyline() -> Rc<[(f32, f32)]> {
    EMPTY_POLYLINE.with(Rc::clone)
}

/// Laid-out geometry, text and hit-test bounds in document coordinates.
pub struct SurfaceLayout {
    pub(super) items: Rc<Vec<Rc<Item>>>,
    pub(super) delta_cache: HashMap<Rc<str>, CacheEntry>,
    pub(super) clean_base: Option<Rc<CleanBase>>,
    pub(super) structure: Rc<SurfaceStructure>,
    identity: Option<(Rc<str>, Rc<str>)>,
    pub(super) doc_rev: Option<u64>,
    pub(super) theme: PlaygroundTheme,
    pub(super) element_count: usize,
    pub(super) has_doc_root: bool,
    pub show_group_frames: bool,
}

impl SurfaceLayout {
    pub fn bounds(&self) -> impl Iterator<Item = (&str, Bounds<Pixels>)> + '_ {
        self.visible_items().map(|e| (e.id.as_ref(), e.bounds))
    }
    fn lookup_entry(&self, id: &str) -> Option<&CacheEntry> {
        self.delta_cache.get(id).or_else(|| {
            self.clean_base
                .as_deref()
                .and_then(|b| b.base_cache.get(id))
        })
    }
    fn cached_entry(&self, id: &str) -> Option<&Rc<CachedItem>> {
        self.delta_cache
            .get(id)
            .and_then(CacheEntry::cached)
            .or_else(|| {
                self.clean_base
                    .as_deref()
                    .and_then(|b| b.base_cache.get(id))
                    .and_then(CacheEntry::cached)
            })
    }
    fn cached_mindmap_edges(&self, id: &str) -> Option<&MindmapEdges> {
        self.lookup_entry(id)
            .and_then(|entry| entry.item().mindmap.as_deref())
    }
    pub(super) fn painted_item(&self, id: &str) -> Option<&Item> {
        self.lookup_entry(id)
            .map(CacheEntry::item)
            .or_else(|| self.visible_items().find(|item| item.id.as_ref() == id))
    }
    pub(crate) fn item_ids(&self) -> impl Iterator<Item = &str> {
        self.items.iter().map(|e| e.id.as_ref())
    }
    pub(crate) fn item_id(&self, index: usize) -> &str {
        &self.items[index].id
    }
    pub(crate) fn item_bounds(&self, index: usize) -> Bounds<Pixels> {
        self.items[index].bounds
    }
    pub(super) fn belongs_to(&self, doc_id: &str, surface_id: &str) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|(doc, surface)| doc.as_ref() == doc_id && surface.as_ref() == surface_id)
    }
    pub(crate) fn item_local_xywh(&self, index: usize) -> [f64; 4] {
        self.items[index].local_xywh
    }
    pub(crate) fn group_id(&self, index: usize) -> Option<&str> {
        self.items[index]
            .group
            .then_some(self.items[index].id.as_ref())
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
        label_shift: Option<(&str, (f32, f32))>,
        mindmap_branch: Option<&crate::edgeless::MindmapDragPaint>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let item = &self.items[index];
        if (!item.group || self.show_group_frames) && item.bounds.intersects(&viewport) {
            let suppress_label = editing_label_id.is_some_and(|id| id == item.id.as_ref());
            let label_shift =
                label_shift.and_then(|(id, shift)| (id == item.id.as_ref()).then_some(shift));
            item.paint(
                TransformationMatrix::unit(),
                Some(viewport),
                ItemPaint {
                    suppress_label,
                    label_shift,
                    mindmap_branch,
                },
                window,
                cx,
            );
        }
    }
    fn clone_with(
        &self,
        items: Rc<Vec<Rc<Item>>>,
        delta_cache: HashMap<Rc<str>, CacheEntry>,
        clean_base: Option<Rc<CleanBase>>,
    ) -> Self {
        Self {
            items,
            delta_cache,
            clean_base,
            structure: Rc::clone(&self.structure),
            identity: self.identity.clone(),
            doc_rev: self.doc_rev,
            theme: self.theme,
            element_count: self.element_count,
            has_doc_root: self.has_doc_root,
            show_group_frames: true,
        }
    }
    pub(super) fn visible_items(&self) -> impl Iterator<Item = &Item> {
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
        None,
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
    pub doc_rev: Option<u64>,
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
            self.doc_rev,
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

fn build_ordered_indices(
    doc_root: Option<&BlockNode>,
    elements: &[SurfaceElement],
    collapsed_hidden: &BTreeSet<String>,
) -> Rc<[usize]> {
    let ordered: Vec<(usize, &SurfaceElement)> = elements
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.hidden && !collapsed_hidden.contains(&e.id))
        .collect();
    if let Some(root) = doc_root {
        crate::edgeless::Layers::from_root(root)
            .sort_by_id(ordered.into_iter().map(|(idx, e)| (e.id.as_str(), idx)))
            .into()
    } else {
        let index_by_ptr: HashMap<usize, usize> = ordered
            .iter()
            .map(|&(idx, e)| (std::ptr::from_ref(e) as usize, idx))
            .collect();
        let mut refs: Vec<&SurfaceElement> = ordered.into_iter().map(|(_, e)| e).collect();
        super::sort_surface_elements_hierarchically(elements, &mut refs);
        refs.into_iter()
            .filter_map(|e| index_by_ptr.get(&(std::ptr::from_ref(e) as usize)).copied())
            .collect()
    }
}

fn intern_id(id: &str, previous: Option<&SurfaceLayout>) -> Rc<str> {
    previous
        .and_then(|old| {
            old.clean_base
                .as_deref()
                .and_then(|b| b.id_to_slot.get_key_value(id).map(|(k, _)| k))
                .or_else(|| old.delta_cache.get_key_value(id).map(|(k, _)| k))
        })
        .map_or_else(|| Rc::from(id), Rc::clone)
}

fn build_shapes_map(
    elements: &[SurfaceElement],
    previous: Option<&SurfaceLayout>,
) -> HashMap<Rc<str>, ShapeType> {
    elements
        .iter()
        .filter_map(|e| match &e.kind {
            SurfaceElementKind::Shape(s) => Some((intern_id(&e.id, previous), s.shape_type)),
            _ => None,
        })
        .collect()
}

pub(super) fn layout_non_connector_item(
    env: &ItemEnv<'_>,
    e: &SurfaceElement,
    b: WorldBounds,
    bounds: &impl WorldBoundsLookup,
    old_entry: Option<&Rc<CachedItem>>,
    prev_mindmap: Option<&MindmapEdges>,
    id: impl FnOnce() -> Rc<str>,
) -> Option<(Rc<Item>, Option<Rc<CachedItem>>)> {
    let brush_region = match &e.kind {
        SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
            let region = WorldBounds {
                xywh: s.xywh,
                rotate: e.rotate,
            };
            Some(
                env.overrides
                    .get(&e.id)
                    .map_or(region, |g| world_override(region, g)),
            )
        }
        _ => None,
    };
    let stroke_repositioned = brush_region.is_some_and(|region| region != b);
    if !stroke_repositioned
        && let Some(old) = old_entry
        && let Some(delta) = if env.same_rev {
            old.same_rev_element(b)
        } else {
            old.element(e, b)
        }
    {
        let placed = old.placed(delta, b);
        return Some((Rc::clone(&placed.item), Some(placed)));
    }
    let mut item = Item::empty(id(), e, b);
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
            layout_shape(
                &mut item,
                shape_ref,
                e.seed,
                env.theme,
                env.window.text_system(),
            )
        }
        SurfaceElementKind::Mindmap(_) => {
            if let Some(topology) = env.topologies.get(&e.id) {
                let edges =
                    MindmapEdges::new(topology, bounds, env.shapes, env.theme, prev_mindmap);
                item.bounds = edges.bounds(item.bounds);
                item.mindmap = Some(Rc::new(edges));
            }
        }
        SurfaceElementKind::Brush(s) | SurfaceElementKind::Highlighter(s) => {
            let highlight = matches!(&e.kind, SurfaceElementKind::Highlighter(_));
            strokes::layout_stroke(
                &mut item,
                s,
                b,
                brush_region.unwrap_or(b),
                highlight,
                env.theme,
            );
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
            if let Some((layout, _)) = style.layout(&s.text, w, env.theme, env.window.text_system())
            {
                item.label(Label {
                    layout: Rc::new(layout),
                    origin: P(x, y),
                    pill: None,
                });
            }
        }
        SurfaceElementKind::Group { title, .. } => {
            layout_group(&mut item, title, b, env.theme, env.window)
        }
        SurfaceElementKind::Unknown { .. } | SurfaceElementKind::Connector(_) => return None,
    }
    item.bounds = item.transform.map_bounds_pixels(item.bounds);
    let item = Rc::new(item);
    let entry = (env.record_cache && item.mindmap.is_none() && !stroke_repositioned)
        .then(|| Rc::new(CachedItem::new(Rc::clone(&item), e, b, None)));
    Some((item, entry))
}

fn try_layout_incremental_drag(
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
    external_unchanged: bool,
    old: &SurfaceLayout,
    clean: &Rc<CleanBase>,
    env: &ItemEnv<'_>,
) -> Option<SurfaceLayout> {
    let st = &old.structure;
    let base_layered = LayeredBounds::new(&clean.base_bounds, external_bounds, env.overrides);
    if !st.topologies.is_empty()
        && st
            .topologies
            .values()
            .any(|map| map.needs_auto_layout(&base_layered))
    {
        return None;
    }

    let mut delta_cache: HashMap<Rc<str>, CacheEntry> = HashMap::new();
    let mut delta_routed: HashMap<&str, Option<WorldBounds>> = HashMap::new();
    let mut items = (*clean.base_items).clone();

    for &(pos, slot) in &clean.connector_slots {
        let e = &elements[st.ordered_indices[pos]];
        let SurfaceElementKind::Connector(connector) = &e.kind else {
            continue;
        };
        let geom = env.overrides.get(&e.id);
        if geom.is_none() && !clean.connector_affected(connector, env.overrides, external_unchanged)
        {
            continue;
        }
        let mapped = layout_connector_item(
            env,
            e,
            connector,
            geom,
            &base_layered,
            old.cached_entry(&e.id),
            || clean.intern(&e.id),
        )
        .map(|(item, entry, region)| {
            if st.has_containers {
                delta_routed.insert(e.id.as_str(), Some(region));
            }
            (item, entry)
        });
        if !CleanBase::apply_delta_slot(slot, mapped, &mut delta_cache, &mut items) {
            return None;
        }
    }

    let container_layered = if st.has_containers {
        base_layered.with_routed(&clean.base_routed_bounds, &delta_routed)
    } else {
        base_layered
    };

    for id in env.overrides.keys() {
        let Some(&(pos, slot)) = clean.id_to_slot.get(id.as_str()) else {
            continue;
        };
        let e = &elements[st.ordered_indices[pos]];
        if matches!(
            e.kind,
            SurfaceElementKind::Connector(_)
                | SurfaceElementKind::Group { .. }
                | SurfaceElementKind::Mindmap(_)
                | SurfaceElementKind::Unknown { .. }
        ) {
            continue;
        }
        let b = container_layered.get_bounds(&e.id)?;
        let res = layout_non_connector_item(
            env,
            e,
            b,
            &container_layered,
            old.cached_entry(&e.id),
            None,
            || clean.intern(&e.id),
        );
        if !CleanBase::apply_delta_slot(slot, res, &mut delta_cache, &mut items) {
            return None;
        }
    }

    for &(pos, slot) in &clean.container_slots {
        let e = &elements[st.ordered_indices[pos]];
        let Some(region) = clean.container_drag_region(
            pos,
            e,
            env.overrides,
            &delta_routed,
            &st.collapsed_hidden,
            &container_layered,
            external_unchanged,
        ) else {
            continue;
        };
        let res = region.and_then(|b| {
            layout_non_connector_item(
                env,
                e,
                b,
                &container_layered,
                old.cached_entry(&e.id),
                old.cached_mindmap_edges(&e.id),
                || clean.intern(&e.id),
            )
        });
        if !CleanBase::apply_delta_slot(slot, res, &mut delta_cache, &mut items) {
            return None;
        }
    }

    Some(old.clone_with(Rc::new(items), delta_cache, Some(Rc::clone(clean))))
}

#[allow(clippy::too_many_arguments)]
fn layout_items(
    doc_root: Option<&BlockNode>,
    doc_rev: Option<u64>,
    elements: &[SurfaceElement],
    external_bounds: &BTreeMap<String, WorldBounds>,
    theme: PlaygroundTheme,
    window: &Window,
    identity: Option<(&str, &str)>,
    previous: Option<&SurfaceLayout>,
    overrides: &BTreeMap<String, crate::edgeless::LiveGeomOverride>,
) -> SurfaceLayout {
    let reuse_structure = doc_rev.is_some()
        && previous.is_some_and(|old| {
            old.doc_rev == doc_rev
                && old.element_count == elements.len()
                && old.has_doc_root == doc_root.is_some()
        });
    let same_theme = previous.is_some_and(|old| old.theme == theme);
    let ext_fp = external_bounds_fingerprint(external_bounds);

    if reuse_structure
        && same_theme
        && let Some(old) = previous
        && let Some(clean) = old.clean_base.as_ref()
    {
        let external_unchanged = clean.external_fingerprint == ext_fp;
        if overrides.is_empty() && external_unchanged {
            return old.clone_with(
                Rc::clone(&clean.base_items),
                HashMap::new(),
                Some(Rc::clone(clean)),
            );
        }
        if !overrides.is_empty() {
            let drag_env = ItemEnv {
                overrides,
                shapes: &old.structure.shapes,
                topologies: &old.structure.topologies,
                same_rev: true,
                record_cache: true,
                theme,
                window,
            };
            if let Some(layout) = try_layout_incremental_drag(
                elements,
                external_bounds,
                external_unchanged,
                old,
                clean,
                &drag_env,
            ) {
                return layout;
            }
        }
    }

    let (structure, mut bounds, has_auto_layout) = if reuse_structure && let Some(old) = previous {
        let (bounds, _, auto) = resolve_bounds_with_flag(
            elements,
            external_bounds,
            &old.structure.topologies,
            overrides,
        );
        (Rc::clone(&old.structure), bounds, auto)
    } else {
        let topologies = mindmap_topologies(elements, previous.map(|o| &o.structure.topologies));
        let (bounds, collapsed_hidden, auto) =
            resolve_bounds_with_flag(elements, external_bounds, &topologies, overrides);
        let ordered_indices = build_ordered_indices(doc_root, elements, &collapsed_hidden);
        let shapes = build_shapes_map(elements, previous);
        let (mut has_containers, mut connector_count) = (false, 0usize);
        for &idx in ordered_indices.iter() {
            match &elements[idx].kind {
                SurfaceElementKind::Group { .. } | SurfaceElementKind::Mindmap(_) => {
                    has_containers = true
                }
                SurfaceElementKind::Connector(_) => connector_count += 1,
                _ => {}
            }
        }
        let structure = Rc::new(SurfaceStructure {
            ordered_indices,
            collapsed_hidden,
            shapes,
            has_containers,
            connector_count,
            topologies,
        });
        (structure, bounds, auto)
    };

    let env = ItemEnv {
        overrides,
        shapes: &structure.shapes,
        topologies: &structure.topologies,
        same_rev: false,
        record_cache: identity.is_some(),
        theme,
        window,
    };
    let cache_prev = previous.filter(|_| same_theme);
    let old_entry = |id: &str| cache_prev.and_then(|layout| layout.cached_entry(id));
    let build_clean = identity.is_some() && overrides.is_empty() && !has_auto_layout;
    let mut base_routed = HashMap::with_capacity(if build_clean && structure.has_containers {
        structure.connector_count
    } else {
        0
    });
    let mut connectors = Vec::with_capacity(structure.connector_count);
    let mut routed_bounds = Vec::with_capacity(if structure.has_containers {
        structure.connector_count
    } else {
        0
    });
    if structure.connector_count > 0 {
        for (pos, &idx) in structure.ordered_indices.iter().enumerate() {
            let e = &elements[idx];
            let SurfaceElementKind::Connector(connector) = &e.kind else {
                continue;
            };
            let Some((item, entry, region)) = layout_connector_item(
                &env,
                e,
                connector,
                overrides.get(&e.id),
                &bounds,
                old_entry(&e.id),
                || intern_id(&e.id, previous),
            ) else {
                continue;
            };
            if structure.has_containers {
                if build_clean {
                    base_routed.insert(Rc::clone(&item.id), region);
                }
                routed_bounds.push((e.id.clone(), region));
            }
            connectors.push((pos, item, entry));
        }
        if structure.has_containers {
            bounds.extend(routed_bounds);
        }
    }

    let ordered_len = structure.ordered_indices.len();
    let cap = if build_clean { ordered_len } else { 0 };
    let mut lookup: Option<BTreeMap<&str, &SurfaceElement>> = None;
    let mut cache = HashMap::with_capacity(if identity.is_some() { ordered_len } else { 0 });
    let mut base_bounds = HashMap::with_capacity(cap);
    let mut id_to_slot = HashMap::with_capacity(cap);
    let mut connector_slots = Vec::with_capacity(if build_clean {
        structure.connector_count
    } else {
        0
    });
    let mut container_slots = Vec::new();
    let mut group_leaves = HashMap::new();
    let mut has_duplicate_ids = false;
    let mut note_slot = |id: Rc<str>, pos: usize, slot: Option<usize>| {
        has_duplicate_ids |= id_to_slot.insert(id, (pos, slot)).is_some();
    };
    let mut items = Vec::with_capacity(ordered_len);
    let mut next_connector = connectors.into_iter().peekable();

    for (pos, &idx) in structure.ordered_indices.iter().enumerate() {
        let e = &elements[idx];
        if matches!(e.kind, SurfaceElementKind::Connector(_)) {
            if let Some((_, item, entry)) = next_connector.next_if(|(p, _, _)| *p == pos) {
                let slot = items.len();
                if build_clean {
                    connector_slots.push((pos, Some(slot)));
                    note_slot(Rc::clone(&item.id), pos, Some(slot));
                }
                if identity.is_some() {
                    cache.insert(Rc::clone(&item.id), CacheEntry::from_pair(&item, entry));
                }
                items.push(item);
            } else if build_clean {
                connector_slots.push((pos, None));
                note_slot(intern_id(&e.id, previous), pos, None);
            }
            continue;
        }
        let is_container = matches!(
            e.kind,
            SurfaceElementKind::Group { .. } | SurfaceElementKind::Mindmap(_)
        );
        let region = match &e.kind {
            SurfaceElementKind::Group { children, .. } => {
                let lookup = lookup.get_or_insert_with(|| {
                    elements.iter().map(|el| (el.id.as_str(), el)).collect()
                });
                if build_clean {
                    let leaves: Box<[Rc<str>]> = strokes::collect_group_leaves(children, lookup)
                        .into_iter()
                        .map(|leaf| intern_id(leaf, previous))
                        .collect();
                    let result =
                        strokes::union_leaf_bounds(&leaves, &bounds).map(|b| b.expand(12.));
                    group_leaves.insert(pos, leaves);
                    result
                } else {
                    strokes::group_bounds(children, lookup, &bounds).map(|b| b.expand(12.))
                }
            }
            SurfaceElementKind::Mindmap(mm) => mm
                .nodes
                .keys()
                .filter(|id| !structure.collapsed_hidden.contains(*id))
                .filter_map(|id| bounds.get(id).copied())
                .reduce(WorldBounds::union)
                .map(|b| b.expand(12.)),
            _ => bounds.get(&e.id).copied(),
        };
        let built = region.and_then(|b| {
            let prev_mm = cache_prev.and_then(|old| old.cached_mindmap_edges(&e.id));
            layout_non_connector_item(&env, e, b, &bounds, old_entry(&e.id), prev_mm, || {
                intern_id(&e.id, previous)
            })
            .map(|pair| (b, pair))
        });
        let Some((b, (item, entry))) = built else {
            if build_clean {
                if is_container {
                    container_slots.push((pos, None));
                }
                note_slot(intern_id(&e.id, previous), pos, None);
            }
            continue;
        };
        let slot = items.len();
        if build_clean {
            if is_container {
                container_slots.push((pos, Some(slot)));
            }
            note_slot(Rc::clone(&item.id), pos, Some(slot));
            if matches!(
                e.kind,
                SurfaceElementKind::Shape(_)
                    | SurfaceElementKind::Brush(_)
                    | SurfaceElementKind::Highlighter(_)
                    | SurfaceElementKind::Text(_)
            ) {
                base_bounds.insert(Rc::clone(&item.id), b);
            }
        }
        if identity.is_some() && (entry.is_some() || item.mindmap.is_some()) {
            cache.insert(Rc::clone(&item.id), CacheEntry::from_pair(&item, entry));
        }
        items.push(item);
    }

    if build_clean && lookup.as_ref().is_some_and(|m| m.len() != elements.len()) {
        has_duplicate_ids = true;
    }
    let items = Rc::new(items);
    let (delta_cache, clean_base) = if build_clean && !has_duplicate_ids {
        let base = Rc::new(CleanBase {
            external_fingerprint: ext_fp,
            base_bounds,
            base_routed_bounds: base_routed,
            base_cache: cache,
            base_items: Rc::clone(&items),
            id_to_slot,
            connector_slots: connector_slots.into_boxed_slice(),
            container_slots: container_slots.into_boxed_slice(),
            group_leaves,
        });
        (HashMap::new(), Some(base))
    } else {
        (cache, None)
    };
    let stored_identity = identity.map(|(doc, surface)| {
        previous
            .and_then(|old| old.identity.clone())
            .unwrap_or_else(|| (Rc::from(doc), Rc::from(surface)))
    });
    SurfaceLayout {
        items,
        delta_cache,
        clean_base,
        structure,
        identity: stored_identity,
        doc_rev,
        theme,
        element_count: elements.len(),
        has_doc_root: doc_root.is_some(),
        show_group_frames: true,
    }
}

#[cfg(test)]
mod incremental_tests {
    use serde_json::{Value, json};
    use ui::{AppContext, Application, HeadlessPlatform, IntoElement, div, px};

    use super::super::paint::surface_element;
    use super::*;
    use crate::edgeless::{
        DragItemInitial, EdgelessCanvasState, EdgelessGesture, EdgelessRenderInput,
        SpatialItemInfo, SpatialItemKind, WorldRect, prepare_edgeless_scene,
    };

    const THEME: PlaygroundTheme = PlaygroundTheme::Light;

    impl SurfaceLayout {
        fn cache_entry(&self, id: &str) -> &Rc<CachedItem> {
            self.cached_entry(id)
                .unwrap_or_else(|| panic!("missing cache entry for {id}"))
        }
    }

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
            lookup: Default::default(),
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
                audio_paints: None,
                doc_directory: None,
                viewport_width: 400.,
                viewport_height: 240.,
                direction: ui::Direction::Ltr,
                locale: ui_i18n::Locale::En,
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
        for (a, b) in actual.items.iter().zip(full.items.iter()) {
            for (x, y) in a.local_xywh.into_iter().zip(b.local_xywh) {
                assert!((x - y).abs() < 1e-8, "{}: {x} != {y}", a.id);
            }
            same_rect(a.bounds, b.bounds);
            assert_eq!(a.polyline.len(), b.polyline.len(), "{}", a.id);
            for ((ax, ay), (bx, by)) in a.polyline.iter().zip(b.polyline.iter()) {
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
    fn doc_rev_reuses_order_and_shapes_on_drag_and_invalidates_on_revision_change() {
        let app = Application::with_platform(HeadlessPlatform::new(400, 240, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let base_elements = fixture();
                let doc = snapshot("rev-board", base_elements.clone());
                let external = BTreeMap::new();
                let empty_overrides = BTreeMap::new();
                let base_input = SurfaceSceneInput {
                    doc_id: &doc.doc_id,
                    doc_rev: Some(1),
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &empty_overrides,
                    theme: THEME,
                    window,
                };
                let first = base_input.layout("surface", surface(&doc), &[]);

                // Same doc_rev with live drag override must reuse ordered_indices and shapes.
                let mut overrides = BTreeMap::new();
                overrides.insert(
                    "box-a".to_owned(),
                    crate::edgeless::LiveGeomOverride {
                        rect: WorldRect::new(46., 50., 88., 56.),
                        rotate_deg: None,
                        delta: (16., 10.),
                    },
                );
                let drag_input = SurfaceSceneInput {
                    overrides: &overrides,
                    ..base_input
                };
                let dragged =
                    drag_input.layout("surface", surface(&doc), std::slice::from_ref(&first));
                assert!(Rc::ptr_eq(&first.structure, &dragged.structure));

                // doc_rev == None must always rebuild structure without reusing pointers.
                let no_rev = SurfaceSceneInput {
                    doc_rev: None,
                    ..base_input
                }
                .layout("surface", surface(&doc), std::slice::from_ref(&first));
                assert!(!Rc::ptr_eq(&first.structure, &no_rev.structure));

                // Incrementing doc_rev invalidates on add, delete, reorder, and ShapeType change.
                let mut added = base_elements.clone();
                added.push(element(
                    "box-d",
                    json!({"type":"shape","index":"a9","xywh":[10,10,40,40]}),
                    "",
                ));
                let mut deleted = base_elements.clone();
                deleted.retain(|e| e.id != "box-c");
                let mut reordered = base_elements.clone();
                reordered[1].index = "z9".into();
                let mut reshaped = base_elements.clone();
                if let SurfaceElementKind::Shape(s) = &mut reshaped[1].kind {
                    s.shape_type = ShapeType::Diamond;
                }

                for (name, rev, mutated) in [
                    ("add", 2, added),
                    ("delete", 3, deleted),
                    ("reorder", 4, reordered),
                    ("shape_type", 5, reshaped),
                ] {
                    let next_doc = snapshot("rev-board", mutated);
                    let next_layout = SurfaceSceneInput {
                        doc_id: &next_doc.doc_id,
                        doc_rev: Some(rev),
                        root: next_doc.root.as_ref(),
                        external: &external,
                        overrides: &empty_overrides,
                        theme: THEME,
                        window,
                    }
                    .layout(
                        "surface",
                        surface(&next_doc),
                        std::slice::from_ref(&first),
                    );
                    assert!(
                        !Rc::ptr_eq(&first.structure, &next_layout.structure),
                        "{name} must invalidate cached surface structure"
                    );
                    let uncached = layout_surface_in_doc(
                        next_doc.root.as_ref(),
                        surface(&next_doc),
                        &external,
                        THEME,
                        window,
                    );
                    same_layout(&next_layout, &uncached);
                    if name == "shape_type" {
                        assert_eq!(
                            next_layout.structure.shapes.get("box-a"),
                            Some(&ShapeType::Diamond)
                        );
                    }
                }
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }

    #[test]
    fn mixed_220_shape_stroke_connector_drag_reuses_cache_and_matches_full_layout() {
        let app = Application::with_platform(HeadlessPlatform::new(400, 240, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let mut elements = Vec::with_capacity(220);
                for i in 0..120 {
                    let x = (i % 12) * 140;
                    let y = (i / 12) * 90;
                    elements.push(element(
                        &format!("s-{i}"),
                        json!({
                            "type": "shape",
                            "index": format!("a{:04}", elements.len()),
                            "xywh": [x, y, 100, 60],
                            "filled": true,
                            "fillColor": "#88bbdd"
                        }),
                        if i % 3 == 0 { "Node" } else { "" },
                    ));
                }
                for i in 0..50 {
                    let x = (i % 10) * 120;
                    let y = 920 + (i / 10) * 70;
                    let kind = if i % 2 == 0 { "brush" } else { "highlighter" };
                    elements.push(element(
                        &format!("st-{i}"),
                        json!({
                            "type": kind,
                            "index": format!("a{:04}", elements.len()),
                            "xywh": [x, y, 80, 40],
                            "points": [[0.0, 0.0, 0.5], [35.0, 18.0, 0.6], [75.0, 32.0, 0.5]],
                            "lineWidth": 4.0,
                            "color": "#336699"
                        }),
                        "",
                    ));
                }
                for i in 0..50 {
                    let (source, target) = if i < 25 {
                        (
                            json!({"id": format!("s-{}", i * 2), "position": [1.0, 0.5]}),
                            json!({"id": format!("s-{}", i * 2 + 1), "position": [0.0, 0.5]}),
                        )
                    } else {
                        let x = (i - 25) * 60;
                        (
                            json!({"position": [x, 1400]}),
                            json!({"position": [x + 50, 1440]}),
                        )
                    };
                    elements.push(element(
                        &format!("c-{i}"),
                        json!({
                            "type": "connector",
                            "index": format!("a{:04}", elements.len()),
                            "mode": 0,
                            "source": source,
                            "target": target
                        }),
                        "",
                    ));
                }
                let doc = snapshot("mixed-220", elements);
                let elems = surface(&doc);
                let external = BTreeMap::new();
                let mut state = EdgelessCanvasState::new();
                scene(&mut state, &doc, 1, window);
                let all_ids: Vec<&str> = state
                    .authoring
                    .painted_items
                    .iter()
                    .map(|i| i.id.as_str())
                    .collect();
                state.authoring.gesture =
                    Some(drag(&state.authoring.painted_items, &all_ids, (14., 9.)));
                let overrides = state.authoring.live_overrides();
                let empty_overrides = BTreeMap::new();
                let input = SurfaceSceneInput {
                    doc_id: &doc.doc_id,
                    doc_rev: Some(1),
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &empty_overrides,
                    theme: THEME,
                    window,
                };
                let base = input.layout("surface", elems, &[]);
                let moved = SurfaceSceneInput {
                    overrides: &overrides,
                    ..input
                }
                .layout("surface", elems, std::slice::from_ref(&base));
                assert_eq!(moved.items.len(), 220);
                assert!(Rc::ptr_eq(&base.structure, &moved.structure));
                for item in moved.items.iter() {
                    assert!(
                        Rc::ptr_eq(&base.cache_entry(item.id.as_ref()).item.paths, &item.paths),
                        "drag rebuilt {}",
                        item.id
                    );
                }
                let patched: Vec<_> = elems
                    .iter()
                    .map(|e| {
                        super::super::incremental::tests::patch_element(e, overrides.get(&e.id))
                    })
                    .collect();
                let full =
                    layout_surface_in_doc(doc.root.as_ref(), &patched, &external, THEME, window);
                same_layout(&moved, &full);
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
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
                        doc_rev: None,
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
                    let line = Rc::clone(&actual.cache_entry("line").item.paths);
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
                    doc_rev: Some(1),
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
                                &baseline[0].cache_entry(item.id.as_ref()).item.paths,
                                &item.paths,
                            ))
                            .then_some(item.id.clone())
                        })
                        .collect::<Vec<_>>()
                };
                assert_eq!(moved.items.len(), 250);
                assert!(changed(&moved).is_empty(), "rebuilt {:?}", changed(&moved));
                for (before, after) in baseline[0].items.iter().zip(moved.items.iter()) {
                    if let (Some(before), Some(after)) = (&before.label, &after.label) {
                        assert!(Rc::ptr_eq(&before.layout, &after.layout));
                    }
                }

                input.overrides = &empty_overrides;
                input.doc_rev = Some(2);
                input.root = typed.root.as_ref();
                let edited = input.layout("synthetic-surface", surface(&typed), &baseline);
                assert_eq!(changed(&edited), [Rc::from("shape-0")]);

                let committed = |doc: &PageSnapshot| {
                    snapshot(
                        &doc.doc_id,
                        surface(doc)
                            .iter()
                            .map(|e| {
                                super::super::incremental::tests::patch_element(
                                    e,
                                    overrides.get(&e.id),
                                )
                            })
                            .collect(),
                    )
                };
                let committed_doc = committed(&doc);
                let committed_edit = committed(&typed);
                input.doc_rev = Some(3);
                input.root = committed_doc.root.as_ref();
                let placed =
                    [input.layout("synthetic-surface", surface(&committed_doc), &baseline)];
                assert!(
                    changed(&placed[0]).is_empty(),
                    "commit rebuilt {:?}",
                    changed(&placed[0])
                );
                input.doc_rev = Some(4);
                input.root = committed_edit.root.as_ref();
                let reedited = input.layout("synthetic-surface", surface(&committed_edit), &placed);
                for (a, b) in reedited.items.iter().zip(placed[0].items.iter()) {
                    assert_eq!(
                        Rc::ptr_eq(a, b),
                        a.id.as_ref() != "shape-0",
                        "placement of {}",
                        a.id
                    );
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
                        doc_rev: Some(rev),
                        root: doc.root.as_ref(),
                        external: &external,
                        overrides: &overrides,
                        theme: THEME,
                        window,
                    };
                    let placed = input.layout("surface", surface(&doc), &previous);
                    let patched = elements
                        .iter()
                        .map(|e| super::super::incremental::tests::patch_element(e, overrides.get(&e.id)))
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
                            Rc::ptr_eq(
                                &old.cache_entry(id).item.paths,
                                &placed.cache_entry(id).item.paths,
                            )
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
                    doc_rev: Some(1),
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &BTreeMap::new(),
                    theme: THEME,
                    window,
                };
                let base = input.layout("surface", elements, &[]);
                let patched = elements
                    .iter()
                    .map(|e| {
                        super::super::incremental::tests::patch_element(e, overrides.get(&e.id))
                    })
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

    fn mixed_200_elements() -> Vec<SurfaceElement> {
        let mut elements = Vec::with_capacity(200);
        for i in 0..140 {
            let x = (i % 14) * 140;
            let y = (i / 14) * 90;
            elements.push(element(
                &format!("s-{i}"),
                json!({
                    "type": "shape",
                    "index": format!("a{:04}", elements.len()),
                    "xywh": [x, y, 100, 56],
                    "filled": true,
                    "fillColor": "#88bbdd"
                }),
                if i % 4 == 0 { "Card" } else { "" },
            ));
        }
        for i in 0..35 {
            let src = i * 2;
            let dst = src + 1;
            elements.push(element(
                &format!("c-{i}"),
                json!({
                    "type": "connector",
                    "index": format!("a{:04}", elements.len()),
                    "mode": i % 3,
                    "source": {"id": format!("s-{src}"), "position": [1.0, 0.5]},
                    "target": {"id": format!("s-{dst}"), "position": [0.0, 0.5]}
                }),
                if i == 0 { "Edge" } else { "" },
            ));
        }
        for g in 0..4 {
            let base = g * 4;
            elements.push(element(
                &format!("g-{g}"),
                json!({
                    "type": "group",
                    "index": format!("a{:04}", elements.len()),
                    "children": {
                        format!("s-{base}"): true,
                        format!("s-{}", base + 1): true,
                        format!("c-{}", g * 2): true
                    }
                }),
                &format!("Group {g}"),
            ));
        }
        // Positioned mindmap with 20 nodes + 1 mindmap container (= 200 total elements).
        elements.push(element(
            "mm-root",
            json!({"type": "shape", "index": format!("a{:04}", elements.len()), "xywh": [2200, 400, 110, 40]}),
            "Root",
        ));
        let mut nodes = serde_json::Map::new();
        nodes.insert("mm-root".into(), json!({"index": "a0"}));
        for i in 0..19 {
            let id = format!("mm-n-{i}");
            let y = 100 + i * 52;
            elements.push(element(
                &id,
                json!({"type": "shape", "index": format!("a{:04}", elements.len()), "xywh": [2500, y, 100, 36]}),
                "",
            ));
            nodes.insert(
                id,
                json!({"index": format!("a{:02}", i + 1), "parent": "mm-root"}),
            );
        }
        elements.push(element(
            "mm-0",
            json!({
                "type": "mindmap",
                "index": format!("a{:04}", elements.len()),
                "children": nodes
            }),
            "",
        ));
        assert_eq!(elements.len(), 200);
        elements
    }

    #[test]
    fn mixed_200_drag_pause_release_and_painted_item_match_cold_layout_without_base_pollution() {
        let app = Application::with_platform(HeadlessPlatform::new(600, 400, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let doc = snapshot("board-200", mixed_200_elements());
                let elems = surface(&doc);
                let external = BTreeMap::new();
                let empty = BTreeMap::new();
                let base_input = SurfaceSceneInput {
                    doc_id: &doc.doc_id,
                    doc_rev: Some(1),
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &empty,
                    theme: THEME,
                    window,
                };
                let base = base_input.layout("surface", elems, &[]);
                assert!(base.clean_base.is_some());
                assert!(base.delta_cache.is_empty());

                // 5 continuous drag frames on s-0 (inside g-0, bound by c-0) and mm-n-0 (in mm-0),
                // followed by a pause frame at the exact same coordinates.
                let mut prev = base;
                let base_clean = Rc::clone(prev.clean_base.as_ref().unwrap());
                let base_items = Rc::clone(&prev.items);
                let base_s0_bounds = prev.painted_item("s-0").unwrap().bounds;
                let base_c0_bounds = prev.painted_item("c-0").unwrap().bounds;
                let base_g0_bounds = prev.painted_item("g-0").unwrap().bounds;

                let steps = [
                    (10.0_f32, 6.0_f32),
                    (20.0, 12.0),
                    (30.0, 18.0),
                    (40.0, 24.0),
                    (50.0, 30.0),
                    (50.0, 30.0), // pause frame
                ];
                let mut prev_s0_item: Option<Rc<Item>> = None;
                let mut prev_c0_item: Option<Rc<Item>> = None;
                for (step_idx, (dx, dy)) in steps.into_iter().enumerate() {
                    let mut overrides = BTreeMap::new();
                    overrides.insert(
                        "s-0".to_owned(),
                        crate::edgeless::LiveGeomOverride {
                            rect: WorldRect::new(dx, dy, 100., 56.),
                            rotate_deg: None,
                            delta: (dx, dy),
                        },
                    );
                    overrides.insert(
                        "mm-n-0".to_owned(),
                        crate::edgeless::LiveGeomOverride {
                            rect: WorldRect::new(2500. + dx, 100. + dy, 100., 36.),
                            rotate_deg: None,
                            delta: (dx, dy),
                        },
                    );
                    let cur = SurfaceSceneInput {
                        overrides: &overrides,
                        ..base_input
                    }
                    .layout("surface", elems, std::slice::from_ref(&prev));
                    assert!(Rc::ptr_eq(&base_clean, cur.clean_base.as_ref().unwrap()));

                    let patched: Vec<_> = elems
                        .iter()
                        .map(|e| {
                            super::super::incremental::tests::patch_element(e, overrides.get(&e.id))
                        })
                        .collect();
                    let cold = layout_surface_in_doc(
                        doc.root.as_ref(),
                        &patched,
                        &external,
                        THEME,
                        window,
                    );
                    same_layout(&cur, &cold);

                    // painted_item must resolve live delta_cache coordinates for dragged and indirect items.
                    let cold_s0 = cold.painted_item("s-0").unwrap().bounds;
                    let cold_c0 = cold.painted_item("c-0").unwrap().bounds;
                    let cold_g0 = cold.painted_item("g-0").unwrap().bounds;
                    same_rect(cur.painted_item("s-0").unwrap().bounds, cold_s0);
                    same_rect(cur.painted_item("c-0").unwrap().bounds, cold_c0);
                    same_rect(cur.painted_item("g-0").unwrap().bounds, cold_g0);
                    assert_ne!(cur.painted_item("s-0").unwrap().bounds, base_s0_bounds);
                    assert_ne!(cur.painted_item("c-0").unwrap().bounds, base_c0_bounds);
                    assert_ne!(cur.painted_item("g-0").unwrap().bounds, base_g0_bounds);

                    let cur_s0 = cur.items.iter().find(|i| i.id.as_ref() == "s-0").unwrap();
                    let cur_c0 = cur.items.iter().find(|i| i.id.as_ref() == "c-0").unwrap();
                    if step_idx == 5 {
                        // Pause frame reuses delta_cache items directly without recloning.
                        assert!(Rc::ptr_eq(prev_s0_item.as_ref().unwrap(), cur_s0));
                        assert!(Rc::ptr_eq(prev_c0_item.as_ref().unwrap(), cur_c0));
                    }
                    prev_s0_item = Some(Rc::clone(cur_s0));
                    prev_c0_item = Some(Rc::clone(cur_c0));
                    prev = cur;
                }

                // Release / cancel drag: O(1) rollback to clean base_items with zero residual drift.
                let released = base_input.layout("surface", elems, std::slice::from_ref(&prev));
                assert!(Rc::ptr_eq(&base_items, &released.items));
                assert!(released.delta_cache.is_empty());
                same_rect(released.painted_item("s-0").unwrap().bounds, base_s0_bounds);
                same_rect(released.painted_item("c-0").unwrap().bounds, base_c0_bounds);
                same_rect(released.painted_item("g-0").unwrap().bounds, base_g0_bounds);
                let cold_clean =
                    layout_surface_in_doc(doc.root.as_ref(), elems, &external, THEME, window);
                same_layout(&released, &cold_clean);

                // First frame seen on a new doc_rev while dragging must never create clean_base.
                let mut dirty_overrides = BTreeMap::new();
                dirty_overrides.insert(
                    "s-0".to_owned(),
                    crate::edgeless::LiveGeomOverride {
                        rect: WorldRect::new(25., 25., 100., 56.),
                        rotate_deg: None,
                        delta: (25., 25.),
                    },
                );
                let dirty_first = SurfaceSceneInput {
                    doc_rev: Some(2),
                    overrides: &dirty_overrides,
                    ..base_input
                }
                .layout("surface", elems, std::slice::from_ref(&released));
                assert!(dirty_first.clean_base.is_none());
                let clean_after_dirty = SurfaceSceneInput {
                    doc_rev: Some(2),
                    overrides: &empty,
                    ..base_input
                }
                .layout("surface", elems, std::slice::from_ref(&dirty_first));
                assert!(clean_after_dirty.clean_base.is_some());
                same_layout(&clean_after_dirty, &cold_clean);
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }

    #[test]
    fn resize_rotate_theme_no_rev_mindmap_auto_layout_and_duplicate_ids_match_cold_layout() {
        let app = Application::with_platform(HeadlessPlatform::new(480, 320, 1.))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let doc = snapshot("edge-board", fixture());
                let elems = surface(&doc);
                let external = BTreeMap::new();
                let empty = BTreeMap::new();
                let input = SurfaceSceneInput {
                    doc_id: &doc.doc_id,
                    doc_rev: Some(1),
                    root: doc.root.as_ref(),
                    external: &external,
                    overrides: &empty,
                    theme: PlaygroundTheme::Light,
                    window,
                };
                let base = input.layout("surface", elems, &[]);

                // 1. ResizeSelection and RotateSelection must rebuild and match cold layout.
                let resize_override = BTreeMap::from([(
                    "box-a".to_owned(),
                    crate::edgeless::LiveGeomOverride {
                        rect: WorldRect::new(30., 40., 140., 84.),
                        rotate_deg: None,
                        delta: (0., 0.),
                    },
                )]);
                let rotate_override = BTreeMap::from([(
                    "box-a".to_owned(),
                    crate::edgeless::LiveGeomOverride {
                        rect: WorldRect::new(30., 40., 88., 56.),
                        rotate_deg: Some(32.),
                        delta: (0., 0.),
                    },
                )]);
                for (label, overrides) in [
                    ("resize", &resize_override),
                    ("rotate", &rotate_override),
                ] {
                    let actual = SurfaceSceneInput {
                        overrides,
                        ..input
                    }
                    .layout("surface", elems, std::slice::from_ref(&base));
                    let patched: Vec<_> = elems
                        .iter()
                        .map(|e| {
                            super::super::incremental::tests::patch_element(e, overrides.get(&e.id))
                        })
                        .collect();
                    let cold = layout_surface_in_doc(
                        doc.root.as_ref(),
                        &patched,
                        &external,
                        PlaygroundTheme::Light,
                        window,
                    );
                    same_layout(&actual, &cold);
                    assert!(
                        !Rc::ptr_eq(
                            &base.cache_entry("box-a").item.paths,
                            &actual.cache_entry("box-a").item.paths
                        ),
                        "{label} must rebuild box-a paths"
                    );
                }

                // 2. Theme switch at identical doc_rev must invalidate cached theme items.
                let dark = SurfaceSceneInput {
                    theme: PlaygroundTheme::Dark,
                    ..input
                }
                .layout("surface", elems, std::slice::from_ref(&base));
                let cold_dark = layout_surface_in_doc(
                    doc.root.as_ref(),
                    elems,
                    &external,
                    PlaygroundTheme::Dark,
                    window,
                );
                same_layout(&dark, &cold_dark);
                assert!(!Rc::ptr_eq(
                    &base.cache_entry("box-a").item.paths,
                    &dark.cache_entry("box-a").item.paths
                ));

                // 3. doc_rev == None matches cold layout and skips clean_base reuse.
                let no_rev = SurfaceSceneInput {
                    doc_rev: None,
                    overrides: &resize_override,
                    ..input
                }
                .layout("surface", elems, std::slice::from_ref(&base));
                let patched_resize: Vec<_> = elems
                    .iter()
                    .map(|e| {
                        super::super::incremental::tests::patch_element(
                            e,
                            resize_override.get(&e.id),
                        )
                    })
                    .collect();
                same_layout(
                    &no_rev,
                    &layout_surface_in_doc(
                        doc.root.as_ref(),
                        &patched_resize,
                        &external,
                        PlaygroundTheme::Light,
                        window,
                    ),
                );

                // 4. Mindmap needs_auto_layout: both initially unpositioned and dragged onto same origin.
                let unlaid = snapshot(
                    "mm-unlaid",
                    vec![
                        element("r", json!({"type":"shape","index":"a0","xywh":[0,0,100,40]}), "R"),
                        element("c", json!({"type":"shape","index":"a1","xywh":[0,0,100,40]}), "C"),
                        element("m", json!({"type":"mindmap","index":"a2","children":{
                            "r":{"index":"a0"},"c":{"index":"a1","parent":"r"}
                        }}), ""),
                    ],
                );
                let mm_input = SurfaceSceneInput {
                    doc_id: &unlaid.doc_id,
                    doc_rev: Some(1),
                    root: unlaid.root.as_ref(),
                    external: &external,
                    overrides: &empty,
                    theme: PlaygroundTheme::Light,
                    window,
                };
                let mm_base = mm_input.layout("surface", surface(&unlaid), &[]);
                assert!(mm_base.clean_base.is_none());
                same_layout(
                    &mm_base,
                    &layout_surface_in_doc(
                        unlaid.root.as_ref(),
                        surface(&unlaid),
                        &external,
                        PlaygroundTheme::Light,
                        window,
                    ),
                );

                let laid = snapshot(
                    "mm-laid",
                    vec![
                        element("r", json!({"type":"shape","index":"a0","xywh":[10,20,100,40]}), "R"),
                        element("c", json!({"type":"shape","index":"a1","xywh":[260,20,100,40]}), "C"),
                        element("m", json!({"type":"mindmap","index":"a2","children":{
                            "r":{"index":"a0"},"c":{"index":"a1","parent":"r"}
                        }}), ""),
                    ],
                );
                let laid_input = SurfaceSceneInput {
                    doc_id: &laid.doc_id,
                    doc_rev: Some(1),
                    root: laid.root.as_ref(),
                    external: &external,
                    overrides: &empty,
                    theme: PlaygroundTheme::Light,
                    window,
                };
                let laid_base = laid_input.layout("surface", surface(&laid), &[]);
                assert!(laid_base.clean_base.is_some());
                let collapse_override = BTreeMap::from([(
                    "c".to_owned(),
                    crate::edgeless::LiveGeomOverride {
                        rect: WorldRect::new(10., 20., 100., 40.),
                        rotate_deg: None,
                        delta: (-250., 0.),
                    },
                )]);
                let collapsed_drag = SurfaceSceneInput {
                    overrides: &collapse_override,
                    ..laid_input
                }
                .layout("surface", surface(&laid), std::slice::from_ref(&laid_base));
                let patched_mm: Vec<_> = surface(&laid)
                    .iter()
                    .map(|e| {
                        super::super::incremental::tests::patch_element(
                            e,
                            collapse_override.get(&e.id),
                        )
                    })
                    .collect();
                same_layout(
                    &collapsed_drag,
                    &layout_surface_in_doc(
                        laid.root.as_ref(),
                        &patched_mm,
                        &external,
                        PlaygroundTheme::Light,
                        window,
                    ),
                );

                // 5. Duplicate element IDs match cold layout on clean and dragged frames.
                let dup_doc = snapshot(
                    "dup-board",
                    vec![
                        element(
                            "dup",
                            json!({"type":"shape","index":"a0","xywh":[10,10,60,40],"filled":true,"fillColor":"#ff6666"}),
                            "First",
                        ),
                        element(
                            "dup",
                            json!({"type":"shape","index":"a1","xywh":[120,30,60,40],"filled":true,"fillColor":"#6666ff"}),
                            "Second",
                        ),
                        element(
                            "other",
                            json!({"type":"shape","index":"a2","xywh":[220,30,60,40]}),
                            "Other",
                        ),
                    ],
                );
                let dup_input = SurfaceSceneInput {
                    doc_id: &dup_doc.doc_id,
                    doc_rev: Some(1),
                    root: dup_doc.root.as_ref(),
                    external: &external,
                    overrides: &empty,
                    theme: PlaygroundTheme::Light,
                    window,
                };
                let dup_base = dup_input.layout("surface", surface(&dup_doc), &[]);
                same_layout(
                    &dup_base,
                    &layout_surface_in_doc(
                        dup_doc.root.as_ref(),
                        surface(&dup_doc),
                        &external,
                        PlaygroundTheme::Light,
                        window,
                    ),
                );
                let dup_override = BTreeMap::from([(
                    "dup".to_owned(),
                    crate::edgeless::LiveGeomOverride {
                        rect: WorldRect::new(150., 60., 60., 40.),
                        rotate_deg: None,
                        delta: (30., 30.),
                    },
                )]);
                let dup_dragged = SurfaceSceneInput {
                    overrides: &dup_override,
                    ..dup_input
                }
                .layout("surface", surface(&dup_doc), std::slice::from_ref(&dup_base));
                let dup_patched: Vec<_> = surface(&dup_doc)
                    .iter()
                    .map(|e| {
                        super::super::incremental::tests::patch_element(e, dup_override.get(&e.id))
                    })
                    .collect();
                same_layout(
                    &dup_dragged,
                    &layout_surface_in_doc(
                        dup_doc.root.as_ref(),
                        &dup_patched,
                        &external,
                        PlaygroundTheme::Light,
                        window,
                    ),
                );
                cx.new(|_| EmptySurface)
            })
            .unwrap();
        });
    }
}
