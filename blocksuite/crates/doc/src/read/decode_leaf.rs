use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use serde_json::Value as JsonValue;
use y_octo::{Any, Id, SessionReadValue, TypeIdentity, TypeTarget};

use crate::{DocError, DocResult, session::PageDocSession};

use super::{
    BlockContent, BlockLookup, BlockNode, MAX_BLOCK_DEPTH, PageSnapshot, RawBlock,
    assembled_paths::{AssembledPaths, DEAD, TOP_ROOT},
    block_lookup::{
        TRIM_SURFACE_ELEMENTS, TrimmedPropsMeta, standard_trimmed_mask, trimmed_prop_bit,
    },
    cache::{LeafMap, SnapshotReadCache, snapshot_reader},
    cache_assemble::{
        CachedLeafBlock, CachedSurfaceElements, LeafPayload, OwnedLeafPayload,
        assign_numbered_indices, build_database_rows, decode_surface_element,
        reset_derived_content_fields, surface_has_mindmap,
    },
    content_summary::RootContentSummary,
    heading::{
        boolean, number, parse_list_type, parse_paragraph_type, str_ref, string, text_align,
    },
    rich_blocks::skip_prop_export,
};

pub(super) fn finite_f64_to_i64(value: f64) -> Option<i64> {
    // `i64::MIN as f64` is exact (-2^63). `i64::MAX as f64` rounds up to 2^63.
    if value.is_finite() && value >= (i64::MIN as f64) && value < (i64::MAX as f64) {
        Some(value as i64)
    } else {
        None
    }
}

pub(super) fn any_as_i64(any: &Any) -> Option<i64> {
    match any {
        Any::Integer(value) => Some(i64::from(*value)),
        Any::BigInt64(value) => Some(*value),
        Any::Float32(value) => finite_f64_to_i64(f64::from(value.0)),
        Any::Float64(value) => finite_f64_to_i64(value.0),
        _ => None,
    }
}

#[derive(Default)]
struct BlockFields {
    flavour: String,
    version: Option<i64>,
    children: Vec<String>,
    irregular_children: bool,
    sys_created_at: Option<i64>,
    extracted_indices: [Option<usize>; 3],
}

impl BlockFields {
    fn read(page: &PageDocSession, entries: &mut [(String, SessionReadValue)]) -> DocResult<Self> {
        let mut fields = Self::default();
        let (mut flavour_idx, mut version_idx, mut children_idx) = (None, None, None);
        for (idx, (key, value)) in entries.iter().enumerate() {
            match (key.as_str(), value) {
                ("sys:flavour", SessionReadValue::Any(Any::String(_))) => flavour_idx = Some(idx),
                ("sys:version", SessionReadValue::Any(_)) => version_idx = Some(idx),
                ("sys:children", SessionReadValue::Array(_)) => children_idx = Some(idx),
                ("sys:createdAt", SessionReadValue::Any(any)) => {
                    fields.sys_created_at = any_as_i64(any);
                }
                _ => {}
            }
        }
        fields.extracted_indices = [flavour_idx, version_idx, children_idx];
        if let Some(idx) = flavour_idx
            && let SessionReadValue::Any(Any::String(flavour)) = &mut entries[idx].1
        {
            fields.flavour = std::mem::take(flavour);
        }
        if let Some(idx) = version_idx
            && let SessionReadValue::Any(any) = &entries[idx].1
        {
            fields.version = any_as_i64(any);
        }
        if let Some(idx) = children_idx
            && let SessionReadValue::Array(array) = &entries[idx].1
        {
            let items = page
                .inner()
                .read_array(&TypeTarget::Identity(array.clone()))?;
            fields.children.reserve_exact(items.len());
            for item in items {
                if let SessionReadValue::Any(Any::String(child)) = item {
                    fields.children.push(child);
                } else {
                    fields.irregular_children = true;
                }
            }
        }
        Ok(fields)
    }

    fn into_raw(self, entries: Vec<(String, SessionReadValue)>) -> RawBlock {
        let mut ordered_entries = BTreeMap::new();
        for (idx, (key, value)) in entries.into_iter().enumerate() {
            if self.extracted_indices.contains(&Some(idx)) {
                continue;
            }
            ordered_entries.insert(key, value);
        }
        RawBlock {
            flavour: self.flavour,
            version: self.version.unwrap_or_default(),
            has_version: self.version.is_some(),
            children: self.children,
            irregular_children: self.irregular_children,
            entries: ordered_entries,
        }
    }
}

pub(super) fn read_raw_block(page: &PageDocSession, identity: TypeIdentity) -> DocResult<RawBlock> {
    let mut entries = page.inner().read_map(&TypeTarget::Identity(identity))?;
    Ok(BlockFields::read(page, &mut entries)?.into_raw(entries))
}

#[derive(Clone, Copy)]
enum SimpleFlavour {
    Paragraph,
    List,
    Divider,
    Code,
    Latex,
}

impl SimpleFlavour {
    fn parse(flavour: &str) -> Option<Self> {
        match flavour {
            "affine:paragraph" => Some(Self::Paragraph),
            "affine:list" => Some(Self::List),
            "affine:divider" => Some(Self::Divider),
            "affine:code" => Some(Self::Code),
            "affine:latex" => Some(Self::Latex),
            _ => None,
        }
    }
}

#[cfg(test)]
std::thread_local! {
    pub(super) static TEST_FAIL_DECODE_BLOCK_ID: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn decode_leaf_parts(
    page: &PageDocSession,
    block_id: &str,
    identity: TypeIdentity,
) -> DocResult<(CachedLeafBlock, OwnedLeafPayload, String)> {
    #[cfg(test)]
    if TEST_FAIL_DECODE_BLOCK_ID.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_deref() == Some(block_id) {
            *slot = None;
            true
        } else {
            false
        }
    }) {
        return Err(DocError::InvalidState("injected decode error".into()));
    }
    let mut entries = page.inner().read_map(&TypeTarget::Identity(identity))?;
    let fields = BlockFields::read(page, &mut entries)?;
    let mut props = BTreeMap::new();
    let mut trimmed_flags = 0;
    let (fields, content, surface) = if let Some(kind) = SimpleFlavour::parse(&fields.flavour) {
        let content = decode_simple_content(
            page,
            kind,
            &fields.flavour,
            &mut entries,
            &mut props,
            &mut trimmed_flags,
        )?;
        (fields, content, None)
    } else {
        let sys_created_at = fields.sys_created_at;
        let raw = fields.into_raw(entries);
        for (key, value) in &raw.entries {
            if !key.starts_with("prop:") {
                continue;
            }
            if let Some(bit) = trimmed_prop_bit(&raw.flavour, key, value) {
                trimmed_flags |= bit;
            } else if !skip_prop_export(&raw.flavour, key, value) {
                props.insert(key.clone(), page.export_y_value(value)?);
            }
        }
        let (content, surface) = if raw.flavour == "affine:surface" {
            let (content, surface, trimmed_elements) = decode_surface_prop_elements(
                page,
                block_id,
                raw.entries.get("prop:elements"),
                &mut props,
            )?;
            if trimmed_elements {
                trimmed_flags |= TRIM_SURFACE_ELEMENTS;
            }
            (content, surface)
        } else {
            (
                snapshot_reader(page).decode_leaf_content(block_id, &raw, &mut props)?,
                None,
            )
        };
        let fields = BlockFields {
            flavour: raw.flavour,
            version: raw.has_version.then_some(raw.version),
            children: raw.children,
            irregular_children: raw.irregular_children,
            sys_created_at,
            extracted_indices: [None; 3],
        };
        (fields, content, surface)
    };
    let leaf = CachedLeafBlock::new(
        &fields.flavour,
        fields.version,
        fields.children,
        fields.irregular_children,
        fields.sys_created_at,
        LeafPayload::InAssembled,
        surface,
        trimmed_flags,
    );
    Ok((leaf, OwnedLeafPayload { props, content }, fields.flavour))
}

pub(super) fn decode_leaf_block(
    page: &PageDocSession,
    block_id: &str,
    identity: TypeIdentity,
) -> DocResult<CachedLeafBlock> {
    let (mut leaf, payload, _flavour) = decode_leaf_parts(page, block_id, identity)?;
    leaf.payload = LeafPayload::Owned(Box::new(payload));
    Ok(leaf)
}

/// Load and assemble an uninitialized snapshot cache in one streaming pass.
///
/// Decodes single-author trees on demand during traversal. Normal payloads move
/// straight into `BlockNode` without intermediate `Box<OwnedLeafPayload>` boxes.
/// Returns `Ok(true)` after committing `cache.assembled`, or `Ok(false)` after
/// storing `Owned` leaves for standard assembly fallback.
pub(super) fn cold_load_and_assemble_snapshot(
    page: &PageDocSession,
    cache: &mut SnapshotReadCache,
) -> DocResult<bool> {
    cache.clear();
    let blocks = page.inner().read_map(page.blocks_target())?;
    let Some((client, root_idx)) = single_author_min_clock_root(&blocks) else {
        #[cfg(test)]
        {
            cache.cold_stream_fallbacks += 1;
        }
        populate_leaves_from_blocks(page, cache, blocks)?;
        return Ok(false);
    };

    let root_id = blocks[root_idx].0.clone();
    cache.leaves.reserve(blocks.len());
    for (id, value) in blocks {
        let SessionReadValue::Map(TypeIdentity::Item(item_id)) = value else {
            return Err(DocError::InvalidState(
                "non-map block in single-author cold load".into(),
            ));
        };
        cache
            .leaves
            .insert(id, CachedLeafBlock::cold_seed(item_id.clock));
    }

    let total_blocks = cache.leaves.len();
    cache.assembly_generation = cache.assembly_generation.wrapping_add(1);
    if cache.assembly_generation == 0 {
        for leaf in cache.leaves.values_mut() {
            leaf.visited_mark = 0;
        }
        cache.assembly_generation = 1;
    }
    let generation = cache.assembly_generation;
    let mut paths = AssembledPaths::with_capacity(total_blocks);
    let mut non_standard_flags = BTreeMap::new();
    let mut ctx = ColdStreamCtx {
        page,
        cache,
        client,
        generation,
        visited_count: 0,
        paths: &mut paths,
        non_standard_flags: &mut non_standard_flags,
        aborted: false,
        #[cfg(test)]
        direct_move_blocks: 0,
        #[cfg(test)]
        decoded_blocks: 0,
    };
    let root = stream_build_node(&mut ctx, &root_id, 0, (TOP_ROOT, 0))?;
    let aborted = ctx.aborted;
    let visited_count = ctx.visited_count;
    #[cfg(test)]
    let (direct_move_blocks, decoded_blocks) = (ctx.direct_move_blocks, ctx.decoded_blocks);

    let fast_ok = !aborted
        && root
            .as_ref()
            .is_some_and(|node| node.flavour == "affine:page")
        && cache.page_block_ids.len() == 1
        && visited_count == total_blocks
        && paths.len() == total_blocks;

    if fast_ok {
        let content_summary = root.as_ref().and_then(RootContentSummary::scan);
        let surface_ref_registration = page.surface_ref_registration();
        let snap = PageSnapshot {
            doc_id: page.guid().to_string(),
            root,
            detached: Vec::new(),
            surface_ref_registration,
            lookup: BlockLookup::with_trimmed_and_summary(
                TrimmedPropsMeta { non_standard_flags },
                content_summary,
            ),
        };
        cache.initialized = true;
        cache.assembled = Some(Arc::new(snap));
        cache.assembled_paths = paths;
        cache.assembled_dirty_blocks.clear();
        cache.assembled_full_rebuild = false;
        #[cfg(test)]
        {
            cache.cold_stream_hits += 1;
            cache.cold_stream_direct_move_blocks += direct_move_blocks;
            cache.cold_stream_decoded_blocks += decoded_blocks;
        }
        return Ok(true);
    }

    if let Some(partial_root) = root {
        reclaim_partial_node(partial_root, &mut cache.leaves);
    }
    let unconsumed: Vec<(String, u64)> = cache
        .leaves
        .iter()
        .filter(|(_, leaf)| leaf.visited_mark == 0)
        .filter_map(|(id, leaf)| leaf.seed_clock().map(|clock| (id.clone(), clock)))
        .collect();
    for (id, clock) in unconsumed {
        let leaf = decode_leaf_block(page, &id, TypeIdentity::Item(Id::new(client, clock)))?;
        cache.store_leaf(id, leaf);
    }
    cache.initialized = true;
    cache.assembled_full_rebuild = true;
    #[cfg(test)]
    {
        cache.cold_stream_fallbacks += 1;
        cache.cold_stream_decoded_blocks += decoded_blocks;
    }
    Ok(false)
}

fn single_author_min_clock_root(blocks: &[(String, SessionReadValue)]) -> Option<(u64, usize)> {
    let mut single_client: Option<u64> = None;
    let mut candidate: Option<(u64, usize)> = None;
    for (idx, (_, value)) in blocks.iter().enumerate() {
        let SessionReadValue::Map(TypeIdentity::Item(id)) = value else {
            return None;
        };
        match single_client {
            None => {
                single_client = Some(id.client);
                candidate = Some((id.clock, idx));
            }
            Some(client) if client == id.client => {
                if candidate.is_some_and(|(min_clock, _)| id.clock < min_clock) {
                    candidate = Some((id.clock, idx));
                }
            }
            Some(_) => return None,
        }
    }
    single_client.zip(candidate.map(|(_, idx)| idx))
}

fn populate_leaves_from_blocks(
    page: &PageDocSession,
    cache: &mut SnapshotReadCache,
    blocks: Vec<(String, SessionReadValue)>,
) -> DocResult {
    cache.leaves.reserve(blocks.len());
    for (id, value) in blocks {
        if let SessionReadValue::Map(ident) = value {
            let leaf = decode_leaf_block(page, &id, ident)?;
            cache.store_leaf(id, leaf);
        } else {
            cache.non_map_blocks.insert(id);
        }
    }
    cache.initialized = true;
    cache.assembled_full_rebuild = true;
    Ok(())
}

struct ColdStreamCtx<'a> {
    page: &'a PageDocSession,
    cache: &'a mut SnapshotReadCache,
    client: u64,
    generation: u16,
    visited_count: usize,
    paths: &'a mut AssembledPaths,
    non_standard_flags: &'a mut BTreeMap<String, u8>,
    aborted: bool,
    #[cfg(test)]
    direct_move_blocks: usize,
    #[cfg(test)]
    decoded_blocks: usize,
}

fn stream_build_node(
    ctx: &mut ColdStreamCtx<'_>,
    id: &str,
    depth: usize,
    position: (u32, usize),
) -> DocResult<Option<BlockNode>> {
    if depth > MAX_BLOCK_DEPTH {
        ctx.aborted = true;
        return Ok(None);
    }
    let Some(slot) = ctx.cache.leaves.get_mut(id) else {
        ctx.aborted = true;
        return Ok(None);
    };
    if slot.visited_mark == ctx.generation {
        ctx.aborted = true;
        return Ok(None);
    }
    let Some(clock) = slot.seed_clock() else {
        ctx.aborted = true;
        return Ok(None);
    };
    let identity = TypeIdentity::Item(Id::new(ctx.client, clock));
    let (mut leaf, payload, flavour) = decode_leaf_parts(ctx.page, id, identity)?;
    #[cfg(test)]
    {
        ctx.decoded_blocks += 1;
    }

    let is_page = flavour == "affine:page";
    let is_surface = flavour == "affine:surface";
    if (depth == 0 && !is_page) || (depth > 0 && is_page) {
        leaf.visited_mark = ctx.generation;
        leaf.payload = LeafPayload::Owned(Box::new(payload));
        *slot = leaf;
        if is_surface {
            ctx.cache.surface_ids.insert(id.to_owned());
        }
        if is_page {
            ctx.cache.page_block_ids.insert(id.to_owned());
        }
        ctx.visited_count += 1;
        ctx.aborted = true;
        return Ok(None);
    }

    let child_ids = leaf.take_children();
    let version = leaf.version();
    let trimmed_flags = leaf.trimmed_flags;
    let is_database = matches!(payload.content, BlockContent::Database(_));
    let (node_props, mut node_content) = if surface_has_mindmap(&payload.content) {
        let mut projected = payload.content.clone();
        super::mindmap_conflicts::project_mindmap_owners(&mut projected);
        let props = payload.props.clone();
        leaf.payload = LeafPayload::Owned(Box::new(payload));
        (props, projected)
    } else {
        leaf.payload = LeafPayload::InAssembled;
        #[cfg(test)]
        {
            ctx.direct_move_blocks += 1;
        }
        (payload.props, payload.content)
    };
    leaf.visited_mark = ctx.generation;
    *slot = leaf;

    if is_surface {
        ctx.cache.surface_ids.insert(id.to_owned());
    }
    if is_page {
        ctx.cache.page_block_ids.insert(id.to_owned());
    }
    if trimmed_flags != standard_trimmed_mask(&flavour) {
        ctx.non_standard_flags.insert(id.to_owned(), trimmed_flags);
    }
    ctx.visited_count += 1;

    let path_idx = u32::try_from(position.1)
        .ok()
        .and_then(|child_slot| ctx.paths.register(id.to_owned(), position.0, child_slot))
        .unwrap_or(DEAD);
    if path_idx == DEAD {
        ctx.aborted = true;
    }

    let mut children = Vec::new();
    let mut db_rows = Vec::new();
    if !child_ids.is_empty() {
        if !ctx.aborted {
            children.reserve_exact(child_ids.len());
            for child_id in &child_ids {
                if let Some(child) =
                    stream_build_node(ctx, child_id, depth + 1, (path_idx, children.len()))?
                {
                    children.push(child);
                }
                if ctx.aborted {
                    break;
                }
            }
            if !ctx.aborted {
                assign_numbered_indices(&mut children);
                if is_database {
                    db_rows = build_database_rows(&ctx.cache.leaves, &children);
                }
            }
        }
        if let Some(leaf) = ctx.cache.leaves.get_mut(id) {
            leaf.set_children(child_ids);
        }
    }

    if let BlockContent::Database(db) = &mut node_content {
        db.rows = db_rows;
    }
    Ok(Some(BlockNode {
        id: id.to_owned(),
        flavour,
        version,
        content: node_content,
        props: node_props,
        children,
    }))
}

fn reclaim_partial_node(mut root: BlockNode, leaves: &mut LeafMap) {
    let mut stack = Vec::new();
    let root_children = std::mem::take(&mut root.children);
    reclaim_single_node(root, leaves);
    if !root_children.is_empty() {
        stack.push(root_children.into_iter());
    }
    while let Some(top) = stack.last_mut() {
        let Some(mut cur) = top.next() else {
            stack.pop();
            continue;
        };
        let children = std::mem::take(&mut cur.children);
        reclaim_single_node(cur, leaves);
        if !children.is_empty() {
            stack.push(children.into_iter());
        }
    }
}

fn reclaim_single_node(mut node: BlockNode, leaves: &mut LeafMap) {
    if let Some(leaf) = leaves.get_mut(&node.id)
        && matches!(leaf.payload, LeafPayload::InAssembled)
    {
        reset_derived_content_fields(&mut node.content);
        leaf.payload = LeafPayload::Owned(Box::new(OwnedLeafPayload {
            props: node.props,
            content: node.content,
        }));
    }
}

fn decode_simple_content(
    page: &PageDocSession,
    kind: SimpleFlavour,
    flavour: &str,
    entries: &mut [(String, SessionReadValue)],
    props: &mut BTreeMap<String, JsonValue>,
    trimmed_flags: &mut u8,
) -> DocResult<BlockContent> {
    let (mut text, mut block_type, mut collapsed, mut align) = (None, None, None, None);
    let (mut checked, mut order, mut language, mut wrap, mut caption, mut latex) =
        (None, None, None, None, None, None);
    for (key, value) in entries {
        let Some(name) = key.strip_prefix("prop:") else {
            continue;
        };
        match name {
            "text" => text = Some(&*value),
            "type" => block_type = Some(&*value),
            "collapsed" => collapsed = Some(&*value),
            "textAlign" => align = Some(&*value),
            "checked" => checked = Some(&*value),
            "order" => order = Some(&*value),
            "language" => language = Some(&*value),
            "wrap" => wrap = Some(&*value),
            "caption" => caption = Some(&*value),
            "latex" => latex = Some(&*value),
            _ => {}
        }
        if let Some(bit) = trimmed_prop_bit(flavour, key, value) {
            *trimmed_flags |= bit;
        } else {
            props.insert(std::mem::take(key), page.export_y_value(value)?);
        }
    }

    let rich = || snapshot_reader(page).rich_text(text);
    Ok(match kind {
        SimpleFlavour::Paragraph => BlockContent::Paragraph {
            kind: parse_paragraph_type(str_ref(block_type)),
            text: rich()?,
            collapsed: boolean(collapsed),
            text_align: text_align(align),
        },
        SimpleFlavour::List => BlockContent::List {
            kind: parse_list_type(str_ref(block_type)),
            checked: boolean(checked),
            collapsed: boolean(collapsed),
            text: rich()?,
            order: number(order).map(|v| v as i64),
            numbered_index: None,
            text_align: text_align(align),
        },
        SimpleFlavour::Divider => BlockContent::Divider,
        SimpleFlavour::Code => BlockContent::Code {
            language: string(language).unwrap_or_default(),
            wrap: boolean(wrap),
            text: rich()?.plain,
            caption: string(caption).unwrap_or_default(),
        },
        SimpleFlavour::Latex => BlockContent::Latex {
            latex: string(latex).unwrap_or_default(),
        },
    })
}

pub(super) fn decode_surface_prop_elements(
    page: &PageDocSession,
    block_id: &str,
    value: Option<&SessionReadValue>,
    props: &mut BTreeMap<String, JsonValue>,
) -> DocResult<(BlockContent, Option<CachedSurfaceElements>, bool)> {
    let (mut elements, mut surface, mut trimmed_elements) = (Vec::new(), None, false);
    if let Some(SessionReadValue::Map(outer_id)) = value {
        let session = page.inner();
        let outer = session.read_map(&TypeTarget::Identity(outer_id.clone()))?;
        let mut outer_json = serde_json::Map::new();
        let reader = snapshot_reader(page);
        for (k, v) in outer {
            if k == "value"
                && let SessionReadValue::Map(value_map_id) = v
            {
                let entries = session.read_map(&TypeTarget::Identity(value_map_id.clone()))?;
                let order = page.refresh_surface_element_order(block_id, &entries);
                let mut by_id: HashMap<_, _> = entries.into_iter().collect();
                let mut sparse_non_map = serde_json::Map::new();
                elements = Vec::with_capacity(order.len());
                for id in &order {
                    if let Some(el_val) = by_id.remove(id) {
                        let (el, raw_non_map) = decode_surface_element(&reader, id, &el_val)?;
                        if let Some(raw_json) = raw_non_map {
                            sparse_non_map.insert(id.clone(), raw_json);
                        }
                        elements.push(el);
                    }
                }
                crate::wasm_sort::sort_by(&mut elements, |a, b| a.index.cmp(&b.index));
                if !sparse_non_map.is_empty() {
                    outer_json.insert(k, JsonValue::Object(sparse_non_map));
                }
                trimmed_elements = true;
                surface = Some(CachedSurfaceElements {
                    value_map_id,
                    order,
                });
            } else {
                outer_json.insert(k, page.export_y_value(&v)?);
            }
        }
        if !trimmed_elements || !outer_json.is_empty() {
            props.insert("prop:elements".to_owned(), JsonValue::Object(outer_json));
        }
    } else if let Some(other) = value {
        props.insert("prop:elements".to_owned(), page.export_y_value(other)?);
    }
    let content = BlockContent::Surface {
        element_count: elements.len(),
        elements,
    };
    Ok((content, surface, trimmed_elements))
}
#[cfg(test)]
mod tests {
    use y_octo::{Any, SessionValue, TextDeltaOp, TextInsert};

    use crate::{DocResult, schema::BlockSpec, session::PageDocSession};

    #[test]
    fn simple_leaves_match_export_and_uncached_snapshot() -> DocResult {
        let mut page = PageDocSession::new("simple-leaf-parity", 93)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Test".into(),
            },
            None,
            None,
            0,
        )?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            0,
        )?;

        let string = |s: &str| SessionValue::Any(Any::String(s.into()));
        let text = |s: &str| {
            SessionValue::Text(vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(s.into()),
                format: None,
            }])
        };
        let yes = || SessionValue::Any(Any::True);
        let cases = [
            (
                "paragraph",
                "affine:paragraph",
                vec![
                    ("prop:type", string("h2")),
                    ("prop:text", text("Heading")),
                    ("prop:collapsed", yes()),
                    ("prop:textAlign", string("center")),
                ],
            ),
            (
                "paragraph-legacy",
                "affine:paragraph",
                vec![
                    ("prop:type", string("custom")),
                    ("prop:text", string("Legacy text")),
                    ("prop:collapsed", string("yes")),
                    ("prop:textAlign", string("justify")),
                ],
            ),
            (
                "list",
                "affine:list",
                vec![
                    ("prop:type", string("todo")),
                    ("prop:text", text("Task")),
                    ("prop:checked", yes()),
                    ("prop:collapsed", yes()),
                    ("prop:textAlign", string("right")),
                    ("prop:order", SessionValue::Any(Any::Integer(3))),
                ],
            ),
            (
                "list-legacy",
                "affine:list",
                vec![
                    ("prop:type", string("custom")),
                    ("prop:text", SessionValue::Any(Any::Integer(123))),
                    ("prop:checked", SessionValue::Map(vec![])),
                    ("prop:collapsed", string("yes")),
                    ("prop:textAlign", string("justify")),
                    ("prop:order", SessionValue::Any(Any::Float64(1.5.into()))),
                ],
            ),
            ("divider", "affine:divider", vec![]),
            (
                "code",
                "affine:code",
                vec![
                    ("prop:language", string("rust")),
                    ("prop:text", text("fn main() {}")),
                    ("prop:wrap", yes()),
                    ("prop:caption", string("Caption")),
                ],
            ),
            (
                "code-legacy",
                "affine:code",
                vec![
                    ("prop:language", SessionValue::Map(vec![])),
                    ("prop:text", string("let x = 0;")),
                    ("prop:wrap", string("yes")),
                    ("prop:caption", SessionValue::Any(Any::Integer(1))),
                ],
            ),
            ("latex", "affine:latex", vec![("prop:latex", string("x^2"))]),
            (
                "latex-legacy",
                "affine:latex",
                vec![("prop:latex", SessionValue::Map(vec![]))],
            ),
        ];
        let mut ids = Vec::new();
        for (id, flavour, props) in cases {
            let extra = [("prop:extra", SessionValue::Map(vec![]))];
            page.add_raw_block(
                id,
                flavour,
                1,
                props
                    .into_iter()
                    .chain(extra)
                    .map(|(key, value)| (key.into(), value))
                    .collect(),
                Some("note"),
                None,
                0,
            )?;
            let missing = format!("{id}-missing");
            page.add_raw_block(&missing, flavour, 1, vec![], Some("note"), None, 0)?;
            ids.extend([id.to_owned(), missing]);
        }
        for (name, value) in [
            ("null", Any::Null),
            ("undefined", Any::Undefined),
            ("integer", Any::Integer(5)),
            ("float32-integer", Any::Float32(2.0.into())),
            ("float32-fraction", Any::Float32(2.5.into())),
            ("float64-integer", Any::Float64(3.0.into())),
            ("float64-fraction", Any::Float64(3.5.into())),
            ("float64-overflow", Any::Float64(1e30.into())),
            ("bigint", Any::BigInt64(9_007_199_254_740_993)),
        ] {
            let id = format!("order-{name}");
            page.add_raw_block(
                &id,
                "affine:list",
                1,
                vec![
                    ("prop:type".into(), string("numbered")),
                    ("prop:order".into(), SessionValue::Any(value)),
                ],
                Some("note"),
                None,
                0,
            )?;
            ids.push(id);
        }

        let snapshot = page.read_page_snapshot_arc()?;
        let uncached = page.read_page_snapshot_uncached()?;
        let exported = page.export_doc_json()?;
        for id in ids {
            let node = snapshot.block(&id).expect("cached block");
            let reference = uncached.block(&id).expect("uncached block");
            let expected = exported["blocks"][&id]
                .as_object()
                .expect("exported block")
                .iter()
                .filter(|(key, _)| key.starts_with("prop:"))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            assert_eq!(snapshot.materialized_props(node), expected, "{id}");
            assert!(snapshot.has_same_trimmed_keys(&uncached, node), "{id}");
            assert_eq!(node, reference, "{id}");
        }
        Ok(())
    }

    #[test]
    fn decode_leaf_reserves_exact_children_capacity() -> DocResult {
        use y_octo::SessionReadValue;

        let mut page = PageDocSession::new("children-exact-cap", 94)?;
        page.untracked_edit(|p| {
            p.add_block(
                "root",
                BlockSpec::Page {
                    title: "Cap".into(),
                },
                None,
                None,
                0,
            )?;
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for i in 0..10_000 {
                p.add_block(
                    format!("p{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: crate::schema::ParagraphType::Text,
                        text: String::new(),
                    },
                    Some("note"),
                    None,
                    0,
                )?;
            }
            Ok(())
        })?;

        let Some(SessionReadValue::Map(note_id)) =
            page.inner().get_map_value(page.blocks_target(), "note")?
        else {
            panic!("note block missing");
        };
        let note_leaf = super::decode_leaf_block(&page, "note", note_id)?;
        assert_eq!(note_leaf.children().len(), 10_000);
        assert_eq!(note_leaf.children_capacity(), 10_000);

        let Some(SessionReadValue::Map(para_id)) =
            page.inner().get_map_value(page.blocks_target(), "p0")?
        else {
            panic!("paragraph block missing");
        };
        let para_leaf = super::decode_leaf_block(&page, "p0", para_id)?;
        assert!(para_leaf.children().is_empty());
        assert_eq!(para_leaf.children_capacity(), 0);
        Ok(())
    }

    fn add_raw_map_block(
        page: &mut PageDocSession,
        id: &str,
        flavour: &str,
        children: &[&str],
    ) -> DocResult {
        use y_octo::{TypePath, TypeTarget};
        let blocks = TypeTarget::Path(TypePath::root("blocks"));
        page.inner_mut().map_set(
            &blocks,
            id.into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String(flavour.into())),
                ),
                (
                    "sys:children".into(),
                    SessionValue::Array(
                        children
                            .iter()
                            .map(|child| SessionValue::Any(Any::String((*child).into())))
                            .collect(),
                    ),
                ),
            ]),
        )?;
        Ok(())
    }

    fn assert_cold_stream_parity(
        page: &PageDocSession,
        expect_fast_path: bool,
        label: &str,
    ) -> DocResult<std::sync::Arc<crate::read::PageSnapshot>> {
        use std::sync::Arc;

        use crate::read::{
            assembled_paths::AssembledPaths,
            cache::SnapshotReadCache,
            cache_assemble::{LeafPayload, assemble_snapshot},
        };

        let first = page.read_page_snapshot_arc()?;
        let second = page.read_page_snapshot_arc()?;
        assert!(
            Arc::ptr_eq(&first, &second),
            "{label}: second read must share the same Arc"
        );
        let uncached = page.read_page_snapshot_uncached()?;
        assert_eq!(*first, uncached, "{label}: snapshot mismatch vs uncached");

        let exported = page.export_doc_json()?;
        let mut replay = PageDocSession::new(page.guid(), 999)?;
        replay.apply_remote_update_v1(&page.encode_update_v1()?)?;
        assert_eq!(
            exported,
            replay.export_doc_json()?,
            "{label}: export parity"
        );

        // Build legacy reference cache state via refresh_block_leaves + assemble_snapshot.
        let mut ref_cache = SnapshotReadCache::default();
        page.refresh_block_leaves(&mut ref_cache)?;
        let mut ref_paths = AssembledPaths::with_capacity(ref_cache.leaves.len());
        let ref_snap = assemble_snapshot(
            page,
            &mut ref_cache,
            page.surface_ref_registration(),
            Some(&mut ref_paths),
        );
        assert_eq!(
            *first, ref_snap,
            "{label}: snapshot mismatch vs legacy path"
        );

        let cache = page.snapshot_cache_mut();
        assert!(cache.initialized, "{label}: cache not initialized");
        assert!(cache.dirty_blocks.is_empty(), "{label}: dirty_blocks");
        assert!(
            cache.assembled_dirty_blocks.is_empty(),
            "{label}: assembled_dirty_blocks"
        );
        assert!(
            !cache.assembled_full_rebuild,
            "{label}: assembled_full_rebuild"
        );
        assert!(
            cache.searchable_projector.is_some(),
            "{label}: searchable_projector missing"
        );
        assert_eq!(
            cache.non_map_blocks, ref_cache.non_map_blocks,
            "{label}: non_map_blocks"
        );
        assert_eq!(
            cache.surface_ids, ref_cache.surface_ids,
            "{label}: surface_ids"
        );
        assert_eq!(
            cache.page_block_ids, ref_cache.page_block_ids,
            "{label}: page_block_ids"
        );
        assert_eq!(
            cache.leaves.len(),
            ref_cache.leaves.len(),
            "{label}: leaves.len"
        );
        assert_eq!(
            cache.assembled_paths.len(),
            ref_paths.len(),
            "{label}: assembled_paths.len"
        );
        for (id, ref_leaf) in &ref_cache.leaves {
            let leaf = cache
                .leaves
                .get(id)
                .unwrap_or_else(|| panic!("{label}: missing leaf {id}"));
            assert_eq!(leaf.flavour(), ref_leaf.flavour(), "{label}: flavour {id}");
            assert_eq!(leaf.version(), ref_leaf.version(), "{label}: version {id}");
            assert_eq!(
                leaf.children(),
                ref_leaf.children(),
                "{label}: children {id}"
            );
            assert_eq!(
                leaf.sys_created_at(),
                ref_leaf.sys_created_at(),
                "{label}: sys_created_at {id}"
            );
            assert_eq!(
                leaf.trimmed_flags, ref_leaf.trimmed_flags,
                "{label}: trimmed_flags {id}"
            );
            assert_eq!(
                leaf.irregular_children(),
                ref_leaf.irregular_children(),
                "{label}: irregular_children {id}"
            );
            assert_eq!(
                leaf.surface().is_some(),
                ref_leaf.surface().is_some(),
                "{label}: surface {id}"
            );
            assert_eq!(
                matches!(leaf.payload, LeafPayload::Owned(_)),
                matches!(ref_leaf.payload, LeafPayload::Owned(_)),
                "{label}: payload kind {id}"
            );
            if expect_fast_path {
                assert_eq!(
                    leaf.visited_mark, cache.assembly_generation,
                    "{label}: visited_mark {id}"
                );
            } else {
                assert!(
                    leaf.visited_mark != 0 || !ref_paths.contains_key(id),
                    "{label}: leaked placeholder {id}"
                );
            }
            let got_path = cache.assembled_paths.get(id);
            let want_path = ref_paths.get(id);
            assert_eq!(
                got_path.as_ref().map(|p| format!("{p:?}")),
                want_path.as_ref().map(|p| format!("{p:?}")),
                "{label}: assembled path {id}"
            );
        }

        if expect_fast_path {
            assert_eq!(cache.cold_stream_hits, 1, "{label}: expected fast path hit");
            assert_eq!(
                cache.cold_stream_fallbacks, 0,
                "{label}: unexpected fallback"
            );
        } else {
            assert_eq!(
                cache.cold_stream_hits, 0,
                "{label}: expected fallback, got hit"
            );
            assert_eq!(
                cache.cold_stream_fallbacks, 1,
                "{label}: expected fallback count 1"
            );
        }
        drop(cache);
        Ok(first)
    }

    #[test]
    fn cold_streaming_table_driven_parity_and_fallbacks() -> DocResult {
        use crate::{
            read::{MAX_BLOCK_DEPTH, cache_assemble::LeafPayload},
            schema::{DatabaseSpec, ListType, MindmapNodeSpec, ParagraphType, SurfaceElementSpec},
        };
        use y_octo::{TypePath, TypeTarget};

        // 1. Standard rich tree: numbered list runs, database rows, normal surface.
        {
            let mut page = PageDocSession::new("cold-rich", 101)?;
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Rich".into(),
                },
                None,
                None,
                1,
            )?;
            page.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )?;
            page.add_block(
                "l1",
                BlockSpec::List {
                    list_type: ListType::Numbered,
                    text: "One".into(),
                    checked: false,
                    order: None,
                },
                Some("note"),
                None,
                3,
            )?;
            page.add_block(
                "l2",
                BlockSpec::List {
                    list_type: ListType::Numbered,
                    text: "Two".into(),
                    checked: false,
                    order: Some(7),
                },
                Some("note"),
                None,
                4,
            )?;
            page.add_block(
                "l3",
                BlockSpec::List {
                    list_type: ListType::Numbered,
                    text: "Three".into(),
                    checked: false,
                    order: None,
                },
                Some("note"),
                None,
                5,
            )?;
            page.add_block(
                "db",
                BlockSpec::Database(DatabaseSpec::default()),
                Some("note"),
                None,
                6,
            )?;
            page.add_block(
                "r1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Row sys created".into(),
                },
                Some("db"),
                None,
                1234,
            )?;
            page.add_raw_block(
                "r2",
                "affine:paragraph",
                1,
                vec![
                    (
                        "prop:meta:createdAt".into(),
                        SessionValue::Any(Any::Integer(9876)),
                    ),
                    (
                        "prop:text".into(),
                        SessionValue::Text(vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text("Row prop created".into()),
                            format: None,
                        }]),
                    ),
                ],
                Some("db"),
                None,
                55,
            )?;
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 7)?;
            page.add_surface_element(
                "surf",
                "shape-1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,10,10]".into(),
                    seed: 1,
                    filled: true,
                    text: None,
                },
                8,
            )?;
            page.snapshot_cache_mut().clear();
            assert_cold_stream_parity(&page, true, "standard_rich_tree")?;
            let cache = page.snapshot_cache_mut();
            assert_eq!(cache.cold_stream_decoded_blocks, 9);
            assert_eq!(cache.cold_stream_direct_move_blocks, 9);
        }

        // 2. Mindmap surface keeps Owned unprojected payload while normal nodes direct-move.
        {
            let mut page = PageDocSession::new("cold-mindmap", 102)?;
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Mindmap".into(),
                },
                None,
                None,
                1,
            )?;
            page.add_block("surf", BlockSpec::Surface, Some("root"), None, 2)?;
            page.add_surface_element(
                "surf",
                "mm-1",
                "a0",
                SurfaceElementSpec::Mindmap {
                    seed: 1,
                    layout_type: 0,
                    style: 1,
                    children: vec![(
                        "node-a".into(),
                        MindmapNodeSpec {
                            index: "a0".into(),
                            parent: None,
                            collapsed: false,
                        },
                    )],
                },
                3,
            )?;
            page.snapshot_cache_mut().clear();
            assert_cold_stream_parity(&page, true, "mindmap_surface")?;
            let cache = page.snapshot_cache_mut();
            assert_eq!(cache.cold_stream_decoded_blocks, 2);
            assert_eq!(cache.cold_stream_direct_move_blocks, 1);
            assert!(matches!(
                cache.leaves["surf"].payload,
                LeafPayload::Owned(_)
            ));
            assert!(matches!(
                cache.leaves["root"].payload,
                LeafPayload::InAssembled
            ));
        }

        // 3. Depth == MAX_BLOCK_DEPTH (256) hits fast path cleanly.
        {
            let mut page = PageDocSession::new("cold-depth-256", 103)?;
            page.untracked_edit(|p| {
                p.add_block(
                    "b0",
                    BlockSpec::Page {
                        title: "Deep256".into(),
                    },
                    None,
                    None,
                    0,
                )?;
                for d in 1..=MAX_BLOCK_DEPTH {
                    let parent = format!("b{}", d - 1);
                    p.add_block(
                        format!("b{d}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("d{d}"),
                        },
                        Some(&parent),
                        None,
                        0,
                    )?;
                }
                Ok(())
            })?;
            page.snapshot_cache_mut().clear();
            assert_cold_stream_parity(&page, true, "depth_256")?;
            let cache = page.snapshot_cache_mut();
            assert_eq!(cache.cold_stream_direct_move_blocks, MAX_BLOCK_DEPTH + 1);
        }

        // 4. Depth > MAX_BLOCK_DEPTH (257) falls back cleanly with zero lost nodes.
        {
            let mut page = PageDocSession::new("cold-depth-257", 104)?;
            page.untracked_edit(|p| {
                p.add_block(
                    "b0",
                    BlockSpec::Page {
                        title: "Deep257".into(),
                    },
                    None,
                    None,
                    0,
                )?;
                for d in 1..=(MAX_BLOCK_DEPTH + 1) {
                    let parent = format!("b{}", d - 1);
                    p.add_block(
                        format!("b{d}"),
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: format!("d{d}"),
                        },
                        Some(&parent),
                        None,
                        0,
                    )?;
                }
                Ok(())
            })?;
            page.snapshot_cache_mut().clear();
            assert_cold_stream_parity(&page, false, "depth_257")?;
        }

        // 5. Fallback matrix: multi-page (sibling + nested), wrong candidate root, no root,
        //    empty doc, non-map block, dangling child, duplicate child, cycles, orphan.
        let build_case = |name: &str, setup: &dyn Fn(&mut PageDocSession) -> DocResult| {
            let mut page = PageDocSession::new(name, 105)?;
            setup(&mut page)?;
            page.snapshot_cache_mut().clear();
            assert_cold_stream_parity(&page, false, name)?;
            Ok::<(), crate::DocError>(())
        };

        build_case("multi_page_sibling", &|p| {
            add_raw_map_block(p, "z-page", "affine:page", &["n1"])?;
            add_raw_map_block(p, "n1", "affine:note", &[])?;
            add_raw_map_block(p, "a-page", "affine:page", &["n2"])?;
            add_raw_map_block(p, "n2", "affine:note", &[])
        })?;
        build_case("multi_page_nested", &|p| {
            add_raw_map_block(p, "z-page", "affine:page", &["a-page"])?;
            add_raw_map_block(p, "a-page", "affine:page", &["c1"])?;
            add_raw_map_block(p, "c1", "affine:paragraph", &[])
        })?;
        build_case("wrong_candidate_root", &|p| {
            add_raw_map_block(p, "note", "affine:note", &[])?;
            add_raw_map_block(p, "root", "affine:page", &["note"])
        })?;
        build_case("no_page_root", &|p| {
            add_raw_map_block(p, "note", "affine:note", &["p1"])?;
            add_raw_map_block(p, "p1", "affine:paragraph", &[])
        })?;
        build_case("empty_doc", &|_| Ok(()))?;
        build_case("non_map_block", &|p| {
            add_raw_map_block(p, "root", "affine:page", &[])?;
            let blocks = TypeTarget::Path(TypePath::root("blocks"));
            p.inner_mut().map_set(
                &blocks,
                "corrupt".into(),
                SessionValue::Any(Any::Integer(7)),
            )?;
            Ok(())
        })?;
        build_case("dangling_child", &|p| {
            add_raw_map_block(p, "root", "affine:page", &["note", "missing"])?;
            add_raw_map_block(p, "note", "affine:note", &[])
        })?;
        build_case("duplicate_child_dag", &|p| {
            add_raw_map_block(p, "root", "affine:page", &["n1", "shared"])?;
            add_raw_map_block(p, "n1", "affine:note", &["shared"])?;
            add_raw_map_block(p, "shared", "affine:paragraph", &[])
        })?;
        build_case("cycle_to_root", &|p| {
            add_raw_map_block(p, "root", "affine:page", &["n1"])?;
            add_raw_map_block(p, "n1", "affine:note", &["root"])
        })?;
        build_case("self_cycle", &|p| {
            add_raw_map_block(p, "root", "affine:page", &["root"])
        })?;
        build_case("orphan_block", &|p| {
            add_raw_map_block(p, "root", "affine:page", &["note"])?;
            add_raw_map_block(p, "note", "affine:note", &[])?;
            add_raw_map_block(p, "orphan", "affine:divider", &[])
        })?;

        // 6. Multi-author document falls back cleanly without CRDT rescan.
        {
            let mut author_a = PageDocSession::new("cold-multi-author", 201)?;
            author_a.add_block(
                "root",
                BlockSpec::Page {
                    title: "Multi".into(),
                },
                None,
                None,
                1,
            )?;
            author_a.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )?;
            let mut author_b = PageDocSession::new("cold-multi-author", 202)?;
            author_b.apply_remote_update_v1(&author_a.encode_update_v1()?)?;
            author_b.add_block(
                "p1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "From B".into(),
                },
                Some("note"),
                None,
                3,
            )?;
            author_b.snapshot_cache_mut().clear();
            assert_cold_stream_parity(&author_b, false, "multi_author")?;
        }
        Ok(())
    }

    #[test]
    fn cold_streaming_10k_corpus_direct_moves_all_blocks_once() -> DocResult {
        use crate::schema::ParagraphType;

        let mut seed = PageDocSession::new("cold-10k", 111)?;
        seed.untracked_edit(|p| {
            p.add_block(
                "root",
                BlockSpec::Page {
                    title: "TenK".into(),
                },
                None,
                None,
                0,
            )?;
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                0,
            )?;
            for i in 0..10_000 {
                p.add_block(
                    format!("p{i:05}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Line {i}"),
                    },
                    Some("note"),
                    None,
                    0,
                )?;
            }
            Ok(())
        })?;
        let bytes = seed.encode_update_v1()?;
        let mut cold = PageDocSession::new("cold-10k", 112)?;
        cold.apply_remote_update_v1(&bytes)?;

        let snap = assert_cold_stream_parity(&cold, true, "10k_corpus")?;
        assert_eq!(snap.block_count(), 10_002);
        let cache = cold.snapshot_cache_mut();
        assert_eq!(cache.cold_stream_decoded_blocks, 10_002);
        assert_eq!(cache.cold_stream_direct_move_blocks, 10_002);
        Ok(())
    }

    #[test]
    fn cold_streaming_post_load_edits_shared_arc_hot_paste_and_error_recovery() -> DocResult {
        use std::sync::Arc;

        use crate::schema::ParagraphType;

        let mut page = PageDocSession::new("cold-lifecycle", 121)?;
        page.untracked_edit(|p| {
            p.add_block(
                "root",
                BlockSpec::Page {
                    title: "Lifecycle".into(),
                },
                None,
                None,
                1,
            )?;
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )?;
            for i in 0..5 {
                p.add_block(
                    format!("p{i}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: format!("Item {i}"),
                    },
                    Some("note"),
                    None,
                    3 + i as u64,
                )?;
            }
            Ok(())
        })?;
        page.snapshot_cache_mut().clear();

        // Cold streaming read + Arc sharing.
        let held = assert_cold_stream_parity(&page, true, "lifecycle_cold")?;
        let held_before = (*held).clone();

        // Incremental dirty edit while `held` is externally shared.
        page.insert_text("p1", "prop:text", 6, " edited", 10)?;
        let after_edit = page.read_page_snapshot_arc()?;
        assert!(!Arc::ptr_eq(&held, &after_edit));
        assert_eq!(*held, held_before);
        assert_eq!(*after_edit, page.read_page_snapshot_uncached()?);
        drop(held);
        drop(after_edit);

        // Hot edit + batch paste + undo/redo after cold streaming init.
        page.insert_text("p2", "prop:text", 6, " fast", 11)?;
        assert_eq!(
            page.read_page_snapshot()?,
            page.read_page_snapshot_uncached()?
        );
        page.structural_edit(12, |p| {
            p.add_block(
                "paste-1",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Pasted A".into(),
                },
                Some("note"),
                Some(3),
                12,
            )?;
            p.add_block(
                "paste-2",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Pasted B".into(),
                },
                Some("note"),
                Some(4),
                12,
            )?;
            Ok(())
        })?;
        assert_eq!(
            page.read_page_snapshot()?,
            page.read_page_snapshot_uncached()?
        );
        page.undo()?;
        assert_eq!(
            page.read_page_snapshot()?,
            page.read_page_snapshot_uncached()?
        );
        page.redo()?;
        assert_eq!(
            page.read_page_snapshot()?,
            page.read_page_snapshot_uncached()?
        );

        // Decode error mid-DFS clears cache instead of leaking partial placeholders,
        // and a subsequent read recovers cleanly on the streaming fast path.
        let mut corrupt = PageDocSession::new("cold-decode-err", 122)?;
        corrupt.add_block(
            "root",
            BlockSpec::Page {
                title: "ErrTest".into(),
            },
            None,
            None,
            1,
        )?;
        corrupt.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        corrupt.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "After error".into(),
            },
            Some("note"),
            None,
            3,
        )?;
        corrupt.snapshot_cache_mut().clear();
        super::TEST_FAIL_DECODE_BLOCK_ID.with(|cell| {
            *cell.borrow_mut() = Some("p1".into());
        });
        assert!(corrupt.read_page_snapshot_arc().is_err());
        {
            let cache = corrupt.snapshot_cache_mut();
            assert!(!cache.is_initialized());
            assert!(cache.leaves.is_empty());
            assert!(cache.page_block_ids.is_empty());
            assert!(cache.assembled.is_none());
        }

        // Subsequent valid cold read succeeds cleanly with zero leaked state.
        assert_cold_stream_parity(&corrupt, true, "recover_after_err")?;
        Ok(())
    }

    #[test]
    fn compact_leaf_and_non_extract_decode_match_export_json_across_edge_cases() -> DocResult {
        use y_octo::{TypePath, TypeTarget};

        let mut page = PageDocSession::new("compact-leaf-edge-parity", 123)?;
        let blocks = TypeTarget::Path(TypePath::root("blocks"));

        // Page root with irregular child entry + normal children.
        page.inner_mut().map_set(
            &blocks,
            "root".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:page".into())),
                ),
                ("sys:version".into(), SessionValue::Any(Any::Integer(2))),
                (
                    "sys:children".into(),
                    SessionValue::Array(vec![
                        SessionValue::Any(Any::String("note".into())),
                        SessionValue::Any(Any::Integer(99)),
                    ]),
                ),
            ]),
        )?;
        page.inner_mut().map_set(
            &blocks,
            "note".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:note".into())),
                ),
                (
                    "sys:children".into(),
                    SessionValue::Array(vec![
                        SessionValue::Any(Any::String("empty-map".into())),
                        SessionValue::Any(Any::String("unknown-ver-neg".into())),
                        SessionValue::Any(Any::String("unknown-ver-max".into())),
                        SessionValue::Any(Any::String("para-bigint".into())),
                    ]),
                ),
            ]),
        )?;
        // Empty map block (missing sys:flavour, sys:version, sys:children).
        page.inner_mut()
            .map_set(&blocks, "empty-map".into(), SessionValue::Map(vec![]))?;
        // Unknown flavour with negative version and sys:createdAt.
        page.inner_mut().map_set(
            &blocks,
            "unknown-ver-neg".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("vendor:custom-card".into())),
                ),
                ("sys:version".into(), SessionValue::Any(Any::Integer(-7))),
                (
                    "sys:createdAt".into(),
                    SessionValue::Any(Any::BigInt64(1_700_000_000_123)),
                ),
                (
                    "prop:custom".into(),
                    SessionValue::Any(Any::String("keep".into())),
                ),
            ]),
        )?;
        // Unknown flavour with i64::MAX version (BigInt64, exceeds i32).
        page.inner_mut().map_set(
            &blocks,
            "unknown-ver-max".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("vendor:max-ver".into())),
                ),
                (
                    "sys:version".into(),
                    SessionValue::Any(Any::BigInt64(i64::MAX)),
                ),
            ]),
        )?;
        // Simple paragraph with BigInt64 prop and missing sys:version (None).
        page.inner_mut().map_set(
            &blocks,
            "para-bigint".into(),
            SessionValue::Map(vec![
                (
                    "prop:extraBig".into(),
                    SessionValue::Any(Any::BigInt64(9_007_199_254_740_993)),
                ),
                (
                    "prop:type".into(),
                    SessionValue::Any(Any::String("text".into())),
                ),
                (
                    "prop:text".into(),
                    SessionValue::Text(vec![TextDeltaOp::Insert {
                        insert: TextInsert::Text("BigInt".into()),
                        format: None,
                    }]),
                ),
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:paragraph".into())),
                ),
            ]),
        )?;
        // Non-map value in blocks map forces fallback path.
        page.inner_mut().map_set(
            &blocks,
            "not-a-map".into(),
            SessionValue::Any(Any::String("stray".into())),
        )?;

        let snap = assert_cold_stream_parity(&page, false, "edge_cases_with_non_map")?;
        assert!(page.snapshot_cache_mut().leaves["root"].irregular_children());
        assert_eq!(
            page.snapshot_cache_mut().leaves["unknown-ver-neg"].version(),
            Some(-7)
        );
        assert_eq!(
            page.snapshot_cache_mut().leaves["unknown-ver-neg"].sys_created_at(),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            page.snapshot_cache_mut().leaves["unknown-ver-max"].version(),
            Some(i64::MAX)
        );
        assert_eq!(
            page.snapshot_cache_mut().leaves["para-bigint"].version(),
            None
        );
        assert_eq!(
            snap.block("unknown-ver-max").and_then(|n| n.version),
            Some(i64::MAX)
        );
        assert_eq!(
            snap.block("unknown-ver-neg").map(|n| n.flavour.as_str()),
            Some("vendor:custom-card")
        );

        // Materialized prop map matches export_doc_json per block.
        let exported = page.export_doc_json()?;
        let blocks_json = exported["blocks"].as_object().expect("blocks object");
        for id in [
            "root",
            "note",
            "empty-map",
            "unknown-ver-neg",
            "unknown-ver-max",
            "para-bigint",
        ] {
            let node = snap.block(id).unwrap_or_else(|| panic!("missing {id}"));
            let expected_props: std::collections::BTreeMap<String, serde_json::Value> = blocks_json
                [id]
                .as_object()
                .expect("block json object")
                .iter()
                .filter(|(k, _)| k.starts_with("prop:"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            assert_eq!(
                &snap.materialized_props(node),
                &expected_props,
                "materialized props mismatch for {id}"
            );
        }

        // Warm edit + undo + u16 generation wrap on cold-streamable doc.
        let mut warm = PageDocSession::new("warm-wrap-undo", 124)?;
        warm.add_block(
            "root",
            BlockSpec::Page {
                title: "Warm".into(),
            },
            None,
            None,
            1,
        )?;
        warm.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )?;
        warm.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: crate::schema::ParagraphType::Text,
                text: "before".into(),
            },
            Some("note"),
            None,
            3,
        )?;
        warm.snapshot_cache_mut().clear();
        warm.snapshot_cache_mut().assembly_generation = u16::MAX;
        let cold_snap = assert_cold_stream_parity(&warm, true, "cold_u16_wrap")?;
        assert_eq!(warm.snapshot_cache_mut().assembly_generation, 1);

        warm.stop_capturing()?;
        warm.set_block_title_text("root", "Warm Edited", 10)?;
        let edited = warm.read_page_snapshot()?;
        assert_eq!(edited, warm.read_page_snapshot_uncached()?);
        assert!(warm.undo()?.is_some());
        let undone = warm.read_page_snapshot()?;
        assert_eq!(undone, *cold_snap);
        assert_eq!(undone, warm.read_page_snapshot_uncached()?);
        Ok(())
    }

    #[test]
    fn sys_version_and_created_at_reject_non_finite_and_out_of_range_floats() -> DocResult {
        use crate::read::BlockContent;
        use y_octo::{TypePath, TypeTarget};

        let cases: [(&str, Any, Option<i64>); 12] = [
            ("int", Any::Integer(42), Some(42)),
            ("bigint-max", Any::BigInt64(i64::MAX), Some(i64::MAX)),
            (
                "bigint-max-minus-1",
                Any::BigInt64(i64::MAX - 1),
                Some(i64::MAX - 1),
            ),
            ("bigint-min", Any::BigInt64(i64::MIN), Some(i64::MIN)),
            ("f32-ok", Any::Float32(7.0.into()), Some(7)),
            ("f32-nan", Any::Float32(f32::NAN.into()), None),
            ("f32-inf", Any::Float32(f32::INFINITY.into()), None),
            ("f64-nan", Any::Float64(f64::NAN.into()), None),
            ("f64-pos-inf", Any::Float64(f64::INFINITY.into()), None),
            ("f64-neg-inf", Any::Float64(f64::NEG_INFINITY.into()), None),
            (
                "f64-above-max",
                Any::Float64((i64::MAX as f64).into()),
                None,
            ),
            ("f64-below-min", Any::Float64((-1e30_f64).into()), None),
        ];

        let mut page = PageDocSession::new("sys-i64-bounds", 125)?;
        let blocks = TypeTarget::Path(TypePath::root("blocks"));
        let row_ids: Vec<SessionValue> = cases
            .iter()
            .map(|(name, _, _)| SessionValue::Any(Any::String(format!("row-{name}"))))
            .collect();
        page.inner_mut().map_set(
            &blocks,
            "root".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:page".into())),
                ),
                (
                    "sys:children".into(),
                    SessionValue::Array(vec![SessionValue::Any(Any::String("db".into()))]),
                ),
            ]),
        )?;
        page.inner_mut().map_set(
            &blocks,
            "db".into(),
            SessionValue::Map(vec![
                (
                    "sys:flavour".into(),
                    SessionValue::Any(Any::String("affine:database".into())),
                ),
                ("sys:children".into(), SessionValue::Array(row_ids)),
            ]),
        )?;
        for (name, val, _) in &cases {
            let id = format!("row-{name}");
            page.inner_mut().map_set(
                &blocks,
                id,
                SessionValue::Map(vec![
                    (
                        "sys:flavour".into(),
                        SessionValue::Any(Any::String("affine:paragraph".into())),
                    ),
                    ("sys:version".into(), SessionValue::Any(val.clone())),
                    ("sys:createdAt".into(), SessionValue::Any(val.clone())),
                ]),
            )?;
        }

        page.snapshot_cache_mut().clear();
        let snap = assert_cold_stream_parity(&page, true, "sys_i64_bounds")?;
        let BlockContent::Database(db) = &snap.block("db").expect("db").content else {
            panic!("expected database");
        };
        for (idx, (name, _, expected)) in cases.iter().enumerate() {
            let id = format!("row-{name}");
            let node = snap.block(&id).expect("row node");
            assert_eq!(node.version, *expected, "version for {name}");
            assert_eq!(db.rows[idx].row_id, id);
            assert_eq!(db.rows[idx].created_at, *expected, "created_at for {name}");
        }
        Ok(())
    }
}
