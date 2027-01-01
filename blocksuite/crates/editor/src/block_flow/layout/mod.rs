mod fingerprint;
mod flow;
mod insert_splice;
mod kind_splice;
mod preedit_splice;
mod reorder_splice;
mod reparent_splice;
mod reuse;
mod splice;
mod surface_ref_cache;
mod title;
mod transcription;

pub(super) use surface_ref_cache::{
    ResolvedSurfaceCache, SurfaceRefBoundsEntry, SurfaceRefOwnerEntry, SurfaceRefPassCache,
    SurfaceRefPassScope, collect_spatial_in_frame,
};

use std::{
    collections::{BTreeSet, HashMap},
    ops::ControlFlow,
    rc::Rc,
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, TextAlign as BlockAlign};
use ui::{Hsla, SharedString, Window, collections::FxHashMap};

use crate::theme::Palette;

use super::rich_blocks::FlowEnvironment;
use super::*;
use super::{
    collapse::{is_folded, page_flow_sections},
    surface_ref::for_each_surface_ref_preview_block,
};

/// World-space page layout with per-block reuse across passes.
#[derive(Default)]
pub struct BlockFlow {
    pub(super) bodies: FxHashMap<SharedString, (u64, Rc<BlockBody>)>,
    bodies_scratch: FxHashMap<SharedString, (u64, Rc<BlockBody>)>,
    database_hits: HashMap<String, Vec<crate::database::DatabaseHitTarget>>,
    database_accessibility: HashMap<String, crate::database::DatabaseAccessibility>,
    database_authoring_hits: HashMap<String, Vec<crate::database::DatabaseAuthoringHit>>,
    database_popover_anchors: HashMap<String, crate::database::DatabasePopoverAnchor>,
    database_active_cells: HashMap<String, crate::database::DatabaseActiveCellLayout>,
    database_overflow_tabs: HashMap<String, Vec<usize>>,
    database_view_tabs_max_scroll: HashMap<String, (f32, f32)>,
    pub database_state: crate::database::DatabaseFlowState,
    /// `affine:code` block ids currently toggled into visual preview mode (zero CRDT writeback).
    pub code_preview_blocks: BTreeSet<String>,
    /// Non-heading `Paragraph`/`Quote` block ids collapsed only in local view state (zero CRDT writeback).
    pub local_collapsed: BTreeSet<String>,
    /// Collapsed `List`/heading block ids shown open only in local view state (zero CRDT writeback).
    pub local_expanded: BTreeSet<String>,
    /// Currently focused editable `affine:table` block id, if any (`None` when unfocused/readonly).
    pub focused_table_block: Option<String>,
    /// Transient four-state interaction map for external embed cards (`showOverlay` shield).
    pub embed_states: HashMap<String, EmbedCardState>,
    /// True whenever a modal/popover/drawer/panel is open above the page (`embed.no_overlay_punchthrough`).
    pub embeds_shielded: bool,
    /// Optional container-level default text color override (used by `affine:edgeless-text`).
    pub text_color_override: Option<Hsla>,
    /// Optional container-level typography and alignment override (used by `affine:edgeless-text`).
    pub container_text_style: ContainerTextStyle,
    /// Transient `(block_id, width, height)` preview during an interactive Page `affine:image` resize drag.
    pub image_resize_preview: Option<(String, f32, f32)>,
    /// Transient in-place caption editing state so only the active captioned block re-lays out.
    pub caption_draft: Option<CaptionDraft>,
    /// Host memo of [`snapshot_has_math`] keyed by `(page id, document revision)`.
    pub has_math_cache: Option<(Option<String>, u64, bool)>,
    surface_ref_index: reuse::SurfaceRefReverseIndex,
    mention_blocks: BTreeSet<String>,
    pub(super) has_embedded_doc: bool,
}

pub(super) struct FlowPass<'a> {
    pub(super) dirty: Option<&'a BTreeSet<String>>,
    pub(super) input: &'a FlowInput<'a>,
    pub(super) palette: Palette,
    pub(super) window: &'a Window,
    pub(super) resolved_fonts: super::table_block::PassFonts,
    pub(super) direction: ui::Direction,
    // Incremental passes update this map in place. Full passes move live entries into next.
    pub(super) previous: FxHashMap<SharedString, (u64, Rc<BlockBody>)>,
    pub(super) mention_blocks: BTreeSet<String>,
    pub(super) has_embedded_doc: bool,
    pub(super) has_callout: bool,
    /// IDs of the placed blocks that this pass found folded.
    pub(super) folded_ids: BTreeSet<String>,
    pub(super) next: FxHashMap<SharedString, (u64, Rc<BlockBody>)>,
    pub(super) database_state: &'a crate::database::DatabaseFlowState,
    pub(super) database_hits: HashMap<String, Vec<crate::database::DatabaseHitTarget>>,
    pub(super) database_accessibility: HashMap<String, crate::database::DatabaseAccessibility>,
    pub(super) database_authoring_hits: HashMap<String, Vec<crate::database::DatabaseAuthoringHit>>,
    pub(super) database_popover_anchors: HashMap<String, crate::database::DatabasePopoverAnchor>,
    pub(super) database_active_cells: HashMap<String, crate::database::DatabaseActiveCellLayout>,
    pub(super) database_overflow_tabs: HashMap<String, Vec<usize>>,
    pub(super) database_view_tabs_max_scroll: HashMap<String, (f32, f32)>,
    pub(super) code_preview_blocks: &'a BTreeSet<String>,
    pub(super) local_collapsed: &'a BTreeSet<String>,
    pub(super) local_expanded: &'a BTreeSet<String>,
    pub(super) focused_table_block: Option<&'a str>,
    pub(super) embed_states: &'a HashMap<String, EmbedCardState>,
    pub(super) embeds_shielded: bool,
    pub(super) text_color_override: Option<Hsla>,
    pub(super) container_text_style: &'a ContainerTextStyle,
    pub(super) image_resize_preview: Option<(&'a str, f32, f32)>,
    pub(super) caption_draft: Option<&'a CaptionDraft>,
    pub(super) blocks: Vec<FlowBlock>,
    pub(super) stats: FlowStats,
    pub(super) y: f32,
    /// Bottom margin of the previous sibling, `None` at the start of a flow root.
    pub(super) pending_margin: Option<f32>,
    /// Whether each value that this pass adds to `y` is an exact whole number.
    pub(super) exact_int_y: bool,
    pub(super) embed_depth: usize,
    pub(super) visited_embeds: BTreeSet<String>,
    pub(super) text_preedit: Option<&'a TextPreedit>,
}

impl BlockFlow {
    pub fn new() -> Self {
        Self::default()
    }

    /// The accessibility geometry of the cached database body.
    pub fn database_accessibility(
        &self,
        block_id: &str,
    ) -> Option<&crate::database::DatabaseAccessibility> {
        self.database_accessibility.get(block_id)
    }

    /// Clickable regions recorded for `block_id` during the latest layout pass.
    pub fn database_hits(&self, block_id: &str) -> &[crate::database::DatabaseHitTarget] {
        self.database_hits.get(block_id).map_or(&[], Vec::as_slice)
    }

    /// Desktop authoring hit targets recorded for `block_id` during the latest layout pass.
    pub fn database_authoring_hits(
        &self,
        block_id: &str,
    ) -> &[crate::database::DatabaseAuthoringHit] {
        self.database_authoring_hits
            .get(block_id)
            .map_or(&[], Vec::as_slice)
    }

    /// Block-local popover trigger anchor recorded for `block_id` during the latest layout pass.
    pub fn database_popover_anchor(
        &self,
        block_id: &str,
    ) -> Option<crate::database::DatabasePopoverAnchor> {
        self.database_popover_anchors.get(block_id).cloned()
    }

    /// Block-local `(rect, scrolls_x)` of the active inline-edited cell for `block_id`.
    pub fn database_active_cell_rect(&self, block_id: &str) -> Option<(FlowRect, bool)> {
        self.database_active_cells
            .get(block_id)
            .map(|c| (c.rect, c.scrolls_x))
    }

    /// Block-local `(rect, scrolls_x)` of `block_id`'s active cell for `(row_id, column_id)`.
    pub fn database_active_cell_rect_for(
        &self,
        block_id: &str,
        row_id: &str,
        column_id: &str,
    ) -> Option<(FlowRect, bool)> {
        let cell = self.database_active_cells.get(block_id)?;
        let (r, c) = cell.cell.as_ref()?;
        (r == row_id && c == column_id).then_some((cell.rect, cell.scrolls_x))
    }

    /// Laid-out rich-text geometry (`TableCellHit`) of the active `LiveRichCell` for `block_id`.
    pub fn database_active_cell_rich(&self, block_id: &str) -> Option<&super::body::TableCellHit> {
        self.database_active_cells
            .get(block_id)
            .and_then(|c| c.rich_hit.as_ref())
    }

    /// Overflow view indices computed for `block_id`'s desktop `"N More"` view menu.
    pub fn database_overflow_tabs(&self, block_id: &str) -> &[usize] {
        self.database_overflow_tabs
            .get(block_id)
            .map_or(&[], Vec::as_slice)
    }

    /// Measured `(scroll_px, max_scroll_px)` of `block_id`'s touch view-tab strip.
    pub fn database_view_tabs_metrics(&self, block_id: &str) -> (f32, f32) {
        self.database_view_tabs_max_scroll
            .get(block_id)
            .copied()
            .unwrap_or((0.0, 0.0))
    }

    /// Measured horizontal overflow (logical px, `0.0` if none) of `block_id`'s touch view-tab strip.
    pub fn database_view_tabs_max_scroll(&self, block_id: &str) -> f32 {
        self.database_view_tabs_metrics(block_id).1
    }

    /// Lay the snapshot out in world space, reusing unchanged block bodies.
    pub fn layout(&mut self, input: &FlowInput<'_>, window: &Window) -> FlowLayout {
        self.layout_changed(input, window, None)
    }

    /// Run `run` over a pass that reads and refreshes the cached bodies and database hit maps.
    pub(super) fn with_pass<R>(
        &mut self,
        input: &FlowInput<'_>,
        window: &Window,
        dirty: Option<&BTreeSet<String>>,
        embed: (usize, BTreeSet<String>),
        text_preedit: Option<&TextPreedit>,
        run: impl FnOnce(&mut FlowPass<'_>, u64) -> R,
    ) -> R {
        let (embed_depth, visited_embeds) = embed;
        let previous = std::mem::take(&mut self.bodies);
        let expected_blocks = previous.len();
        let mut pass = FlowPass {
            resolved_fonts: Default::default(),
            dirty,
            input,
            palette: input.theme.palette(),
            window,
            direction: input.direction,
            previous,
            next: if dirty.is_none() {
                let mut scratch = std::mem::take(&mut self.bodies_scratch);
                scratch.reserve(expected_blocks);
                scratch
            } else {
                FxHashMap::default()
            },
            database_state: &self.database_state,
            database_hits: std::mem::take(&mut self.database_hits),
            database_accessibility: std::mem::take(&mut self.database_accessibility),
            database_authoring_hits: std::mem::take(&mut self.database_authoring_hits),
            database_popover_anchors: std::mem::take(&mut self.database_popover_anchors),
            database_active_cells: std::mem::take(&mut self.database_active_cells),
            mention_blocks: std::mem::take(&mut self.mention_blocks),
            has_embedded_doc: false,
            has_callout: false,
            folded_ids: BTreeSet::new(),
            database_overflow_tabs: std::mem::take(&mut self.database_overflow_tabs),
            database_view_tabs_max_scroll: std::mem::take(&mut self.database_view_tabs_max_scroll),
            code_preview_blocks: &self.code_preview_blocks,
            local_collapsed: &self.local_collapsed,
            local_expanded: &self.local_expanded,
            focused_table_block: self.focused_table_block.as_deref(),
            embed_states: &self.embed_states,
            embeds_shielded: self.embeds_shielded,
            text_color_override: self.text_color_override,
            container_text_style: &self.container_text_style,
            image_resize_preview: self
                .image_resize_preview
                .as_ref()
                .map(|(id, w, h)| (id.as_str(), *w, *h)),
            caption_draft: self.caption_draft.as_ref(),
            blocks: Vec::new(),
            stats: FlowStats::default(),
            y: 0.0,
            pending_margin: None,
            exact_int_y: true,
            embed_depth,
            visited_embeds,
            text_preedit,
        };
        let _surface_ref_scope = SurfaceRefPassScope::enter();
        let surface_ref_tracker = SurfaceRefPassTracker::enter();
        let env_fp = pass.env_fingerprint_hash();
        let out = run(&mut pass, env_fp);
        let has_surface_ref = surface_ref_tracker.finish();
        if dirty.is_some() {
            self.bodies = pass.previous;
        } else {
            self.bodies = pass.next;
            if has_surface_ref || !self.surface_ref_index.is_empty() {
                self.surface_ref_index.rebuild(&self.bodies, input);
            }
            self.has_embedded_doc = pass.has_embedded_doc;
            pass.previous.clear();
            self.bodies_scratch = pass.previous;
        }
        self.mention_blocks = pass.mention_blocks;
        if dirty.is_none() {
            self.mention_blocks
                .retain(|id| self.bodies.contains_key(id.as_str()));
        }
        self.database_hits = pass.database_hits;
        self.database_accessibility = pass.database_accessibility;
        self.database_accessibility
            .retain(|id, _| self.bodies.contains_key(id.as_str()));
        self.database_state
            .snapshots
            .retain(|id| self.bodies.contains_key(id));
        self.database_authoring_hits = pass.database_authoring_hits;
        self.database_popover_anchors = pass.database_popover_anchors;
        self.database_active_cells = pass.database_active_cells;
        self.database_overflow_tabs = pass.database_overflow_tabs;
        self.database_view_tabs_max_scroll = pass.database_view_tabs_max_scroll;
        out
    }

    /// Fast-paths text-only edits when environment/topology are unchanged; otherwise fingerprints blocks.
    pub fn layout_changed(
        &mut self,
        input: &FlowInput<'_>,
        window: &Window,
        dirty: Option<&BTreeSet<String>>,
    ) -> FlowLayout {
        self.layout_with_title_slot(input, window, dirty, None, true, None)
    }

    /// Lay out a page with an optional host title slot and optional `text_preedit` in one leaf block.
    pub fn layout_with_title_slot(
        &mut self,
        input: &FlowInput<'_>,
        window: &Window,
        dirty: Option<&BTreeSet<String>>,
        title_height: Option<f32>,
        calendar_can_add: bool,
        text_preedit: Option<&TextPreedit>,
    ) -> FlowLayout {
        if dirty.is_none() {
            self.prune_local_expanded(input.snapshot);
        }
        let default_align = self
            .container_text_style
            .default_align
            .unwrap_or_else(|| input.start_align());
        let phone_calendar_can_add = calendar_can_add && input.form_factor == FormFactor::Phone;
        let cold_visible_count =
            (dirty.is_none() && text_preedit.is_none() && self.bodies.is_empty()).then(|| {
                let mut count = 0;
                let _ = self.visit_visible_nodes(
                    input.snapshot,
                    &crate::editor_session::ContentScope::Page,
                    title_height.is_none(),
                    |_| {
                        count += 1;
                        ControlFlow::Continue(())
                    },
                );
                count
            });
        let page = |pass: &mut FlowPass<'_>, env_fp| {
            let env = FlowEnvironment::new(env_fp, phone_calendar_can_add);
            if let Some(count) = cold_visible_count {
                pass.next.reserve(count);
                // Keep space for blocks that the user adds after the first layout.
                if count != 0 {
                    pass.blocks
                        .reserve_exact(count.saturating_add((count / 32).max(4)));
                }
            } else {
                pass.blocks.reserve(pass.previous.len());
            }
            let Some(root) = &input.snapshot.root else {
                return pass.take_layout();
            };
            let viewport_width = f32::from(window.viewport_size().width);
            let title_spec = super::title_spec(input.form_factor, viewport_width);
            if let Some(height) = title_height {
                pass.y = title_spec.margin_top + height + title_spec.margin_bottom;
            } else {
                pass.push_title(
                    root,
                    title_spec,
                    title_spec.margin_top,
                    title_spec.margin_bottom,
                );
            }
            pass.exact_int_y &= is_exact_f32_int(title_spec.margin_top)
                && is_exact_f32_int(title_spec.margin_bottom)
                && title_height.is_none_or(is_exact_f32_int)
                && is_exact_f32_int(pass.y);
            for nodes in page_flow_sections(root) {
                pass.pending_margin = None;
                pass.flow(nodes, 0.0, input.width, 0, default_align, env);
                pass.y += pass.pending_margin.take().unwrap_or(0.0);
            }
            pass.y += BOTTOM_PADDING;
            pass.take_layout()
        };
        let expanded = dirty.and_then(|set| self.expand_dirty_surface_refs(set));
        self.with_pass(
            input,
            window,
            expanded.as_ref().or(dirty),
            (0, BTreeSet::new()),
            text_preedit,
            page,
        )
    }

    /// Lay an arbitrary block slice out in local coordinates (no title/bottom padding), reusing bodies.
    pub fn layout_nodes(
        &mut self,
        nodes: &[BlockNode],
        input: &FlowInput<'_>,
        window: &Window,
    ) -> FlowLayout {
        self.layout_scoped_nodes(nodes, input, window, 0, BTreeSet::new(), None)
    }

    /// Lay out the document title and children of the primary Page Note in one flow.
    pub fn layout_page_note(
        &mut self,
        nodes: &[BlockNode],
        input: &FlowInput<'_>,
        window: &Window,
    ) -> FlowLayout {
        let root = input.snapshot.root.as_ref();
        self.layout_scoped_nodes(nodes, input, window, 0, BTreeSet::new(), root)
    }

    pub(crate) fn layout_nodes_nested(
        &mut self,
        nodes: &[BlockNode],
        input: &FlowInput<'_>,
        window: &Window,
        embed_depth: usize,
        visited_embeds: BTreeSet<String>,
    ) -> FlowLayout {
        self.layout_scoped_nodes(nodes, input, window, embed_depth, visited_embeds, None)
    }

    fn layout_scoped_nodes(
        &mut self,
        nodes: &[BlockNode],
        input: &FlowInput<'_>,
        window: &Window,
        embed_depth: usize,
        visited_embeds: BTreeSet<String>,
        page_note_root: Option<&BlockNode>,
    ) -> FlowLayout {
        let default_align = self
            .container_text_style
            .default_align
            .unwrap_or_else(|| input.start_align());
        self.with_pass(
            input,
            window,
            None,
            (embed_depth, visited_embeds),
            None,
            |pass, env_fp| {
                pass.blocks.reserve(pass.previous.len());
                if let Some(root) = page_note_root {
                    const TITLE_PADDING: f32 = 26.0;
                    let spec = super::title_spec(input.form_factor, f32::INFINITY);
                    pass.push_title(root, spec, TITLE_PADDING, TITLE_PADDING);
                }
                let env = FlowEnvironment::new(env_fp, false);
                pass.flow(nodes, 0.0, input.width, 0, default_align, env);
                pass.y += pass.pending_margin.take().unwrap_or(0.0);
                pass.take_layout()
            },
        )
    }
}

thread_local! {
    static PASS_HAS_SURFACE_REF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct SurfaceRefPassTracker {
    previous: bool,
    finished: bool,
}

impl SurfaceRefPassTracker {
    fn enter() -> Self {
        Self {
            previous: PASS_HAS_SURFACE_REF.replace(false),
            finished: false,
        }
    }

    fn finish(mut self) -> bool {
        self.finished = true;
        PASS_HAS_SURFACE_REF.replace(self.previous)
    }
}

impl Drop for SurfaceRefPassTracker {
    fn drop(&mut self) {
        if !self.finished {
            PASS_HAS_SURFACE_REF.set(self.previous);
        }
    }
}

pub(super) fn mark_pass_has_surface_ref() {
    PASS_HAS_SURFACE_REF.set(true);
}

/// Whether `v` is an exact whole number up to `2^23` so adding two stays exact in `f32` (`<= 2^24`).
pub(super) fn is_exact_f32_int(v: f32) -> bool {
    v.is_finite() && (0.0..=8_388_608.0).contains(&v) && v.fract() == 0.0
}

pub(super) struct DebugPick<'a, T>(pub(super) &'a [T], pub(super) &'a [usize]);

impl<T: std::fmt::Debug> std::fmt::Debug for DebugPick<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.1.iter().filter_map(|&i| self.0.get(i)))
            .finish()
    }
}

pub(in crate::block_flow) fn node_at_path<'r>(
    root: &'r BlockNode,
    path: &[usize],
) -> Option<&'r BlockNode> {
    let mut cur = root;
    for &idx in path {
        cur = cur.children.get(idx)?;
    }
    Some(cur)
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;

    pub(super) static AUDIO_HOST_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    use blocksuite_playground_doc::{
        read::{NoteDisplayMode, PageSnapshot, RichText},
        schema::ParagraphType,
    };
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowOptions};
    use y_octo::{TextDeltaOp, TextInsert};

    use crate::theme::{PlaygroundTheme, register_bundled_fonts};

    use super::*;

    fn with_page_facts_window(run: impl FnOnce(&Window)) {
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| register_bundled_fonts(cx).unwrap());
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle.update(cx, |_, window, _| run(window)).unwrap();
        });
    }

    fn note_children(page: &mut PageSnapshot) -> &mut Vec<BlockNode> {
        &mut page.root.as_mut().unwrap().children[0].children
    }

    fn folded_heading() -> BlockContent {
        BlockContent::Paragraph {
            kind: ParagraphType::H2,
            text: rich("Heading"),
            text_align: None,
            collapsed: true,
        }
    }

    fn folded_list() -> BlockContent {
        BlockContent::List {
            kind: blocksuite_playground_doc::schema::ListType::Bulleted,
            text: rich("List"),
            checked: false,
            order: None,
            numbered_index: None,
            text_align: None,
            collapsed: true,
        }
    }

    #[test]
    fn relayout_in_place_keeps_fold_and_callout_guards_after_splices_and_image_updates() {
        use crate::block_flow::layout::splice::tests::{assert_layouts_exact, input, page_of};

        let removed_ids = ["p1".to_owned(), "p2".to_owned()];
        let splices = [
            (
                "split",
                Some(FlowStructuralSplice::Split {
                    parent_id: "note",
                    slot: 0,
                    edited_id: "p0",
                    new_id: "split",
                }),
            ),
            (
                "merge",
                Some(FlowStructuralSplice::Merge {
                    parent_id: "note",
                    slot: 0,
                    target_id: "p0",
                    removed_id: "p1",
                }),
            ),
            (
                "delete range",
                Some(FlowStructuralSplice::DeleteRange {
                    parent_id: "note",
                    slot: 0,
                    edited_id: Some("p0"),
                    removed_ids: &removed_ids,
                    edited_after: false,
                }),
            ),
            (
                "reparent",
                Some(FlowStructuralSplice::Reparent {
                    note_id: "note",
                    inner_id: "p0",
                    block_id: "p1",
                    inner_slot: 0,
                    indented: true,
                }),
            ),
            ("no dirty images", None),
            ("hidden image", None),
            ("same image height", None),
            ("new image height", None),
        ];
        with_page_facts_window(|window| {
            for (operation, splice) in splices {
                for (followup, expected) in [
                    ("callout grows", Err(1)),
                    ("callout shrinks", Err(1)),
                    ("heading unfolds", Err(0)),
                    ("list unfolds", Err(0)),
                ] {
                    let label = format!("{operation}, {followup}");
                    let image = |id| {
                        node(
                            id,
                            "affine:image",
                            BlockContent::Image {
                                source_id: "blob".into(),
                                width: Some(200.0),
                                height: None,
                                caption: String::new(),
                                text_align: None,
                            },
                            vec![],
                        )
                    };
                    let mut page = page_of(72);
                    let children = note_children(&mut page);
                    children[3] = image("image");
                    let wrapped = || paragraph(&"wrap ".repeat(100));
                    let callout_text = if followup == "callout shrinks" {
                        wrapped()
                    } else {
                        paragraph("short")
                    };
                    children[5] = node(
                        "callout",
                        "affine:callout",
                        BlockContent::Callout {
                            icon: "Info".into(),
                            text: rich(""),
                            background_color: None,
                        },
                        vec![node(
                            "callout-text",
                            "affine:paragraph",
                            callout_text,
                            vec![],
                        )],
                    );
                    children[10].content = folded_heading();
                    children[11] = image("hidden-image");
                    children[12].content = BlockContent::Paragraph {
                        kind: ParagraphType::H2,
                        text: rich("Next heading"),
                        text_align: None,
                        collapsed: false,
                    };
                    children[18] = node(
                        "list",
                        "affine:list",
                        folded_list(),
                        vec![node(
                            "list-child",
                            "affine:paragraph",
                            paragraph("child"),
                            vec![],
                        )],
                    );
                    let titles = BTreeMap::new();
                    let images =
                        HashMap::from([("blob".to_owned(), ImageSlot::Loading(Some((200, 120))))]);
                    let updated_images =
                        HashMap::from([("blob".to_owned(), ImageSlot::Loading(Some((200, 200))))]);
                    let mut flow = BlockFlow::new();
                    let mut layout =
                        flow.layout(&input(&page, &titles, &images, ui::Direction::Ltr), window);
                    assert!(layout.lookup.exact_int_y(), "{label}");
                    let children = note_children(&mut page);
                    match operation {
                        "split" => {
                            children[0].content = paragraph("paragraph");
                            children.insert(
                                1,
                                node("split", "affine:paragraph", paragraph("body"), vec![]),
                            );
                        }
                        "merge" => {
                            children[0].content = paragraph("merged paragraph");
                            children.remove(1);
                        }
                        "delete range" => {
                            children[0].content = paragraph("remaining text");
                            children.drain(1..3);
                        }
                        "reparent" => {
                            let moved = children.remove(1);
                            children[0].children.push(moved);
                        }
                        _ => {}
                    }
                    let images = if operation == "new image height" {
                        &updated_images
                    } else {
                        &images
                    };
                    if let Some(splice) = splice {
                        let result = flow.relayout_structural_splice(
                            Rc::new(layout),
                            &input(&page, &titles, images, ui::Direction::Ltr),
                            window,
                            splice,
                            true,
                            None,
                        );
                        layout = match result {
                            Ok(layout) => Rc::try_unwrap(layout).ok().expect("one layout owner"),
                            Err(_) => panic!("{label}: splice refused"),
                        };
                    } else {
                        let dirty = match operation {
                            "no dirty images" => BTreeSet::new(),
                            "hidden image" => BTreeSet::from(["hidden-image".into()]),
                            _ => BTreeSet::from(["image".into()]),
                        };
                        let previous_height = layout.height;
                        layout = flow
                            .relayout_image_blocks(
                                &layout,
                                &input(&page, &titles, images, ui::Direction::Ltr),
                                &dirty,
                                window,
                            )
                            .expect("image update");
                        assert_eq!(
                            layout.height != previous_height,
                            operation == "new image height",
                            "{label}"
                        );
                    }
                    assert_eq!(
                        layout.lookup.exact_int_y(),
                        matches!(
                            operation,
                            "delete range"
                                | "no dirty images"
                                | "hidden image"
                                | "same image height"
                        ),
                        "{label}",
                    );
                    assert!(layout.lookup.has_callout(), "{label}");
                    assert!(layout.lookup.is_folded("p10"), "{label}");
                    assert!(layout.lookup.is_folded("list"), "{label}");

                    let children = note_children(&mut page);
                    let (changed, id) = match followup {
                        "callout grows" | "callout shrinks" => {
                            let callout = children
                                .iter_mut()
                                .find(|node| node.id == "callout")
                                .unwrap();
                            callout.children[0].content = if followup == "callout grows" {
                                wrapped()
                            } else {
                                paragraph("short")
                            };
                            (&mut callout.children[0], "callout-text")
                        }
                        "heading unfolds" => (
                            children.iter_mut().find(|node| node.id == "p10").unwrap(),
                            "p10",
                        ),
                        _ => (
                            children.iter_mut().find(|node| node.id == "list").unwrap(),
                            "list",
                        ),
                    };
                    if let BlockContent::Paragraph { collapsed, .. }
                    | BlockContent::List { collapsed, .. } = &mut changed.content
                    {
                        *collapsed = false;
                    }
                    let dirty = BTreeSet::from([id.to_owned()]);
                    let input = input(&page, &titles, images, ui::Direction::Ltr);
                    assert_eq!(
                        flow.relayout_in_place(&mut layout, &input, window, &dirty, true, None),
                        expected,
                        "{label}"
                    );
                    let recovered = flow.layout_changed(&input, window, Some(&dirty));
                    let cold = BlockFlow::new().layout(&input, window);
                    assert_layouts_exact(&recovered, &cold, &[id, "callout-text"], &label);
                }
            }
        });
    }

    #[test]
    fn kind_and_insert_splices_refuse_a_folded_previous_target() {
        use crate::block_flow::layout::splice::tests::{expect_err, input, page_of};

        let inserted_ids = ["inserted".to_owned()];
        with_page_facts_window(|window| {
            for (label, content, splice) in [
                (
                    "kind",
                    folded_heading(),
                    FlowStructuralSplice::ParagraphKind {
                        parent_id: "note",
                        slot: 0,
                        block_id: "p0",
                    },
                ),
                (
                    "insert",
                    folded_list(),
                    FlowStructuralSplice::InsertBatch {
                        parent_id: "note",
                        slot: 0,
                        anchor_id: "p0",
                        inserted_ids: &inserted_ids,
                        before: false,
                    },
                ),
            ] {
                for old_folded in [false, true] {
                    let (titles, images) = (BTreeMap::new(), HashMap::new());
                    let mut page = page_of(4);
                    let children = note_children(&mut page);
                    children[0].content = content.clone();
                    if label == "kind" {
                        children[1].content = folded_heading();
                    } else {
                        children[0].flavour = "affine:list".into();
                    }
                    if let BlockContent::Paragraph { collapsed, .. }
                    | BlockContent::List { collapsed, .. } = &mut children[0].content
                    {
                        *collapsed = old_folded;
                    }
                    let mut flow = BlockFlow::new();
                    let previous =
                        flow.layout(&input(&page, &titles, &images, ui::Direction::Ltr), window);
                    assert_eq!(previous.lookup.is_folded("p0"), old_folded, "{label}");
                    assert!(previous.lookup.exact_int_y(), "{label}");

                    let children = note_children(&mut page);
                    if label == "kind" {
                        children[0].content = paragraph("Heading");
                    } else {
                        let BlockContent::List { collapsed, .. } = &mut children[0].content else {
                            panic!("expected a list");
                        };
                        *collapsed = false;
                        children.insert(
                            1,
                            node(
                                "inserted",
                                "affine:paragraph",
                                paragraph("inserted"),
                                vec![],
                            ),
                        );
                    }
                    let result = flow.relayout_structural_splice(
                        Rc::new(previous),
                        &input(&page, &titles, &images, ui::Direction::Ltr),
                        window,
                        splice,
                        true,
                        None,
                    );
                    if old_folded {
                        let (returned, laid_out) = expect_err(result, label);
                        assert_eq!(laid_out, 0, "{label}");
                        assert!(returned.lookup.is_folded("p0"), "{label}");
                    } else {
                        assert!(result.is_ok(), "{label}: open control must splice");
                    }
                }
            }
        });
    }

    pub(super) fn rich(text: &str) -> RichText {
        RichText {
            plain: text.into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(text.into()),
                format: None,
            }],
        }
    }

    pub(in crate::block_flow) fn node(
        id: impl Into<String>,
        flavour: &str,
        content: BlockContent,
        children: Vec<BlockNode>,
    ) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: flavour.into(),
            version: Some(1),
            content,
            props: BTreeMap::new(),
            children,
        }
    }

    pub(super) fn paragraph(text: &str) -> BlockContent {
        BlockContent::Paragraph {
            kind: ParagraphType::Text,
            text: rich(text),
            collapsed: false,
            text_align: None,
        }
    }

    pub(in crate::block_flow) fn large_page() -> PageSnapshot {
        let mut children: Vec<_> = (0..500)
            .map(|i| node(format!("p{i}"), "affine:paragraph", paragraph("a"), vec![]))
            .collect();
        children[5] = node(
            "callout",
            "affine:callout",
            BlockContent::Callout {
                icon: "Info".into(),
                text: rich(""),
                background_color: None,
            },
            vec![
                node("callout-text", "affine:paragraph", paragraph("a"), vec![]),
                node("callout-tail", "affine:paragraph", paragraph("a"), vec![]),
            ],
        );
        children[6] = node(
            "folded",
            "affine:paragraph",
            paragraph("Folded"),
            vec![node(
                "hidden",
                "affine:paragraph",
                paragraph("Hidden"),
                vec![],
            )],
        );
        children[7] = node(
            "code",
            "affine:code",
            BlockContent::Code {
                language: "text".into(),
                wrap: false,
                text: "code ".repeat(50),
                caption: String::new(),
            },
            vec![],
        );
        PageSnapshot {
            doc_id: "page".into(),
            root: Some(node(
                "page",
                "affine:page",
                BlockContent::Page {
                    title: rich("Page"),
                },
                vec![node(
                    "note",
                    "affine:note",
                    BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    children,
                )],
            )),
            detached: vec![],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        }
    }

    pub(in crate::block_flow) fn layout_page(
        flow: &mut BlockFlow,
        page: &PageSnapshot,
        window: &Window,
        dirty: Option<&BTreeSet<String>>,
    ) -> FlowLayout {
        layout_page_with_preedit(flow, page, window, dirty, None, None)
    }

    fn layout_page_with_preedit(
        flow: &mut BlockFlow,
        page: &PageSnapshot,
        window: &Window,
        dirty: Option<&BTreeSet<String>>,
        preedit: Option<&TextPreedit>,
        doc_directory: Option<&dyn crate::directory::WorkspaceDocDirectory>,
    ) -> FlowLayout {
        flow.layout_with_title_slot(
            &FlowInput {
                typography: None,
                snapshot: page,
                width: 450.0,
                theme: PlaygroundTheme::Light,
                page_titles: &BTreeMap::new(),
                images: &HashMap::new(),
                pdf_previews: None,
                doc_directory,
                equation_draft: None,
                env_rev: 0,
                direction: ui::Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                utc_offset_minutes: 0,
                utc_offset_at: None,
            },
            window,
            dirty,
            None,
            true,
            preedit,
        )
    }

    #[test]
    fn code_preview_fingerprint_uses_composed_source_revision() {
        use crate::block_flow::{
            code_preview::code_preview_revision, ensure_native_preview_providers_installed,
            flush_native_code_previews,
        };

        const STORED: &str = "graph TD\nStoredImeSource --> BeforeIme";
        const COMPOSED: &str = "graph TD\nComposedImeSource --> AfterIme";
        ensure_native_preview_providers_installed();
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let mut page = large_page();
                    let note = &mut page.root.as_mut().unwrap().children[0];
                    let code = |id, text: &str| {
                        node(
                            id,
                            "affine:code",
                            BlockContent::Code {
                                language: "mermaid".into(),
                                text: text.into(),
                                wrap: false,
                                caption: String::new(),
                            },
                            vec![],
                        )
                    };
                    note.children = vec![code("preview", STORED), code("source", COMPOSED)];
                    let preedit = TextPreedit {
                        block_id: "preview".into(),
                        text: rich(COMPOSED),
                        hidden_blocks: Vec::new(),
                    };
                    let mut flow = BlockFlow::new();
                    flow.code_preview_blocks.insert("preview".into());
                    let kind = CodePreviewKind::Mermaid;
                    let stored_revision = code_preview_revision(kind, STORED);
                    let composed_revision = code_preview_revision(kind, COMPOSED);
                    let has_image = |layout: &FlowLayout| {
                        layout
                            .block("preview")
                            .unwrap()
                            .body
                            .prims
                            .iter()
                            .any(|prim| matches!(prim, Prim::Image { .. }))
                    };

                    let pending = layout_page_with_preedit(
                        &mut flow,
                        &page,
                        window,
                        None,
                        Some(&preedit),
                        None,
                    );
                    assert!(!has_image(&pending));
                    let (before, _) = flow.bodies["preview"];
                    // Let the worker complete the composed source without changing the text.
                    flush_native_code_previews();
                    assert_eq!(code_preview_revision(kind, STORED), stored_revision);
                    assert_ne!(code_preview_revision(kind, COMPOSED), composed_revision);

                    let updated = layout_page_with_preedit(
                        &mut flow,
                        &page,
                        window,
                        None,
                        Some(&preedit),
                        None,
                    );
                    assert_ne!(
                        flow.bodies["preview"].0, before,
                        "composed source revision must invalidate its preview fingerprint"
                    );
                    assert!(has_image(&updated), "completed preview must paint an image");
                    assert_eq!(updated.stats.laid_out, 1);
                    assert_eq!(updated.stats.reused, updated.blocks.len() - 1);
                })
                .unwrap();
        });
    }

    #[test]
    fn synced_document_uses_its_own_text_when_block_ids_match_the_preedit() {
        use std::sync::Arc;

        use crate::directory::{EditorDocId, InMemoryDocDirectory};

        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let shared = |text| node("shared", "affine:paragraph", paragraph(text), vec![]);
                    let mut remote = large_page();
                    remote.doc_id = "embedded-page".into();
                    remote.root.as_mut().unwrap().children[0].children =
                        vec![shared("Text from the embedded page")];
                    let mut directory = InMemoryDocDirectory::new();
                    directory.upsert_snapshot(EditorDocId::from("embedded-page"), Arc::new(remote));
                    let card = node(
                        "card",
                        "affine:embed-synced-doc",
                        BlockContent::EmbedSyncedDoc {
                            page_id: "embedded-page".into(),
                            caption: String::new(),
                        },
                        vec![],
                    );
                    let mut page = large_page();
                    page.root.as_mut().unwrap().children[0].children =
                        vec![shared("Text from the current page"), card];
                    let preedit = TextPreedit {
                        block_id: "shared".into(),
                        text: rich("Composed text in the current page"),
                        hidden_blocks: Vec::new(),
                    };
                    let layout = layout_page_with_preedit(
                        &mut BlockFlow::new(),
                        &page,
                        window,
                        None,
                        Some(&preedit),
                        Some(&directory),
                    );
                    let mut card_text = String::new();
                    for prim in &layout.block("card").unwrap().body.prims {
                        if let Prim::Rich { layout, .. } = prim {
                            layout.append_accessibility_text(&mut card_text);
                        }
                    }
                    assert_eq!(card_text, "Text from the embedded page");
                    assert_eq!(
                        layout.block("shared").unwrap().body.plain,
                        "Composed text in the current page"
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn large_page_dirty_edits_reuse_bodies_and_full_layout_prunes_stale_blocks() {
        let platform = HeadlessPlatform::new(800, 600, 1.0);
        let app = Application::with_platform(platform).run_embedded(|cx| {
            register_bundled_fonts(cx).unwrap();
        });
        app.update(|cx| {
            let handle = cx
                .open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
                .unwrap();
            handle
                .update(cx, |_, window, _| {
                    let mut page = large_page();
                    let mut flow = BlockFlow::new();
                    let before = layout_page(&mut flow, &page, window, None);
                    let old_text = before.block("callout-text").unwrap().body.clone();
                    let old_title = before.blocks[0].body.clone();
                    let callout = flow.bodies["callout"].1.clone();
                    let key_ptr = flow
                        .bodies
                        .get_key_value("callout-text")
                        .unwrap()
                        .0
                        .as_ptr();
                    assert!(before.block("callout").unwrap().body.height > callout.height);

                    page.root.as_mut().unwrap().children[0].children[5].children[0].content =
                        paragraph("ab");
                    let dirty = BTreeSet::from(["callout-text".into()]);
                    let edited = layout_page(&mut flow, &page, window, Some(&dirty));
                    let text = &edited.block("callout-text").unwrap().body;
                    assert_eq!(text.plain, "ab");
                    assert!(!Rc::ptr_eq(text, &old_text));
                    assert!(Rc::ptr_eq(&old_title, &edited.blocks[0].body));
                    assert_eq!(edited.stats.laid_out, 1);
                    assert_eq!(edited.stats.reused, edited.blocks.len() - 1);
                    assert_eq!(
                        flow.bodies
                            .get_key_value("callout-text")
                            .unwrap()
                            .0
                            .as_ptr(),
                        key_ptr
                    );

                    let fresh = layout_page(&mut BlockFlow::new(), &page, window, None);
                    assert_eq!(edited.height, fresh.height);
                    assert_eq!(edited.blocks.len(), fresh.blocks.len());
                    for (incremental, full) in edited.blocks.iter().zip(&fresh.blocks) {
                        assert_eq!(incremental.block_id, full.block_id);
                        assert_eq!(incremental.rect(), full.rect());
                        assert_eq!(incremental.body.plain, full.body.plain);
                    }

                    let unchanged = layout_page(&mut flow, &page, window, Some(&dirty));
                    assert_eq!(unchanged.stats.laid_out, 0);
                    assert_eq!(unchanged.stats.reused, unchanged.blocks.len());
                    assert!(Rc::ptr_eq(
                        text,
                        &unchanged.block("callout-text").unwrap().body
                    ));
                    assert!(Rc::ptr_eq(&callout, &flow.bodies["callout"].1));
                    let wrapped = &unchanged.block("callout").unwrap().body;
                    assert!(!Rc::ptr_eq(&callout, wrapped));
                    assert!(wrapped.height > callout.height);

                    flow.bodies.remove("p498").unwrap();
                    let repaired = layout_page(&mut flow, &page, window, Some(&dirty));
                    assert_eq!(repaired.stats.laid_out, 1);
                    assert_eq!(
                        repaired.block("p498").unwrap().body.plain,
                        before.block("p498").unwrap().body.plain
                    );
                    assert!(flow.bodies.contains_key("p498"));

                    let note = &mut page.root.as_mut().unwrap().children[0];
                    note.children.pop().unwrap();
                    flow.local_collapsed.insert("folded".into());
                    let full = layout_page(&mut flow, &page, window, None);
                    for absent in ["p499", "hidden"] {
                        assert!(full.block(absent).is_none());
                        assert!(!flow.bodies.contains_key(absent));
                    }
                    assert!(flow.bodies_scratch.is_empty());
                    assert!(flow.bodies_scratch.capacity() > 0);
                    assert!(Rc::ptr_eq(&old_title, &full.blocks[0].body));
                })
                .unwrap();
        });
    }

    #[test]
    fn edgeless_page_note_keeps_wide_title_spec_and_does_not_alias_page_cache() {
        let snapshot = PageSnapshot {
            doc_id: "page".into(),
            root: Some(node(
                "page",
                "affine:page",
                BlockContent::Page {
                    title: rich("Page"),
                },
                vec![node(
                    "note",
                    "affine:note",
                    BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    vec![],
                )],
            )),
            detached: vec![],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        };
        let page_titles = BTreeMap::new();
        let images = HashMap::new();
        let input = FlowInput {
            typography: None,
            snapshot: &snapshot,
            width: 342.0,
            theme: PlaygroundTheme::Light,
            page_titles: &page_titles,
            images: &images,
            pdf_previews: None,
            doc_directory: None,
            equation_draft: None,
            env_rev: 0,
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: FormFactor::Phone,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        };

        let run_at = |width: u32, height: u32| {
            let platform = ui::HeadlessPlatform::new(width, height, 1.0);
            let win_cell: std::rc::Rc<std::cell::RefCell<Option<ui::WindowHandle<ui::EmptyView>>>> =
                Default::default();
            let win_out = win_cell.clone();
            let app = ui::Application::with_platform(platform).run_embedded(move |cx| {
                crate::theme::register_bundled_fonts(cx).expect("fonts");
                let bounds = ui::Bounds::new(
                    ui::point(ui::px(0.0), ui::px(0.0)),
                    ui::size(ui::px(width as f32), ui::px(height as f32)),
                );
                let win = cx
                    .open_window(
                        ui::WindowOptions {
                            window_bounds: Some(ui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        |_, cx| cx.new(|_| ui::EmptyView),
                    )
                    .expect("window");
                *win_out.borrow_mut() = Some(win);
            });
            let win = win_cell.borrow_mut().take().unwrap();
            app.update(|cx| {
                win.update(cx, |_, window, _| {
                    let mut flow = BlockFlow::default();
                    let note_children = &snapshot.root.as_ref().unwrap().children[0].children;
                    let note_1 = flow.layout_page_note(note_children, &input, window);
                    let page_1 = flow.layout_changed(&input, window, None);
                    let note_2 = flow.layout_page_note(note_children, &input, window);
                    (
                        note_1.blocks[0].body.height,
                        page_1.blocks[0].body.height,
                        note_2.blocks[0].body.height,
                    )
                })
                .unwrap()
            })
        };

        let (note_narrow_1, page_narrow, note_narrow_2) = run_at(390, 844);
        let (note_wide, page_wide, _) = run_at(844, 390);
        assert_eq!(note_narrow_1, 50.0);
        assert_eq!(note_narrow_1, note_wide);
        assert_eq!(page_narrow, 38.0);
        assert_eq!(page_wide, 50.0);
        assert_eq!(note_narrow_2, 50.0);
    }

    #[test]
    fn cold_layout_reserves_exact_headroom_and_avoids_reallocation_on_append() {
        with_page_facts_window(|window| {
            let children: Vec<_> = (0..10_000)
                .map(|i| node(format!("p{i}"), "affine:paragraph", paragraph("a"), vec![]))
                .collect();
            let snapshot = PageSnapshot {
                doc_id: "page".into(),
                root: Some(node(
                    "page",
                    "affine:page",
                    BlockContent::Page {
                        title: rich("Page"),
                    },
                    vec![node(
                        "note",
                        "affine:note",
                        BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: String::new(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        children,
                    )],
                )),
                detached: vec![],
                surface_ref_registration: Default::default(),
                lookup: Default::default(),
            };
            let titles = BTreeMap::new();
            let images = HashMap::new();
            let input = FlowInput {
                typography: None,
                snapshot: &snapshot,
                width: 450.0,
                theme: PlaygroundTheme::Light,
                page_titles: &titles,
                images: &images,
                pdf_previews: None,
                doc_directory: None,
                equation_draft: None,
                env_rev: 0,
                direction: ui::Direction::Ltr,
                locale: ui_i18n::Locale::En,
                form_factor: FormFactor::Desktop,
                default_code_line_numbers: None,
                utc_offset_minutes: 0,
                utc_offset_at: None,
            };
            let mut flow = BlockFlow::new();
            let mut layout =
                flow.layout_with_title_slot(&input, window, None, Some(40.0), true, None);
            assert_eq!(layout.blocks.len(), 10_000);
            assert_eq!(layout.blocks.capacity(), 10_312);

            let ptr_before = layout.blocks.as_ptr();
            let extra = layout.blocks[0].clone();
            layout.blocks.push(extra);
            assert_eq!(layout.blocks.capacity(), 10_312);
            assert_eq!(layout.blocks.as_ptr(), ptr_before);
        });
    }

    #[test]
    fn surface_ref_index_skips_empty_rebuild_and_clears_when_last_ref_is_removed() {
        with_page_facts_window(|window| {
            let titles = BTreeMap::new();
            let images = HashMap::new();
            fn make_input<'a>(
                snapshot: &'a PageSnapshot,
                titles: &'a BTreeMap<String, String>,
                images: &'a HashMap<String, ImageSlot>,
            ) -> FlowInput<'a> {
                FlowInput {
                    typography: None,
                    snapshot,
                    width: 450.0,
                    theme: PlaygroundTheme::Light,
                    page_titles: titles,
                    images,
                    pdf_previews: None,
                    doc_directory: None,
                    equation_draft: None,
                    env_rev: 0,
                    direction: ui::Direction::Ltr,
                    locale: ui_i18n::Locale::En,
                    form_factor: FormFactor::Desktop,
                    default_code_line_numbers: None,
                    utc_offset_minutes: 0,
                    utc_offset_at: None,
                }
            }

            let plain_page = PageSnapshot {
                doc_id: "page".into(),
                root: Some(node(
                    "page",
                    "affine:page",
                    BlockContent::Page {
                        title: rich("Page"),
                    },
                    vec![node(
                        "note",
                        "affine:note",
                        BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: "[0,0,400,200]".into(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        vec![node("p0", "affine:paragraph", paragraph("Hello"), vec![])],
                    )],
                )),
                detached: vec![],
                surface_ref_registration: Default::default(),
                lookup: Default::default(),
            };
            let mut plain_flow = BlockFlow::new();
            let plain_input = make_input(&plain_page, &titles, &images);
            let _ = plain_flow.layout(&plain_input, window);
            assert!(plain_flow.surface_ref_index.is_empty());
            let mut reference_index = reuse::SurfaceRefReverseIndex::default();
            reference_index.rebuild(&plain_flow.bodies, &plain_input);
            assert!(reference_index.is_empty());

            let mut ref_page = plain_page.clone();
            ref_page.root.as_mut().unwrap().children.push(node(
                "surface",
                "affine:surface",
                BlockContent::Surface {
                    elements: Vec::new(),
                    element_count: 0,
                },
                vec![node(
                    "frame0",
                    "affine:frame",
                    BlockContent::Frame {
                        title: rich("Frame"),
                        xywh: "[0,0,600,600]".into(),
                    },
                    Vec::new(),
                )],
            ));
            ref_page.root.as_mut().unwrap().children.push(node(
                "note2",
                "affine:note",
                BlockContent::Note {
                    display_mode: NoteDisplayMode::Both,
                    xywh: String::new(),
                    background: serde_json::Value::Null,
                    hidden: false,
                },
                vec![node(
                    "sr0",
                    "affine:surface-ref",
                    BlockContent::SurfaceRef {
                        reference: "frame0".into(),
                        ref_flavour: "affine:frame".into(),
                        caption: String::new(),
                    },
                    Vec::new(),
                )],
            ));

            let mut ref_flow = BlockFlow::new();
            let _ = ref_flow.layout(&make_input(&ref_page, &titles, &images), window);
            assert!(!ref_flow.surface_ref_index.is_empty());
            assert!(ref_flow.has_surface_ref_affected_by_note("note"));
            assert_eq!(
                ref_flow.surface_refs_affected_by_blocks(&BTreeSet::from(["p0".into()])),
                vec!["sr0".to_string()]
            );

            // Remove the last surface-ref block and verify that the full pass clears stale entries.
            ref_page.root.as_mut().unwrap().children.pop();
            let _ = ref_flow.layout(&make_input(&ref_page, &titles, &images), window);
            assert!(ref_flow.surface_ref_index.is_empty());
            assert!(!ref_flow.has_surface_ref_affected_by_note("note"));
            assert!(
                ref_flow
                    .surface_refs_affected_by_blocks(&BTreeSet::from(["p0".into()]))
                    .is_empty()
            );
        });
    }
}

impl BlockFlow {
    /// Block IDs whose currently cached body contains at least one inline `@mention` chip.
    pub fn mention_block_ids(&self) -> impl Iterator<Item = &str> {
        self.mention_blocks.iter().map(String::as_str)
    }
}
