use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::*;

use super::{
    CacheEntry, CachedItem, CleanBase, Item, ItemEnv, Label, LayeredBounds, MindmapEdges, P,
    SurfaceLayout, TextStyle, WorldBounds, WorldBoundsLookup, is_surface_element_visible,
    layout_connector_item, layout_shape, strokes, world_override,
};

pub(in crate::surface) fn build_ordered_indices(
    doc_root: Option<&BlockNode>,
    elements: &[SurfaceElement],
    collapsed_hidden: &BTreeSet<String>,
) -> Rc<[usize]> {
    let visible = elements
        .iter()
        .enumerate()
        .filter(|(_, e)| is_surface_element_visible(e, collapsed_hidden))
        .map(|(idx, e)| (e.id.as_str(), idx));
    if let Some(root) = doc_root {
        crate::edgeless::Layers::from_root(root)
            .sort_by_id(visible)
            .into()
    } else {
        crate::edgeless::Layers::from_surface_elements(elements)
            .sort_by_id(visible)
            .into()
    }
}

pub(super) fn intern_id(id: &str, previous: Option<&SurfaceLayout>) -> Rc<str> {
    previous
        .and_then(|old| {
            old.clean_base
                .as_deref()
                .and_then(|b| b.id_to_slot.get_key_value(id).map(|(k, _)| k))
                .or_else(|| old.delta_cache.get_key_value(id).map(|(k, _)| k))
        })
        .map_or_else(|| Rc::from(id), Rc::clone)
}

pub(super) fn build_shapes_map(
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

pub(in crate::surface) fn layout_non_connector_item(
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
        SurfaceElementKind::Group { .. } => {
            // Group titles and `#8FD1FF` outlines paint through `edgeless::canvas_paint`.
        }
        SurfaceElementKind::Unknown { .. } | SurfaceElementKind::Connector(_) => return None,
    }
    item.bounds = item.transform.map_bounds_pixels(item.bounds);
    let item = Rc::new(item);
    let entry = (env.record_cache && item.mindmap.is_none() && !stroke_repositioned)
        .then(|| Rc::new(CachedItem::new(Rc::clone(&item), e, b, None)));
    Some((item, entry))
}

pub(super) fn try_layout_incremental_drag(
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
