//! Edgeless note/block property readers, spatial block collection, and note-header indexing.

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use blocksuite_playground_doc::read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot};
use serde_json::Value as JsonValue;
use ui::{BorderStyle, Hsla};

use crate::{
    edgeless::{SurfaceCardRegistry, parse_xywh},
    theme::PlaygroundTheme,
};

use super::{CARD_RADIUS, embed_synced_pre_fold_height};

/// A root Note that can carry a header: its position in `root.children` and its id hash.
#[derive(Clone, Copy)]
pub struct NoteHeaderEntry {
    pub child_index: usize,
    pub id_hash: u64,
}

/// A surface `embed-synced-doc` block: the page it shows and its id hash.
pub struct EmbedHeaderEntry {
    pub target_page_id: String,
    pub id_hash: u64,
    pub folded: bool,
}

/// Header index of one page snapshot. `sync` rebuilds it only when the document epoch, the
/// page, the document revision, or the snapshot allocation changes. The held `Weak` keeps the
/// allocation alive, so a later snapshot can never reuse the address of the indexed one.
#[derive(Default)]
pub struct NoteHeaderIndexCache {
    source: Option<(u64, String, u64, Option<Weak<PageSnapshot>>)>,
    first_page_note: Option<usize>,
    notes: HashMap<String, NoteHeaderEntry>,
    surface_embeds: HashMap<String, EmbedHeaderEntry>,
}

impl NoteHeaderIndexCache {
    pub fn clear(&mut self) {
        self.source = None;
        self.first_page_note = None;
        self.notes.clear();
        self.surface_embeds.clear();
    }

    pub fn drop_snapshot_weak(&mut self) {
        if let Some((_, _, _, weak)) = &mut self.source {
            *weak = None;
        }
    }

    pub(in crate::edgeless) fn advance_doc_rev_if_detached(
        &mut self,
        from_doc_rev: u64,
        to_doc_rev: u64,
    ) {
        if let Some((_, _, rev, None)) = &mut self.source
            && *rev == from_doc_rev
        {
            *rev = to_doc_rev;
        }
    }

    pub fn sync(&mut self, doc_epoch: u64, page_id: &str, doc_rev: u64, snap: &Arc<PageSnapshot>) {
        if let Some((epoch, page, rev, weak)) = &mut self.source
            && (*epoch, page.as_str(), *rev) == (doc_epoch, page_id, doc_rev)
            && weak
                .as_ref()
                .is_none_or(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(snap)))
        {
            if weak.is_none() {
                *weak = Some(Arc::downgrade(snap));
            }
            return;
        }
        self.first_page_note = None;
        self.notes.clear();
        self.surface_embeds.clear();
        for (child_index, node) in snap.root.iter().flat_map(|r| r.children.iter().enumerate()) {
            match &node.content {
                BlockContent::Note { .. } => {
                    if !node.is_edgeless_only() {
                        self.first_page_note.get_or_insert(child_index);
                    }
                    let entry = NoteHeaderEntry {
                        child_index,
                        id_hash: fnv1a_64(&node.id),
                    };
                    self.notes.insert(node.id.clone(), entry);
                }
                BlockContent::Surface { .. } => {
                    for child in &node.children {
                        if let BlockContent::EmbedSyncedDoc { page_id, .. } = &child.content {
                            let entry = EmbedHeaderEntry {
                                target_page_id: page_id.clone(),
                                id_hash: fnv1a_64(&child.id),
                                folded: embed_synced_pre_fold_height(child).is_some(),
                            };
                            self.surface_embeds.insert(child.id.clone(), entry);
                        }
                    }
                }
                _ => {}
            }
        }
        self.source = Some((
            doc_epoch,
            page_id.to_owned(),
            doc_rev,
            Some(Arc::downgrade(snap)),
        ));
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.surface_embeds.is_empty()
    }

    pub fn first_page_note(&self) -> Option<usize> {
        self.first_page_note
    }

    pub fn note(&self, id: &str) -> Option<NoteHeaderEntry> {
        self.notes.get(id).copied()
    }

    pub fn surface_embed(&self, id: &str) -> Option<&EmbedHeaderEntry> {
        self.surface_embeds.get(id)
    }
}

/// 64-bit FNV-1a hash, stable across runs and targets.
fn fnv1a_64(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

pub(in crate::edgeless) fn is_spatial_surface_block(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::Image { .. }
            | BlockContent::Attachment { .. }
            | BlockContent::Bookmark { .. }
            | BlockContent::EmbedLinkedDoc { .. }
            | BlockContent::EmbedSyncedDoc { .. }
            | BlockContent::ExternalEmbed { .. }
    ) && node
        .props
        .get("prop:xywh")
        .and_then(JsonValue::as_str)
        .and_then(parse_xywh)
        .is_some()
}

/// Whether `node` is an eligible registered custom surface card leaf block.
///
/// Callers must only invoke this on direct children of `BlockContent::Surface` under the current
/// page root (never on `affine:page` direct children, `affine:note` children, or detached blocks).
pub fn is_registered_surface_card(node: &BlockNode, surface_cards: &SurfaceCardRegistry) -> bool {
    if !matches!(node.content, BlockContent::Unknown(_))
        || !node.children.is_empty()
        || !surface_cards.contains(&node.flavour)
    {
        return false;
    }
    let Some(rect) = node
        .props
        .get("prop:xywh")
        .and_then(JsonValue::as_str)
        .and_then(parse_xywh)
    else {
        return false;
    };
    if !rect.w.is_finite() || !rect.h.is_finite() || rect.w <= 0.0 || rect.h <= 0.0 {
        return false;
    }
    match node.props.get("prop:scale") {
        None => true,
        Some(v) => v.as_f64().is_some_and(|s| s.is_finite() && s > 0.0),
    }
}

/// Collect spatial blocks (`Frame`, Edgeless-visible `Note`, `EdgelessText`, positioned surface
/// embed/image blocks, and registered `affine:surface`-direct surface card leaf blocks).
pub fn spatial_blocks_with<'a>(
    root: &'a BlockNode,
    surface_cards: &SurfaceCardRegistry,
) -> Vec<&'a BlockNode> {
    let mut out = Vec::new();
    for child in &root.children {
        match &child.content {
            BlockContent::Surface { .. } => {
                for sub in &child.children {
                    if is_spatial_block(sub) || is_registered_surface_card(sub, surface_cards) {
                        out.push(sub);
                    }
                }
            }
            _ if is_spatial_block(child) => out.push(child),
            _ => {}
        }
    }
    out
}

/// Collect built-in spatial blocks (`Frame`, Edgeless-visible `Note`, `EdgelessText`, and
/// positioned surface embed/image blocks) from `root.children` and `BlockContent::Surface` children.
pub fn spatial_blocks(root: &BlockNode) -> Vec<&BlockNode> {
    let mut out = Vec::new();
    for child in &root.children {
        match &child.content {
            BlockContent::Surface { .. } => {
                for sub in &child.children {
                    if is_spatial_block(sub) {
                        out.push(sub);
                    }
                }
            }
            _ if is_spatial_block(child) => out.push(child),
            _ => {}
        }
    }
    out
}

fn is_spatial_block(node: &BlockNode) -> bool {
    match &node.content {
        BlockContent::Frame { .. } | BlockContent::EdgelessText { .. } => true,
        BlockContent::Note {
            display_mode,
            hidden: false,
            ..
        } => *display_mode != NoteDisplayMode::DocOnly,
        _ => is_spatial_surface_block(node),
    }
}

fn edgeless_prop<'a>(
    node: &'a BlockNode,
    flat_key: &str,
    nested: &[&str],
) -> Option<&'a JsonValue> {
    if let Some(v) = node.props.get(flat_key) {
        return Some(v);
    }
    let mut cur = node.props.get("prop:edgeless")?;
    for seg in nested {
        cur = cur.get(*seg)?;
    }
    Some(cur)
}

pub fn note_scale(node: &BlockNode) -> f32 {
    edgeless_prop(node, "prop:edgeless.scale", &["scale"])
        .and_then(JsonValue::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0)
        .clamp(0.1, 10.0)
}

pub fn note_collapse(node: &BlockNode) -> bool {
    edgeless_prop(node, "prop:edgeless.collapse", &["collapse"])
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
}

pub fn note_collapsed_height(node: &BlockNode) -> Option<f64> {
    edgeless_prop(node, "prop:edgeless.collapsedHeight", &["collapsedHeight"])
        .and_then(JsonValue::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

pub fn note_border_style(node: &BlockNode) -> Option<(BorderStyle, f32)> {
    let style = edgeless_prop(
        node,
        "prop:edgeless.style.borderStyle",
        &["style", "borderStyle"],
    )
    .and_then(JsonValue::as_str)
    .unwrap_or("none");
    let border_style = match style {
        "solid" => BorderStyle::Solid,
        "dash" | "dashed" => BorderStyle::Dashed,
        _ => return None,
    };
    let size = edgeless_prop(
        node,
        "prop:edgeless.style.borderSize",
        &["style", "borderSize"],
    )
    .and_then(JsonValue::as_f64)
    .map(|v| v as f32)
    .filter(|v| v.is_finite() && *v >= 0.0)
    .unwrap_or(4.0);
    if size <= 0.0 {
        None
    } else {
        Some((border_style, size))
    }
}

pub fn note_border_radius(node: &BlockNode) -> f32 {
    edgeless_prop(
        node,
        "prop:edgeless.style.borderRadius",
        &["style", "borderRadius"],
    )
    .and_then(JsonValue::as_f64)
    .map(|v| v as f32)
    .filter(|v| v.is_finite() && *v >= 0.0)
    .unwrap_or(CARD_RADIUS)
}

pub fn note_shadow_type(node: &BlockNode) -> &str {
    edgeless_prop(
        node,
        "prop:edgeless.style.shadowType",
        &["style", "shadowType"],
    )
    .and_then(JsonValue::as_str)
    .unwrap_or("--affine-note-shadow-box")
}

/// Resolve a BlockSuite `{ light, dark }` color map or string color token against `theme`.
pub fn resolve_edgeless_color(value: &JsonValue, theme: PlaygroundTheme) -> Option<Hsla> {
    let raw = match value {
        JsonValue::String(s) => s.as_str(),
        JsonValue::Object(map) => {
            let key = match theme {
                PlaygroundTheme::Light => "light",
                PlaygroundTheme::Dark => "dark",
            };
            map.get(key)
                .and_then(JsonValue::as_str)
                .or_else(|| map.get("normal").and_then(JsonValue::as_str))?
        }
        _ => return None,
    };
    if raw.eq_ignore_ascii_case("transparent") || raw.is_empty() {
        return Some(Hsla::transparent_black());
    }
    theme.css_color(raw)
}

pub fn prop_f32(node: &BlockNode, key: &str, default: f32) -> f32 {
    node.props
        .get(key)
        .and_then(JsonValue::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

pub fn prop_bool(node: &BlockNode, key: &str, default: bool) -> bool {
    node.props
        .get(key)
        .and_then(JsonValue::as_bool)
        .unwrap_or(default)
}

/// Extract the container-level `prop:color` override for an `affine:edgeless-text` node.
pub(in crate::edgeless) fn edgeless_text_color_override(
    node: &BlockNode,
    theme: PlaygroundTheme,
) -> Option<Hsla> {
    node.props
        .get("prop:color")
        .and_then(|v| resolve_edgeless_color(v, theme))
        .filter(|c| !c.is_transparent())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn note_header_snapshot(
        notes: impl IntoIterator<Item = (String, NoteDisplayMode)>,
    ) -> Arc<PageSnapshot> {
        Arc::new(PageSnapshot {
            doc_id: "doc".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: Some(2),
                props: BTreeMap::new(),
                content: BlockContent::Page {
                    title: blocksuite_playground_doc::read::RichText::default(),
                },
                children: notes
                    .into_iter()
                    .map(|(id, display_mode)| BlockNode {
                        id,
                        flavour: "affine:note".into(),
                        version: Some(1),
                        props: BTreeMap::new(),
                        content: BlockContent::Note {
                            display_mode,
                            xywh: "[0,0,100,100]".into(),
                            background: JsonValue::Null,
                            hidden: false,
                        },
                        children: Vec::new(),
                    })
                    .collect(),
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        })
    }

    #[test]
    fn note_header_index_matches_linear_page_note_lookup_after_display_mode_changes() {
        use NoteDisplayMode::{Both, DocOnly, EdgelessOnly};

        let mut cache = NoteHeaderIndexCache::default();
        for (rev, (early, late, expected)) in [
            (EdgelessOnly, EdgelessOnly, None),
            (EdgelessOnly, Both, Some(999)),
            (DocOnly, Both, Some(400)),
            (EdgelessOnly, Both, Some(999)),
            (EdgelessOnly, EdgelessOnly, None),
        ]
        .into_iter()
        .enumerate()
        {
            let snap = note_header_snapshot((0..1_000).map(|i| {
                let mode = match i {
                    400 => early,
                    999 => late,
                    _ => EdgelessOnly,
                };
                (i.to_string(), mode)
            }));
            let linear = snap.root.as_ref().and_then(|root| {
                root.children.iter().position(|node| {
                    matches!(node.content, BlockContent::Note { .. }) && !node.is_edgeless_only()
                })
            });
            assert_eq!(linear, expected);
            for _ in 0..2 {
                cache.sync(0, "p", rev as u64, &snap);
                assert_eq!(cache.first_page_note(), linear);
            }
        }
    }

    #[test]
    fn note_header_index_rebuilds_only_for_a_new_epoch_page_revision_or_snapshot() {
        let first = note_header_snapshot([("a".into(), NoteDisplayMode::Both)]);
        let other = note_header_snapshot([("b".into(), NoteDisplayMode::Both)]);
        // (epoch, page, revision, snapshot, indexed note, index kept)
        let steps: [(u64, &str, u64, &Arc<PageSnapshot>, &str, bool); 6] = [
            (0, "p", 1, &first, "a", false),
            (0, "p", 1, &first, "a", true),
            // Another allocation under the same epoch, page, and revision rebuilds it.
            (0, "p", 1, &other, "b", false),
            (1, "p", 1, &other, "b", false),
            (1, "q", 1, &other, "b", false),
            (1, "q", 2, &other, "b", false),
        ];
        let mut cache = NoteHeaderIndexCache::default();
        let marker = NoteHeaderEntry {
            child_index: usize::MAX,
            id_hash: 0,
        };
        for (step, (epoch, page, rev, snap, note, kept)) in steps.into_iter().enumerate() {
            cache.notes.insert("marker".into(), marker);
            cache.sync(epoch, page, rev, snap);
            assert_eq!(cache.note("marker").is_some(), kept, "step {step}");
            let entry = cache
                .note(note)
                .unwrap_or_else(|| panic!("step {step}: {note}"));
            assert_eq!(entry.child_index, 0, "step {step}");
            assert_eq!(entry.id_hash, fnv1a_64(note), "step {step}");
            assert!(cache.surface_embed(note).is_none(), "step {step}");
        }
        assert_eq!(fnv1a_64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64("a"), 0xaf63_dc4c_8601_ec8c);
    }
}
