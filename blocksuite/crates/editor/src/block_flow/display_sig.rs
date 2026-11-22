use std::{
    collections::{BTreeSet, HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, PageSnapshot, RichText},
    schema::ParagraphType,
};
use y_octo::{Any, TextDeltaOp};

use crate::directory::{EditorDocId, WorkspaceDocDirectory};

use super::{
    embed_blocks::{MAX_SYNCED_RECURSION_DEPTH, vertical_preview_nodes},
    inline::{ImageSlot, image_slot_fingerprint},
};

pub(super) fn block_doc_display_signature(
    node: &BlockNode,
    dir: &dyn WorkspaceDocDirectory,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
) -> Option<u64> {
    let mut hasher = None;
    hash_node_refs(
        node,
        false,
        dir,
        host_doc_id,
        embed_depth,
        visited_embeds,
        &mut hasher,
    );
    hasher.map(|h| h.finish())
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

fn hash_rich_text_refs(
    text: &RichText,
    dir: &dyn WorkspaceDocDirectory,
    hasher: &mut Option<DefaultHasher>,
) {
    for op in &text.delta {
        if let TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
            && let Some(Any::Object(obj)) = attrs.get("reference")
            && let Some(Any::String(page_id)) = obj.get("pageId")
        {
            hash_doc_ref(page_id, true, dir, hasher);
        }
    }
}

fn hash_node_refs(
    node: &BlockNode,
    nested: bool,
    dir: &dyn WorkspaceDocDirectory,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
    hasher: &mut Option<DefaultHasher>,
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
                for previewed in target
                    .iter()
                    .flat_map(|target| vertical_preview_nodes(target))
                {
                    hash_node_refs(
                        previewed,
                        true,
                        dir,
                        page_id,
                        embed_depth + 1,
                        visited_embeds,
                        hasher,
                    );
                }
            }
        }
        BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
            hash_rich_text_refs(text, dir, hasher);
        }
        BlockContent::Table(table) => {
            for (key, cell) in &table.cells {
                let prev = hasher.is_some();
                hash_rich_text_refs(&cell.text, dir, hasher);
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
            if nested {
                let h = hasher.get_or_insert_with(DefaultHasher::new);
                let id = EditorDocId::from(page_id.as_str());
                (page_id, is_cycle, depth_exceeded).hash(h);
                dir.doc_preview(&id).map(|p| (p.revision, p.title)).hash(h);
                dir.doc_snapshot(&id).is_some().hash(h);
            }
            if depth_exceeded || is_cycle {
                return;
            }
            let id = EditorDocId::from(page_id.as_str());
            let Some(target_snap) = dir.doc_snapshot(&id) else {
                return;
            };
            let Some(root) = &target_snap.root else {
                return;
            };
            visited.insert(page_id.clone());
            let mut preview_nodes: Vec<&BlockNode> = Vec::new();
            for child in &root.children {
                if child.is_edgeless_only() {
                    continue;
                }
                match &child.content {
                    BlockContent::Note { hidden: true, .. } => continue,
                    BlockContent::Note { .. } => {
                        preview_nodes.extend(child.children.iter());
                    }
                    _ => preview_nodes.push(child),
                }
            }
            hash_synced_flow(
                &preview_nodes,
                dir,
                page_id,
                embed_depth + 1,
                &visited,
                hasher,
            );
        }
        _ => {}
    }
}

fn hash_synced_flow(
    nodes: &[&BlockNode],
    dir: &dyn WorkspaceDocDirectory,
    doc_id: &str,
    embed_depth: usize,
    visited: &BTreeSet<String>,
    hasher: &mut Option<DefaultHasher>,
) {
    let mut collapsed_heading: Option<u8> = None;
    for &node in nodes {
        if let Some(level) = collapsed_heading {
            match node.heading_level() {
                Some(next) if next <= level => collapsed_heading = None,
                _ => continue,
            }
        }
        if node.is_edgeless_only() {
            continue;
        }
        hash_node_refs(node, true, dir, doc_id, embed_depth, visited, hasher);
        let shows_children = match &node.content {
            BlockContent::List { collapsed, .. } => !collapsed,
            BlockContent::Paragraph {
                kind: ParagraphType::Text | ParagraphType::Quote,
                ..
            } => true,
            BlockContent::Paragraph { collapsed, .. } => !collapsed,
            BlockContent::Database(_) | BlockContent::Unknown(_) => false,
            _ => true,
        };
        if shows_children && !node.children.is_empty() {
            let children: Vec<&BlockNode> = node.children.iter().collect();
            hash_synced_flow(&children, dir, doc_id, embed_depth, visited, hasher);
        }
        if let (
            Some(level),
            BlockContent::Paragraph {
                collapsed: true, ..
            },
        ) = (node.heading_level(), &node.content)
        {
            collapsed_heading = Some(level);
        }
    }
}

pub(super) fn block_image_signature(
    node: &BlockNode,
    images: &HashMap<String, ImageSlot>,
    doc_directory: Option<&dyn WorkspaceDocDirectory>,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
) -> Option<u64> {
    let mut hasher = None;
    hash_node_images(
        node,
        images,
        doc_directory,
        host_doc_id,
        embed_depth,
        visited_embeds,
        &mut hasher,
    );
    hasher.map(|h| h.finish())
}

fn hash_node_images(
    node: &BlockNode,
    images: &HashMap<String, ImageSlot>,
    doc_directory: Option<&dyn WorkspaceDocDirectory>,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
    hasher: &mut Option<DefaultHasher>,
) {
    match &node.content {
        BlockContent::Image { source_id, .. } => {
            let h = hasher.get_or_insert_with(DefaultHasher::new);
            source_id.hash(h);
            image_slot_fingerprint(images, source_id).hash(h);
        }
        BlockContent::EmbedLinkedDoc { page_id, style, .. } if style == "vertical" => {
            let Some(target) = doc_directory
                .and_then(|dir| dir.doc_snapshot(&EditorDocId::from(page_id.as_str())))
            else {
                return;
            };
            for previewed in vertical_preview_nodes(&target) {
                if let BlockContent::Image { source_id, .. } = &previewed.content {
                    let h = hasher.get_or_insert_with(DefaultHasher::new);
                    source_id.hash(h);
                    image_slot_fingerprint(images, source_id).hash(h);
                }
            }
        }
        BlockContent::EmbedSyncedDoc { page_id, .. } => {
            let Some(dir) = doc_directory else {
                return;
            };
            let mut visited = visited_embeds.clone();
            visited.insert(host_doc_id.to_string());
            if embed_depth >= MAX_SYNCED_RECURSION_DEPTH || visited.contains(page_id) {
                return;
            }
            let Some(target_snap) = dir.doc_snapshot(&EditorDocId::from(page_id.as_str())) else {
                return;
            };
            let Some(root) = &target_snap.root else {
                return;
            };
            visited.insert(page_id.clone());
            let mut preview_nodes: Vec<&BlockNode> = Vec::new();
            for child in &root.children {
                if child.is_edgeless_only() {
                    continue;
                }
                match &child.content {
                    BlockContent::Note { hidden: true, .. } => continue,
                    BlockContent::Note { .. } => {
                        preview_nodes.extend(child.children.iter());
                    }
                    _ => preview_nodes.push(child),
                }
            }
            hash_synced_images(
                &preview_nodes,
                images,
                dir,
                page_id,
                embed_depth + 1,
                &visited,
                hasher,
            );
        }
        _ => {}
    }
}

fn hash_synced_images(
    nodes: &[&BlockNode],
    images: &HashMap<String, ImageSlot>,
    dir: &dyn WorkspaceDocDirectory,
    doc_id: &str,
    embed_depth: usize,
    visited: &BTreeSet<String>,
    hasher: &mut Option<DefaultHasher>,
) {
    let mut collapsed_heading: Option<u8> = None;
    for &node in nodes {
        if let Some(level) = collapsed_heading {
            match node.heading_level() {
                Some(next) if next <= level => collapsed_heading = None,
                _ => continue,
            }
        }
        if node.is_edgeless_only() {
            continue;
        }
        hash_node_images(
            node,
            images,
            Some(dir),
            doc_id,
            embed_depth,
            visited,
            hasher,
        );
        let shows_children = match &node.content {
            BlockContent::List { collapsed, .. } => !collapsed,
            BlockContent::Paragraph {
                kind: ParagraphType::Text | ParagraphType::Quote,
                ..
            } => true,
            BlockContent::Paragraph { collapsed, .. } => !collapsed,
            BlockContent::Database(_) | BlockContent::Unknown(_) => false,
            _ => true,
        };
        if shows_children && !node.children.is_empty() {
            let children: Vec<&BlockNode> = node.children.iter().collect();
            hash_synced_images(&children, images, dir, doc_id, embed_depth, visited, hasher);
        }
        if let (
            Some(level),
            BlockContent::Paragraph {
                collapsed: true, ..
            },
        ) = (node.heading_level(), &node.content)
        {
            collapsed_heading = Some(level);
        }
    }
}

fn synced_doc_uses_any_image(
    page_id: &str,
    dir: Option<&dyn WorkspaceDocDirectory>,
    host_doc_id: &str,
    embed_depth: usize,
    visited_embeds: &BTreeSet<String>,
    dirty_sources: &BTreeSet<String>,
) -> bool {
    let Some(dir) = dir else {
        return false;
    };
    let mut visited = visited_embeds.clone();
    visited.insert(host_doc_id.to_string());
    if embed_depth >= MAX_SYNCED_RECURSION_DEPTH || visited.contains(page_id) {
        return false;
    }
    let Some(target_snap) = dir.doc_snapshot(&EditorDocId::from(page_id)) else {
        return false;
    };
    let Some(root) = &target_snap.root else {
        return false;
    };
    visited.insert(page_id.to_string());
    for node in root.walk() {
        if node.is_edgeless_only() {
            continue;
        }
        match &node.content {
            BlockContent::Image { source_id, .. } if dirty_sources.contains(source_id) => {
                return true;
            }
            BlockContent::EmbedSyncedDoc { page_id, .. }
                if synced_doc_uses_any_image(
                    page_id,
                    Some(dir),
                    &target_snap.doc_id,
                    embed_depth + 1,
                    &visited,
                    dirty_sources,
                ) =>
            {
                return true;
            }
            BlockContent::EmbedLinkedDoc { page_id, style, .. }
                if style == "vertical"
                    && vertical_preview_uses_any_image(page_id, Some(dir), dirty_sources) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Whether a `vertical` card to `page_id` previews an image of `dirty_sources`.
fn vertical_preview_uses_any_image(
    page_id: &str,
    dir: Option<&dyn WorkspaceDocDirectory>,
    dirty_sources: &BTreeSet<String>,
) -> bool {
    dir.and_then(|dir| dir.doc_snapshot(&EditorDocId::from(page_id)))
        .is_some_and(|target| {
            vertical_preview_nodes(&target).iter().any(|previewed| {
                matches!(&previewed.content, BlockContent::Image { source_id, .. }
                    if dirty_sources.contains(source_id))
            })
        })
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
    let visited = BTreeSet::new();

    fn visit_nodes(
        nodes: &[BlockNode],
        in_callout: bool,
        doc_id: &str,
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
                BlockContent::EmbedSyncedDoc { page_id, .. }
                    if synced_doc_uses_any_image(
                        page_id,
                        doc_directory,
                        doc_id,
                        0,
                        visited,
                        dirty_sources,
                    ) =>
                {
                    affected.insert(node.id.clone());
                    *can_fast_patch = false;
                }
                BlockContent::EmbedLinkedDoc { page_id, style, .. }
                    if style == "vertical"
                        && vertical_preview_uses_any_image(
                            page_id,
                            doc_directory,
                            dirty_sources,
                        ) =>
                {
                    affected.insert(node.id.clone());
                    *can_fast_patch = false;
                }
                _ => {}
            }
            if !node.children.is_empty() {
                let child_in_callout =
                    in_callout || matches!(node.content, BlockContent::Callout { .. });
                visit_nodes(
                    &node.children,
                    child_in_callout,
                    doc_id,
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
                &snapshot.doc_id,
                doc_directory,
                &visited,
                dirty_sources,
                &mut affected,
                &mut can_fast_patch,
            ),
            _ => visit_nodes(
                std::slice::from_ref(child),
                false,
                &snapshot.doc_id,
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
            super::Prim::Rich { layout, .. } => {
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
            }
            super::Prim::Text { layout, .. } => {
                texts.push(
                    layout
                        .pieces
                        .iter()
                        .map(|p| p.shaped.text.as_ref())
                        .collect::<String>(),
                );
            }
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

    use blocksuite_playground_doc::read::{
        NoteDisplayMode, PageSnapshot, TableCell, TableColumn, TableData, TableRow,
    };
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
        let visited = BTreeSet::new();
        assert_eq!(
            block_doc_display_signature(&plain, &dir, "host", 0, &visited),
            None
        );
        let sig_before = block_doc_display_signature(&synced_block, &dir, "host", 0, &visited);
        assert!(sig_before.is_some());

        dir.set_doc_display(
            EditorDocId::new("target"),
            EditorDocDisplay {
                mode: EditorDocMode::Edgeless,
                journal: Some(JournalDay::Past),
            },
        );
        let sig_after_display =
            block_doc_display_signature(&synced_block, &dir, "host", 0, &visited);
        assert_ne!(sig_before, sig_after_display);

        dir.upsert(EditorDocSummary {
            id: EditorDocId::new("target"),
            title: "Renamed Target".into(),
            mode: EditorDocMode::Edgeless,
            updated_at_ms: 2,
        });
        let sig_after_title = block_doc_display_signature(&synced_block, &dir, "host", 0, &visited);
        assert_ne!(sig_after_display, sig_after_title);
        assert_eq!(
            block_doc_display_signature(&plain, &dir, "host", 0, &visited),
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
        let visited = BTreeSet::new();
        let sig = |dir: &InMemoryDocDirectory| {
            block_doc_display_signature(&synced, dir, "a", 0, &visited)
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
        let loading = block_image_signature(&synced, &images, Some(&dir), "a", 0, &visited);
        assert!(loading.is_some());
    }
}
