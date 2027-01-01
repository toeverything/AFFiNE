//! Searchable snapshot projection for [`super::cache::SnapshotReadCache`].

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

use serde_json::Value as JsonValue;

use crate::{
    schema::{ListType, ParagraphType, UnknownBlock},
    session::PageDocSession,
};

use super::{
    BlockContent, BlockNode, DatabaseCellValue, DatabaseData, DatabaseRow, MAX_BLOCK_DEPTH,
    NoteDisplayMode, PageSnapshot, RichText, TableCell, TableData,
    assembled_paths::AssembledPaths,
    cache::LeafMap,
    cache_assemble::{CachedLeafBlock, leaf_content},
};

fn plain_rich_text(rich: &RichText) -> RichText {
    RichText {
        plain: rich.plain.clone(),
        delta: Vec::new(),
    }
}

fn project_database_searchable<'a>(
    leaves: &'a LeafMap,
    assembled: Option<&'a PageSnapshot>,
    assembled_paths: &AssembledPaths,
    id: &'a str,
    leaf: &'a CachedLeafBlock,
    depth: usize,
    visited: &mut HashSet<&'a str>,
) -> Result<DatabaseData, ()> {
    let mut rows = Vec::new();
    if depth < MAX_BLOCK_DEPTH {
        for cid in leaf.children() {
            let Some((child_id, child_leaf)) = leaves.get_key_value(cid.as_str()) else {
                continue;
            };
            if !visited.insert(child_id.as_str()) {
                continue;
            }
            if depth + 1 < MAX_BLOCK_DEPTH {
                for gid in child_leaf.children() {
                    visit_searchable_cached(
                        leaves,
                        assembled,
                        assembled_paths,
                        gid,
                        depth + 2,
                        false,
                        visited,
                    )?;
                }
            }
            let child_content =
                leaf_content(leaves, assembled, assembled_paths, child_id).ok_or(())?;
            let title = match child_content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    plain_rich_text(text)
                }
                _ => RichText::default(),
            };
            rows.push(DatabaseRow {
                row_id: child_id.clone(),
                title,
                created_at: None,
            });
        }
    }
    let BlockContent::Database(db) =
        leaf_content(leaves, assembled, assembled_paths, id).ok_or(())?
    else {
        return Ok(DatabaseData {
            rows,
            ..DatabaseData::default()
        });
    };
    let cells = db
        .cells
        .iter()
        .map(|(key, value)| {
            let projected = match value {
                DatabaseCellValue::RichText(rt) => DatabaseCellValue::RichText(plain_rich_text(rt)),
                other => other.clone(),
            };
            (key.clone(), projected)
        })
        .collect();
    Ok(DatabaseData {
        title: plain_rich_text(&db.title),
        columns: db.columns.clone(),
        rows,
        cells,
        views: Vec::new(),
    })
}

fn project_content_searchable(content: &BlockContent) -> BlockContent {
    match content {
        BlockContent::Divider | BlockContent::Bookmark { .. } | BlockContent::Latex { .. } => {
            content.clone()
        }
        BlockContent::Table(table) => BlockContent::Table(TableData {
            rows: table.rows.clone(),
            columns: table.columns.clone(),
            cells: table
                .cells
                .iter()
                .map(|(key, cell)| {
                    (
                        key.clone(),
                        TableCell {
                            text: plain_rich_text(&cell.text),
                        },
                    )
                })
                .collect(),
        }),
        BlockContent::Page { title } => BlockContent::Page {
            title: plain_rich_text(title),
        },
        BlockContent::Note {
            display_mode,
            hidden,
            ..
        } => BlockContent::Note {
            display_mode: *display_mode,
            xywh: String::new(),
            background: JsonValue::Null,
            hidden: *hidden,
        },
        BlockContent::Paragraph { text, .. } => BlockContent::Paragraph {
            kind: ParagraphType::Text,
            text: plain_rich_text(text),
            collapsed: false,
            text_align: None,
        },
        BlockContent::List { text, .. } => BlockContent::List {
            kind: ListType::Bulleted,
            checked: false,
            collapsed: false,
            text: plain_rich_text(text),
            order: None,
            numbered_index: None,
            text_align: None,
        },
        BlockContent::Code { text, caption, .. } => BlockContent::Code {
            language: String::new(),
            wrap: false,
            text: text.clone(),
            caption: caption.clone(),
        },
        BlockContent::Image { caption, .. } => BlockContent::Image {
            source_id: String::new(),
            width: None,
            height: None,
            caption: caption.clone(),
            text_align: None,
        },
        BlockContent::Callout { text, .. } => BlockContent::Callout {
            icon: String::new(),
            text: plain_rich_text(text),
            background_color: None,
        },
        BlockContent::Attachment {
            name,
            mime_type,
            caption,
            embed,
            ..
        } => BlockContent::Attachment {
            name: name.clone(),
            size: 0,
            mime_type: mime_type.clone(),
            source_id: String::new(),
            caption: caption.clone(),
            embed: *embed,
        },
        BlockContent::EmbedLinkedDoc { caption, .. } => BlockContent::EmbedLinkedDoc {
            page_id: String::new(),
            style: "horizontal".into(),
            caption: caption.clone(),
        },
        BlockContent::EmbedSyncedDoc { caption, .. } => BlockContent::EmbedSyncedDoc {
            page_id: String::new(),
            caption: caption.clone(),
        },
        BlockContent::SurfaceRef { caption, .. } => BlockContent::SurfaceRef {
            reference: String::new(),
            ref_flavour: "affine:frame".into(),
            caption: caption.clone(),
        },
        BlockContent::ExternalEmbed {
            kind,
            url,
            title,
            description,
            caption,
            ..
        } => BlockContent::ExternalEmbed {
            kind: *kind,
            url: url.clone(),
            title: title.clone(),
            description: description.clone(),
            html: None,
            caption: caption.clone(),
        },
        BlockContent::Surface { .. }
        | BlockContent::Frame { .. }
        | BlockContent::EdgelessText { .. }
        | BlockContent::Database(_) => BlockContent::Divider,
        BlockContent::Transcription(_) => BlockContent::Transcription(Default::default()),
        BlockContent::Unknown(unknown) => BlockContent::Unknown(UnknownBlock {
            id: unknown.id.clone(),
            flavour: unknown.flavour.clone(),
            version: None,
            children: Vec::new(),
            prop_keys: Vec::new(),
        }),
    }
}

fn visit_searchable_cached<'a>(
    leaves: &'a LeafMap,
    assembled: Option<&'a PageSnapshot>,
    assembled_paths: &AssembledPaths,
    id: &'a str,
    depth: usize,
    mut keep: bool,
    visited: &mut HashSet<&'a str>,
) -> Result<Option<BlockNode>, ()> {
    let Some((stored_id, leaf)) = leaves.get_key_value(id) else {
        return Ok(None);
    };
    if depth > MAX_BLOCK_DEPTH || !visited.insert(stored_id.as_str()) {
        return Ok(None);
    }
    let mut content = BlockContent::Divider;
    let mut walk = true;
    if keep {
        match leaf.flavour() {
            "affine:surface" | "affine:frame" | "affine:edgeless-text" => keep = false,
            "affine:database" => {
                content = BlockContent::Database(project_database_searchable(
                    leaves,
                    assembled,
                    assembled_paths,
                    stored_id,
                    leaf,
                    depth,
                    visited,
                )?);
                walk = false;
            }
            _ => {
                let raw_content =
                    leaf_content(leaves, assembled, assembled_paths, stored_id).ok_or(())?;
                content = project_content_searchable(raw_content);
                keep = !matches!(
                    content,
                    BlockContent::Unknown(_)
                        | BlockContent::Note { hidden: true, .. }
                        | BlockContent::Note {
                            display_mode: NoteDisplayMode::EdgelessOnly,
                            ..
                        }
                );
            }
        }
    }
    let keep_children = keep && !content.attachment_hides_children();
    let mut children = Vec::new();
    if walk && depth < MAX_BLOCK_DEPTH {
        for cid in leaf.children() {
            if let Some(child) = visit_searchable_cached(
                leaves,
                assembled,
                assembled_paths,
                cid,
                depth + 1,
                keep_children,
                visited,
            )? {
                children.push(child);
            }
        }
    }
    if matches!(content, BlockContent::Attachment { .. }) {
        super::transcription::retain_active_transcription(&content, &mut children);
    }
    Ok(keep.then(|| BlockNode {
        id: stored_id.clone(),
        flavour: leaf.flavour().to_owned(),
        version: None,
        content,
        props: BTreeMap::new(),
        children,
    }))
}

pub(super) fn assemble_searchable_snapshot(
    page: &PageDocSession,
    leaves: &LeafMap,
    page_block_ids: &BTreeSet<String>,
    assembled: Option<&PageSnapshot>,
    assembled_paths: &AssembledPaths,
) -> Option<PageSnapshot> {
    let mut visited: HashSet<&str> = HashSet::with_capacity(leaves.len());
    let root = match page_block_ids
        .iter()
        .find(|id| leaves.contains_key(id.as_str()))
        .map(String::as_str)
    {
        Some(id) => visit_searchable_cached(
            leaves,
            assembled,
            assembled_paths,
            id,
            0,
            true,
            &mut visited,
        )
        .ok()?,
        None => None,
    };
    Some(PageSnapshot {
        doc_id: page.guid().to_string(),
        root,
        detached: Vec::new(),
        surface_ref_registration: Arc::default(),
        lookup: Default::default(),
    })
}
