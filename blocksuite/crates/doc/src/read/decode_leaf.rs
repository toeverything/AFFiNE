use std::collections::{BTreeMap, HashMap};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, TypeIdentity, TypeTarget};

use crate::{DocResult, session::PageDocSession};

use super::{
    BlockContent, RawBlock,
    block_lookup::{TRIM_SURFACE_ELEMENTS, trimmed_prop_bit},
    cache::snapshot_reader,
    cache_assemble::{
        CachedLeafBlock, CachedSurfaceElements, LeafPayload, OwnedLeafPayload,
        decode_surface_element,
    },
    heading::{
        any_as_f64, boolean, number, parse_list_type, parse_paragraph_type, str_ref, string,
        text_align,
    },
    rich_blocks::skip_prop_export,
};

#[derive(Default)]
struct BlockFields {
    flavour: String,
    version: Option<i64>,
    children: Vec<String>,
    irregular_children: bool,
    sys_created_at: Option<i64>,
}

impl BlockFields {
    fn read(
        page: &PageDocSession,
        entries: &mut Vec<(String, SessionReadValue)>,
    ) -> DocResult<Self> {
        let mut fields = Self::default();
        let session = page.inner();
        for (key, value) in entries.extract_if(.., |(key, value)| match (key.as_str(), value) {
            ("sys:flavour", SessionReadValue::Any(Any::String(_)))
            | ("sys:version", SessionReadValue::Any(_))
            | ("sys:children", SessionReadValue::Array(_)) => true,
            ("sys:createdAt", SessionReadValue::Any(any)) => {
                fields.sys_created_at = any_as_f64(any).map(|v| v as i64);
                false
            }
            _ => false,
        }) {
            match (key.as_str(), value) {
                ("sys:flavour", SessionReadValue::Any(Any::String(flavour))) => {
                    fields.flavour = flavour;
                }
                ("sys:version", SessionReadValue::Any(any)) => {
                    fields.version = any_as_f64(&any).map(|v| v as i64);
                }
                ("sys:children", SessionReadValue::Array(array)) => {
                    let items = session.read_array(&TypeTarget::Identity(array))?;
                    fields.children.reserve_exact(items.len());
                    for item in items {
                        if let SessionReadValue::Any(Any::String(child)) = item {
                            fields.children.push(child);
                        } else {
                            fields.irregular_children = true;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(fields)
    }

    fn into_raw(self, entries: Vec<(String, SessionReadValue)>) -> RawBlock {
        let mut ordered_entries = BTreeMap::new();
        for (key, value) in entries {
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

pub(super) fn decode_leaf_block(
    page: &PageDocSession,
    block_id: &str,
    identity: TypeIdentity,
) -> DocResult<CachedLeafBlock> {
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
        };
        (fields, content, surface)
    };
    Ok(CachedLeafBlock {
        flavour: fields.flavour,
        version: fields.version,
        children: fields.children,
        irregular_children: fields.irregular_children,
        sys_created_at: fields.sys_created_at,
        payload: LeafPayload::Owned(Box::new(OwnedLeafPayload { props, content })),
        surface: surface.map(Box::new),
        trimmed_flags,
        visited_mark: 0,
    })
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
        assert_eq!(note_leaf.children.len(), 10_000);
        assert_eq!(note_leaf.children.capacity(), 10_000);

        let Some(SessionReadValue::Map(para_id)) =
            page.inner().get_map_value(page.blocks_target(), "p0")?
        else {
            panic!("paragraph block missing");
        };
        let para_leaf = super::decode_leaf_block(&page, "p0", para_id)?;
        assert!(para_leaf.children.is_empty());
        assert_eq!(para_leaf.children.capacity(), 0);
        Ok(())
    }
}
