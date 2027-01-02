use std::{
    collections::{BTreeMap, BTreeSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
use y_octo::{Any, TextDeltaOp};

use crate::directory::{EditorDocId, WorkspaceDocDirectory, surface_ref_owner};

use super::{
    FlowInput,
    collapse::{is_folded, page_flow_sections},
    embed_blocks::{MAX_SYNCED_RECURSION_DEPTH, vertical_preview_nodes},
    inline::image_slot_fingerprint,
    preview::node_preview_fingerprint,
    surface_ref::{SURFACE_REF_CYCLE_SENTINEL, for_each_surface_ref_preview_block},
};

pub(super) fn block_doc_display_signature_with_mentions(
    node: &BlockNode,
    snapshot: &PageSnapshot,
    dir: &dyn WorkspaceDocDirectory,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
) -> (Option<u64>, bool) {
    let mut hasher = None;
    let mut has_mentions = false;
    hash_node_refs(
        node,
        snapshot,
        false,
        dir,
        host_doc_id,
        embed_depth,
        visited_embeds,
        &mut hasher,
        &mut has_mentions,
    );
    (hasher.map(|h| h.finish()), has_mentions)
}

#[cfg(test)]
pub(super) fn block_doc_display_signature(
    node: &BlockNode,
    snapshot: &PageSnapshot,
    dir: &dyn WorkspaceDocDirectory,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
) -> Option<u64> {
    block_doc_display_signature_with_mentions(
        node,
        snapshot,
        dir,
        host_doc_id,
        embed_depth,
        visited_embeds,
    )
    .0
}

fn hash_doc_ref(
    page_id: &str,
    include_preview: bool,
    dir: &dyn WorkspaceDocDirectory,
    hasher: &mut Option<DefaultHasher>,
) {
    let h = hasher.get_or_insert_with(DefaultHasher::new);
    page_id.hash(h);
    let id = EditorDocId::from(page_id);
    dir.doc_display(&id).hash(h);
    if include_preview {
        dir.doc_preview(&id).map(|p| p.title).hash(h);
    }
}

fn for_each_rich_text_ref(text: &RichText, mut visit: impl FnMut(&str)) {
    for op in &text.delta {
        if let TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
            && let Some(Any::Object(obj)) = attrs.get("reference")
            && let Some(Any::String(page_id)) = obj.get("pageId")
        {
            visit(page_id);
        }
    }
}

fn hash_rich_text_refs(
    text: &RichText,
    dir: &dyn WorkspaceDocDirectory,
    hasher: &mut Option<DefaultHasher>,
    has_mentions: &mut bool,
) {
    for op in &text.delta {
        let TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
        else {
            continue;
        };
        if let Some(Any::Object(obj)) = attrs.get("reference")
            && let Some(Any::String(page_id)) = obj.get("pageId")
        {
            hash_doc_ref(page_id, true, dir, hasher);
        }
        if let Some(Any::Object(obj)) = attrs.get("mention")
            && let Some(Any::String(member_id)) = obj.get("member")
            && !member_id.is_empty()
        {
            *has_mentions = true;
            let h = hasher.get_or_insert_with(DefaultHasher::new);
            1u8.hash(h);
            member_id.hash(h);
            dir.resolve_mention_user(member_id).hash(h);
        }
    }
}

fn vertical_shows_preview(style: &str, node: &BlockNode) -> bool {
    style == "vertical"
        && node
            .props
            .get("prop:description")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|alias| alias.trim().is_empty())
}

#[allow(clippy::too_many_arguments)]
fn hash_node_refs(
    node: &BlockNode,
    snapshot: &PageSnapshot,
    nested: bool,
    dir: &dyn WorkspaceDocDirectory,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
    hasher: &mut Option<DefaultHasher>,
    has_mentions: &mut bool,
) {
    match &node.content {
        BlockContent::EmbedLinkedDoc { page_id, style, .. } => {
            hash_doc_ref(page_id, nested, dir, hasher);
            // A `vertical` card draws the blocks that it previews, with their references. It
            // also shows whether the snapshot has arrived, so its presence keys the card too.
            if style == "vertical" {
                let id = EditorDocId::from(page_id.as_str());
                let target = dir.doc_snapshot(&id);
                let h = hasher.get_or_insert_with(DefaultHasher::new);
                (dir.doc_preview(&id).map(|p| p.revision), target.is_some()).hash(h);
                if vertical_shows_preview(style, node)
                    && let Some(target_snap) = target.as_deref()
                {
                    for previewed in vertical_preview_nodes(target_snap) {
                        hash_node_refs(
                            previewed,
                            target_snap,
                            true,
                            dir,
                            page_id,
                            embed_depth + 1,
                            visited_embeds,
                            hasher,
                            has_mentions,
                        );
                    }
                }
            }
        }
        BlockContent::SurfaceRef { reference, .. }
            if !visited_embeds.contains(SURFACE_REF_CYCLE_SENTINEL) =>
        {
            let mut visited = visited_embeds.clone();
            visited.insert(SURFACE_REF_CYCLE_SENTINEL.to_string());
            super::surface_ref::for_each_surface_ref_preview_block(
                snapshot,
                Some(dir),
                reference,
                &node.id,
                |owner_snapshot, block| {
                    let children: Vec<&BlockNode> = block.children.iter().collect();
                    hash_synced_flow(
                        &children,
                        owner_snapshot,
                        dir,
                        &owner_snapshot.doc_id,
                        embed_depth + 1,
                        &visited,
                        hasher,
                        has_mentions,
                    );
                },
            );
        }
        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
            hash_rich_text_refs(text, dir, hasher, has_mentions);
        }
        BlockContent::Table(table) => {
            for (key, cell) in &table.cells {
                let prev = hasher.is_some();
                hash_rich_text_refs(&cell.text, dir, hasher, has_mentions);
                if !prev && let Some(h) = hasher.as_mut() {
                    key.hash(h);
                }
            }
        }
        BlockContent::EmbedSyncedDoc { page_id, .. } => {
            let mut visited = visited_embeds.clone();
            visited.insert(host_doc_id.to_string());
            let is_cycle = visited.contains(page_id);
            let depth_exceeded = embed_depth >= MAX_SYNCED_RECURSION_DEPTH;
            let id = EditorDocId::from(page_id.as_str());
            let state_sig = super::embed_blocks::synced_doc_state_signature(dir, &id);
            if nested {
                let h = hasher.get_or_insert_with(DefaultHasher::new);
                (page_id, is_cycle, depth_exceeded, state_sig).hash(h);
                dir.doc_preview(&id).map(|p| (p.revision, p.title)).hash(h);
                dir.doc_snapshot(&id).is_some().hash(h);
            }
            if depth_exceeded || is_cycle || state_sig.0 == crate::directory::DocPresence::Deleted {
                return;
            }
            let Some(target_snap) = dir.doc_snapshot(&id) else {
                return;
            };
            visited.insert(page_id.clone());
            let preview_nodes = super::embed_blocks::synced_preview_nodes(&target_snap);
            hash_synced_flow(
                &preview_nodes,
                &target_snap,
                dir,
                page_id,
                embed_depth + 1,
                &visited,
                hasher,
                has_mentions,
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn hash_synced_flow(
    nodes: &[&BlockNode],
    snapshot: &PageSnapshot,
    dir: &dyn WorkspaceDocDirectory,
    doc_id: &str,
    embed_depth: usize,
    visited: &BTreeSet<String>,
    hasher: &mut Option<DefaultHasher>,
    has_mentions: &mut bool,
) {
    for_each_visible_flow_node(nodes.iter().copied(), &stored_fold, &mut |node| {
        hash_node_refs(
            node,
            snapshot,
            true,
            dir,
            doc_id,
            embed_depth,
            visited,
            hasher,
            has_mentions,
        );
    });
}

/// The document and recursion state of a read-only block preview.
#[derive(Clone, Copy)]
struct PreviewScope<'a> {
    snapshot: &'a PageSnapshot,
    directory: Option<&'a dyn WorkspaceDocDirectory>,
    depth: usize,
    visited: &'a BTreeSet<String>,
}

impl PreviewScope<'_> {
    fn can_show_synced(self, page_id: &str) -> bool {
        self.depth < MAX_SYNCED_RECURSION_DEPTH
            && page_id != self.snapshot.doc_id.as_str()
            && !self.visited.contains(page_id)
    }

    fn visit_projection(
        self,
        node: &BlockNode,
        visit: &mut dyn FnMut(PreviewScope<'_>, &BlockNode),
    ) {
        match &node.content {
            BlockContent::SurfaceRef { reference, .. }
                if !self.visited.contains(SURFACE_REF_CYCLE_SENTINEL) =>
            {
                let mut visited = self.visited.clone();
                visited.insert(SURFACE_REF_CYCLE_SENTINEL.to_string());
                for_each_surface_ref_preview_block(
                    self.snapshot,
                    self.directory,
                    reference,
                    &node.id,
                    |snapshot, block| {
                        PreviewScope {
                            snapshot,
                            directory: self.directory,
                            depth: self.depth + 1,
                            visited: &visited,
                        }
                        .visit_flow(&block.children, visit);
                    },
                );
            }
            BlockContent::EmbedSyncedDoc { page_id, .. } if self.can_show_synced(page_id) => {
                let Some(target) = self
                    .directory
                    .and_then(|dir| dir.doc_snapshot(&EditorDocId::from(page_id.as_str())))
                else {
                    return;
                };
                let mut visited = self.visited.clone();
                visited.insert(self.snapshot.doc_id.clone());
                visited.insert(page_id.clone());
                PreviewScope {
                    snapshot: &target,
                    directory: self.directory,
                    depth: self.depth + 1,
                    visited: &visited,
                }
                .visit_flow(super::embed_blocks::synced_preview_nodes(&target), visit);
            }
            BlockContent::EmbedLinkedDoc { page_id, style, .. }
                if vertical_shows_preview(style, node) =>
            {
                if let Some(target) = self
                    .directory
                    .and_then(|dir| dir.doc_snapshot(&EditorDocId::from(page_id.as_str())))
                {
                    let scope = PreviewScope {
                        snapshot: &target,
                        depth: self.depth + 1,
                        ..self
                    };
                    for child in vertical_preview_nodes(&target) {
                        visit(scope, child);
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_flow<'a>(
        self,
        nodes: impl IntoIterator<Item = &'a BlockNode>,
        visit: &mut dyn FnMut(PreviewScope<'_>, &BlockNode),
    ) {
        for_each_visible_flow_node(nodes, &stored_fold, &mut |node| {
            visit(self, node);
            self.visit_projection(node, visit);
        });
    }
}

fn stored_fold(node: &BlockNode) -> bool {
    is_folded(node, &BTreeSet::new(), &BTreeSet::new())
}

fn for_each_visible_flow_node<'a>(
    nodes: impl IntoIterator<Item = &'a BlockNode>,
    folded: &impl Fn(&BlockNode) -> bool,
    visit: &mut dyn FnMut(&BlockNode),
) {
    let mut collapsed_heading = None;
    for node in nodes {
        if node.is_edgeless_only() {
            continue;
        }
        if let Some(level) = collapsed_heading {
            match node.heading_level() {
                Some(next) if next <= level => collapsed_heading = None,
                _ => continue,
            }
        }
        visit(node);
        let is_folded = folded(node);
        let shows_children = match &node.content {
            BlockContent::Database(_) | BlockContent::Unknown(_) => false,
            BlockContent::Attachment { .. } => {
                if let Some(child) =
                    blocksuite_playground_doc::read::active_transcription_child(node)
                {
                    for_each_visible_flow_node(std::slice::from_ref(child), folded, visit);
                }
                false
            }
            _ => !is_folded,
        };
        if shows_children && !node.children.is_empty() {
            for_each_visible_flow_node(&node.children, folded, visit);
        }
        if is_folded && let Some(level) = node.heading_level() {
            collapsed_heading = Some(level);
        }
    }
}

impl super::BlockFlow {
    /// Visit the blocks that previews show in Page mode.
    pub fn for_each_page_preview_block(
        &self,
        snapshot: &PageSnapshot,
        directory: Option<&dyn WorkspaceDocDirectory>,
        mut visit: impl FnMut(&BlockNode),
    ) {
        let Some(root) = &snapshot.root else {
            return;
        };
        if snapshot
            .root_content_summary()
            .is_some_and(|summary| summary.preview_host_blocks == 0)
        {
            return;
        }
        #[cfg(test)]
        tests::PREVIEW_BLOCK_WALKS.set(tests::PREVIEW_BLOCK_WALKS.get() + 1);
        let _scope = super::layout::SurfaceRefPassScope::enter();
        let scope = PreviewScope {
            snapshot,
            directory,
            depth: 0,
            visited: &BTreeSet::new(),
        };
        let folded =
            |node: &BlockNode| is_folded(node, &self.local_collapsed, &self.local_expanded);
        for nodes in page_flow_sections(root) {
            for_each_visible_flow_node(nodes, &folded, &mut |node| {
                scope.visit_projection(node, &mut |_, child| visit(child));
            });
        }
    }

    /// Whether the Page flow or one of its previews contains a formula.
    pub fn page_has_math(
        &self,
        snapshot: &PageSnapshot,
        directory: &dyn WorkspaceDocDirectory,
    ) -> bool {
        if super::snapshot_has_math(snapshot) {
            return true;
        }
        let mut has_math = false;
        self.for_each_page_preview_block(snapshot, Some(directory), |node| {
            has_math |= super::node_has_math(node);
        });
        has_math
    }
}

/// Other documents that the visible Note blocks in a surface reference show.
#[derive(Default)]
pub struct SurfaceRefDocDependencies {
    pub content: BTreeSet<String>,
    pub display: BTreeSet<String>,
    pub sources: BTreeSet<String>,
    pub owners: BTreeMap<(String, String), Option<String>>,
}

pub fn surface_ref_doc_dependencies(
    snapshot: &PageSnapshot,
    directory: &dyn WorkspaceDocDirectory,
    local_collapsed: &BTreeSet<String>,
    local_expanded: &BTreeSet<String>,
) -> SurfaceRefDocDependencies {
    if snapshot
        .root_content_summary()
        .is_some_and(|summary| summary.preview_host_blocks == 0)
    {
        return SurfaceRefDocDependencies::default();
    }
    #[cfg(test)]
    tests::SURFACE_REF_DEP_WALKS.set(tests::SURFACE_REF_DEP_WALKS.get() + 1);
    let _scope = super::layout::SurfaceRefPassScope::enter();
    let mut dependencies = SurfaceRefDocDependencies::default();
    if let Some(root) = &snapshot.root {
        let scope = PreviewScope {
            snapshot,
            directory: Some(directory),
            depth: 0,
            visited: &BTreeSet::new(),
        };
        let folded = |node: &BlockNode| is_folded(node, local_collapsed, local_expanded);
        let mut collect = |scope: PreviewScope<'_>, node: &BlockNode| {
            let projected = scope.visited.contains(SURFACE_REF_CYCLE_SENTINEL);
            if !projected && let BlockContent::SurfaceRef { reference, .. } = &node.content {
                dependencies
                    .owners
                    .entry((scope.snapshot.doc_id.clone(), reference.clone()))
                    .or_insert_with(|| {
                        surface_ref_owner(scope.snapshot, Some(directory), reference)
                            .map(|owner| owner.doc_id.clone())
                    });
            }
            let mut link = |target: &str| {
                if projected {
                    dependencies.display.insert(target.to_owned());
                }
            };
            match &node.content {
                BlockContent::EmbedSyncedDoc { page_id, .. } => {
                    link(page_id);
                    if scope.can_show_synced(page_id) {
                        dependencies.sources.insert(page_id.clone());
                        if projected {
                            dependencies.content.insert(page_id.clone());
                        }
                    }
                }
                BlockContent::EmbedLinkedDoc { page_id, style, .. } => {
                    link(page_id);
                    if vertical_shows_preview(style, node) {
                        dependencies.sources.insert(page_id.clone());
                        if projected {
                            dependencies.content.insert(page_id.clone());
                        }
                    }
                }
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. }
                    if projected =>
                {
                    for_each_rich_text_ref(text, link)
                }
                BlockContent::Table(table) if projected => {
                    for cell in table.cells.values() {
                        for_each_rich_text_ref(&cell.text, &mut link);
                    }
                }
                _ => {}
            }
        };
        for nodes in page_flow_sections(root) {
            for_each_visible_flow_node(nodes, &folded, &mut |node| {
                collect(scope, node);
                scope.visit_projection(node, &mut collect);
            });
        }
    }
    dependencies
}

pub(super) fn block_preview_resource_signature(
    node: &BlockNode,
    input: &FlowInput<'_>,
    embed_depth: usize,
    visited: &BTreeSet<String>,
) -> Option<u64> {
    let mut hasher = None;
    let hash_image = |node: &BlockNode, hasher: &mut Option<DefaultHasher>| {
        if let BlockContent::Image { source_id, .. } = &node.content {
            let h = hasher.get_or_insert_with(DefaultHasher::new);
            source_id.hash(h);
            image_slot_fingerprint(input.images, source_id).hash(h);
        }
    };
    hash_image(node, &mut hasher);
    PreviewScope {
        snapshot: input.snapshot,
        directory: input.doc_directory,
        depth: embed_depth,
        visited,
    }
    .visit_projection(node, &mut |owner, child| {
        hash_image(child, &mut hasher);
        let pdf_previews = input
            .pdf_previews
            .filter(|_| owner.snapshot.doc_id == input.snapshot.doc_id);
        let revision = node_preview_fingerprint(child, None, pdf_previews);
        if revision != 0 {
            revision.hash(hasher.get_or_insert_with(DefaultHasher::new));
        }
    });
    hasher.map(|h| h.finish())
}

/// Find every Page-visible block id in `snapshot` that references a `source_id` in `dirty_sources`,
/// along with whether every affected block is a childless `affine:image` outside any `affine:callout`
/// (eligible for in-place `FlowLayout` Y-offset patching without a full flow pass).
pub fn collect_image_affected_blocks(
    snapshot: &PageSnapshot,
    doc_directory: Option<&dyn WorkspaceDocDirectory>,
    dirty_sources: &BTreeSet<String>,
) -> (BTreeSet<String>, bool) {
    let mut affected = BTreeSet::new();
    let mut can_fast_patch = true;
    if dirty_sources.is_empty() {
        return (affected, can_fast_patch);
    }
    let Some(root) = snapshot.root.as_ref() else {
        return (affected, can_fast_patch);
    };
    if snapshot
        .root_content_summary()
        .is_some_and(|summary| summary.blob_ref_blocks == 0 && summary.preview_host_blocks == 0)
    {
        return (affected, can_fast_patch);
    }
    #[cfg(test)]
    tests::IMAGE_AFFECTED_WALKS.set(tests::IMAGE_AFFECTED_WALKS.get() + 1);
    let _surface_ref_scope = super::layout::SurfaceRefPassScope::enter();
    let visited = BTreeSet::new();

    #[allow(clippy::too_many_arguments)]
    fn visit_nodes(
        nodes: &[BlockNode],
        in_callout: bool,
        snapshot: &PageSnapshot,
        doc_directory: Option<&dyn WorkspaceDocDirectory>,
        visited: &BTreeSet<String>,
        dirty_sources: &BTreeSet<String>,
        affected: &mut BTreeSet<String>,
        can_fast_patch: &mut bool,
    ) {
        for node in nodes {
            if node.is_edgeless_only() {
                continue;
            }
            match &node.content {
                BlockContent::Image { source_id, .. } if dirty_sources.contains(source_id) => {
                    affected.insert(node.id.clone());
                    if in_callout || !node.children.is_empty() {
                        *can_fast_patch = false;
                    }
                }
                BlockContent::SurfaceRef { .. }
                | BlockContent::EmbedSyncedDoc { .. }
                | BlockContent::EmbedLinkedDoc { .. } => {
                    let mut hit = false;
                    PreviewScope {
                        snapshot,
                        directory: doc_directory,
                        depth: 0,
                        visited,
                    }
                    .visit_projection(node, &mut |_, child| {
                        hit |= matches!(&child.content, BlockContent::Image { source_id, .. }
                                if dirty_sources.contains(source_id));
                    });
                    if hit {
                        affected.insert(node.id.clone());
                        *can_fast_patch = false;
                    }
                }
                _ => {}
            }
            if !node.children.is_empty() {
                let child_in_callout =
                    in_callout || matches!(node.content, BlockContent::Callout { .. });
                visit_nodes(
                    &node.children,
                    child_in_callout,
                    snapshot,
                    doc_directory,
                    visited,
                    dirty_sources,
                    affected,
                    can_fast_patch,
                );
            }
        }
    }

    for child in &root.children {
        if child.is_edgeless_only() {
            continue;
        }
        match &child.content {
            BlockContent::Note { hidden: true, .. } => continue,
            BlockContent::Note { .. } => visit_nodes(
                &child.children,
                false,
                snapshot,
                doc_directory,
                &visited,
                dirty_sources,
                &mut affected,
                &mut can_fast_patch,
            ),
            _ => visit_nodes(
                std::slice::from_ref(child),
                false,
                snapshot,
                doc_directory,
                &visited,
                dirty_sources,
                &mut affected,
                &mut can_fast_patch,
            ),
        }
    }
    (affected, can_fast_patch)
}

const ALL_DOC_LINK_ICONS: [crate::directory::DocLinkIcon; 7] = [
    crate::directory::DocLinkIcon::Alias,
    crate::directory::DocLinkIcon::Journal(crate::directory::JournalDay::Past),
    crate::directory::DocLinkIcon::Journal(crate::directory::JournalDay::Today),
    crate::directory::DocLinkIcon::Journal(crate::directory::JournalDay::Future),
    crate::directory::DocLinkIcon::BlockLink,
    crate::directory::DocLinkIcon::LinkedEdgeless,
    crate::directory::DocLinkIcon::LinkedPage,
];

/// Collect every drawn [`DocLinkIcon`](crate::directory::DocLinkIcon) and laid-out plain text run
/// inside `body`, including blocks nested inside `affine:embed-synced-doc`.
pub fn block_drawn_link_snapshot(
    body: &super::BlockBody,
) -> (Vec<crate::directory::DocLinkIcon>, Vec<String>) {
    let mut icons = Vec::new();
    let mut texts = Vec::new();
    let collect_rich = |layout: &crate::rich_text::LaidOutRichParagraph,
                        icons: &mut Vec<crate::directory::DocLinkIcon>,
                        texts: &mut Vec<String>| {
        for decoration in layout.inline_decorations() {
            if let crate::rich_text::DecorationKind::DocGlyph(kind) = decoration.kind {
                icons.push(kind);
            }
        }
        let mut rich_text = String::new();
        layout.append_accessibility_text(&mut rich_text);
        if !rich_text.is_empty() {
            texts.push(rich_text);
        }
    };
    let collect_plain = |layout: &super::InlineLayout, texts: &mut Vec<String>| {
        texts.push(
            layout
                .pieces
                .iter()
                .map(|p| p.shaped.text.as_ref())
                .collect::<String>(),
        );
    };
    if body.prims.is_empty() {
        if let Some(text) = &body.text {
            match &text.layout {
                super::FlowTextLayout::Rich(layout) => collect_rich(layout, &mut icons, &mut texts),
                super::FlowTextLayout::Plain(layout) => collect_plain(layout, &mut texts),
            }
        }
        return (icons, texts);
    }
    for prim in &body.prims {
        match prim {
            super::Prim::Icon { icon, .. } => {
                if let Some(&kind) = ALL_DOC_LINK_ICONS
                    .iter()
                    .find(|kind| kind.def().svg == icon.svg_str())
                {
                    icons.push(kind);
                }
            }
            super::Prim::Rich { layout, .. } => collect_rich(layout, &mut icons, &mut texts),
            super::Prim::Text { layout, .. } => collect_plain(layout, &mut texts),
            _ => {}
        }
    }
    (icons, texts)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashMap},
        sync::Arc,
    };

    thread_local! {
        pub(super) static PREVIEW_BLOCK_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static SURFACE_REF_DEP_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static IMAGE_AFFECTED_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    use blocksuite_playground_doc::read::{
        NoteDisplayMode, PageSnapshot, TableCell, TableColumn, TableData, TableRow,
    };
    use blocksuite_playground_doc::schema::ParagraphType;
    use y_octo::{TextAttributes, TextInsert};

    use super::*;
    use crate::directory::{
        EditorDocDisplay, EditorDocMode, EditorDocSummary, InMemoryDocDirectory, JournalDay,
    };

    fn ref_rich_text(page_id: &str) -> RichText {
        RichText {
            plain: " ".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(TextAttributes::from([(
                    "reference".into(),
                    Any::Object(Box::new(
                        [
                            ("type".into(), Any::String("LinkedPage".into())),
                            ("pageId".into(), Any::String(page_id.into())),
                        ]
                        .into_iter()
                        .collect(),
                    )),
                )])),
            }],
        }
    }

    fn node(id: &str, content: BlockContent, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.into(),
            flavour: "affine:paragraph".into(),
            version: Some(1),
            props: BTreeMap::new(),
            content,
            children,
        }
    }

    #[test]
    fn synced_embed_signature_tracks_nested_table_and_depth_without_touching_plain_blocks() {
        let mut dir = InMemoryDocDirectory::new();
        for (id, title, mode, journal) in [
            ("host", "Host", EditorDocMode::Page, None),
            ("synced", "Synced", EditorDocMode::Page, None),
            ("deep", "Deep", EditorDocMode::Page, None),
            ("too-deep", "Too Deep", EditorDocMode::Page, None),
            (
                "target",
                "Target",
                EditorDocMode::Page,
                Some(JournalDay::Today),
            ),
        ] {
            let doc_id = EditorDocId::new(id);
            dir.upsert(EditorDocSummary {
                id: doc_id.clone(),
                title: title.into(),
                mode,
                updated_at_ms: 1,
            });
            dir.set_doc_display(doc_id, EditorDocDisplay { mode, journal });
        }

        let mut table_cells = BTreeMap::new();
        table_cells.insert(
            ("r1".into(), "c1".into()),
            TableCell {
                text: ref_rich_text("target"),
            },
        );
        let synced_snap = PageSnapshot {
            doc_id: "synced".into(),
            surface_ref_registration: Default::default(),
            root: Some(node(
                "root-s",
                BlockContent::Page {
                    title: RichText::default(),
                },
                vec![node(
                    "note-s",
                    BlockContent::Note {
                        xywh: "[0,0,800,100]".into(),
                        display_mode: NoteDisplayMode::Both,
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    vec![
                        node(
                            "tbl-s",
                            BlockContent::Table(TableData {
                                rows: vec![TableRow {
                                    row_id: "r1".into(),
                                    order: "a0".into(),
                                    background_color: None,
                                }],
                                columns: vec![TableColumn {
                                    column_id: "c1".into(),
                                    order: "a0".into(),
                                    width: None,
                                    background_color: None,
                                }],
                                cells: table_cells,
                            }),
                            vec![],
                        ),
                        node(
                            "cycle-host",
                            BlockContent::EmbedSyncedDoc {
                                page_id: "host".into(),
                                caption: String::new(),
                            },
                            vec![],
                        ),
                        node(
                            "nested-deep",
                            BlockContent::EmbedSyncedDoc {
                                page_id: "deep".into(),
                                caption: String::new(),
                            },
                            vec![],
                        ),
                    ],
                )],
            )),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let deep_snap = PageSnapshot {
            doc_id: "deep".into(),
            surface_ref_registration: Default::default(),
            root: Some(node(
                "root-d",
                BlockContent::Page {
                    title: RichText::default(),
                },
                vec![node(
                    "p-d",
                    BlockContent::Paragraph {
                        kind: ParagraphType::Text,
                        text: ref_rich_text("target"),
                        collapsed: false,
                        text_align: None,
                    },
                    vec![node(
                        "beyond-max",
                        BlockContent::EmbedSyncedDoc {
                            page_id: "too-deep".into(),
                            caption: String::new(),
                        },
                        vec![],
                    )],
                )],
            )),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        dir.upsert_snapshot(EditorDocId::new("synced"), Arc::new(synced_snap));
        dir.upsert_snapshot(EditorDocId::new("deep"), Arc::new(deep_snap));

        let plain = node(
            "plain",
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: RichText {
                    plain: "plain text".into(),
                    delta: vec![],
                },
                collapsed: false,
                text_align: None,
            },
            vec![],
        );
        let synced_block = node(
            "embed-s",
            BlockContent::EmbedSyncedDoc {
                page_id: "synced".into(),
                caption: String::new(),
            },
            vec![],
        );
        let host_snap = PageSnapshot {
            doc_id: "host".into(),
            root: None,
            detached: vec![],
            surface_ref_registration: Default::default(),
            lookup: Default::default(),
        };
        let visited = BTreeSet::new();
        assert_eq!(
            block_doc_display_signature(&plain, &host_snap, &dir, "host", 0, &visited),
            None
        );
        let sig_before =
            block_doc_display_signature(&synced_block, &host_snap, &dir, "host", 0, &visited);
        assert!(sig_before.is_some());

        dir.set_doc_display(
            EditorDocId::new("target"),
            EditorDocDisplay {
                mode: EditorDocMode::Edgeless,
                journal: Some(JournalDay::Past),
            },
        );
        let sig_after_display =
            block_doc_display_signature(&synced_block, &host_snap, &dir, "host", 0, &visited);
        assert_ne!(sig_before, sig_after_display);

        dir.upsert(EditorDocSummary {
            id: EditorDocId::new("target"),
            title: "Renamed Target".into(),
            mode: EditorDocMode::Edgeless,
            updated_at_ms: 2,
        });
        let sig_after_title =
            block_doc_display_signature(&synced_block, &host_snap, &dir, "host", 0, &visited);
        assert_ne!(sig_after_display, sig_after_title);
        assert_eq!(
            block_doc_display_signature(&plain, &host_snap, &dir, "host", 0, &visited),
            None
        );
    }

    #[test]
    fn synced_embed_keys_and_image_set_follow_a_nested_vertical_card_target() {
        let page = |doc_id: &str, blocks: Vec<BlockNode>| PageSnapshot {
            doc_id: doc_id.into(),
            surface_ref_registration: Default::default(),
            root: Some(node(
                &format!("root-{doc_id}"),
                BlockContent::Page {
                    title: RichText::default(),
                },
                vec![node(
                    &format!("note-{doc_id}"),
                    BlockContent::Note {
                        xywh: "[0,0,800,100]".into(),
                        display_mode: NoteDisplayMode::Both,
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    blocks,
                )],
            )),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let text = |id: &str, plain: &str| {
            let content = BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: RichText {
                    plain: plain.into(),
                    delta: vec![],
                },
                collapsed: false,
                text_align: None,
            };
            node(id, content, vec![])
        };
        let image = node(
            "img-c",
            BlockContent::Image {
                source_id: "blob-c".into(),
                width: None,
                height: None,
                caption: String::new(),
                text_align: None,
            },
            vec![],
        );
        let card = node(
            "card-b",
            BlockContent::EmbedLinkedDoc {
                page_id: "c".into(),
                style: "vertical".into(),
                caption: String::new(),
            },
            vec![],
        );
        let synced = node(
            "embed-b",
            BlockContent::EmbedSyncedDoc {
                page_id: "b".into(),
                caption: String::new(),
            },
            vec![],
        );
        let preview = |revision| crate::directory::EditorDocPreview {
            title: "C".into(),
            snippet: String::new(),
            updated_at_ms: 1,
            revision,
        };
        let mut dir = InMemoryDocDirectory::new();
        dir.upsert_snapshot(EditorDocId::new("b"), Arc::new(page("b", vec![card])));
        dir.upsert_preview(EditorDocId::new("c"), preview(1));
        let host_a = page("a", vec![synced.clone()]);
        let visited = BTreeSet::new();
        let sig = |dir: &InMemoryDocDirectory| {
            block_doc_display_signature(&synced, &host_a, dir, "a", 0, &visited)
        };

        // C arrives, then changes only its text, then goes away again.
        let without_c = sig(&dir);
        let c = page("c", vec![text("t-c", "Body"), image]);
        dir.upsert_snapshot(EditorDocId::new("c"), Arc::new(c.clone()));
        let with_c = sig(&dir);
        assert_ne!(without_c, with_c);
        dir.upsert_preview(EditorDocId::new("c"), preview(2));
        let edited_c = sig(&dir);
        assert_ne!(with_c, edited_c);
        dir.clear_doc_snapshot("c");
        assert_ne!(edited_c, sig(&dir));

        // A late image of C reaches the synced card in A that shows it through B.
        dir.upsert_snapshot(EditorDocId::new("c"), Arc::new(c));
        let host = page("a", vec![synced.clone()]);
        let dirty = BTreeSet::from(["blob-c".to_owned()]);
        let (affected, fast) = collect_image_affected_blocks(&host, Some(&dir), &dirty);
        assert_eq!(affected, BTreeSet::from(["embed-b".to_owned()]));
        assert!(!fast);
        let images = HashMap::new();
        let titles = BTreeMap::new();
        let input = FlowInput {
            typography: None,
            snapshot: &host,
            width: 450.0,
            theme: crate::theme::PlaygroundTheme::Light,
            page_titles: &titles,
            images: &images,
            pdf_previews: None,
            doc_directory: Some(&dir),
            equation_draft: None,
            env_rev: 0,
            direction: ui::Direction::Ltr,
            locale: crate::i18n::Locale::En,
            form_factor: super::super::FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        };
        let loading = block_preview_resource_signature(&synced, &input, 0, &visited);
        assert!(loading.is_some());
    }

    #[test]
    fn mention_display_sig_skips_plain_and_tracks_member_state_changes() {
        use crate::directory::{InMemoryDocDirectory, MentionUserState};
        use blocksuite_playground_doc::read::RichText;
        use std::collections::BTreeMap;
        use std::collections::hash_map::DefaultHasher;
        use std::hash::Hasher as _;
        use y_octo::{Any, TextDeltaOp, TextInsert};

        let mut dir = InMemoryDocDirectory::default();
        dir.set_mention_user_state("member-lin", MentionUserState::Loading);

        let plain = RichText {
            plain: "hello world".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("hello world".into()),
                format: None,
            }],
        };
        let mut h_plain: Option<DefaultHasher> = None;
        hash_rich_text_refs(&plain, &dir, &mut h_plain, &mut false);
        assert!(h_plain.is_none());

        let mut attrs = BTreeMap::new();
        attrs.insert(
            "mention".into(),
            Any::Object(Box::new(
                [("member".to_string(), Any::String("member-lin".into()))]
                    .into_iter()
                    .collect(),
            )),
        );
        let with_mention = RichText {
            plain: " ".into(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".into()),
                format: Some(attrs),
            }],
        };

        let mut h_loading: Option<DefaultHasher> = None;
        hash_rich_text_refs(&with_mention, &dir, &mut h_loading, &mut false);
        let sig_loading = h_loading.expect("mention sig").finish();

        dir.set_mention_user_state(
            "member-lin",
            MentionUserState::Found {
                name: "Lin Chen".into(),
            },
        );
        let mut h_found: Option<DefaultHasher> = None;
        hash_rich_text_refs(&with_mention, &dir, &mut h_found, &mut false);
        let sig_found = h_found.expect("mention sig").finish();
        assert_ne!(sig_loading, sig_found);

        let mut h_plain2: Option<DefaultHasher> = None;
        hash_rich_text_refs(&plain, &dir, &mut h_plain2, &mut false);
        assert!(h_plain2.is_none());
    }

    #[test]
    fn summary_fast_paths_skip_full_walks_on_10k_page_after_split() {
        use blocksuite_playground_doc::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("doc-10k-sig", 1).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )
        .unwrap();
        for i in 0..10_000 {
            page.add_block(
                format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("line {i}"),
                },
                Some("note"),
                None,
                2,
            )
            .unwrap();
        }
        drop(page.read_page_snapshot_arc().unwrap());
        page.split_text_block(
            "p5000",
            "p5000-split",
            2,
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "".into(),
            },
            10,
        )
        .unwrap();
        let snap = page.read_page_snapshot_arc().unwrap();
        assert!(snap.root_content_summary().is_some());

        let dir = InMemoryDocDirectory::new();
        let flow = super::super::BlockFlow::new();
        let empty = BTreeSet::new();
        let dirty = BTreeSet::from(["blob-1".to_string()]);

        let p0 = PREVIEW_BLOCK_WALKS.get();
        let s0 = SURFACE_REF_DEP_WALKS.get();
        let i0 = IMAGE_AFFECTED_WALKS.get();

        let mut visited = 0usize;
        flow.for_each_page_preview_block(&snap, Some(&dir), |_| visited += 1);
        assert_eq!(visited, 0);
        let deps = surface_ref_doc_dependencies(&snap, &dir, &empty, &empty);
        assert!(deps.owners.is_empty() && deps.display.is_empty() && deps.sources.is_empty());
        let (affected, fast) = collect_image_affected_blocks(&snap, Some(&dir), &dirty);
        assert!(affected.is_empty() && fast);

        assert_eq!(PREVIEW_BLOCK_WALKS.get(), p0);
        assert_eq!(SURFACE_REF_DEP_WALKS.get(), s0);
        assert_eq!(IMAGE_AFFECTED_WALKS.get(), i0);
    }
}
