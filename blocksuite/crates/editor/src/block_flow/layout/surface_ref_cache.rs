use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
};

use blocksuite_playground_doc::read::{
    self as doc, BlockContent, BlockNode, PageSnapshot, SurfaceElementKind,
};

use crate::{
    directory::{SurfaceRefOwner, WorkspaceDocDirectory, surface_ref_owner},
    surface::WorldBounds,
};

use super::{
    FlowPass, node_at_path,
    surface_ref::{self, FittedText},
};

type SurfaceRefOwnerKey = (bool, String, String);

pub(in crate::block_flow) struct CachedSpatialBlock {
    pub(in crate::block_flow) id: String,
    pub(in crate::block_flow) is_note_with_bounds: bool,
    pub(in crate::block_flow) is_edgeless_text: bool,
    pub(in crate::block_flow) world_bounds: Option<WorldBounds>,
}

pub(in crate::block_flow) struct CachedSurfaceIndex {
    pub(in crate::block_flow) path: Vec<usize>,
    /// `child_id -> Vec<parent_element_idx>` for `!el.hidden` Group/Mindmap elements.
    pub(in crate::block_flow) reverse_parents: HashMap<String, Vec<usize>>,
}

pub(in crate::block_flow) struct SurfaceRefOwnerEntry {
    pub(in crate::block_flow) linked_snapshot: Option<std::sync::Arc<PageSnapshot>>,
    pub(in crate::block_flow) doc_id: String,
    pub(in crate::block_flow) spatial: Vec<CachedSpatialBlock>,
    pub(in crate::block_flow) descendant_to_spatial: HashMap<String, usize>,
    pub(in crate::block_flow) frame_paths: HashMap<String, Vec<usize>>,
    pub(in crate::block_flow) surfaces: Vec<CachedSurfaceIndex>,
}

impl SurfaceRefOwnerEntry {
    pub(in crate::block_flow) fn owner_snapshot<'r>(
        &'r self,
        local_snapshot: &'r PageSnapshot,
    ) -> &'r PageSnapshot {
        self.linked_snapshot.as_deref().unwrap_or(local_snapshot)
    }

    pub(in crate::block_flow) fn owner_root<'r>(
        &'r self,
        local_snapshot: &'r PageSnapshot,
    ) -> Option<&'r BlockNode> {
        self.owner_snapshot(local_snapshot).root.as_ref()
    }
}

pub(in crate::block_flow) struct ResolvedSurfaceCache {
    pub(in crate::block_flow) all_bounds: BTreeMap<String, WorldBounds>,
    pub(in crate::block_flow) collapsed_hidden: BTreeSet<String>,
    pub(in crate::block_flow) visible_shape_indices: Vec<(usize, doc::ShapeType)>,
}

pub(in crate::block_flow) struct SurfaceRefBoundsEntry {
    pub(in crate::block_flow) external_bounds: BTreeMap<String, WorldBounds>,
    pub(in crate::block_flow) fitted_texts: Rc<HashMap<String, FittedText>>,
    pub(in crate::block_flow) resolved_surfaces: Vec<ResolvedSurfaceCache>,
}

/// Per-`FlowPass` two-tier cache for `affine:surface-ref` owner spatial blocks, resolved
/// surface bounds (`Tier 1`: owner doc, `Tier 2`: `(owner, excluded_spatial_idx)`), and
/// shared read-only spatial layouts keyed by `(owner_doc_id, block_id, width_bits)`.
#[derive(Default)]
pub(in crate::block_flow) struct SurfaceRefPassCache {
    owners: HashMap<SurfaceRefOwnerKey, Rc<SurfaceRefOwnerEntry>>,
    fitted_texts: HashMap<SurfaceRefOwnerKey, Rc<HashMap<String, FittedText>>>,
    bounds: HashMap<(SurfaceRefOwnerKey, Option<usize>, bool), Rc<SurfaceRefBoundsEntry>>,
    pub(in crate::block_flow) preview_layouts:
        HashMap<(String, String, u32), Rc<super::FlowLayout>>,
}

thread_local! {
    static ACTIVE_SURFACE_REF_CACHE: RefCell<Option<SurfaceRefPassCache>> = const { RefCell::new(None) };
}

pub(in crate::block_flow) struct SurfaceRefPassScope {
    prev: Option<SurfaceRefPassCache>,
}

impl SurfaceRefPassScope {
    pub(in crate::block_flow) fn enter() -> Self {
        let prev = ACTIVE_SURFACE_REF_CACHE
            .with(|cell| cell.borrow_mut().replace(SurfaceRefPassCache::default()));
        Self { prev }
    }

    pub(in crate::block_flow) fn with_cache<R>(f: impl FnOnce(&mut SurfaceRefPassCache) -> R) -> R {
        if let Some(mut cache) = ACTIVE_SURFACE_REF_CACHE.with(|c| c.borrow_mut().take()) {
            let res = f(&mut cache);
            ACTIVE_SURFACE_REF_CACHE.with(|c| *c.borrow_mut() = Some(cache));
            res
        } else {
            f(&mut SurfaceRefPassCache::default())
        }
    }
}

impl Drop for SurfaceRefPassScope {
    fn drop(&mut self) {
        let prev = self.prev.take();
        ACTIVE_SURFACE_REF_CACHE.with(|cell| {
            *cell.borrow_mut() = prev;
        });
    }
}

impl SurfaceRefPassCache {
    pub(in crate::block_flow) fn resolve(
        &mut self,
        snapshot: &PageSnapshot,
        directory: Option<&dyn WorkspaceDocDirectory>,
        reference: &str,
        surface_ref_block_id: &str,
        pass: Option<&FlowPass<'_>>,
    ) -> Option<(
        Rc<SurfaceRefOwnerEntry>,
        Option<usize>,
        Rc<SurfaceRefBoundsEntry>,
    )> {
        let owner = surface_ref_owner(snapshot, directory, reference)?;
        let root = owner.root.as_ref()?;
        let owner_key = (
            matches!(owner, SurfaceRefOwner::Local(_)),
            owner.doc_id.clone(),
            root.id.clone(),
        );
        let owner_entry = if let Some(entry) = self.owners.get(&owner_key) {
            entry.clone()
        } else {
            let entry = Rc::new(build_owner_entry(owner));
            self.owners.insert(owner_key.clone(), entry.clone());
            entry
        };
        let is_local = owner_key.0;
        let excluded_spatial_idx = (is_local && !surface_ref_block_id.is_empty())
            .then(|| {
                owner_entry
                    .descendant_to_spatial
                    .get(surface_ref_block_id)
                    .copied()
            })
            .flatten();
        let bounds_key = (owner_key.clone(), excluded_spatial_idx, pass.is_some());
        let bounds_entry = if let Some(entry) = self.bounds.get(&bounds_key) {
            entry.clone()
        } else {
            let fitted_texts = pass.map_or_else(Rc::default, |pass| {
                self.fitted_texts
                    .entry(owner_key)
                    .or_insert_with(|| {
                        Rc::new(pass.fit_surface_ref_texts(owner_entry.owner_snapshot(snapshot)))
                    })
                    .clone()
            });
            let entry = Rc::new(build_bounds_entry(
                &owner_entry,
                snapshot,
                excluded_spatial_idx,
                fitted_texts,
            ));
            self.bounds.insert(bounds_key, entry.clone());
            entry
        };
        Some((owner_entry, excluded_spatial_idx, bounds_entry))
    }
}

fn collect_owner_tree_indices(
    node: &BlockNode,
    path: &mut Vec<usize>,
    frame_paths: &mut HashMap<String, Vec<usize>>,
    surfaces: &mut Vec<CachedSurfaceIndex>,
) {
    match &node.content {
        BlockContent::Frame { .. } => {
            frame_paths
                .entry(node.id.clone())
                .or_insert_with(|| path.clone());
        }
        BlockContent::Surface { elements, .. } => {
            let mut reverse_parents: HashMap<String, Vec<usize>> = HashMap::new();
            for (idx, el) in elements.iter().enumerate() {
                if el.hidden {
                    continue;
                }
                match &el.kind {
                    SurfaceElementKind::Group { children, .. } => {
                        for child_id in children {
                            reverse_parents
                                .entry(child_id.clone())
                                .or_default()
                                .push(idx);
                        }
                    }
                    SurfaceElementKind::Mindmap(mm) => {
                        for nid in mm.nodes.keys() {
                            reverse_parents.entry(nid.clone()).or_default().push(idx);
                        }
                    }
                    _ => {}
                }
            }
            surfaces.push(CachedSurfaceIndex {
                path: path.clone(),
                reverse_parents,
            });
        }
        _ => {}
    }
    for (idx, child) in node.children.iter().enumerate() {
        path.push(idx);
        collect_owner_tree_indices(child, path, frame_paths, surfaces);
        path.pop();
    }
}

fn build_owner_entry(owner: SurfaceRefOwner<'_>) -> SurfaceRefOwnerEntry {
    let mut spatial = Vec::new();
    let mut descendant_to_spatial = HashMap::new();
    let mut frame_paths = HashMap::new();
    let mut surfaces = Vec::new();
    if let Some(root) = owner.root.as_ref() {
        for (sp_idx, sp) in crate::edgeless::spatial_blocks(root)
            .into_iter()
            .enumerate()
        {
            for n in sp.walk() {
                descendant_to_spatial.entry(n.id.clone()).or_insert(sp_idx);
            }
            spatial.push(parse_cached_spatial_block(sp));
        }
        let mut path = Vec::new();
        collect_owner_tree_indices(root, &mut path, &mut frame_paths, &mut surfaces);
    }
    let doc_id = owner.doc_id.clone();
    let linked_snapshot = match owner {
        SurfaceRefOwner::Local(_) => None,
        SurfaceRefOwner::Linked(arc) => Some(arc),
    };
    SurfaceRefOwnerEntry {
        linked_snapshot,
        doc_id,
        spatial,
        descendant_to_spatial,
        frame_paths,
        surfaces,
    }
}

fn parse_cached_spatial_block(sp: &BlockNode) -> CachedSpatialBlock {
    match &sp.content {
        BlockContent::Note {
            xywh,
            hidden: false,
            ..
        } => {
            if let Some((nx, ny, nw, nh)) = surface_ref::parse_xywh_rect(xywh)
                && nw > 1.0
                && nh > 1.0
            {
                let xywh64 = [nx.into(), ny.into(), nw.into(), nh.into()];
                return CachedSpatialBlock {
                    id: sp.id.clone(),
                    is_note_with_bounds: true,
                    is_edgeless_text: false,
                    world_bounds: Some(crate::surface::WorldBounds {
                        xywh: xywh64,
                        rotate: 0.0,
                    }),
                };
            }
        }
        BlockContent::Frame { xywh, .. } => {
            if let Some((bx, by, bw, bh)) = surface_ref::parse_xywh_rect(xywh) {
                let rot = crate::edgeless::prop_f32(sp, "prop:rotate", 0.0);
                return CachedSpatialBlock {
                    id: sp.id.clone(),
                    is_note_with_bounds: false,
                    is_edgeless_text: false,
                    world_bounds: Some(crate::surface::WorldBounds {
                        xywh: [bx.into(), by.into(), bw.into(), bh.into()],
                        rotate: rot.into(),
                    }),
                };
            }
        }
        BlockContent::EdgelessText { xywh } => {
            if let Some((bx, by, bw, bh)) = surface_ref::parse_xywh_rect(xywh) {
                let rot = crate::edgeless::prop_f32(sp, "prop:rotate", 0.0);
                let wb = crate::surface::WorldBounds {
                    xywh: [bx.into(), by.into(), bw.into(), bh.into()],
                    rotate: rot.into(),
                };
                return CachedSpatialBlock {
                    id: sp.id.clone(),
                    is_note_with_bounds: false,
                    is_edgeless_text: true,
                    world_bounds: Some(wb),
                };
            }
        }
        _ => {}
    }
    CachedSpatialBlock {
        id: sp.id.clone(),
        is_note_with_bounds: false,
        is_edgeless_text: false,
        world_bounds: None,
    }
}

pub(in crate::block_flow) fn collect_spatial_in_frame(
    spatial: &[CachedSpatialBlock],
    bounds: &SurfaceRefBoundsEntry,
    frect: (f32, f32, f32, f32),
) -> BTreeSet<String> {
    let mut spatial_in_frame = BTreeSet::new();
    for sp in spatial {
        if (sp.is_note_with_bounds || sp.is_edgeless_text)
            && let Some(wb) = bounds.external_bounds.get(&sp.id)
            && surface_ref::xywh_intersects(wb.aabb().xywh, frect)
        {
            spatial_in_frame.insert(sp.id.clone());
        }
    }
    spatial_in_frame
}

fn build_bounds_entry(
    owner_entry: &SurfaceRefOwnerEntry,
    local_snapshot: &blocksuite_playground_doc::read::PageSnapshot,
    excluded_spatial_idx: Option<usize>,
    fitted_texts: Rc<HashMap<String, FittedText>>,
) -> SurfaceRefBoundsEntry {
    let mut external_bounds = std::collections::BTreeMap::new();
    for (idx, sp) in owner_entry.spatial.iter().enumerate() {
        if Some(idx) == excluded_spatial_idx {
            continue;
        }
        let fitted = fitted_texts.get(&sp.id).map(|text| text.world_bounds());
        if let Some(wb) = fitted.or(sp.world_bounds) {
            external_bounds.insert(sp.id.clone(), wb);
        }
    }
    let mut resolved_surfaces = Vec::with_capacity(owner_entry.surfaces.len());
    if let Some(root) = owner_entry.owner_root(local_snapshot) {
        for surf in &owner_entry.surfaces {
            let Some(node) = node_at_path(root, &surf.path) else {
                continue;
            };
            let BlockContent::Surface { elements, .. } = &node.content else {
                continue;
            };
            let (all_bounds, collapsed_hidden) =
                crate::surface::resolve_surface_element_bounds(elements, &external_bounds);
            let visible_shape_indices = elements
                .iter()
                .enumerate()
                .filter_map(|(idx, el)| {
                    if !el.hidden
                        && !collapsed_hidden.contains(&el.id)
                        && let SurfaceElementKind::Shape(s) = &el.kind
                    {
                        Some((idx, s.shape_type))
                    } else {
                        None
                    }
                })
                .collect();
            resolved_surfaces.push(ResolvedSurfaceCache {
                all_bounds,
                collapsed_hidden,
                visible_shape_indices,
            });
        }
    }
    SurfaceRefBoundsEntry {
        external_bounds,
        fitted_texts,
        resolved_surfaces,
    }
}
