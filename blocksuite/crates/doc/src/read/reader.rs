use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, TextDeltaOp, TextInsert, TypeIdentity, TypeTarget};

use super::{
    BlockContent, BlockNode, ExternalEmbedKind, MAX_BLOCK_DEPTH, NoteDisplayMode, PageSnapshot,
    RawBlock, RichText, SnapshotReadMode, TranscriptionData, cache, database,
    heading::{boolean, number, parse_list_type, parse_paragraph_type, string, text_align},
    transcription,
};
use crate::{DocResult, schema::UnknownBlock, session::PageDocSession};

#[derive(Clone, Copy)]
enum BlockEntries<'a> {
    Loaded(&'a RawBlock),
    Live(&'a TypeTarget),
}

impl PageDocSession {
    /// Read Page-visible block fields for search indexing. Reuses `SnapshotReadCache` when
    /// already initialized outside a transaction, and reads directly from `y-octo` when cold.
    pub fn read_searchable_page_snapshot(&self) -> DocResult<PageSnapshot> {
        if self.tx_depth() == 0 {
            let mut cache = self.snapshot_cache_mut();
            if let Some(project) = cache.searchable_projector()
                && let Some(snap) = project(self, &mut cache)?
            {
                return Ok(snap);
            }
        }
        let mut blocks: Vec<_> = self
            .inner()
            .read_map(self.blocks_target())?
            .into_iter()
            .filter_map(|(id, v)| match v {
                SessionReadValue::Map(ident) => Some((id, ident)),
                _ => None,
            })
            .collect();
        crate::wasm_sort::sort_by(&mut blocks, |(a, _), (b, _)| a.cmp(b));
        let mut root = None;
        for (id, ident) in &blocks {
            let t = TypeTarget::Identity(ident.clone());
            let f = self.inner().get_map_value(&t, "sys:flavour")?;
            if matches!(f, Some(SessionReadValue::Any(Any::String(s))) if s == "affine:page") {
                let mut r = SnapshotReader {
                    page: self,
                    raw: BTreeMap::new(),
                    visited: BTreeSet::new(),
                };
                root = r.visit_searchable(&blocks, id, 0, true)?;
                break;
            }
        }
        Ok(PageSnapshot {
            doc_id: self.guid().to_string(),
            root,
            detached: Vec::new(),
            surface_ref_registration: Arc::default(),
            lookup: Default::default(),
        })
    }
}

pub(super) struct SnapshotReader<'a> {
    pub(super) page: &'a PageDocSession,
    pub(super) raw: BTreeMap<String, RawBlock>,
    pub(super) visited: BTreeSet<String>,
}

impl SnapshotReader<'_> {
    pub(super) fn visit_searchable(
        &mut self,
        blocks: &[(String, TypeIdentity)],
        id: &str,
        depth: usize,
        mut keep: bool,
    ) -> DocResult<Option<BlockNode>> {
        let Ok(idx) = blocks.binary_search_by(|(k, _)| k.as_str().cmp(id)) else {
            return Ok(None);
        };
        if depth > MAX_BLOCK_DEPTH || !self.visited.insert(id.to_owned()) {
            return Ok(None);
        }
        let t = TypeTarget::Identity(blocks[idx].1.clone());
        let (mut flavour, mut content, mut walk) = (String::new(), BlockContent::Divider, true);
        if keep {
            flavour = string(self.page.inner().get_map_value(&t, "sys:flavour")?.as_ref())
                .unwrap_or_default();
            match flavour.as_str() {
                "affine:surface" | "affine:frame" | "affine:edgeless-text" => keep = false,
                "affine:database" => {
                    content =
                        BlockContent::Database(self.read_database_searchable(blocks, &t, depth)?);
                    walk = false;
                }
                _ => {
                    content = self.read_content_mode::<false>(
                        id,
                        &flavour,
                        BlockEntries::Live(&t),
                        &BTreeMap::new(),
                        &[],
                    )?;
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
            for cid in database::read_child_ids(self.page, &t)? {
                children.extend(self.visit_searchable(blocks, &cid, depth + 1, keep_children)?);
            }
        }
        if matches!(content, BlockContent::Attachment { .. }) {
            transcription::retain_active_transcription(&content, &mut children);
        }
        Ok(keep.then(|| BlockNode {
            id: id.to_string(),
            flavour,
            version: None,
            content,
            props: BTreeMap::new(),
            children,
        }))
    }

    pub(super) fn read_content(
        &self,
        id: &str,
        block: &RawBlock,
        props: &BTreeMap<String, JsonValue>,
        children: &[BlockNode],
    ) -> DocResult<BlockContent> {
        self.read_content_mode::<true>(
            id,
            &block.flavour,
            BlockEntries::Loaded(block),
            props,
            children,
        )
    }

    fn read_content_mode<const FULL: bool>(
        &self,
        id: &str,
        flavour: &str,
        entries: BlockEntries<'_>,
        props: &BTreeMap<String, JsonValue>,
        children: &[BlockNode],
    ) -> DocResult<BlockContent> {
        let loaded = match entries {
            BlockEntries::Loaded(b) if FULL => Some(b),
            _ => None,
        };
        let get = |k| {
            Ok::<_, crate::DocError>(match entries {
                BlockEntries::Loaded(b) => b.entries.get(k).map(Cow::Borrowed),
                BlockEntries::Live(t) => self.page.inner().get_map_value(t, k)?.map(Cow::Owned),
            })
        };
        let opt = |k| FULL.then(|| get(k)).transpose().map(Option::flatten);
        let req_s = |k| Ok::<_, crate::DocError>(string(get(k)?.as_deref()));
        let opt_s = |k| Ok::<_, crate::DocError>(string(opt(k)?.as_deref()));
        let rich = |k| self.rich_text_mode::<FULL>(get(k)?.as_deref());
        Ok(match flavour {
            "affine:page" => BlockContent::Page {
                title: rich("prop:title")?,
            },
            "affine:surface" => match loaded {
                Some(b) => {
                    cache::decode_surface_prop_elements(
                        self.page,
                        id,
                        b.entries.get("prop:elements"),
                        &mut BTreeMap::new(),
                    )?
                    .0
                }
                None => BlockContent::Surface {
                    element_count: 0,
                    elements: Vec::new(),
                },
            },
            "affine:note" => BlockContent::Note {
                display_mode: NoteDisplayMode::parse(req_s("prop:displayMode")?.as_deref()),
                xywh: opt_s("prop:xywh")?.unwrap_or_default(),
                background: opt("prop:background")?
                    .map(|v| self.page.export_y_value(&v))
                    .transpose()?
                    .unwrap_or(JsonValue::Null),
                hidden: boolean(get("prop:hidden")?.as_deref()),
            },
            "affine:paragraph" => BlockContent::Paragraph {
                kind: parse_paragraph_type(opt_s("prop:type")?.as_deref()),
                text: rich("prop:text")?,
                collapsed: boolean(opt("prop:collapsed")?.as_deref()),
                text_align: text_align(opt("prop:textAlign")?.as_deref()),
            },
            "affine:list" => BlockContent::List {
                kind: parse_list_type(opt_s("prop:type")?.as_deref()),
                checked: boolean(opt("prop:checked")?.as_deref()),
                collapsed: boolean(opt("prop:collapsed")?.as_deref()),
                text: rich("prop:text")?,
                order: number(opt("prop:order")?.as_deref()).map(|v| v as i64),
                numbered_index: None,
                text_align: text_align(opt("prop:textAlign")?.as_deref()),
            },
            "affine:divider" => BlockContent::Divider,
            "affine:code" => BlockContent::Code {
                language: opt_s("prop:language")?.unwrap_or_default(),
                wrap: boolean(opt("prop:wrap")?.as_deref()),
                text: rich("prop:text")?.plain,
                caption: req_s("prop:caption")?.unwrap_or_default(),
            },
            "affine:image" => BlockContent::Image {
                source_id: opt_s("prop:sourceId")?.unwrap_or_default(),
                width: number(opt("prop:width")?.as_deref()).filter(|v| *v > 0.0),
                height: number(opt("prop:height")?.as_deref()).filter(|v| *v > 0.0),
                caption: req_s("prop:caption")?.unwrap_or_default(),
                text_align: text_align(opt("prop:textAlign")?.as_deref()),
            },
            "affine:bookmark" => BlockContent::Bookmark {
                url: req_s("prop:url")?.unwrap_or_default(),
                title: req_s("prop:title")?,
                description: req_s("prop:description")?,
                caption: req_s("prop:caption")?.unwrap_or_default(),
            },
            "affine:frame" => BlockContent::Frame {
                title: rich("prop:title")?,
                xywh: req_s("prop:xywh")?.unwrap_or_default(),
            },
            "affine:edgeless-text" => BlockContent::EdgelessText {
                xywh: req_s("prop:xywh")?.unwrap_or_default(),
            },
            "affine:latex" => BlockContent::Latex {
                latex: req_s("prop:latex")?.unwrap_or_default(),
            },
            "affine:callout" => BlockContent::Callout {
                icon: loaded
                    .map(|b| self.callout_icon(&b.entries, props))
                    .unwrap_or_default(),
                text: rich("prop:text")?,
                background_color: FULL.then(|| Self::callout_background(props)).flatten(),
            },
            "affine:table" => BlockContent::Table(match entries {
                BlockEntries::Loaded(b) => self.read_table_mode::<FULL>(id, &b.entries, None)?,
                BlockEntries::Live(t) => self.read_table_mode::<FULL>(
                    id,
                    &self.page.inner().read_map(t)?.into_iter().collect(),
                    None,
                )?,
            }),
            "affine:attachment" => BlockContent::Attachment {
                name: req_s("prop:name")?.unwrap_or_default(),
                size: number(opt("prop:size")?.as_deref()).map_or(0, |v| v as i64),
                mime_type: req_s("prop:type")?.unwrap_or_default(),
                source_id: opt_s("prop:sourceId")?.unwrap_or_default(),
                caption: req_s("prop:caption")?.unwrap_or_default(),
                embed: boolean(get("prop:embed")?.as_deref()),
            },
            "affine:embed-linked-doc" => BlockContent::EmbedLinkedDoc {
                page_id: opt_s("prop:pageId")?.unwrap_or_default(),
                style: opt_s("prop:style")?.unwrap_or_else(|| "horizontal".into()),
                caption: req_s("prop:caption")?.unwrap_or_default(),
            },
            "affine:embed-synced-doc" => BlockContent::EmbedSyncedDoc {
                page_id: opt_s("prop:pageId")?.unwrap_or_default(),
                caption: req_s("prop:caption")?.unwrap_or_default(),
            },
            "affine:surface-ref" => BlockContent::SurfaceRef {
                reference: opt_s("prop:reference")?.unwrap_or_default(),
                ref_flavour: opt_s("prop:refFlavour")?.unwrap_or_else(|| "affine:frame".into()),
                caption: req_s("prop:caption")?.unwrap_or_default(),
            },
            "affine:database" => BlockContent::Database(
                loaded
                    .map(|b| self.read_database(b, props, children))
                    .transpose()?
                    .unwrap_or_default(),
            ),
            "affine:transcription" => BlockContent::Transcription(TranscriptionData::from_props(
                opt_s("prop:jobId")?,
                opt_s("prop:createdBy")?,
                props.get("prop:transcription"),
            )),
            other => match ExternalEmbedKind::from_flavour(other) {
                Some(kind) => BlockContent::ExternalEmbed {
                    kind,
                    url: req_s("prop:url")?.unwrap_or_default(),
                    title: req_s("prop:title")?,
                    description: req_s("prop:description")?,
                    html: opt_s("prop:html")?,
                    caption: req_s("prop:caption")?.unwrap_or_default(),
                },
                None => BlockContent::Unknown(UnknownBlock {
                    id: id.to_string(),
                    flavour: flavour.to_string(),
                    version: loaded.and_then(|b| b.has_version.then_some(b.version)),
                    children: loaded.map(|b| b.children.clone()).unwrap_or_default(),
                    prop_keys: loaded
                        .map(|b| {
                            b.entries
                                .keys()
                                .filter(|k| k.starts_with("prop:"))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default(),
                }),
            },
        })
    }

    pub(super) fn rich_text(&self, value: Option<&SessionReadValue>) -> DocResult<RichText> {
        self.rich_text_mode::<true>(value)
    }

    pub(super) fn rich_text_with_mode(
        &self,
        value: Option<&SessionReadValue>,
        mode: SnapshotReadMode,
    ) -> DocResult<RichText> {
        match mode {
            SnapshotReadMode::Full => self.rich_text_mode::<true>(value),
            SnapshotReadMode::Searchable => self.rich_text_mode::<false>(value),
        }
    }

    pub(super) fn rich_text_mode<const FULL: bool>(
        &self,
        value: Option<&SessionReadValue>,
    ) -> DocResult<RichText> {
        let s = self.page.inner();
        Ok(match value {
            Some(SessionReadValue::Text(id)) => {
                let t = TypeTarget::Identity(id.clone());
                if FULL {
                    coalesce_delta(s.read_text_delta(&t)?)
                } else {
                    RichText {
                        plain: s.read_text_string(&t)?,
                        delta: Vec::new(),
                    }
                }
            }
            Some(SessionReadValue::Any(Any::String(text))) if !text.is_empty() => RichText {
                plain: text.clone(),
                delta: FULL
                    .then(|| {
                        vec![TextDeltaOp::Insert {
                            insert: TextInsert::Text(text.clone()),
                            format: None,
                        }]
                    })
                    .unwrap_or_default(),
            },
            _ => RichText::default(),
        })
    }
}

/// Merge adjacent string inserts that share identical attributes (as Yjs `toDelta()` does)
/// and collect the plain string. Embeds stay separate ops and add nothing to `plain`.
pub(crate) fn coalesce_delta(raw: Vec<TextDeltaOp>) -> RichText {
    let mut plain = String::new();
    let mut delta: Vec<TextDeltaOp> = Vec::with_capacity(raw.len());
    for op in raw {
        let TextDeltaOp::Insert { insert, format } = op else {
            continue;
        };
        let format = format.filter(|attrs| !attrs.is_empty());
        match insert {
            TextInsert::Text(text) => {
                if text.is_empty() {
                    continue;
                }
                plain.push_str(&text);
                if let Some(TextDeltaOp::Insert {
                    insert: TextInsert::Text(previous),
                    format: previous_format,
                }) = delta.last_mut()
                    && *previous_format == format
                {
                    previous.push_str(&text);
                    continue;
                }
                delta.push(TextDeltaOp::Insert {
                    insert: TextInsert::Text(text),
                    format,
                });
            }
            embed @ TextInsert::Embed(_) => delta.push(TextDeltaOp::Insert {
                insert: embed,
                format,
            }),
        }
    }
    RichText { plain, delta }
}
