//! Committed Shape translation geometry patch in place on `SurfaceLayout`.
//!
//! Reuses `SurfaceStructure` and `CleanBase` across one `doc_rev` step when one or more
//! unrotated, ungrouped, non-mindmap Shapes on the same surface move by pure `xywh` translation.

use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use blocksuite_playground_doc::read::{SurfaceElement, SurfaceElementKind};
use ui::Window;

use crate::PlaygroundTheme;

use super::{
    WorldBounds,
    connector::layout_connector_item,
    incremental::{CacheEntry, CleanBase, ItemEnv, SurfaceStructure},
    layout::{SurfaceLayout, layout_non_connector_item},
    mindmap::{LayeredBounds, external_bounds_fingerprint},
    paint::Item,
};

thread_local! {
    static EMPTY_ITEMS: Rc<Vec<Rc<Item>>> = Rc::new(Vec::new());
}

fn empty_items() -> Rc<Vec<Rc<Item>>> {
    EMPTY_ITEMS.with(Rc::clone)
}

enum MovedIdSet<'a> {
    Single(&'a str),
    Multi(HashSet<&'a str>),
}

impl<'a> MovedIdSet<'a> {
    fn contains(&self, id: &str) -> bool {
        match self {
            Self::Single(only) => *only == id,
            Self::Multi(set) => set.contains(id),
        }
    }
}

struct MovedShape<'a> {
    id: &'a str,
    id_rc: Rc<str>,
    el_idx: usize,
    item_slot: usize,
    old_bounds: WorldBounds,
    new_bounds: WorldBounds,
}

fn rollback_bounds(clean_mut: &mut CleanBase, moved: &[MovedShape<'_>]) {
    for shape in moved {
        clean_mut
            .base_bounds
            .insert(Rc::clone(&shape.id_rc), shape.old_bounds);
    }
}

fn is_in_any_container(
    clean: &CleanBase,
    st: &SurfaceStructure,
    elements: &[SurfaceElement],
    id: &str,
) -> bool {
    if clean
        .group_leaves
        .values()
        .any(|leaves| leaves.iter().any(|leaf| leaf.as_ref() == id))
    {
        return true;
    }
    for &(c_pos, _) in &clean.container_slots {
        let Some(&idx) = st.ordered_indices.get(c_pos) else {
            return true;
        };
        let Some(el) = elements.get(idx) else {
            return true;
        };
        if let SurfaceElementKind::Mindmap(mm) = &el.kind
            && mm.nodes.contains_key(id)
        {
            return true;
        }
    }
    false
}

/// Inputs for attempting an in-place committed Shape translation patch on a `SurfaceLayout`.
pub(crate) struct SurfaceShapeCommitPatch<'a> {
    pub doc_id: &'a str,
    pub surface_id: &'a str,
    pub from_doc_rev: u64,
    pub to_doc_rev: u64,
    pub doc_root_present: bool,
    pub elements: &'a [SurfaceElement],
    pub external_bounds: &'a BTreeMap<String, WorldBounds>,
    pub theme: PlaygroundTheme,
    pub window: &'a Window,
    pub targets: &'a [(&'a str, &'a str)],
}

impl SurfaceLayout {
    /// Patch one or more committed Shape translations and their bound Connectors in place.
    ///
    /// Returns the affected `(item_slot, is_connector)` pairs on success. Any invariant
    /// mismatch leaves `self` unchanged and returns `None` for full rebuild fallback.
    pub(crate) fn try_patch_committed_shape(
        &mut self,
        req: &SurfaceShapeCommitPatch<'_>,
    ) -> Option<Vec<(usize, bool)>> {
        if req.targets.is_empty()
            || !self.belongs_to(req.doc_id, req.surface_id)
            || self.doc_rev != Some(req.from_doc_rev)
            || self.theme != req.theme
            || self.element_count != req.elements.len()
            || self.has_doc_root != req.doc_root_present
            || !self.delta_cache.is_empty()
        {
            return None;
        }
        let clean = self.clean_base.as_ref()?;
        if Rc::strong_count(clean) != 1 || Rc::weak_count(clean) != 0 {
            return None;
        }
        if clean.external_fingerprint != external_bounds_fingerprint(req.external_bounds) {
            return None;
        }
        let st = &self.structure;
        let check_containers = st.has_containers || !st.topologies.is_empty();
        let mut moved_ids = if req.targets.len() == 1 {
            MovedIdSet::Single(req.targets[0].0)
        } else {
            MovedIdSet::Multi(HashSet::with_capacity(req.targets.len()))
        };
        let mut moved_shapes = Vec::with_capacity(req.targets.len());
        for &(element_id, expected_index) in req.targets {
            if let MovedIdSet::Multi(set) = &mut moved_ids
                && !set.insert(element_id)
            {
                return None;
            }
            let &(pos, slot_opt) = clean.id_to_slot.get(element_id)?;
            let item_slot = slot_opt?;
            let el_idx = *st.ordered_indices.get(pos)?;
            let el = req.elements.get(el_idx)?;
            if el.id != element_id
                || el.index != expected_index
                || el.hidden
                || el.locked_by_self
                || st.collapsed_hidden.contains(&el.id)
                || el.rotate != 0.0
            {
                return None;
            }
            let SurfaceElementKind::Shape(shape) = &el.kind else {
                return None;
            };
            if !shape.xywh.iter().all(|v| v.is_finite()) {
                return None;
            }
            if st.shapes.get(element_id) != Some(&shape.shape_type) {
                return None;
            }
            let old_bounds = *clean.base_bounds.get(element_id)?;
            if old_bounds.rotate != 0.0
                || old_bounds.xywh[2..] != shape.xywh[2..]
                || !old_bounds.xywh.iter().all(|v| v.is_finite())
            {
                return None;
            }
            if check_containers && is_in_any_container(clean, st, req.elements, element_id) {
                return None;
            }
            moved_shapes.push(MovedShape {
                id: element_id,
                id_rc: clean.intern(element_id),
                el_idx,
                item_slot,
                old_bounds,
                new_bounds: WorldBounds {
                    xywh: shape.xywh,
                    rotate: el.rotate,
                },
            });
        }

        // Single-pass connector scan: each connector hitting any moved shape is enqueued once.
        let mut affected_conns: Vec<(usize, usize)> = Vec::new();
        for &(c_pos, c_slot) in &clean.connector_slots {
            let c_idx = *st.ordered_indices.get(c_pos)?;
            let c_el = req.elements.get(c_idx)?;
            let SurfaceElementKind::Connector(conn) = &c_el.kind else {
                return None;
            };
            let hits = moved_ids.contains(&c_el.id)
                || conn
                    .source
                    .id
                    .as_deref()
                    .is_some_and(|id| moved_ids.contains(id))
                || conn
                    .target
                    .id
                    .as_deref()
                    .is_some_and(|id| moved_ids.contains(id));
            if hits {
                let c_slot_idx = c_slot?;
                if check_containers && is_in_any_container(clean, st, req.elements, &c_el.id) {
                    return None;
                }
                affected_conns.push((c_pos, c_slot_idx));
            }
        }

        // Pre-validate all target `base_items` slots are in-bounds and unique before mutation.
        let total_slots = moved_shapes.len() + affected_conns.len();
        let base_len = clean.base_items.len();
        if total_slots == 1 {
            if moved_shapes[0].item_slot >= base_len {
                return None;
            }
        } else {
            let mut seen_slots = HashSet::with_capacity(total_slots);
            for shape in &moved_shapes {
                if shape.item_slot >= base_len || !seen_slots.insert(shape.item_slot) {
                    return None;
                }
            }
            for &(_, c_slot_idx) in &affected_conns {
                if c_slot_idx >= base_len || !seen_slots.insert(c_slot_idx) {
                    return None;
                }
            }
        }

        // Release `self.items` alias so `clean.base_items` has strong_count == 1 (0-copy).
        let _dropped = std::mem::replace(&mut self.items, empty_items());
        drop(_dropped);

        let st_ref = Rc::clone(&self.structure);
        let Some(clean_mut) = self.clean_base.as_mut().and_then(Rc::get_mut) else {
            if let Some(c) = self.clean_base.as_ref() {
                self.items = Rc::clone(&c.base_items);
            }
            return None;
        };
        if Rc::strong_count(&clean_mut.base_items) != 1
            || Rc::weak_count(&clean_mut.base_items) != 0
        {
            self.items = Rc::clone(&clean_mut.base_items);
            return None;
        }

        // Step 1: Write all M committed shape bounds to `clean.base_bounds` together first so
        // connectors whose both endpoints moved see both new coordinates at routing time.
        for shape in &moved_shapes {
            clean_mut
                .base_bounds
                .insert(Rc::clone(&shape.id_rc), shape.new_bounds);
        }

        let empty_overrides = BTreeMap::new();
        let env = ItemEnv {
            overrides: &empty_overrides,
            shapes: &st_ref.shapes,
            topologies: &st_ref.topologies,
            same_rev: false,
            record_cache: true,
            theme: req.theme,
            window: req.window,
        };
        let base_layered = LayeredBounds::new(
            &clean_mut.base_bounds,
            req.external_bounds,
            &empty_overrides,
        );

        // Step 2: Recompute the K affected connectors with `same_rev = false`.
        let mut updated_conns = Vec::with_capacity(affected_conns.len());
        for &(c_pos, c_slot_idx) in &affected_conns {
            let c_el = &req.elements[st_ref.ordered_indices[c_pos]];
            let SurfaceElementKind::Connector(conn) = &c_el.kind else {
                rollback_bounds(clean_mut, &moved_shapes);
                self.items = Rc::clone(&clean_mut.base_items);
                return None;
            };
            let old_entry = clean_mut
                .base_cache
                .get(c_el.id.as_str())
                .and_then(CacheEntry::cached);
            let Some((c_item, c_entry, c_region)) =
                layout_connector_item(&env, c_el, conn, None, &base_layered, old_entry, || {
                    clean_mut.intern(&c_el.id)
                })
            else {
                rollback_bounds(clean_mut, &moved_shapes);
                self.items = Rc::clone(&clean_mut.base_items);
                return None;
            };
            updated_conns.push((c_slot_idx, c_item, c_entry, c_region));
        }

        // Step 3: Recompute all M moved shapes with `same_rev = false`.
        let mut updated_shapes = Vec::with_capacity(moved_shapes.len());
        for shape in &moved_shapes {
            let el = &req.elements[shape.el_idx];
            let old_shape_entry = clean_mut
                .base_cache
                .get(shape.id)
                .and_then(CacheEntry::cached);
            let Some((shape_item, shape_entry)) = layout_non_connector_item(
                &env,
                el,
                shape.new_bounds,
                &base_layered,
                old_shape_entry,
                None,
                || Rc::clone(&shape.id_rc),
            ) else {
                rollback_bounds(clean_mut, &moved_shapes);
                self.items = Rc::clone(&clean_mut.base_items);
                return None;
            };
            updated_shapes.push((
                shape.item_slot,
                Rc::clone(&shape.id_rc),
                shape_item,
                shape_entry,
            ));
        }

        // Step 4: Atomically commit all updates into `base_items` / `base_cache` / `base_routed_bounds`.
        let Some(base_items) = Rc::get_mut(&mut clean_mut.base_items) else {
            rollback_bounds(clean_mut, &moved_shapes);
            self.items = Rc::clone(&clean_mut.base_items);
            return None;
        };
        if updated_shapes.iter().any(|(s, ..)| *s >= base_items.len())
            || updated_conns.iter().any(|(s, ..)| *s >= base_items.len())
        {
            rollback_bounds(clean_mut, &moved_shapes);
            self.items = Rc::clone(&clean_mut.base_items);
            return None;
        }
        let mut affected_slots = Vec::with_capacity(updated_shapes.len() + updated_conns.len());
        for (c_slot_idx, c_item, c_entry, c_region) in updated_conns {
            let c_id = Rc::clone(&c_item.id);
            base_items[c_slot_idx] = Rc::clone(&c_item);
            clean_mut
                .base_cache
                .insert(Rc::clone(&c_id), CacheEntry::from_pair(&c_item, c_entry));
            if st_ref.has_containers {
                clean_mut.base_routed_bounds.insert(c_id, c_region);
            }
            affected_slots.push((c_slot_idx, true));
        }
        for (item_slot, shape_id_rc, shape_item, shape_entry) in updated_shapes {
            base_items[item_slot] = Rc::clone(&shape_item);
            clean_mut
                .base_cache
                .insert(shape_id_rc, CacheEntry::from_pair(&shape_item, shape_entry));
            affected_slots.push((item_slot, false));
        }

        // Restore `self.items` and advance `self.doc_rev`.
        self.items = Rc::clone(&clean_mut.base_items);
        self.doc_rev = Some(req.to_doc_rev);
        Some(affected_slots)
    }

    #[cfg(test)]
    pub(crate) fn items_ptr(&self) -> usize {
        Rc::as_ptr(&self.items) as usize
    }

    #[cfg(test)]
    pub(crate) fn base_bound(&self, id: &str) -> Option<WorldBounds> {
        self.clean_base
            .as_ref()
            .and_then(|c| c.base_bounds.get(id).copied())
    }
}
