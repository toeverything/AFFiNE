//! Surface layout caching, paint-order `SpatialItemInfo` assembly, group order cache, O(F) Frame pill updates,
//! O(G) Group zoom-invariant title pill updates, and live drag frames that patch the geometry of cached items.

mod items;

use std::{
    collections::{BTreeMap, HashMap},
    rc::{Rc, Weak},
};

use blocksuite_playground_doc::read::BlockContent;
use ui::Window;

use crate::{
    PlaygroundTheme,
    surface::{SurfaceLayout, SurfaceSceneInput, WorldBounds, group_title_world_rect},
};

use super::{
    EdgelessAuthoringState, EdgelessCanvasState, EdgelessRenderInput, Layers, LiveGeomOverride,
    PaintEdgelessText, PaintFrame, PaintItem, PaintNote, PaintSurfaceBlock, SpatialItemInfo,
    SpatialItemKind, SurfaceCardRegistry, WorldRect, is_registered_surface_card,
    is_spatial_surface_block, parse_xywh, prop_bool, spatial_blocks_with, world_bounds, world_rect,
};

thread_local! {
    static EMPTY_PAINTED_ITEMS: Rc<[SpatialItemInfo]> = Rc::from([]);
}

pub(super) fn empty_painted_items() -> Rc<[SpatialItemInfo]> {
    EMPTY_PAINTED_ITEMS.with(Rc::clone)
}

pub(super) struct GroupTitleMeta {
    pub(super) slot: usize,
    pub(super) id: String,
    /// Single-source title normalized once via [`crate::surface::normalize_group_title`].
    pub(super) title: String,
    pub(super) untruncated_screen_w: f32,
    pub(super) screen_h: f32,
    pub(super) locked: bool,
}

pub(super) struct CachedSurfaces {
    pub(super) key: (u64, PlaygroundTheme, u64, u64),
    pub(super) doc_id: String,
    pub(super) external: BTreeMap<String, WorldBounds>,
    pub(super) layouts: Rc<[SurfaceLayout]>,
    pub(super) order: Rc<[PaintItem]>,
    pub(super) painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) slot_sources: Box<[PaintItem]>,
    frame_item_slots: Box<[(usize, usize)]>,
    pub(super) group_titles: Rc<[GroupTitleMeta]>,
    group_titles_zoom_bits: u32,
    spatial_counts: [usize; 4],
    pub(super) has_groups: bool,
    pub(super) live_painted_items: Option<Rc<[SpatialItemInfo]>>,
    pub(super) live_dirty_slots: Vec<usize>,
}

pub(super) struct CachedGroupOrder {
    base_order_owner: Weak<[PaintItem]>,
    hovered_group: Option<String>,
    selection_len: usize,
    selection_sig: u64,
    filtered: Rc<[PaintItem]>,
}

pub(super) struct ResolvedSurfaces {
    pub(super) layouts: Rc<[SurfaceLayout]>,
    pub(super) base_order: Rc<[PaintItem]>,
    pub(super) painted_items: Rc<[SpatialItemInfo]>,
    pub(super) painted_index_by_id: Rc<HashMap<String, usize>>,
    pub(super) group_titles: Rc<[GroupTitleMeta]>,
    pub(super) has_groups: bool,
}

pub(super) struct SpatialSceneSlices<'a> {
    pub(super) frames: &'a [PaintFrame],
    pub(super) notes: &'a [PaintNote],
    pub(super) texts: &'a [PaintEdgelessText],
    pub(super) surface_blocks: &'a [PaintSurfaceBlock],
    pub(super) surface_block_flags: &'a [(&'a str, bool, bool, bool, bool)],
    pub(super) spatial_order: Option<&'a [PaintItem]>,
}

pub(super) fn surfaces_key_matches(
    state: &EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    has_live_overrides: bool,
) -> bool {
    let key = (
        input.doc_rev,
        input.theme,
        input.env_rev,
        state.surface_cards.combined_revision(),
    );
    state.surfaces.as_ref().is_some_and(|cached| {
        cached.key == key && !has_live_overrides && cached.doc_id == input.snapshot.doc_id
    })
}

fn write_group_title_pills(
    items: &mut [SpatialItemInfo],
    group_titles: &[GroupTitleMeta],
    zoom: f32,
) {
    for meta in group_titles {
        if let Some(item) = items.get_mut(meta.slot) {
            item.title_pill_rect = (!meta.locked && meta.untruncated_screen_w > 0.0).then(|| {
                group_title_world_rect(item.rect, meta.untruncated_screen_w, meta.screen_h, zoom)
            });
        }
    }
}

/// Sync Group `title_pill_rect` entries in-place on `state.surfaces.painted_items` when camera
/// `zoom` changes after `prepare_edgeless_scene` (e.g. initial `fit_to_bounds`).
pub(super) fn sync_group_title_pills_for_zoom(state: &mut EdgelessCanvasState) {
    let zoom = state.camera.zoom.max(0.1);
    let zoom_bits = zoom.to_bits();
    let needs_sync = state
        .surfaces
        .as_ref()
        .is_some_and(|c| c.group_titles_zoom_dirty(zoom_bits));
    if !needs_sync {
        return;
    }
    let mut prepared = state.prepared_scene.take();
    if let (Some(prep), Some(cached)) = (prepared.as_mut(), state.surfaces.as_ref())
        && Rc::ptr_eq(&prep.painted_items, &cached.painted_items)
    {
        prep.painted_items = empty_painted_items();
    }
    let Some(cached) = state.surfaces.as_mut() else {
        state.prepared_scene = prepared;
        return;
    };
    state.authoring.painted_items = empty_painted_items();
    state.authoring.painted_index_owner = None;
    cached.live_painted_items = None;
    cached.live_dirty_slots.clear();
    let saved_aabbs = state
        .authoring
        .take_polyline_aabbs_if_owner(&cached.painted_items);
    let items = Rc::make_mut(&mut cached.painted_items);
    write_group_title_pills(items, &cached.group_titles, zoom);
    cached.group_titles_zoom_bits = zoom_bits;
    if let Some(aabbs) = saved_aabbs {
        state
            .authoring
            .restore_polyline_aabbs(&cached.painted_items, aabbs);
    }
    state.authoring.set_painted_items(
        Rc::clone(&cached.painted_items),
        Rc::clone(&cached.painted_index_by_id),
    );
    if let Some(prep) = prepared.as_mut() {
        prep.painted_items = Rc::clone(&cached.painted_items);
        if prep.frames.is_empty() {
            prep.key.zoom_bits = zoom_bits;
        }
    }
    state.prepared_scene = prepared;
}

/// Filter surface group entries by active hover, selection, and direct child selection
/// (`element-renderer.ts:26-41`), reusing the cached slice on hit.
pub(super) fn resolve_group_order(
    state: &mut EdgelessCanvasState,
    surfaces: &[SurfaceLayout],
    base_order: &Rc<[PaintItem]>,
    has_groups: bool,
    selection_sig: u64,
) -> Rc<[PaintItem]> {
    if !has_groups {
        return Rc::clone(base_order);
    }
    let hovered = state.authoring.hovered_group();
    let selection_len = state.authoring.selection.len();
    if let Some(cached) = &state.group_order
        && cached.base_order_owner.strong_count() > 0
        && std::ptr::eq(cached.base_order_owner.as_ptr(), Rc::as_ptr(base_order))
        && cached.hovered_group.as_deref() == hovered
        && cached.selection_len == selection_len
        && cached.selection_sig == selection_sig
    {
        return Rc::clone(&cached.filtered);
    }
    let authoring = &state.authoring;
    let filtered: Rc<[PaintItem]> = base_order
        .iter()
        .copied()
        .filter(|entry| match *entry {
            PaintItem::Surface(l, i) => surfaces
                .get(l)
                .and_then(|layout| layout.group_id(i))
                .is_none_or(|id| {
                    hovered == Some(id)
                        || authoring.selection.contains(id)
                        || authoring.selection_contains_group_child(id)
                }),
            _ => true,
        })
        .collect();
    state.group_order = Some(CachedGroupOrder {
        base_order_owner: Rc::downgrade(base_order),
        hovered_group: hovered.map(str::to_string),
        selection_len,
        selection_sig,
        filtered: Rc::clone(&filtered),
    });
    filtered
}

fn sync_frame_title_pills(
    cached: &mut CachedSurfaces,
    authoring: &mut EdgelessAuthoringState,
    frames: &[PaintFrame],
    zoom: f32,
) {
    let zoom = zoom.max(0.1);
    let zoom_bits = zoom.to_bits();
    let frames_changed = cached.frame_item_slots.iter().any(|&(slot, fi)| {
        cached.painted_items.get(slot).is_some_and(|item| {
            frames.get(fi).is_some_and(|f| {
                item.title_pill_rect != (!f.title_hidden).then_some(f.title_pill_rect)
            })
        })
    });
    let groups_changed = cached.group_titles_zoom_dirty(zoom_bits);
    if !frames_changed && !groups_changed {
        return;
    }
    authoring.painted_items = empty_painted_items();
    authoring.painted_index_owner = None;
    cached.live_painted_items = None;
    cached.live_dirty_slots.clear();
    let saved_aabbs = authoring.take_polyline_aabbs_if_owner(&cached.painted_items);
    let items = Rc::make_mut(&mut cached.painted_items);
    if frames_changed {
        for &(slot, fi) in &cached.frame_item_slots {
            if let (Some(item), Some(f)) = (items.get_mut(slot), frames.get(fi)) {
                item.title_pill_rect = (!f.title_hidden).then_some(f.title_pill_rect);
            }
        }
    }
    if groups_changed {
        write_group_title_pills(items, &cached.group_titles, zoom);
        cached.group_titles_zoom_bits = zoom_bits;
    }
    if let Some(aabbs) = saved_aabbs {
        authoring.restore_polyline_aabbs(&cached.painted_items, aabbs);
    }
}

impl CachedSurfaces {
    pub(super) fn group_titles_zoom_dirty(&self, zoom_bits: u32) -> bool {
        !self.group_titles.is_empty() && self.group_titles_zoom_bits != zoom_bits
    }
}

/// Update cached Frame and Group `title_pill_rect` slots in O(F + G) during the zoom fast path.
pub(super) fn update_cached_frame_pills_for_zoom(
    state: &mut EdgelessCanvasState,
    frames: &[PaintFrame],
) -> Option<(Rc<[SpatialItemInfo]>, Rc<HashMap<String, usize>>)> {
    let zoom = state.camera.zoom;
    let cached = state.surfaces.as_mut()?;
    if cached.spatial_counts[0] != frames.len() {
        return None;
    }
    sync_frame_title_pills(cached, &mut state.authoring, frames, zoom);
    Some((
        Rc::clone(&cached.painted_items),
        Rc::clone(&cached.painted_index_by_id),
    ))
}

pub(super) fn resolve_surfaces_and_items(
    state: &mut EdgelessCanvasState,
    input: &EdgelessRenderInput<'_>,
    window: &Window,
    live_overrides: &BTreeMap<String, LiveGeomOverride>,
    slices: &SpatialSceneSlices<'_>,
) -> ResolvedSurfaces {
    let key = (
        input.doc_rev,
        input.theme,
        input.env_rev,
        state.surface_cards.combined_revision(),
    );
    let zoom = state.camera.zoom.max(0.1);
    let has_live_overrides = !live_overrides.is_empty();
    let spatial_counts = [
        slices.frames.len(),
        slices.notes.len(),
        slices.texts.len(),
        slices.surface_blocks.len(),
    ];
    let external_geometry = || {
        slices
            .frames
            .iter()
            .map(|f| (f.id.as_str(), world_bounds(f.rect, 0.)))
            .chain(
                slices
                    .notes
                    .iter()
                    .map(|n| (n.id.as_str(), world_bounds(n.rect, 0.))),
            )
            .chain(
                slices
                    .texts
                    .iter()
                    .map(|t| (t.id.as_str(), world_bounds(t.rect, t.rotate_deg))),
            )
            .chain(
                slices
                    .surface_blocks
                    .iter()
                    .map(|b| (b.id.as_str(), world_bounds(b.rect, b.rotate_deg))),
            )
    };

    let same_scene = state.surfaces.as_ref().filter(|cached| {
        cached.key == key
            && cached.doc_id == input.snapshot.doc_id
            && cached.spatial_counts == spatial_counts
    });
    let external_hit = same_scene.is_some_and(|cached| {
        cached.external.len() == spatial_counts.iter().sum::<usize>()
            && external_geometry().all(|(id, bounds)| cached.external.get(id) == Some(&bounds))
    });
    let same_scene_rev = same_scene.is_some();
    if external_hit
        && !has_live_overrides
        && let Some(cached) = state.surfaces.as_mut()
    {
        cached.live_painted_items = None;
        cached.live_dirty_slots.clear();
        sync_frame_title_pills(cached, &mut state.authoring, slices.frames, zoom);
        return ResolvedSurfaces {
            layouts: Rc::clone(&cached.layouts),
            base_order: Rc::clone(&cached.order),
            painted_items: Rc::clone(&cached.painted_items),
            painted_index_by_id: Rc::clone(&cached.painted_index_by_id),
            group_titles: Rc::clone(&cached.group_titles),
            has_groups: cached.has_groups,
        };
    }

    let external: BTreeMap<String, WorldBounds> = if external_hit {
        BTreeMap::new()
    } else {
        external_geometry()
            .map(|(id, bounds)| (id.to_owned(), bounds))
            .collect()
    };
    let previous = state
        .surfaces
        .as_ref()
        .filter(|cached| (cached.key.1, cached.key.2) == (key.1, key.2))
        .map_or(&[][..], |cached| cached.layouts.as_ref());
    let surface_input = SurfaceSceneInput {
        doc_id: &input.snapshot.doc_id,
        doc_rev: Some(input.doc_rev),
        root: input.snapshot.root.as_ref(),
        external: (state.surfaces.as_ref())
            .filter(|_| external_hit)
            .map_or(&external, |cached| &cached.external),
        overrides: live_overrides,
        theme: input.theme,
        window,
    };
    let surface_nodes = input
        .snapshot
        .root
        .iter()
        .flat_map(|root| &root.children)
        .filter_map(|node| match &node.content {
            BlockContent::Surface { elements, .. } => Some((node.id.as_str(), elements.as_slice())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let layouts: Rc<[SurfaceLayout]> = surface_nodes
        .iter()
        .map(|(id, elements)| surface_input.layout(id, elements, previous))
        .collect();
    if has_live_overrides
        && same_scene_rev
        && let Some(cached) = state.surfaces.as_mut()
        && let Some(painted_items) = items::patch_live_items(
            cached,
            &mut state.authoring,
            &layouts,
            live_overrides,
            slices,
            zoom,
        )
    {
        return ResolvedSurfaces {
            layouts,
            base_order: Rc::clone(&cached.order),
            painted_items,
            painted_index_by_id: Rc::clone(&cached.painted_index_by_id),
            group_titles: Rc::clone(&cached.group_titles),
            has_groups: cached.has_groups,
        };
    }
    let order: Rc<[PaintItem]> = input
        .snapshot
        .root
        .as_ref()
        .map(|root| {
            let owned_order;
            let spatial_items: &[PaintItem] = match slices.spatial_order {
                Some(items) => items,
                None => {
                    owned_order =
                        items::reconstruct_spatial_order(root, &state.surface_cards, slices);
                    &owned_order
                }
            };
            let items = spatial_items
                .iter()
                .filter_map(|&item| Some((items::spatial_item_id(slices, item)?, item)))
                .chain(layouts.iter().enumerate().flat_map(|(l, layout)| {
                    layout
                        .item_ids()
                        .enumerate()
                        .map(move |(i, id)| (id, PaintItem::Surface(l, i)))
                }));
            Layers::from_root(root).merge(items)
        })
        .unwrap_or_default()
        .into();

    let built = items::build_painted_items(
        &mut state.authoring,
        input,
        window,
        zoom,
        live_overrides,
        slices,
        &surface_nodes,
        &layouts,
        &order,
    );
    if !has_live_overrides {
        state.surfaces = Some(CachedSurfaces {
            key,
            doc_id: input.snapshot.doc_id.clone(),
            external,
            layouts: Rc::clone(&layouts),
            order: Rc::clone(&order),
            painted_items: Rc::clone(&built.painted_items),
            painted_index_by_id: Rc::clone(&built.painted_index_by_id),
            slot_sources: built.slot_sources,
            frame_item_slots: built.frame_item_slots,
            group_titles: Rc::clone(&built.group_titles),
            group_titles_zoom_bits: zoom.to_bits(),
            spatial_counts,
            has_groups: built.has_groups,
            live_painted_items: None,
            live_dirty_slots: Vec::new(),
        });
    }
    ResolvedSurfaces {
        layouts,
        base_order: order,
        painted_items: built.painted_items,
        painted_index_by_id: built.painted_index_by_id,
        group_titles: built.group_titles,
        has_groups: built.has_groups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        block_flow::{InlineAlign, InlineBaseline, InlineStyle, layout_inline},
        theme::FONT_SANS,
    };
    use ui::{AppContext, Application, HeadlessPlatform, Hsla};

    #[test]
    fn zoom_frame_pill_update_preserves_rc_get_mut_and_polyline_aabbs_cache() {
        let platform = HeadlessPlatform::new(64, 64, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let title_inline = app.update(|cx| {
            let win = cx
                .open_window(Default::default(), |_, cx| cx.new(|_| ui::Empty))
                .unwrap();
            win.update(cx, |_, window, _| {
                let style = InlineStyle::new(FONT_SANS, 14.0, 500.0, Hsla::black());
                Rc::new(layout_inline(
                    "Frame 1",
                    &style,
                    f32::INFINITY,
                    22.0,
                    InlineBaseline::Of(&style),
                    InlineAlign::Left,
                    window,
                ))
            })
            .unwrap()
        });

        let initial_pill = WorldRect::new(0.0, -26.0, 80.0, 22.0);
        let zoomed_pill = WorldRect::new(0.0, -52.0, 160.0, 44.0);
        let painted_items: Rc<[SpatialItemInfo]> = vec![
            SpatialItemInfo {
                id: "frame-1".into(),
                kind: SpatialItemKind::Frame,
                shape_type: None,
                surface_id: None,
                rect: WorldRect::new(0.0, 0.0, 400.0, 300.0),
                rotate_deg: 0.0,
                index: "a0".into(),
                scale: 1.0,
                stroke_width: 1.0,
                polyline: Vec::new(),
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: Some(initial_pill),
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
            SpatialItemInfo {
                id: "brush-1".into(),
                kind: SpatialItemKind::Brush,
                shape_type: None,
                surface_id: Some("surf".into()),
                rect: WorldRect::new(100.0, 100.0, 120.0, 20.0),
                rotate_deg: 90.0,
                index: "a1".into(),
                scale: 1.0,
                stroke_width: 4.0,
                polyline: vec![(160.0, 40.0), (160.0, 220.0)],
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
            SpatialItemInfo {
                id: "conn-1".into(),
                kind: SpatialItemKind::Connector,
                shape_type: None,
                surface_id: Some("surf".into()),
                rect: WorldRect::default(),
                rotate_deg: 0.0,
                index: "a2".into(),
                scale: 1.0,
                stroke_width: 2.0,
                polyline: vec![(260.0, 80.0), (360.0, 80.0)],
                frame_children: Vec::new(),
                group_children: Vec::new(),
                parent_group_id: None,
                title_pill_rect: None,
                locked: false,
                in_mindmap: false,
                is_mindmap_container: false,
            },
        ]
        .into();
        let painted_index_by_id = Rc::new(HashMap::from([
            ("frame-1".to_string(), 0),
            ("brush-1".to_string(), 1),
            ("conn-1".to_string(), 2),
        ]));

        let mut state = EdgelessCanvasState::default();
        state
            .authoring
            .set_painted_items(Rc::clone(&painted_items), Rc::clone(&painted_index_by_id));
        state.surfaces = Some(CachedSurfaces {
            key: (1, PlaygroundTheme::Light, 1, 0),
            doc_id: "doc-1".into(),
            external: BTreeMap::new(),
            layouts: Rc::from([]),
            order: Rc::from([]),
            painted_items,
            painted_index_by_id,
            slot_sources: Box::new([]),
            frame_item_slots: vec![(0, 0)].into_boxed_slice(),
            group_titles: Rc::from([]),
            group_titles_zoom_bits: 1.0_f32.to_bits(),
            spatial_counts: [1, 0, 0, 0],
            has_groups: false,
            live_painted_items: None,
            live_dirty_slots: Vec::new(),
        });

        // Populate polyline_aabbs via hit_test_world before zoom.
        assert_eq!(
            state
                .authoring
                .hit_test_world(160.0, 50.0, 1.0)
                .map(|i| i.id.as_str()),
            Some("brush-1")
        );
        assert_eq!(
            state
                .authoring
                .hit_test_world(310.0, 80.0, 1.0)
                .map(|i| i.id.as_str()),
            Some("conn-1")
        );

        let items_ptr_before = Rc::as_ptr(&state.surfaces.as_ref().unwrap().painted_items);
        let aabbs_ptr_before = state
            .authoring
            .polyline_aabbs
            .borrow()
            .as_ref()
            .expect("polyline_aabbs must be populated")
            .1
            .as_ptr();

        let zoomed_frame = PaintFrame {
            id: "frame-1".into(),
            title: "Frame 1".into(),
            title_hidden: false,
            index: "a0".into(),
            frame_children: Rc::from([]),
            rect: WorldRect::new(0.0, 0.0, 400.0, 300.0),
            title_inline,
            title_pill_rect: zoomed_pill,
            title_pill_screen_size: (80.0, 22.0),
            title_pill_bg: Hsla::black(),
            title_color: Hsla::white(),
            fill: None,
            locked: false,
        };
        let (updated_items, updated_index) =
            update_cached_frame_pills_for_zoom(&mut state, &[zoomed_frame])
                .expect("zoom fast path must succeed");
        state
            .authoring
            .set_painted_items(updated_items, updated_index);

        // 1. Rc::get_mut succeeded in place with zero clone of SpatialItemInfo.
        assert!(std::ptr::eq(
            Rc::as_ptr(&state.authoring.painted_items),
            items_ptr_before
        ));
        assert!(Rc::ptr_eq(
            &state.authoring.painted_items,
            &state.surfaces.as_ref().unwrap().painted_items
        ));
        assert_eq!(
            state.authoring.painted_items[0].title_pill_rect,
            Some(zoomed_pill)
        );

        // 2. polyline_aabbs buffer is reused directly without rebuilding.
        let aabbs_ptr_after_zoom = state
            .authoring
            .polyline_aabbs
            .borrow()
            .as_ref()
            .expect("polyline_aabbs must stay warm across zoom")
            .1
            .as_ptr();
        assert_eq!(aabbs_ptr_after_zoom, aabbs_ptr_before);

        // 3. Post-zoom hit testing sees the new pill and keeps accurate polyline hits without rebuild.
        assert_eq!(
            state
                .authoring
                .hit_test_world(120.0, -40.0, 0.5)
                .map(|i| i.id.as_str()),
            Some("frame-1")
        );
        assert_eq!(
            state
                .authoring
                .hit_test_world(160.0, 50.0, 0.5)
                .map(|i| i.id.as_str()),
            Some("brush-1")
        );
        assert_eq!(
            state
                .authoring
                .hit_test_world(310.0, 92.5, 0.5)
                .map(|i| i.id.as_str()),
            Some("conn-1")
        );
        assert!(state.authoring.hit_test_world(310.0, 94.0, 0.5).is_none());
        let aabbs_ptr_after_hits = state
            .authoring
            .polyline_aabbs
            .borrow()
            .as_ref()
            .expect("polyline_aabbs must remain intact")
            .1
            .as_ptr();
        assert_eq!(aabbs_ptr_after_hits, aabbs_ptr_before);
    }

    #[test]
    fn resolve_surfaces_handles_empty_self_only_and_dangling_frame_children_with_mindmap_branches()
    {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, MindmapNodeSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("surface-walk-skip", 1).unwrap();
        page.structural_edit(1, |p| {
            p.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)?;
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            p.add_surface_element(
                "surf",
                "mm-root",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,120,40]".into(),
                    seed: 1,
                    filled: true,
                    text: None,
                },
                1,
            )?;
            p.add_surface_element(
                "surf",
                "mm-child",
                "a1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[200,0,100,40]".into(),
                    seed: 2,
                    filled: true,
                    text: None,
                },
                1,
            )?;
            p.add_surface_element(
                "surf",
                "mm-1",
                "a2",
                SurfaceElementSpec::Mindmap {
                    seed: 3,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        (
                            "mm-root".into(),
                            MindmapNodeSpec {
                                index: "a0".into(),
                                parent: None,
                                collapsed: false,
                            },
                        ),
                        (
                            "mm-child".into(),
                            MindmapNodeSpec {
                                index: "a1".into(),
                                parent: Some("mm-root".into()),
                                collapsed: false,
                            },
                        ),
                    ],
                },
                1,
            )?;
            p.add_block(
                "frame-empty",
                BlockSpec::Frame {
                    title: "Empty".into(),
                    xywh: Some("[0,0,200,200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.add_block(
                "frame-self",
                BlockSpec::Frame {
                    title: "Self".into(),
                    xywh: Some("[240,0,200,200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "frame-self",
                "prop:childElementIds",
                y_octo::SessionValue::Map(vec![(
                    "frame-self".into(),
                    y_octo::SessionValue::Any(y_octo::Any::True),
                )]),
                1,
            )?;
            p.add_block(
                "frame-mixed",
                BlockSpec::Frame {
                    title: "Mixed".into(),
                    xywh: Some("[480,0,200,200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                1,
            )?;
            p.set_block_prop(
                "frame-mixed",
                "prop:childElementIds",
                y_octo::SessionValue::Map(vec![
                    (
                        "frame-mixed".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                    (
                        "mm-root".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                    (
                        "frame-empty".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                    (
                        "dangling-id".into(),
                        y_octo::SessionValue::Any(y_octo::Any::True),
                    ),
                ]),
                1,
            )?;
            Ok(())
        })
        .unwrap();
        let snapshot = page.read_page_snapshot().unwrap();

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = EdgelessRenderInput {
                    snapshot: &snapshot,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 800.0,
                    viewport_height: 600.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: crate::FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                let dummy_inline = Rc::new(layout_inline(
                    "F",
                    &InlineStyle::new(FONT_SANS, 14.0, 500.0, Hsla::black()),
                    80.0,
                    22.0,
                    InlineBaseline::Of(&InlineStyle::new(FONT_SANS, 14.0, 500.0, Hsla::black())),
                    InlineAlign::Left,
                    window,
                ));
                let mk_frame = |id: &str, children: &[&str]| PaintFrame {
                    id: id.into(),
                    title: id.into(),
                    title_hidden: false,
                    index: "a0".into(),
                    frame_children: children.iter().map(|s| (*s).to_string()).collect(),
                    rect: WorldRect::new(0.0, 0.0, 200.0, 200.0),
                    title_inline: Rc::clone(&dummy_inline),
                    title_pill_rect: WorldRect::default(),
                    title_pill_screen_size: (28.0, 22.0),
                    title_pill_bg: Hsla::black(),
                    title_color: Hsla::white(),
                    fill: None,
                    locked: false,
                };

                // Case 1 & 2: empty or self-only frame_children skips walk and still records mindmap_branches.
                let mut state_skip = EdgelessCanvasState::default();
                let frames_skip = [
                    mk_frame("frame-empty", &[]),
                    mk_frame("frame-self", &["frame-self"]),
                ];
                let slices_skip = SpatialSceneSlices {
                    frames: &frames_skip,
                    notes: &[],
                    texts: &[],
                    surface_blocks: &[],
                    surface_block_flags: &[],
                    spatial_order: None,
                };
                let resolved_skip = resolve_surfaces_and_items(
                    &mut state_skip,
                    &input,
                    window,
                    &BTreeMap::new(),
                    &slices_skip,
                );
                assert!(
                    state_skip
                        .authoring
                        .mindmap_branches
                        .contains_key("mm-root")
                );
                for item in resolved_skip.painted_items.iter() {
                    if item.kind == SpatialItemKind::Frame {
                        assert!(
                            item.frame_children.is_empty(),
                            "{} must have empty children",
                            item.id
                        );
                    }
                }

                // Case 3: mixed children retains only live non-self IDs (surface elements and blocks).
                let mut state_mixed = EdgelessCanvasState::default();
                let frames_mixed = [
                    mk_frame("frame-empty", &[]),
                    mk_frame("frame-self", &["frame-self"]),
                    mk_frame(
                        "frame-mixed",
                        &["frame-mixed", "mm-root", "frame-empty", "dangling-id"],
                    ),
                ];
                let slices_mixed = SpatialSceneSlices {
                    frames: &frames_mixed,
                    notes: &[],
                    texts: &[],
                    surface_blocks: &[],
                    surface_block_flags: &[],
                    spatial_order: None,
                };
                let resolved_mixed = resolve_surfaces_and_items(
                    &mut state_mixed,
                    &input,
                    window,
                    &BTreeMap::new(),
                    &slices_mixed,
                );
                assert!(
                    state_mixed
                        .authoring
                        .mindmap_branches
                        .contains_key("mm-root")
                );
                let mixed_info = resolved_mixed
                    .painted_items
                    .iter()
                    .find(|item| item.id == "frame-mixed")
                    .unwrap();
                assert_eq!(
                    mixed_info.frame_children,
                    vec!["mm-root".to_string(), "frame-empty".to_string()]
                );

                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    fn build_live_drag_board() -> blocksuite_playground_doc::read::PageSnapshot {
        use blocksuite_playground_doc::{
            schema::{
                BlockSpec, ConnectorEndpointSpec, MindmapNodeSpec, ParagraphType,
                SurfaceElementSpec,
            },
            session::PageDocSession,
        };
        use y_octo::{Any, SessionValue};
        let mut page = PageDocSession::new("live-drag-board", 7).unwrap();
        page.structural_edit(1, |p| {
            p.add_block(
                "page",
                BlockSpec::Page {
                    title: "Board".into(),
                },
                None,
                None,
                1,
            )?;
            for (id, xywh) in [("note-a", "[0,0,320,40]"), ("note-b", "[400,0,320,140]")] {
                p.add_block(
                    id,
                    BlockSpec::Note {
                        xywh: Some(xywh.into()),
                    },
                    Some("page"),
                    None,
                    1,
                )?;
                p.add_block(
                    &format!("{id}-p"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "A long note body that wraps to several lines in the card.".into(),
                    },
                    Some(id),
                    None,
                    1,
                )?;
            }
            p.add_block("surf", BlockSpec::Surface, Some("page"), None, 1)?;
            p.add_block(
                "et-a",
                BlockSpec::EdgelessText {
                    xywh: Some("[0,200,80,20]".into()),
                },
                Some("surf"),
                None,
                1,
            )?;
            p.add_block(
                "et-a-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Canvas text label".into(),
                },
                Some("et-a"),
                None,
                1,
            )?;
            for (id, xywh) in [
                ("frame-p", "[0,600,600,400]"),
                ("frame-c", "[20,640,200,160]"),
            ] {
                p.add_block(
                    id,
                    BlockSpec::Frame {
                        title: format!("Frame {id}"),
                        xywh: Some(xywh.into()),
                        presentation_index: None,
                    },
                    Some("surf"),
                    None,
                    1,
                )?;
            }
            let child = vec![("frame-c".to_string(), SessionValue::Any(Any::True))];
            p.set_block_prop(
                "frame-p",
                "prop:childElementIds",
                SessionValue::Map(child),
                1,
            )?;
            let mut elements = Vec::new();
            for i in 0..4 {
                elements.push((
                    format!("sh-{i}"),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},300,100,60]", i * 160),
                        seed: i + 1,
                        filled: true,
                        text: Some(format!("Shape {i}")),
                    },
                ));
            }
            for (id, src, dst) in [("conn-a", "sh-0", "sh-1"), ("conn-b", "sh-2", "note-a")] {
                elements.push((
                    id.into(),
                    SurfaceElementSpec::Connector {
                        mode: 1,
                        seed: 40,
                        source: ConnectorEndpointSpec::element(src, Some([1.0, 0.5])),
                        target: ConnectorEndpointSpec::element(dst, Some([0.0, 0.5])),
                        text: None,
                        label_xywh: None,
                    },
                ));
            }
            let points = vec![vec![0.0, 0.0], vec![50.0, 20.0], vec![100.0, 0.0]];
            elements.push((
                "br-a".into(),
                SurfaceElementSpec::Brush {
                    seed: 50,
                    points: points.clone(),
                    xywh: "[700,300,100,20]".into(),
                },
            ));
            elements.push((
                "hl-a".into(),
                SurfaceElementSpec::Highlighter {
                    seed: 51,
                    points,
                    xywh: "[700,360,100,20]".into(),
                },
            ));
            elements.push((
                "grp-a".into(),
                SurfaceElementSpec::Group {
                    seed: 60,
                    title: "Group A".into(),
                    children: vec!["sh-2".into(), "sh-3".into()],
                },
            ));
            for (i, id) in ["mm-root", "mm-c1", "mm-c2"].into_iter().enumerate() {
                elements.push((
                    id.into(),
                    SurfaceElementSpec::Shape {
                        shape_type: "rect".into(),
                        xywh: format!("[{},1100,100,40]", i * 160),
                        seed: 70 + i as i32,
                        filled: true,
                        text: Some(id.into()),
                    },
                ));
            }
            let node = |index: &str, parent: Option<&str>| MindmapNodeSpec {
                index: index.into(),
                parent: parent.map(str::to_string),
                collapsed: false,
            };
            elements.push((
                "mm".into(),
                SurfaceElementSpec::Mindmap {
                    seed: 80,
                    style: 1,
                    layout_type: 0,
                    children: vec![
                        ("mm-root".into(), node("a0", None)),
                        ("mm-c1".into(), node("a1", Some("mm-root"))),
                        ("mm-c2".into(), node("a2", Some("mm-root"))),
                    ],
                },
            ));
            for (n, (id, spec)) in elements.into_iter().enumerate() {
                p.add_surface_element("surf", &id, &format!("b{n:03}"), spec, 1)?;
            }
            Ok(())
        })
        .unwrap();
        page.read_page_snapshot().unwrap()
    }

    #[test]
    fn live_drag_patch_matches_cold_build_on_every_frame_and_restores_on_release() {
        use crate::{
            FormFactor,
            edgeless::{DragItemInitial, EdgelessGesture, prepare_edgeless_scene},
        };
        let snapshot = build_live_drag_board();
        let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let (page_titles, images) = (BTreeMap::new(), HashMap::new());
                let input = EdgelessRenderInput {
                    snapshot: &snapshot,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 1280.0,
                    viewport_height: 800.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                let dump = |items: &[SpatialItemInfo]| format!("{items:#?}");
                let mut state = EdgelessCanvasState::new();
                let _ = prepare_edgeless_scene(&mut state, &input, window);
                let clean = dump(&state.authoring.painted_items);
                let cases: [(&str, &[&str]); 8] = [
                    ("shape", &["sh-0"]),
                    ("note_min_height", &["note-a"]),
                    ("edgeless_text", &["et-a"]),
                    ("brush_highlighter", &["br-a", "hl-a"]),
                    ("nested_frame", &["frame-c"]),
                    ("connector_group", &["conn-a", "grp-a", "sh-2", "sh-3"]),
                    ("mindmap_node", &["mm-c1"]),
                    ("multi", &["sh-1", "note-b", "et-a", "frame-p", "br-a"]),
                ];
                for (label, ids) in cases {
                    let initial: Vec<DragItemInitial> = ids
                        .iter()
                        .map(|id| {
                            let item = state.authoring.painted_item(id).unwrap().clone();
                            let shrink = matches!(item.kind, SpatialItemKind::Note);
                            DragItemInitial {
                                id: item.id,
                                kind: item.kind,
                                surface_id: item.surface_id,
                                rect: WorldRect {
                                    h: if shrink { 30.0 } else { item.rect.h },
                                    ..item.rect
                                },
                                rotate_deg: item.rotate_deg,
                                scale: 1.0,
                                flavour: None,
                                connector_source: None,
                                connector_target: None,
                                connector_label_xywh: None,
                            }
                        })
                        .collect();
                    state.authoring.selection = ids.iter().map(|id| id.to_string()).collect();
                    let mut steady_ptr = None;
                    for frame in 1..=6 {
                        state.camera.zoom = if frame >= 4 { 1.5 } else { 1.0 };
                        // Frame 3 drags back to the start, so the slots of frame 2 must restore.
                        let step = if frame == 3 { 0.0 } else { frame as f32 };
                        let world = (step * 37.0, step * 11.0);
                        state.authoring.gesture = Some(EdgelessGesture::DragSelection {
                            start_world: (0.0, 0.0),
                            current_world: world,
                            initial: initial.clone(),
                            shift: false,
                            alt_clone: false,
                            pending_dblclick: None,
                        });
                        let _ = prepare_edgeless_scene(&mut state, &input, window);
                        let cached = state.surfaces.as_ref().unwrap();
                        assert!(cached.live_painted_items.is_some(), "{label} frame {frame}");
                        let live = &state.authoring.painted_items;
                        let ptr = Rc::as_ptr(live);
                        assert_eq!(*steady_ptr.get_or_insert(ptr), ptr, "{label} frame {frame}");
                        let mut cold = EdgelessCanvasState::new();
                        cold.camera = state.camera;
                        cold.authoring.selection = state.authoring.selection.clone();
                        cold.authoring.gesture = state.authoring.gesture.clone();
                        let _ = prepare_edgeless_scene(&mut cold, &input, window);
                        let expected = dump(&cold.authoring.painted_items);
                        assert_eq!(dump(live), expected, "{label} frame {frame}");
                        for id in ids {
                            let item = state.authoring.painted_item(id).unwrap();
                            let stroke = matches!(
                                item.kind,
                                SpatialItemKind::Brush | SpatialItemKind::Highlighter
                            );
                            if stroke && let Some(&(x, y)) = item.polyline.get(1) {
                                let hit = state.authoring.hit_test_world(x, y, 1.0);
                                let hit = hit.map(|i| i.id.as_str());
                                assert_eq!(hit, Some(*id), "{label} frame {frame}: polyline hit");
                            }
                        }
                    }
                    state.authoring.gesture = None;
                    state.camera.zoom = 1.0;
                    let _ = prepare_edgeless_scene(&mut state, &input, window);
                    assert_eq!(
                        dump(&state.authoring.painted_items),
                        clean,
                        "{label} release"
                    );
                    let cached = state.surfaces.as_ref().unwrap();
                    assert!(
                        cached.live_painted_items.is_none() && cached.live_dirty_slots.is_empty()
                    );
                }
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    #[test]
    fn zero_frame_group_zoom_then_surface_geom_patch_keeps_single_source_painted_items() {
        use crate::FormFactor;
        use crate::edgeless::{PendingSurfaceGeomPatch, prepare_edgeless_scene};
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };
        use y_octo::{Any, SessionValue};

        let mut session = PageDocSession::new("doc-zfg", 71).unwrap();
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Zero Frame Group".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[40,80,120,80]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Grouped".into()),
                },
                3,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "g0",
                "a1",
                SurfaceElementSpec::Group {
                    seed: 2,
                    title: "Group zero".into(),
                    children: vec!["s1".into()],
                },
                4,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s2",
                "a2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[300,80,100,80]".into(),
                    seed: 3,
                    filled: true,
                    text: Some("Free".into()),
                },
                5,
            )
            .unwrap();
        let snap1 = session.read_page_snapshot().unwrap();
        let rect_old = WorldRect::new(300.0, 80.0, 100.0, 80.0);
        let rect_new = WorldRect::new(560.0, 220.0, 100.0, 80.0);
        session
            .set_surface_element_field(
                "surf",
                "s2",
                "xywh",
                SessionValue::Any(Any::String("[560,220,100,80]".into())),
                6,
            )
            .unwrap();
        let snap2 = session.read_page_snapshot().unwrap();

        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let make_input = |snapshot, doc_rev| EdgelessRenderInput {
                    snapshot,
                    doc_rev,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };

                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
                drop(prepare_edgeless_scene(
                    &mut state,
                    &make_input(&snap1, 1),
                    window,
                ));
                state.camera.zoom = 0.5;
                drop(prepare_edgeless_scene(
                    &mut state,
                    &make_input(&snap1, 1),
                    window,
                ));
                state.pending_surface_geom_patch = Some(PendingSurfaceGeomPatch {
                    surface_id: "surf".into(),
                    from_doc_rev: 1,
                    to_doc_rev: 2,
                    element_ids: vec!["s2".into()].into(),
                });
                for step in ["commit", "next"] {
                    drop(prepare_edgeless_scene(
                        &mut state,
                        &make_input(&snap2, 2),
                        window,
                    ));
                    assert_eq!(
                        state.authoring.painted_item("s2").unwrap().rect,
                        rect_new,
                        "{step}: s2 rect must reflect patched position"
                    );
                    assert_ne!(
                        state
                            .authoring
                            .hit_test_world(rect_old.center().0, rect_old.center().1, 0.5)
                            .map(|i| i.id.as_str()),
                        Some("s2"),
                        "{step}: old center must not hit s2"
                    );
                    assert_eq!(
                        state
                            .authoring
                            .hit_test_world(rect_new.center().0, rect_new.center().1, 0.5)
                            .map(|i| i.id.as_str()),
                        Some("s2"),
                        "{step}: new center must hit s2"
                    );
                    assert!(
                        Rc::ptr_eq(
                            &state.authoring.painted_items,
                            &state.surfaces.as_ref().unwrap().painted_items,
                        ),
                        "{step}: authoring and cached surfaces must share one Rc"
                    );
                }

                let mut cold = EdgelessCanvasState::new();
                cold.camera.zoom = 0.5;
                drop(prepare_edgeless_scene(
                    &mut cold,
                    &make_input(&snap2, 2),
                    window,
                ));
                assert_eq!(
                    state.authoring.painted_item("s2").unwrap().rect,
                    cold.authoring.painted_item("s2").unwrap().rect
                );
                assert_eq!(
                    state.authoring.painted_item("g0").unwrap().title_pill_rect,
                    cold.authoring.painted_item("g0").unwrap().title_pill_rect
                );
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    #[test]
    fn live_override_across_doc_rev_uses_same_frame_group_titles() {
        use crate::FormFactor;
        use crate::edgeless::{DragItemInitial, EdgelessGesture, prepare_edgeless_scene};
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };
        use y_octo::{Any, SessionValue};

        let mut session = PageDocSession::new("doc-live-rev", 72).unwrap();
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Live Doc Rev".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s1",
                "a1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[80,100,160,80]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Member".into()),
                },
                3,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "g0",
                "a2",
                SurfaceElementSpec::Group {
                    seed: 2,
                    title: "Alpha".into(),
                    children: vec!["s1".into()],
                },
                4,
            )
            .unwrap();
        let snap1 = session.read_page_snapshot().unwrap();

        // Advance doc_rev=2: insert an earlier shape shifting g0's slot and rename g0.
        session
            .add_surface_element(
                "surf",
                "s0",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[400,100,80,60]".into(),
                    seed: 3,
                    filled: true,
                    text: None,
                },
                5,
            )
            .unwrap();
        session
            .set_surface_element_field(
                "surf",
                "g0",
                "title",
                SessionValue::Any(Any::String("Renamed Long Group Title".into())),
                6,
            )
            .unwrap();
        let snap2 = session.read_page_snapshot().unwrap();

        // Advance doc_rev=3: lock g0 while live override is still active.
        session
            .set_surface_element_field(
                "surf",
                "g0",
                "lockedBySelf",
                SessionValue::Any(Any::True),
                7,
            )
            .unwrap();
        let snap3 = session.read_page_snapshot().unwrap();

        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let make_input = |snapshot, doc_rev| EdgelessRenderInput {
                    snapshot,
                    doc_rev,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };

                let mut state = EdgelessCanvasState::new();
                state.camera.zoom = 1.0;
                drop(prepare_edgeless_scene(
                    &mut state,
                    &make_input(&snap1, 1),
                    window,
                ));
                let s1_item = state.authoring.painted_item("s1").unwrap().clone();
                state.authoring.selection.insert("g0".into());
                state.authoring.gesture = Some(EdgelessGesture::DragSelection {
                    start_world: (0.0, 0.0),
                    current_world: (24.0, 12.0),
                    initial: vec![DragItemInitial {
                        id: s1_item.id,
                        kind: s1_item.kind,
                        surface_id: s1_item.surface_id,
                        rect: s1_item.rect,
                        rotate_deg: s1_item.rotate_deg,
                        scale: 1.0,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    }],
                    shift: false,
                    alt_clone: false,
                    pending_dblclick: None,
                });

                for (rev, snap, expected_title, expected_locked) in [
                    (2, &snap2, "Renamed Long Group Title", false),
                    (3, &snap3, "Renamed Long Group Title", true),
                ] {
                    let scene = prepare_edgeless_scene(&mut state, &make_input(snap, rev), window);
                    let meta = scene
                        .group_titles
                        .iter()
                        .find(|m| m.id == "g0")
                        .expect("same-frame group title meta");
                    assert_eq!(meta.title, expected_title, "rev={rev}");
                    assert_eq!(meta.locked, expected_locked, "rev={rev}");

                    let mut cold = EdgelessCanvasState::new();
                    cold.camera = state.camera;
                    cold.authoring.selection = state.authoring.selection.clone();
                    cold.authoring.gesture = state.authoring.gesture.clone();
                    let cold_scene =
                        prepare_edgeless_scene(&mut cold, &make_input(snap, rev), window);
                    assert_eq!(
                        state.authoring.painted_item("g0").unwrap().title_pill_rect,
                        cold.authoring.painted_item("g0").unwrap().title_pill_rect,
                        "rev={rev}: live drag title_pill_rect must match cold build"
                    );
                    assert_eq!(
                        meta.title,
                        cold_scene
                            .group_titles
                            .iter()
                            .find(|m| m.id == "g0")
                            .unwrap()
                            .title,
                        "rev={rev}"
                    );
                }
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    #[test]
    fn first_frame_fit_to_bounds_with_frame_and_group_refreshes_frame_title_pill_on_next_frame() {
        use crate::FormFactor;
        use crate::edgeless::{build_edgeless_layer_prepared, prepare_edgeless_scene};
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut session = PageDocSession::new("doc-fit-fg", 73).unwrap();
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Fit Frame Group".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        session
            .add_block(
                "fr1",
                BlockSpec::Frame {
                    title: "Architecture".into(),
                    xywh: Some("[0,0,1800,1200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                3,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[100,120,160,90]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Item".into()),
                },
                4,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "g0",
                "a1",
                SurfaceElementSpec::Group {
                    seed: 2,
                    title: "Group A".into(),
                    children: vec!["s1".into()],
                },
                5,
            )
            .unwrap();
        let snap = session.read_page_snapshot().unwrap();

        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = EdgelessRenderInput {
                    snapshot: &snap,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };

                let mut state = EdgelessCanvasState::new();
                assert!(!state.camera_initialized);
                let prepared = prepare_edgeless_scene(&mut state, &input, window);
                let _ = build_edgeless_layer_prepared(
                    &mut state,
                    prepared,
                    &input,
                    window,
                    Vec::new(),
                    false,
                    std::iter::empty(),
                );
                assert!(state.camera_initialized);
                let fitted_zoom = state.camera.zoom;
                assert!(
                    (fitted_zoom - 1.0).abs() > 0.05,
                    "fit_to_bounds must change zoom away from 1.0 (got {fitted_zoom})"
                );

                // Frame 2: prepare_edgeless_scene must rebuild cached.frames at fitted_zoom.
                let scene = prepare_edgeless_scene(&mut state, &input, window);
                let frame_pill = state
                    .authoring
                    .painted_item("fr1")
                    .expect("fr1 painted item")
                    .title_pill_rect
                    .expect("fr1 title_pill_rect");

                let mut cold = EdgelessCanvasState::new();
                cold.camera = state.camera;
                cold.camera_initialized = true;
                let cold_scene = prepare_edgeless_scene(&mut cold, &input, window);
                let cold_pill = cold
                    .authoring
                    .painted_item("fr1")
                    .expect("cold fr1 painted item")
                    .title_pill_rect
                    .expect("cold fr1 title_pill_rect");

                assert_eq!(
                    frame_pill, cold_pill,
                    "Frame title_pill_rect after Frame 1 fit_to_bounds must match cold build at fitted zoom"
                );
                assert_eq!(
                    scene.frames[0].title_pill_rect, cold_scene.frames[0].title_pill_rect,
                    "PreparedEdgelessScene frame title_pill_rect must match cold build"
                );
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    #[test]
    fn first_frame_fit_then_restore_1x_refreshes_group_pill_without_frame_rebuild() {
        use crate::FormFactor;
        use crate::edgeless::{build_edgeless_layer_prepared, prepare_edgeless_scene};
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut session = PageDocSession::new("doc-fit-restore-1x", 79).unwrap();
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Fit Restore 1x".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        session
            .add_block(
                "fr1",
                BlockSpec::Frame {
                    title: "Architecture".into(),
                    xywh: Some("[0,0,1800,1200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                3,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[100,120,160,90]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Item".into()),
                },
                4,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "g0",
                "a1",
                SurfaceElementSpec::Group {
                    seed: 2,
                    title: "Group A".into(),
                    children: vec!["s1".into()],
                },
                5,
            )
            .unwrap();
        let snap = session.read_page_snapshot().unwrap();

        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = EdgelessRenderInput {
                    snapshot: &snap,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };

                let mut state = EdgelessCanvasState::new();
                let prepared = prepare_edgeless_scene(&mut state, &input, window);
                assert!(!prepared.frames.is_empty());
                let frames_ptr_before = prepared.frames.as_ptr();
                let _ = build_edgeless_layer_prepared(
                    &mut state,
                    prepared,
                    &input,
                    window,
                    Vec::new(),
                    false,
                    std::iter::empty(),
                );
                let fitted_zoom = state.camera.zoom;
                assert!(
                    (fitted_zoom - 1.0).abs() > 0.05,
                    "fit_to_bounds must move zoom away from 1.0 (got {fitted_zoom})"
                );
                assert_eq!(
                    state.surfaces.as_ref().unwrap().group_titles_zoom_bits,
                    fitted_zoom.to_bits()
                );

                // Immediately restore camera to 1.0x before the next prepare_edgeless_scene.
                state.camera.zoom = 1.0;
                let scene = prepare_edgeless_scene(&mut state, &input, window);
                assert_eq!(
                    scene.frames.as_ptr(),
                    frames_ptr_before,
                    "frames cache must not be redundantly rebuilt when zoom returns to 1.0x"
                );
                assert_eq!(
                    state.surfaces.as_ref().unwrap().group_titles_zoom_bits,
                    1.0_f32.to_bits(),
                    "group_titles_zoom_bits must refresh to 1.0x"
                );
                let group_pill = state
                    .authoring
                    .painted_item("g0")
                    .expect("g0 painted item")
                    .title_pill_rect
                    .expect("g0 title_pill_rect");

                let mut cold = EdgelessCanvasState::new();
                cold.camera = state.camera;
                cold.camera_initialized = true;
                let _ = prepare_edgeless_scene(&mut cold, &input, window);
                let cold_group_pill = cold
                    .authoring
                    .painted_item("g0")
                    .expect("cold g0 painted item")
                    .title_pill_rect
                    .expect("cold g0 title_pill_rect");

                assert_eq!(
                    group_pill, cold_group_pill,
                    "g0 title_pill_rect after fit -> 1.0x restore must match cold 1.0x build"
                );
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    #[test]
    fn first_frame_fit_live_drag_then_restore_1x_and_redrag_refreshes_group_pill() {
        use crate::FormFactor;
        use crate::edgeless::{
            DragItemInitial, EdgelessGesture, build_edgeless_layer_prepared, prepare_edgeless_scene,
        };
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };

        let mut session = PageDocSession::new("doc-fit-live-redrag-1x", 80).unwrap();
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Fit Live Redrag 1x".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        session
            .add_block(
                "fr1",
                BlockSpec::Frame {
                    title: "Architecture".into(),
                    xywh: Some("[0,0,1800,1200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                3,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[100,120,160,90]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Grouped".into()),
                },
                4,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "g0",
                "a1",
                SurfaceElementSpec::Group {
                    seed: 2,
                    title: "Group A".into(),
                    children: vec!["s1".into()],
                },
                5,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s2",
                "a2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[400,200,120,80]".into(),
                    seed: 3,
                    filled: true,
                    text: Some("Free".into()),
                },
                6,
            )
            .unwrap();
        let snap = session.read_page_snapshot().unwrap();

        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = EdgelessRenderInput {
                    snapshot: &snap,
                    doc_rev: 1,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };

                let mut state = EdgelessCanvasState::new();
                let prepared = prepare_edgeless_scene(&mut state, &input, window);
                let _ = build_edgeless_layer_prepared(
                    &mut state,
                    prepared,
                    &input,
                    window,
                    Vec::new(),
                    false,
                    std::iter::empty(),
                );
                let fitted_zoom = state.camera.zoom;
                assert!(
                    (fitted_zoom - 1.0).abs() > 0.05,
                    "fit_to_bounds must move zoom away from 1.0 (got {fitted_zoom})"
                );
                let fit_group_pill = state
                    .authoring
                    .painted_item("g0")
                    .expect("g0 painted item at fit")
                    .title_pill_rect
                    .expect("g0 title_pill_rect at fit");

                let make_drag = |s2_item: SpatialItemInfo, dx: f32, dy: f32| {
                    EdgelessGesture::DragSelection {
                        start_world: (0.0, 0.0),
                        current_world: (dx, dy),
                        initial: vec![DragItemInitial {
                            id: s2_item.id,
                            kind: s2_item.kind,
                            surface_id: s2_item.surface_id,
                            rect: s2_item.rect,
                            rotate_deg: s2_item.rotate_deg,
                            scale: 1.0,
                            flavour: None,
                            connector_source: None,
                            connector_target: None,
                            connector_label_xywh: None,
                        }],
                        shift: false,
                        alt_clone: false,
                        pending_dblclick: None,
                    }
                };

                // Frame 2: live drag independent shape s2 at fitted_zoom.
                let s2_item = state.authoring.painted_item("s2").unwrap().clone();
                state.authoring.gesture = Some(make_drag(s2_item.clone(), 16.0, 8.0));
                let _ = prepare_edgeless_scene(&mut state, &input, window);

                // Frame 3: cancel drag and restore 1.0x idle prepare.
                state.authoring.gesture = None;
                state.camera.zoom = 1.0;
                let _ = prepare_edgeless_scene(&mut state, &input, window);

                // Frame 4: live drag s2 again at 1.0x; g0 pill must stay at 1.0x, not stale fit.
                state.authoring.gesture = Some(make_drag(s2_item, 24.0, 12.0));
                let _ = prepare_edgeless_scene(&mut state, &input, window);

                let redrag_group_pill = state
                    .authoring
                    .painted_item("g0")
                    .expect("g0 painted item on 1.0x redrag")
                    .title_pill_rect
                    .expect("g0 title_pill_rect on 1.0x redrag");

                let mut cold = EdgelessCanvasState::new();
                cold.camera = state.camera;
                cold.camera_initialized = true;
                let _ = prepare_edgeless_scene(&mut cold, &input, window);
                let cold_group_pill = cold
                    .authoring
                    .painted_item("g0")
                    .expect("cold g0 painted item")
                    .title_pill_rect
                    .expect("cold g0 title_pill_rect");

                assert_ne!(
                    cold_group_pill, fit_group_pill,
                    "fit zoom and 1.0x must yield distinct g0 title_pill_rect"
                );
                assert_eq!(
                    redrag_group_pill, cold_group_pill,
                    "g0 title_pill_rect on 1.0x redrag after fit live drag must match cold 1.0x build"
                );
                cx.new(|_| ui::Empty)
            })
            .unwrap();
        });
    }

    #[test]
    fn first_frame_fit_then_restore_1x_with_surface_geom_patch_refreshes_group_pill() {
        use crate::FormFactor;
        use crate::edgeless::{
            PendingSurfaceGeomPatch, build_edgeless_layer_prepared, prepare_edgeless_scene,
        };
        use blocksuite_playground_doc::{
            schema::{BlockSpec, SurfaceElementSpec},
            session::PageDocSession,
        };
        use y_octo::{Any, SessionValue};

        let mut session = PageDocSession::new("doc-fit-patch-restore-1x", 81).unwrap();
        session
            .add_block(
                "root",
                BlockSpec::Page {
                    title: "Fit Patch Restore 1x".into(),
                },
                None,
                None,
                1,
            )
            .unwrap();
        session
            .add_block("surf", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        session
            .add_block(
                "fr1",
                BlockSpec::Frame {
                    title: "Architecture".into(),
                    xywh: Some("[0,0,1800,1200]".into()),
                    presentation_index: None,
                },
                Some("surf"),
                None,
                3,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[100,120,160,90]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Grouped".into()),
                },
                4,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "g0",
                "a1",
                SurfaceElementSpec::Group {
                    seed: 2,
                    title: "Group A".into(),
                    children: vec!["s1".into()],
                },
                5,
            )
            .unwrap();
        session
            .add_surface_element(
                "surf",
                "s2",
                "a2",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[400,200,120,80]".into(),
                    seed: 3,
                    filled: true,
                    text: Some("Free".into()),
                },
                6,
            )
            .unwrap();
        let snap1 = session.read_page_snapshot().unwrap();
        let rect_new = WorldRect::new(560.0, 260.0, 120.0, 80.0);
        session
            .set_surface_element_field(
                "surf",
                "s2",
                "xywh",
                SessionValue::Any(Any::String("[560,260,120,80]".into())),
                7,
            )
            .unwrap();
        let snap2 = session.read_page_snapshot().unwrap();

        use blocksuite_playground_doc::read::PageSnapshot;
        use ui::IntoElement;

        struct FitPatchView {
            snap: PageSnapshot,
            doc_rev: u64,
            state: EdgelessCanvasState,
        }

        impl ui::Render for FitPatchView {
            fn render(
                &mut self,
                window: &mut Window,
                _: &mut ui::Context<Self>,
            ) -> impl IntoElement {
                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input = EdgelessRenderInput {
                    snapshot: &self.snap,
                    doc_rev: self.doc_rev,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                let prepared = prepare_edgeless_scene(&mut self.state, &input, window);
                build_edgeless_layer_prepared(
                    &mut self.state,
                    prepared,
                    &input,
                    window,
                    Vec::new(),
                    false,
                    std::iter::empty(),
                )
            }
        }

        let platform = HeadlessPlatform::new(640, 480, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
            crate::register_bundled_fonts(cx).unwrap();
        });
        let win = app.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|_| FitPatchView {
                    snap: snap1,
                    doc_rev: 1,
                    state: EdgelessCanvasState::new(),
                })
            })
            .unwrap()
        });

        // Frame 1: real render pass runs fit_to_bounds and releases Frame 1's element arena.
        platform.windows()[0].request_frame();

        let fit_group_pill = app.update(|cx| {
            win.update(cx, |view, _, cx| {
                let fitted_zoom = view.state.camera.zoom;
                assert!(
                    (fitted_zoom - 1.0).abs() > 0.05,
                    "fit_to_bounds must move zoom away from 1.0 (got {fitted_zoom})"
                );
                let pill = view
                    .state
                    .authoring
                    .painted_item("g0")
                    .expect("g0 painted item at fit")
                    .title_pill_rect
                    .expect("g0 title_pill_rect at fit");

                // Restore 1.0x while committing an independent shape geom patch (doc_rev 1 -> 2).
                view.snap = snap2.clone();
                view.doc_rev = 2;
                view.state.camera.zoom = 1.0;
                view.state.pending_surface_geom_patch = Some(PendingSurfaceGeomPatch {
                    surface_id: "surf".into(),
                    from_doc_rev: 1,
                    to_doc_rev: 2,
                    element_ids: vec!["s2".into()].into(),
                });
                cx.notify();
                pill
            })
            .unwrap()
        });

        // Frame 2: real render pass enters prepare_edgeless_scene with exclusive Rc counts.
        platform.windows()[0].request_frame();

        app.update(|cx| {
            win.update(cx, |view, window, _| {
                assert_eq!(
                    view.state.authoring.painted_item("s2").unwrap().rect,
                    rect_new,
                    "s2 rect must reflect committed geometry update"
                );
                assert_eq!(
                    view.state.surfaces.as_ref().unwrap().group_titles_zoom_bits,
                    1.0_f32.to_bits(),
                    "group_titles_zoom_bits must refresh to 1.0x"
                );
                let group_pill = view
                    .state
                    .authoring
                    .painted_item("g0")
                    .expect("g0 painted item after patch")
                    .title_pill_rect
                    .expect("g0 title_pill_rect after patch");

                let palette = PlaygroundTheme::Light.palette();
                let page_titles = BTreeMap::new();
                let images = HashMap::new();
                let input2 = EdgelessRenderInput {
                    snapshot: &snap2,
                    doc_rev: 2,
                    env_rev: 1,
                    preview_rev: 0,
                    preedit_nonce: 0,
                    theme: PlaygroundTheme::Light,
                    palette: &palette,
                    page_titles: &page_titles,
                    images: &images,
                    pdf_previews: None,
                    audio_paints: None,
                    doc_directory: None,
                    viewport_width: 640.0,
                    viewport_height: 480.0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                    editing_selection: None,
                    local_collapsed: None,
                    default_code_line_numbers: None,
                };
                let mut cold = EdgelessCanvasState::new();
                cold.camera = view.state.camera;
                cold.camera_initialized = true;
                let _ = prepare_edgeless_scene(&mut cold, &input2, window);
                let cold_group_pill = cold
                    .authoring
                    .painted_item("g0")
                    .expect("cold g0 painted item")
                    .title_pill_rect
                    .expect("cold g0 title_pill_rect");

                assert_ne!(
                    cold_group_pill, fit_group_pill,
                    "fit zoom and 1.0x must yield distinct g0 title_pill_rect"
                );
                assert_eq!(
                    group_pill, cold_group_pill,
                    "g0 title_pill_rect after fit -> 1.0x + pending_surface_geom_patch must match cold 1.0x build"
                );
            })
            .unwrap();
        });
    }
}
