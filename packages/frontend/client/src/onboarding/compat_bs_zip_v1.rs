// compat(client-0275): bs-zip-snapshot-v1

use std::collections::{BTreeMap, HashMap, HashSet};

use affine_store::{blob::compute_blob_key, directory::DocMode};
use blocksuite_playground_doc::{
    client_id_from_seed, crdt_v1::new_doc_session, read::BlockNode, schema::NATIVE_UNIQ_IDENTIFIER,
    session::PageDocSession, try_random_client_id, validate_client_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionUndoConfig, SessionValue,
    TextDeltaOp, TextInsert, TypeTarget, YTypeKind,
};

use crate::{ClientError, ClientResult};

use super::{OnboardingIdMode, PortableBlob, PortableDoc, PortableDocBundle, image_mime, mini_zip};

const TEXT: &str = "$blocksuite:internal:text$";
const SURFACE_TEXT: &str = "affine:surface:text";
const SURFACE_MAP: &str = "affine:surface:ymap";

#[derive(Deserialize, Serialize)]
struct Snapshot {
    #[serde(rename = "type")]
    kind: String,
    meta: Meta,
    blocks: BlockSnapshot,
}

#[derive(Deserialize, Serialize)]
struct BlockSnapshot {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    flavour: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<i64>,
    #[serde(default)]
    props: BTreeMap<String, Value>,
    #[serde(default)]
    children: Vec<BlockSnapshot>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    create_date: Option<i64>,
    #[serde(default)]
    tags: Vec<String>,
}

/// Decoded snapshot document together with its original snapshot ID and title metadata.
#[derive(Clone, Debug)]
pub struct DecodedSnapshotDoc {
    pub orig_id: String,
    pub title: String,
    pub doc: PortableDoc,
}

/// Decoded snapshot bundle with per-document original metadata for onboarding matching.
#[derive(Clone, Debug)]
pub struct DecodedSnapshotBundle {
    pub docs: Vec<DecodedSnapshotDoc>,
    pub blobs: BTreeMap<String, PortableBlob>,
}

fn err(msg: impl Into<String>) -> ClientError {
    ClientError::Store(msg.into())
}

fn ensure(cond: bool, msg: &str) -> ClientResult<()> {
    if cond { Ok(()) } else { Err(err(msg)) }
}

pub fn decode(bytes: &[u8], now_ms: i64) -> ClientResult<PortableDocBundle> {
    decode_entries(
        mini_zip::read(bytes)?
            .into_iter()
            .map(|(path, bytes)| (path.to_owned(), bytes))
            .collect(),
        now_ms,
    )
}

pub fn decode_entries(
    entries: Vec<(String, Vec<u8>)>,
    now_ms: i64,
) -> ClientResult<PortableDocBundle> {
    let decoded = decode_entries_with_id_mode(entries, now_ms, OnboardingIdMode::Random)?;
    Ok(PortableDocBundle {
        docs: decoded.docs.into_iter().map(|d| d.doc).collect(),
        blobs: decoded.blobs,
    })
}

pub(super) fn deterministic_id(domain: &str, space_id: &str, key: &str, prefix: &str) -> String {
    let digest = compute_blob_key(format!("{domain}:{space_id}:{key}").as_bytes());
    let short: String = digest
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .take(16)
        .collect();
    format!("{prefix}-{short}")
}

pub(super) fn deterministic_client_id(domain: &str, space_id: &str, key: &str) -> u64 {
    let digest = compute_blob_key(format!("{domain}:{space_id}:{key}").as_bytes());
    let mut seed = 0u64;
    for (idx, byte) in digest.bytes().take(8).enumerate() {
        seed |= u64::from(byte) << (idx * 8);
    }
    client_id_from_seed(seed)
}

pub fn decode_entries_with_id_mode(
    entries: Vec<(String, Vec<u8>)>,
    now_ms: i64,
    id_mode: OnboardingIdMode<'_>,
) -> ClientResult<DecodedSnapshotBundle> {
    let mut snapshots = Vec::new();
    let mut aliases = HashMap::new();
    let mut blobs = BTreeMap::new();
    for (path, bytes) in entries {
        let path = path.as_str();
        let file_name = path.rsplit('/').next().unwrap_or(path);
        if path.ends_with('/')
            || path.starts_with("__MACOSX/")
            || file_name.starts_with("._")
            || file_name == ".DS_Store"
            || matches!(path, "info.json" | "__info__.json")
        {
            continue;
        }
        if let Some(asset) = path.strip_prefix("assets/") {
            let id = asset
                .rsplit_once('.')
                .filter(|(_, ext)| !ext.is_empty())
                .map_or(asset, |(id, _)| id);
            ensure(!id.is_empty(), "The snapshot asset has no ID.")?;
            let key = compute_blob_key(&bytes);
            ensure(
                aliases.insert(id.to_owned(), key.clone()).is_none(),
                "The snapshot contains a duplicate asset ID.",
            )?;
            blobs.entry(key).or_insert(PortableBlob { bytes });
        } else if path.ends_with(".snapshot.json") {
            let snapshot = serde_json::from_slice::<Snapshot>(&bytes)
                .map_err(|e| err(format!("Cannot read a BlockSuite document snapshot: {e}")))?;
            snapshots.push(snapshot);
        }
    }
    ensure(
        !snapshots.is_empty(),
        "The ZIP contains no document snapshots.",
    )?;
    if matches!(id_mode, OnboardingIdMode::Deterministic { .. }) {
        crate::sort_slice_by(&mut snapshots, |a, b| a.meta.id.cmp(&b.meta.id));
    }

    let mut ids = HashMap::new();
    let mut clients = Vec::with_capacity(snapshots.len());
    let mut new_ids = HashSet::new();
    for snapshot in &snapshots {
        ensure(
            snapshot.kind == "page"
                && !snapshot.meta.id.is_empty()
                && snapshot.blocks.flavour == "affine:page",
            "The ZIP contains an invalid document snapshot.",
        )?;
        let (client, id) = match id_mode {
            OnboardingIdMode::Deterministic { space_id } => (
                deterministic_client_id("onboarding-doc-client", space_id, &snapshot.meta.id),
                deterministic_id("onboarding-doc-id", space_id, &snapshot.meta.id, "onb"),
            ),
            OnboardingIdMode::Random => {
                let client = try_random_client_id().map_err(|e| err(e.to_string()))?;
                (client, format!("doc-{client:x}"))
            }
        };
        ensure(
            new_ids.insert(id.clone()),
            "Cannot allocate a new document ID.",
        )?;
        ensure(
            ids.insert(snapshot.meta.id.clone(), id).is_none(),
            "The ZIP contains a duplicate document ID.",
        )?;
        clients.push(client);
    }

    let docs = snapshots
        .into_iter()
        .zip(clients)
        .map(|(mut snapshot, client)| {
            let orig_id = snapshot.meta.id.clone();
            let meta_title = snapshot.meta.title.clone();
            let doc_id = ids[&orig_id].clone();
            let client = validate_client_id(client).map_err(|e| err(e.to_string()))?;
            let mut session = new_doc_session::<()>(
                DocOptions::from_identity(client, doc_id.clone()).auto_gc(true),
                SessionConfig {
                    undo: SessionUndoConfig::Disabled,
                },
            );
            let blocks_target = TypeTarget::from(
                session
                    .ensure_root("blocks", YTypeKind::Map)
                    .map_err(|e| err(e.to_string()))?,
            );
            let title = snapshot.blocks.props.get("title");
            let missing_title = title.is_none_or(|title| {
                title[TEXT] == true && title["delta"].as_array().is_some_and(Vec::is_empty)
            });
            if !snapshot.meta.title.is_empty() && missing_title {
                snapshot.blocks.props.insert(
                    "title".into(),
                    json!({
                        (TEXT): true, "delta": [{"insert": snapshot.meta.title}]
                    }),
                );
            }
            let resolved_title = if !meta_title.is_empty() {
                meta_title
            } else {
                extract_title_from_props(&snapshot.blocks.props)
            };
            let has_page_note = snapshot.blocks.children.iter().any(|block| {
                block.flavour == "affine:note"
                    && block.props.get("displayMode").and_then(Value::as_str) != Some("edgeless")
                    && block.props.get("hidden") != Some(&Value::Bool(true))
            });
            let mode = if has_page_note {
                DocMode::Page
            } else {
                DocMode::Edgeless
            };
            let mut seen_ids = HashSet::new();
            session
                .begin_tx(SessionTxOrigin::Untracked)
                .map_err(|e| err(e.to_string()))?;
            import_block(
                &mut session,
                &blocks_target,
                snapshot.blocks,
                true,
                &mut seen_ids,
                &ids,
                &aliases,
            )?;
            session.commit_tx().map_err(|e| err(e.to_string()))?;
            let update_v1 = session.encode_update_v1().map_err(|e| err(e.to_string()))?;
            ensure(
                !session
                    .into_doc()
                    .map_err(|e| err(e.to_string()))?
                    .has_pending_updates(),
                "The snapshot contains incomplete CRDT updates.",
            )?;
            Ok(DecodedSnapshotDoc {
                orig_id,
                title: resolved_title,
                doc: PortableDoc {
                    id: doc_id,
                    client,
                    update_v1,
                    mode,
                    create_date_ms: snapshot.meta.create_date.unwrap_or(match id_mode {
                        OnboardingIdMode::Deterministic { .. } => 0,
                        OnboardingIdMode::Random => now_ms,
                    }),
                    tags: snapshot.meta.tags,
                },
            })
        })
        .collect::<ClientResult<_>>()?;
    Ok(DecodedSnapshotBundle { docs, blobs })
}

fn extract_title_from_props(props: &BTreeMap<String, Value>) -> String {
    let Some(title) = props.get("title") else {
        return String::new();
    };
    let Some(delta) = title.get("delta").and_then(Value::as_array) else {
        return String::new();
    };
    let mut out = String::new();
    for op in delta {
        if let Some(text) = op.get("insert").and_then(Value::as_str) {
            out.push_str(text);
        }
    }
    out
}

fn import_block(
    session: &mut DocSession<()>,
    blocks_target: &TypeTarget,
    mut block: BlockSnapshot,
    is_root: bool,
    seen_ids: &mut HashSet<String>,
    ids: &HashMap<String, String>,
    aliases: &HashMap<String, String>,
) -> ClientResult<()> {
    ensure(
        block.kind == "block"
            && !block.id.is_empty()
            && !block.flavour.is_empty()
            && (is_root || block.flavour != "affine:page"),
        "The snapshot contains an invalid block.",
    )?;
    if matches!(
        block.flavour.as_str(),
        "affine:embed-linked-doc" | "affine:embed-synced-doc"
    ) && !block.props.contains_key("workspaceId")
    {
        remap_page_id(block.props.get_mut("pageId"), ids);
    }
    for (key, value) in &mut block.props {
        rewrite_references(key, value, ids, aliases)?;
    }
    let is_surface = block.flavour == "affine:surface";
    let version = match block.version {
        Some(version) => {
            i32::try_from(version).map_err(|_| err("The block version is invalid."))?
        }
        None => match block.flavour.as_str() {
            "affine:page" => 2,
            "affine:surface" => 5,
            "affine:database" => 3,
            _ => 1,
        },
    };
    let mut entries = Vec::with_capacity(4 + block.props.len());
    let child_ids = block
        .children
        .iter()
        .map(|child| SessionValue::Any(Any::String(child.id.clone())))
        .collect();
    entries.push((
        "sys:id".to_owned(),
        SessionValue::Any(Any::String(block.id.clone())),
    ));
    entries.push((
        "sys:flavour".to_owned(),
        SessionValue::Any(Any::String(block.flavour.clone())),
    ));
    entries.push((
        "sys:version".to_owned(),
        SessionValue::Any(Any::Integer(version)),
    ));
    entries.push(("sys:children".to_owned(), SessionValue::Array(child_ids)));
    for (key, value) in block.props {
        if is_surface && key == "elements" {
            ensure(value.is_object(), "The surface elements are invalid.")?;
            entries.push(("prop:elements".into(), boxed(import_value(value)?)));
        } else {
            entries.push((format!("prop:{key}"), import_value(value)?));
        }
    }
    if !seen_ids.insert(block.id.clone()) {
        return Err(err(format!("duplicate block id: {}", block.id)));
    }
    session
        .map_set(blocks_target, block.id, SessionValue::Map(entries))
        .map_err(|e| err(e.to_string()))?;
    for child in block.children {
        import_block(session, blocks_target, child, false, seen_ids, ids, aliases)?;
    }
    Ok(())
}

fn rewrite_references(
    key: &str,
    value: &mut Value,
    ids: &HashMap<String, String>,
    aliases: &HashMap<String, String>,
) -> ClientResult<()> {
    match value {
        Value::String(text) if key == "sourceId" && !text.is_empty() => {
            let asset = text.strip_prefix('/').unwrap_or(text);
            *text = aliases
                .get(asset)
                .ok_or_else(|| err("A referenced snapshot asset is missing."))?
                .clone();
        }
        Value::Object(map) => {
            if key == "reference"
                && !map.contains_key("workspaceId")
                && matches!(
                    map.get("type").and_then(Value::as_str),
                    Some("LinkedPage" | "Subpage")
                )
            {
                remap_page_id(map.get_mut("pageId"), ids);
            }
            for (key, child) in map.iter_mut() {
                rewrite_references(key, child, ids, aliases)?;
            }
        }
        Value::Array(values) => {
            for child in values {
                rewrite_references("", child, ids, aliases)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn remap_page_id(value: Option<&mut Value>, ids: &HashMap<String, String>) {
    if let Some(Value::String(id)) = value
        && let Some(new_id) = ids.get(id)
    {
        id.clone_from(new_id);
    }
}

fn import_value(value: Value) -> ClientResult<SessionValue> {
    match value {
        Value::Object(mut map)
            if map.get(TEXT) == Some(&Value::Bool(true))
                || map.get(SURFACE_TEXT) == Some(&Value::Bool(true)) =>
        {
            let Value::Array(ops) = map
                .remove("delta")
                .ok_or_else(|| err("The block text delta is invalid."))?
            else {
                return Err(err("The block text delta is invalid."));
            };
            let delta = ops
                .into_iter()
                .map(|op| -> ClientResult<_> {
                    let Value::Object(mut op) = op else {
                        return Err(err("The text delta has no insert."));
                    };
                    let insert = match op
                        .remove("insert")
                        .ok_or_else(|| err("The text delta has no insert."))?
                    {
                        Value::String(text) => TextInsert::Text(text),
                        embed => TextInsert::Embed(vec![serde_json::from_value(embed)?]),
                    };
                    let format = op
                        .remove("attributes")
                        .map(serde_json::from_value)
                        .transpose()?;
                    Ok(TextDeltaOp::Insert { insert, format })
                })
                .collect::<ClientResult<_>>()?;
            Ok(SessionValue::Text(delta))
        }
        Value::Object(mut map) if map.get(SURFACE_MAP) == Some(&Value::Bool(true)) => import_value(
            map.remove("json")
                .ok_or_else(|| err("The surface map has no data."))?,
        ),
        Value::Object(mut map) if map.get(NATIVE_UNIQ_IDENTIFIER) == Some(&Value::Bool(true)) => {
            Ok(boxed(import_value(map.remove("value").ok_or_else(
                || err("The boxed property has no value."),
            )?)?))
        }
        Value::Object(map) => Ok(SessionValue::Map(
            map.into_iter()
                .map(|(key, value)| Ok((key, import_value(value)?)))
                .collect::<ClientResult<_>>()?,
        )),
        Value::Array(list) => Ok(SessionValue::Array(
            list.into_iter()
                .map(import_value)
                .collect::<ClientResult<_>>()?,
        )),
        other => Ok(SessionValue::Any(serde_json::from_value(other)?)),
    }
}

fn boxed(value: SessionValue) -> SessionValue {
    SessionValue::Map(vec![
        (
            "type".into(),
            SessionValue::Any(Any::String(NATIVE_UNIQ_IDENTIFIER.into())),
        ),
        ("value".into(), value),
    ])
}

pub fn encode(
    page: &PageDocSession,
    root: &BlockNode,
    title: &str,
    created_at_ms: i64,
    tags: &[String],
    mut read_blob: impl FnMut(&str) -> Option<Vec<u8>>,
) -> ClientResult<Vec<u8>> {
    let mut assets = BTreeMap::new();
    let blocks = export_block(page, root, &mut read_blob, &mut assets)?;
    let snapshot = Snapshot {
        kind: "page".into(),
        meta: Meta {
            id: page.guid().to_owned(),
            title: title.to_owned(),
            create_date: Some(created_at_ms),
            tags: tags.to_vec(),
        },
        blocks,
    };
    let mut entries: Vec<_> = crate::collect_btree_map(assets.into_values())
        .into_iter()
        .collect();
    let name = if title.is_empty() { "untitled" } else { title };
    let filename: String = format!("{name}-{}", page.guid())
        .chars()
        .take(160)
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    entries.insert(
        0,
        (
            format!("{filename}.snapshot.json"),
            serde_json::to_vec(&snapshot)?,
        ),
    );
    mini_zip::write(entries)
}

fn export_block(
    page: &PageDocSession,
    block: &BlockNode,
    read_blob: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    assets: &mut BTreeMap<String, (String, Vec<u8>)>,
) -> ClientResult<BlockSnapshot> {
    let mut props: BTreeMap<_, _> = page
        .export_slice_props(&block.id)
        .map_err(|e| err(e.to_string()))?
        .into_iter()
        .filter_map(|(key, value)| key.strip_prefix("prop:").map(|key| (key.to_owned(), value)))
        .collect();
    let surface = block.flavour == "affine:surface";
    let table = block.flavour == "affine:table";
    if table {
        let flat: Vec<_> = props
            .keys()
            .filter(|key| {
                key.split_once('.')
                    .is_some_and(|(group, _)| matches!(group, "rows" | "columns" | "cells"))
            })
            .cloned()
            .collect();
        for key in flat {
            let Some(value) = props.remove(&key) else {
                continue;
            };
            let fields = key.splitn(3, '.').collect::<Vec<_>>();
            if let [group, id, field] = fields.as_slice() {
                let entries = props
                    .entry((*group).into())
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| err("The table properties are invalid."))?;
                entries
                    .entry(*id)
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(|| err("The table entry is invalid."))?
                    .insert((*field).into(), value);
            }
        }
    }
    if surface && let Some(elements) = props.get_mut("elements") {
        if elements["type"] == NATIVE_UNIQ_IDENTIFIER {
            *elements = elements["value"].take();
        }
        if let Some(elements) = elements.as_object_mut() {
            for element in elements.values_mut().filter_map(Value::as_object_mut) {
                let group = element
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| matches!(kind, "group" | "mindmap"));
                for (key, property) in element.iter_mut() {
                    if property[TEXT] == true {
                        *property = json!({(SURFACE_TEXT):true,"delta":property["delta"].take()});
                    } else if property["type"] == NATIVE_UNIQ_IDENTIFIER {
                        *property = json!({(SURFACE_MAP):true,"json":property["value"].take()});
                    } else if group && key == "children" && property.is_object() {
                        *property = json!({(SURFACE_MAP):true,"json":property.take()});
                    }
                }
            }
        }
    }
    for (key, value) in props.iter_mut() {
        export_value(key, value, read_blob, assets)?;
    }
    let children = block
        .children
        .iter()
        .map(|child| export_block(page, child, read_blob, assets))
        .collect::<ClientResult<_>>()?;
    Ok(BlockSnapshot {
        kind: "block".into(),
        id: block.id.clone(),
        flavour: block.flavour.clone(),
        version: block.version,
        props,
        children,
    })
}

fn export_value(
    key: &str,
    value: &mut Value,
    read_blob: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    assets: &mut BTreeMap<String, (String, Vec<u8>)>,
) -> ClientResult<()> {
    match value {
        Value::String(source) if key == "sourceId" && !source.is_empty() => {
            if !assets.contains_key(source) {
                let bytes = read_blob(source)
                    .ok_or_else(|| err("A document attachment is unavailable."))?;
                let digest = compute_blob_key(&bytes);
                let extension = asset_extension(&bytes);
                assets.insert(
                    source.clone(),
                    (format!("assets/{digest}.{extension}"), bytes),
                );
            }
            let (path, _) = &assets[source];
            let id = path
                .strip_prefix("assets/")
                .and_then(|name| name.rsplit_once('.'))
                .map(|(id, _)| id)
                .ok_or_else(|| err("The asset has no ID."))?;
            *source = format!("/{id}");
        }
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                export_value(key, child, read_blob, assets)?;
            }
            if map.get("type").and_then(Value::as_str) == Some(NATIVE_UNIQ_IDENTIFIER)
                && let Some(value) = map.remove("value")
            {
                *map = Map::from_iter([
                    (NATIVE_UNIQ_IDENTIFIER.into(), json!(true)),
                    ("value".into(), value),
                ]);
            }
        }
        Value::Array(list) => {
            for child in list {
                export_value("", child, read_blob, assets)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn asset_extension(bytes: &[u8]) -> &'static str {
    match image_mime::sniff(bytes) {
        Some("image/jpeg") => "jpg",
        Some("image/png") => "png",
        Some("image/webp") => "webp",
        Some("image/gif") => "gif",
        Some("image/bmp") => "bmp",
        Some("image/avif") => "avif",
        _ if bytes.starts_with(b"%PDF-") => "pdf",
        _ if std::str::from_utf8(bytes).is_ok_and(|text| {
            let text = text.trim_start_matches('\u{feff}').trim_start();
            let body = text
                .strip_prefix("<?xml")
                .and_then(|declaration| declaration.split_once("?>"))
                .map_or(text, |(_, body)| body.trim_start());
            body.strip_prefix('<')
                .and_then(|tag| tag.strip_prefix("svg"))
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>'))
        }) =>
        {
            "svg"
        }
        _ => "blob",
    }
}
