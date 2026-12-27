// compat(client-0275): bs-zip-snapshot-v1

use std::collections::{BTreeMap, HashMap, HashSet};

use affine_store::{blob::compute_blob_key, directory::DocMode};
use anyhow::{Context as _, Result, ensure};
use blocksuite_playground_doc::{
    crdt_v1::new_doc_session, read::BlockNode, schema::NATIVE_UNIQ_IDENTIFIER,
    session::PageDocSession, try_random_client_id, validate_client_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use y_octo::{
    Any, DocOptions, DocSession, SessionConfig, SessionTxOrigin, SessionUndoConfig, SessionValue,
    TextDeltaOp, TextInsert, TypeTarget, YTypeKind,
};

use super::{PortableBlob, PortableDoc, PortableDocBundle, image_mime, mini_zip};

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

#[cfg(test)]
pub(super) fn decode(bytes: &[u8], now_ms: i64) -> Result<PortableDocBundle> {
    decode_entries(
        mini_zip::read(bytes)?
            .into_iter()
            .map(|(path, bytes)| (path.to_owned(), bytes))
            .collect(),
        now_ms,
    )
}

pub(super) fn decode_entries(
    entries: Vec<(String, Vec<u8>)>,
    now_ms: i64,
) -> Result<PortableDocBundle> {
    let mut snapshots = Vec::new();
    let mut aliases = HashMap::new();
    let mut blobs = BTreeMap::new();
    for (path, bytes) in entries {
        let path = path.as_str();
        if path.ends_with('/')
            || path.starts_with("__MACOSX/")
            || path.rsplit('/').next() == Some(".DS_Store")
            || matches!(path, "info.json" | "__info__.json")
        {
            continue;
        }
        if let Some(asset) = path.strip_prefix("assets/") {
            let id = asset
                .rsplit_once('.')
                .filter(|(_, ext)| !ext.is_empty())
                .map_or(asset, |(id, _)| id);
            ensure!(!id.is_empty(), "The snapshot asset has no ID.");
            let key = compute_blob_key(&bytes);
            ensure!(
                aliases.insert(id.to_owned(), key.clone()).is_none(),
                "The snapshot contains a duplicate asset ID."
            );
            blobs.entry(key).or_insert(PortableBlob { bytes });
        } else if path.ends_with(".snapshot.json") {
            snapshots.push(
                serde_json::from_slice::<Snapshot>(&bytes)
                    .context("Cannot read a BlockSuite document snapshot.")?,
            );
        }
    }
    ensure!(
        !snapshots.is_empty(),
        "The ZIP contains no document snapshots."
    );

    let mut ids = HashMap::new();
    let mut clients = Vec::with_capacity(snapshots.len());
    let mut new_ids = HashSet::new();
    for snapshot in &snapshots {
        ensure!(
            snapshot.kind == "page"
                && !snapshot.meta.id.is_empty()
                && snapshot.blocks.flavour == "affine:page",
            "The ZIP contains an invalid document snapshot."
        );
        let client = try_random_client_id()?;
        let id = format!("doc-{client:x}");
        ensure!(
            new_ids.insert(id.clone()),
            "Cannot allocate a new document ID."
        );
        ensure!(
            ids.insert(snapshot.meta.id.clone(), id).is_none(),
            "The ZIP contains a duplicate document ID."
        );
        clients.push(client);
    }
    let docs = snapshots
        .into_iter()
        .zip(clients)
        .map(|(mut snapshot, client)| {
            let doc_id = ids[&snapshot.meta.id].clone();
            let client = validate_client_id(client)?;
            let mut session = new_doc_session::<()>(
                DocOptions::from_identity(client, doc_id.clone()).auto_gc(true),
                SessionConfig {
                    undo: SessionUndoConfig::Disabled,
                },
            );
            let blocks_target = TypeTarget::from(session.ensure_root("blocks", YTypeKind::Map)?);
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
            session.begin_tx(SessionTxOrigin::Untracked)?;
            import_block(
                &mut session,
                &blocks_target,
                snapshot.blocks,
                true,
                &mut seen_ids,
                &ids,
                &aliases,
            )?;
            session.commit_tx()?;
            let update_v1 = session.encode_update_v1()?;
            ensure!(
                !session.into_doc()?.has_pending_updates(),
                "The snapshot contains incomplete CRDT updates."
            );
            Ok(PortableDoc {
                id: doc_id,
                client,
                update_v1,
                mode,
                create_date_ms: snapshot.meta.create_date.unwrap_or(now_ms),
                tags: snapshot.meta.tags,
            })
        })
        .collect::<Result<_>>()?;
    Ok(PortableDocBundle { docs, blobs })
}

fn import_block(
    session: &mut DocSession<()>,
    blocks_target: &TypeTarget,
    mut block: BlockSnapshot,
    is_root: bool,
    seen_ids: &mut HashSet<String>,
    ids: &HashMap<String, String>,
    aliases: &HashMap<String, String>,
) -> Result<()> {
    ensure!(
        block.kind == "block"
            && !block.id.is_empty()
            && !block.flavour.is_empty()
            && (is_root || block.flavour != "affine:page"),
        "The snapshot contains an invalid block."
    );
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
        Some(version) => i32::try_from(version).context("The block version is invalid.")?,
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
            ensure!(value.is_object(), "The surface elements are invalid.");
            entries.push(("prop:elements".into(), boxed(import_value(value)?)));
        } else {
            entries.push((format!("prop:{key}"), import_value(value)?));
        }
    }
    ensure!(
        seen_ids.insert(block.id.clone()),
        "duplicate block id: {}",
        block.id
    );
    session.map_set(blocks_target, block.id, SessionValue::Map(entries))?;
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
) -> Result<()> {
    // The archive has document IDs but no source workspace. Keep URLs as written.
    match value {
        Value::String(text) if key == "sourceId" && !text.is_empty() => {
            let asset = text.strip_prefix('/').unwrap_or(text);
            *text = aliases
                .get(asset)
                .context("A referenced snapshot asset is missing.")?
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

fn import_value(value: Value) -> Result<SessionValue> {
    match value {
        Value::Object(mut map)
            if map.get(TEXT) == Some(&Value::Bool(true))
                || map.get(SURFACE_TEXT) == Some(&Value::Bool(true)) =>
        {
            let Value::Array(ops) = map
                .remove("delta")
                .context("The block text delta is invalid.")?
            else {
                anyhow::bail!("The block text delta is invalid.");
            };
            let delta = ops
                .into_iter()
                .map(|op| -> Result<_> {
                    let Value::Object(mut op) = op else {
                        anyhow::bail!("The text delta has no insert.");
                    };
                    let insert = match op
                        .remove("insert")
                        .context("The text delta has no insert.")?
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
                .collect::<Result<_>>()?;
            Ok(SessionValue::Text(delta))
        }
        Value::Object(mut map) if map.get(SURFACE_MAP) == Some(&Value::Bool(true)) => {
            import_value(map.remove("json").context("The surface map has no data.")?)
        }
        Value::Object(mut map) if map.get(NATIVE_UNIQ_IDENTIFIER) == Some(&Value::Bool(true)) => {
            Ok(boxed(import_value(
                map.remove("value")
                    .context("The boxed property has no value.")?,
            )?))
        }
        Value::Object(map) => Ok(SessionValue::Map(
            map.into_iter()
                .map(|(key, value)| Ok((key, import_value(value)?)))
                .collect::<Result<_>>()?,
        )),
        Value::Array(list) => Ok(SessionValue::Array(
            list.into_iter().map(import_value).collect::<Result<_>>()?,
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

pub(super) fn encode(
    page: &PageDocSession,
    root: &BlockNode,
    title: &str,
    created_at_ms: i64,
    tags: &[String],
    mut read_blob: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Result<Vec<u8>> {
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
    let mut entries: Vec<_> = assets
        .into_values()
        .collect::<BTreeMap<_, _>>()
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
    node: &BlockNode,
    read_blob: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    assets: &mut BTreeMap<String, (String, Vec<u8>)>,
) -> Result<BlockSnapshot> {
    let mut props: BTreeMap<_, _> = page
        .export_slice_props(&node.id)?
        .into_iter()
        .filter_map(|(key, value)| key.strip_prefix("prop:").map(|key| (key.to_owned(), value)))
        .collect();
    let surface = node.flavour == "affine:surface";
    let table = node.flavour == "affine:table";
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
                    .context("The table properties are invalid.")?;
                entries
                    .entry(*id)
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .context("The table entry is invalid.")?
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
    let children = node
        .children
        .iter()
        .map(|child| export_block(page, child, read_blob, assets))
        .collect::<Result<_>>()?;
    Ok(BlockSnapshot {
        kind: "block".into(),
        id: node.id.clone(),
        flavour: node.flavour.clone(),
        version: node.version,
        props,
        children,
    })
}

fn export_value(
    key: &str,
    value: &mut Value,
    read_blob: &mut impl FnMut(&str) -> Option<Vec<u8>>,
    assets: &mut BTreeMap<String, (String, Vec<u8>)>,
) -> Result<()> {
    match value {
        Value::String(source) if key == "sourceId" && !source.is_empty() => {
            if !assets.contains_key(source) {
                let bytes = read_blob(source).context("A document attachment is unavailable.")?;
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
                .context("The asset has no ID.")?;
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

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{
        BlockSpec, ListType, ParagraphType, SurfaceElementSpec,
    };

    use super::*;

    fn text_json(text: &str) -> Value {
        json!({
            (TEXT): true,
            "delta": [{"insert": text}],
        })
    }

    #[test]
    fn single_tx_zip_import_matches_page_snapshot_and_v1_order() -> Result<()> {
        let mut baseline = PageDocSession::new("doc-ref", 222)?;
        baseline.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Complex".into(),
            },
            None,
            None,
            1,
        )?;
        baseline.add_block("surf-1", BlockSpec::Surface, Some("page-1"), None, 2)?;
        baseline.add_block(
            "frame-b",
            BlockSpec::Frame {
                title: "Second".into(),
                xywh: Some("[200,0,100,100]".into()),
                presentation_index: Some("a1".into()),
            },
            Some("surf-1"),
            None,
            3,
        )?;
        baseline.add_block(
            "frame-a",
            BlockSpec::Frame {
                title: "First".into(),
                xywh: Some("[0,0,100,100]".into()),
                presentation_index: Some("a0".into()),
            },
            Some("surf-1"),
            None,
            4,
        )?;
        baseline.add_surface_element(
            "surf-1",
            "shape",
            "shape-1",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,80,80]".into(),
                seed: 7,
                filled: false,
                text: Some("Box".into()),
            },
            5,
        )?;
        baseline.add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("page-1"),
            None,
            6,
        )?;
        baseline.add_block(
            "list-1",
            BlockSpec::List {
                list_type: ListType::Bulleted,
                text: "Parent".into(),
                checked: false,
                order: None,
            },
            Some("note-1"),
            None,
            7,
        )?;
        baseline.add_block(
            "list-2",
            BlockSpec::List {
                list_type: ListType::Numbered,
                text: "Child".into(),
                checked: false,
                order: Some(1),
            },
            Some("list-1"),
            None,
            8,
        )?;
        baseline.add_block(
            "para-1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Body".into(),
            },
            Some("note-1"),
            None,
            9,
        )?;
        let expected = baseline.read_page_snapshot()?;
        let zip = encode(
            &baseline,
            expected.root.as_ref().context("expected root")?,
            "Complex",
            10,
            &[],
            |_| None,
        )?;
        let bundle = decode(&zip, 20)?;
        let doc = bundle.docs.into_iter().next().context("zip doc")?;
        let mut actual_page = PageDocSession::new(&doc.id, doc.client + 1)?;
        actual_page.apply_remote_update_v1(&doc.update_v1)?;
        let actual = actual_page.read_page_snapshot()?;
        assert_eq!(actual.root, expected.root);
        assert_eq!(actual.detached, expected.detached);
        assert_eq!(
            actual.surface_ref_registration,
            expected.surface_ref_registration
        );
        assert_eq!(
            actual.surface_ref_registration.frame_ids.as_ref(),
            ["frame-b".to_owned(), "frame-a".to_owned()]
        );
        Ok(())
    }

    #[test]
    fn single_tx_zip_import_rejects_duplicate_block_ids() -> Result<()> {
        let dup_snapshot = Snapshot {
            kind: "page".into(),
            meta: Meta {
                id: "dup-page".into(),
                title: "Dup".into(),
                create_date: None,
                tags: Vec::new(),
            },
            blocks: BlockSnapshot {
                kind: "block".into(),
                id: "root".into(),
                flavour: "affine:page".into(),
                version: None,
                props: BTreeMap::from([("title".into(), text_json("Dup"))]),
                children: vec![BlockSnapshot {
                    kind: "block".into(),
                    id: "root".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    props: BTreeMap::new(),
                    children: Vec::new(),
                }],
            },
        };
        let err = match decode_entries(
            vec![(
                "dup.snapshot.json".into(),
                serde_json::to_vec(&dup_snapshot)?,
            )],
            100,
        ) {
            Ok(_) => anyhow::bail!("expected duplicate block id failure"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("duplicate block id: root"));
        Ok(())
    }
}
