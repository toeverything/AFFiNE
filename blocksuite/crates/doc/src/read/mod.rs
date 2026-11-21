//! Typed, deterministic read snapshot of a page document's `blocks` tree.
//!
//! [`PageDocSession::read_page_snapshot`] walks the `blocks` root `Y.Map` from the
//! `affine:page` root through every `sys:children` array and returns ordered
//! [`BlockNode`]s. Each node carries a typed [`BlockContent`] for rendering plus the
//! normalized JSON of every `prop:*` entry, so no property is dropped on the way.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde_json::Value as JsonValue;
use y_octo::{Any, SessionReadValue, TextDeltaOp, TextInsert, TypeIdentity, TypeTarget};

use crate::{
    DocResult,
    schema::{ListType, ParagraphType, UnknownBlock},
    session::PageDocSession,
};

/// Maximum nesting depth followed through `sys:children` before a subtree is cut off.
pub const MAX_BLOCK_DEPTH: usize = 256;

/// A `Y.Text` property: its plain string and its coalesced insert-only delta.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RichText {
    pub plain: String,
    pub delta: Vec<TextDeltaOp>,
}

impl RichText {
    pub fn is_empty(&self) -> bool {
        self.plain.is_empty() && self.delta.is_empty()
    }
}

/// `prop:displayMode` of an `affine:note`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteDisplayMode {
    /// Shown in both Page and Edgeless modes (`"both"`).
    Both,
    /// Shown only in Page mode (`"doc"`).
    DocOnly,
    /// Shown only in Edgeless mode (`"edgeless"`).
    EdgelessOnly,
}

impl NoteDisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::DocOnly => "doc",
            Self::EdgelessOnly => "edgeless",
        }
    }

    fn parse(value: Option<&str>) -> Self {
        match value {
            // BlockSuite writes `"doc"`; `"page"` is read as the same mode.
            Some("doc" | "page") => Self::DocOnly,
            Some("edgeless") => Self::EdgelessOnly,
            _ => Self::Both,
        }
    }
}

/// `prop:textAlign` of a paragraph or list item. Children without a value of their own
/// inherit the alignment of the nearest ancestor that has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

impl TextAlign {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "left" => Some(Self::Left),
            "center" => Some(Self::Center),
            "right" => Some(Self::Right),
            _ => None,
        }
    }
}

mod block_lookup;
mod cache;
mod cache_assemble;
mod cache_searchable;
mod cache_splice;
mod database;
mod database_views;
mod heading;
mod mentions;
pub(crate) use mentions::MentionIndex;
mod mindmap_conflicts;
mod rich_blocks;
pub(crate) use self::{cache::SnapshotReadCache, cache_splice::DirectTopologyHint};
pub use cache_splice::DirectTopologyPatch;
pub(crate) use rich_blocks::detect_table_storage_mode;
mod surface;
mod transcription;
pub use block_lookup::BlockLookup;
pub use database::{
    DatabaseCellValue, DatabaseColumn, DatabaseData, DatabaseRow, DatabaseSelectOption,
};
pub use database_views::{
    DatabaseCalendarCard, DatabaseCalendarDate, DatabaseGroupBy, DatabaseGroupProperty,
    DatabaseView, DatabaseViewColumn, DatabaseViewHeader, DatabaseViewMode,
};
pub use heading::slot_after_collapsed_heading;
pub use rich_blocks::{TableCell, TableColumn, TableData, TableRow};
pub use surface::*;
pub use transcription::{
    TranscriptionData, TranscriptionQuality, TranscriptionSourceAudio, active_transcription_child,
    is_audio_attachment, is_pdf_attachment, shows_attachment_children,
};

/// Kind of external embedded card (`affine:embed-*` flavours).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExternalEmbedKind {
    Youtube,
    Figma,
    Github,
    Loom,
    Iframe,
    Html,
    Web,
}

impl ExternalEmbedKind {
    pub fn from_flavour(flavour: &str) -> Option<Self> {
        match flavour {
            "affine:embed-youtube" => Some(Self::Youtube),
            "affine:embed-figma" => Some(Self::Figma),
            "affine:embed-github" => Some(Self::Github),
            "affine:embed-loom" => Some(Self::Loom),
            "affine:embed-iframe" => Some(Self::Iframe),
            "affine:embed-html" => Some(Self::Html),
            "affine:embed-web" => Some(Self::Web),
            _ => None,
        }
    }

    pub fn flavour(self) -> &'static str {
        match self {
            Self::Youtube => "affine:embed-youtube",
            Self::Figma => "affine:embed-figma",
            Self::Github => "affine:embed-github",
            Self::Loom => "affine:embed-loom",
            Self::Iframe => "affine:embed-iframe",
            Self::Html => "affine:embed-html",
            Self::Web => "affine:embed-web",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Youtube => "YouTube",
            Self::Figma => "Figma",
            Self::Github => "GitHub",
            Self::Loom => "Loom",
            Self::Iframe => "Embed",
            Self::Html => "HTML",
            Self::Web => "Web",
        }
    }
}

/// Typed content of a block, by `sys:flavour`.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockContent {
    Page {
        title: RichText,
    },
    Surface {
        element_count: usize,
        elements: Vec<SurfaceElement>,
    },
    Note {
        display_mode: NoteDisplayMode,
        xywh: String,
        background: JsonValue,
        hidden: bool,
    },
    Paragraph {
        kind: ParagraphType,
        text: RichText,
        collapsed: bool,
        /// `prop:textAlign`, when the block sets one.
        text_align: Option<TextAlign>,
    },
    List {
        kind: ListType,
        checked: bool,
        collapsed: bool,
        text: RichText,
        /// Raw `prop:order` as stored by BlockSuite.
        order: Option<i64>,
        /// 1-based position inside its run of consecutive numbered siblings
        /// (`None` unless `kind` is [`ListType::Numbered`]).
        numbered_index: Option<u32>,
        /// `prop:textAlign`, when the block sets one.
        text_align: Option<TextAlign>,
    },
    Divider,
    Code {
        language: String,
        wrap: bool,
        text: String,
        caption: String,
    },
    Image {
        source_id: String,
        width: Option<f64>,
        height: Option<f64>,
        caption: String,
        /// `prop:textAlign`, when the block sets one (`left` / `center` / `right`).
        text_align: Option<TextAlign>,
    },
    Bookmark {
        url: String,
        title: Option<String>,
        description: Option<String>,
        caption: String,
    },
    Frame {
        title: RichText,
        xywh: String,
    },
    EdgelessText {
        xywh: String,
    },
    Latex {
        latex: String,
    },
    Callout {
        icon: String,
        text: RichText,
        background_color: Option<String>,
    },
    Table(TableData),
    Attachment {
        name: String,
        size: i64,
        mime_type: String,
        source_id: String,
        caption: String,
        embed: bool,
    },
    EmbedLinkedDoc {
        page_id: String,
        style: String,
        caption: String,
    },
    EmbedSyncedDoc {
        page_id: String,
        caption: String,
    },
    SurfaceRef {
        reference: String,
        ref_flavour: String,
        caption: String,
    },
    ExternalEmbed {
        kind: ExternalEmbedKind,
        url: String,
        title: Option<String>,
        description: Option<String>,
        html: Option<String>,
        caption: String,
    },
    Database(DatabaseData),
    /// `affine:transcription`: a container that shows only its child blocks.
    Transcription(TranscriptionData),
    /// Any flavour without a typed reader, kept with its identity and property keys.
    Unknown(UnknownBlock),
}

/// One block of the document tree with its ordered children.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockNode {
    pub id: String,
    pub flavour: String,
    pub version: Option<i64>,
    pub content: BlockContent,
    /// Normalized JSON of every `prop:*` entry (`Y.Text` as its delta, nested `Y.Map` /
    /// `Y.Array` as objects / arrays), keyed by the full property name.
    pub props: BTreeMap<String, JsonValue>,
    pub children: Vec<BlockNode>,
}

impl BlockNode {
    pub fn is_page_visible_note(&self) -> bool {
        matches!(self.content, BlockContent::Note { hidden: false, .. }) && !self.is_edgeless_only()
    }

    /// Whether this block exists only on the Edgeless canvas and is left out of Page mode.
    pub fn is_edgeless_only(&self) -> bool {
        match &self.content {
            BlockContent::Surface { .. }
            | BlockContent::Frame { .. }
            | BlockContent::EdgelessText { .. } => true,
            BlockContent::Note { display_mode, .. } => {
                *display_mode == NoteDisplayMode::EdgelessOnly
            }
            _ => false,
        }
    }

    /// Depth-first pre-order iterator over this node and all of its descendants.
    pub fn walk(&self) -> impl Iterator<Item = &BlockNode> {
        let mut stack = vec![std::slice::from_ref(self).iter()];
        std::iter::from_fn(move || {
            while let Some(top) = stack.last_mut() {
                if let Some(node) = top.next() {
                    if !node.children.is_empty() {
                        stack.push(node.children.iter());
                    }
                    return Some(node);
                }
                stack.pop();
            }
            None
        })
    }
}

/// The block and element registration order used by the document reference menus.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurfaceRefRegistration {
    pub frame_ids: Arc<[String]>,
    pub surface_id: Option<String>,
    pub group_ids: Arc<[String]>,
}

/// Read snapshot of one page document.
#[derive(Debug, Clone, PartialEq)]
pub struct PageSnapshot {
    pub doc_id: String,
    /// The `affine:page` root block, if the document has been seeded.
    pub root: Option<BlockNode>,
    /// Blocks present in `blocks` but not reachable from `root`, as subtrees ordered by id.
    pub detached: Vec<BlockNode>,
    /// Session order for reference menus. Canvas elements carry their own paint order.
    pub surface_ref_registration: Arc<SurfaceRefRegistration>,
    pub lookup: BlockLookup,
}

impl PageSnapshot {
    /// Number of blocks in the snapshot, reachable or detached.
    pub fn block_count(&self) -> usize {
        self.root
            .iter()
            .chain(self.detached.iter())
            .map(|node| node.walk().count())
            .sum()
    }

    /// Plain title of the `affine:page` root (empty when missing).
    pub fn title(&self) -> &str {
        match self.root.as_ref().map(|root| &root.content) {
            Some(BlockContent::Page { title }) => &title.plain,
            _ => "",
        }
    }
}

pub(super) struct RawBlock {
    pub(super) flavour: String,
    // Keep both flags in the space that an optional version would use for its tag.
    version: i64,
    has_version: bool,
    pub(super) children: Vec<String>,
    pub(crate) irregular_children: bool,
    pub(super) entries: BTreeMap<String, SessionReadValue>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapshotReadMode {
    Full,
    Searchable,
}

#[derive(Clone, Copy)]
enum BlockEntries<'a> {
    Loaded(&'a RawBlock),
    Live(&'a TypeTarget),
}

impl PageDocSession {
    /// Read Page-visible block fields for search indexing. Reuses [`SnapshotReadCache`] when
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
        blocks.sort_by(|(a, _), (b, _)| a.cmp(b));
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

    fn rich_text_mode<const FULL: bool>(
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

use heading::{
    any_as_f64, boolean, number, parse_list_type, parse_paragraph_type, string, text_align,
};

#[cfg(test)]
mod surface_tests {
    use super::*;
    use crate::schema::{
        BlockSpec, ConnectorEndpointSpec, SurfaceElementSpec, SurfaceElementSpec as Spec,
    };
    use y_octo::{SessionValue, TypePath};

    #[test]
    fn surface_snapshot_omits_prop_elements_value_and_keeps_element_props() -> DocResult {
        let mut page = PageDocSession::new("page", 1)?;
        page.add_block("surface", BlockSpec::Surface, None, None, 1)?;
        page.add_surface_element(
            "surface",
            "shape",
            "a0",
            Spec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,10,10]".into(),
                seed: 1,
                filled: false,
                text: None,
            },
            2,
        )?;
        let snap = page.read_page_snapshot()?;
        let surface = snap.block("surface").expect("surface");
        assert!(
            !surface.props["prop:elements"]
                .as_object()
                .unwrap()
                .contains_key("value")
        );
        let BlockContent::Surface { elements, .. } = &surface.content else {
            panic!("expected surface");
        };
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].id, "shape");
        assert_eq!(elements[0].props["xywh"], "[0,0,10,10]");
        Ok(())
    }
    #[test]
    fn boxed_surface_snapshot_reads_all_kinds_without_advancing_the_document() -> DocResult {
        let mut page = PageDocSession::new("page", 1)?;
        page.add_block("surface", BlockSpec::Surface, None, None, 1)?;
        let kinds = [
            (
                "shape",
                Spec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[1,2,80,40]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Label".into()),
                },
            ),
            (
                "connector",
                Spec::Connector {
                    source: ConnectorEndpointSpec::element("shape", None),
                    target: ConnectorEndpointSpec::point(99., 22.),
                    mode: 1,
                    seed: 1,
                    text: Some("Edge".into()),
                    label_xywh: None,
                },
            ),
            (
                "brush",
                Spec::Brush {
                    seed: 3,
                    xywh: "[100,20,40,10]".into(),
                    points: vec![vec![0., 2.], vec![5., 3., 0.75]],
                },
            ),
            (
                "highlighter",
                Spec::Highlighter {
                    seed: 1,
                    xywh: "[10,5,100,24]".into(),
                    points: vec![vec![3., 4.]],
                },
            ),
            (
                "text",
                Spec::Text {
                    seed: 2,
                    xywh: "[50,20,10,10]".into(),
                    text: "Canvas".into(),
                },
            ),
            (
                "group",
                Spec::Group {
                    seed: 2,
                    title: "Group".into(),
                    children: vec!["text".into(), "shape".into()],
                },
            ),
        ];
        for (i, (id, spec)) in kinds.into_iter().enumerate() {
            page.add_surface_element(
                "surface",
                id,
                if id == "text" { "b1" } else { "a1" },
                spec,
                i as u64 + 2,
            )?;
        }
        page.set_surface_element_field(
            "surface",
            "shape",
            "future",
            SessionValue::Any(Any::Integer(17)),
            10,
        )?;
        page.set_surface_element_field(
            "surface",
            "shape",
            "radius",
            SessionValue::Any(Any::Float64(0.1.into())),
            11,
        )?;
        let mut remote = PageDocSession::new("page", 2)?;
        remote.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let before = remote.encode_update_v1()?;
        let snapshot = remote.read_page_snapshot()?;
        let BlockContent::Surface {
            elements,
            element_count,
        } = &snapshot.block("surface").unwrap().content
        else {
            panic!()
        };
        assert_eq!(*element_count, 6);
        assert_eq!(
            elements.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            [
                "shape",
                "connector",
                "brush",
                "highlighter",
                "group",
                "text"
            ]
        );
        let SurfaceElementKind::Shape(s) = &elements[0].kind else {
            panic!()
        };
        assert_eq!(s.shape_type, ShapeType::Rect);
        assert_eq!(s.radius, 0.1);
        assert_eq!(s.padding, [10., 20.]);
        assert_eq!(s.text.plain, "Label");
        assert_eq!(elements[0].props["future"], 17);
        let SurfaceElementKind::Connector(c) = &elements[1].kind else {
            panic!()
        };
        assert!(!c.rough);
        assert_eq!(c.roughness, 1.4);
        assert_eq!(c.mode, ConnectorMode::Orthogonal);
        assert_eq!(c.label_xywh, None);
        assert_eq!(c.source.id.as_deref(), Some("shape"));
        assert_eq!(c.target.position, Some([99., 22.]));
        assert_eq!(c.text.plain, "Edge");
        let SurfaceElementKind::Brush(s) = &elements[2].kind else {
            panic!()
        };
        assert_eq!(s.points, [[0., 2., 0.5], [5., 3., 0.75]]);
        assert_eq!(s.xywh, [100., 20., 40., 10.]);
        let SurfaceElementKind::Highlighter(s) = &elements[3].kind else {
            panic!()
        };
        assert_eq!(s.points, [[3., 4., 0.5]]);
        assert_eq!(s.color, ColorValue::Single("#84cfff4d".into()));
        let SurfaceElementKind::Group { title, children } = &elements[4].kind else {
            panic!()
        };
        assert_eq!(title.plain, "Group");
        assert_eq!(children, &["shape", "text"]);
        let SurfaceElementKind::Text(t) = &elements[5].kind else {
            panic!()
        };
        assert_eq!(t.text.plain, "Canvas");
        assert_eq!(remote.encode_update_v1()?, before);
        Ok(())
    }

    #[test]
    fn unknown_elements_keep_their_properties_and_identity() {
        let e = SurfaceElement::from_properties(
            "future".into(),
            serde_json::json!({"type":"foreign","index":"b1","hidden":true,"lockedBySelf":true,"nested":{"extra":[1,2]}}),
            RichText::default(),
        );
        assert_eq!(
            e.kind,
            SurfaceElementKind::Unknown {
                element_type: "foreign".into()
            }
        );
        assert!(e.hidden && e.locked_by_self);
        assert_eq!(e.props["nested"]["extra"][1], 2);
    }

    #[test]
    fn equal_index_surface_elements_preserve_per_surface_insertion_order_despite_earlier_global_key()
    -> DocResult<()> {
        let mut author = PageDocSession::new("p-order", 1)?;
        author.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Order".into(),
            },
            None,
            None,
            1,
        )?;
        author.add_block(
            "a",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "global key a".into(),
            },
            Some("page-1"),
            None,
            2,
        )?;
        let surf = author.ensure_surface_block(3)?;
        let u_base = author.encode_update_v1()?;
        let u_z = author
            .add_surface_element(
                &surf,
                "z",
                "a1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,0,100,80]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("Z".into()),
                },
                4,
            )?
            .unwrap()
            .update;
        let u_a = author
            .add_surface_element(
                &surf,
                "a",
                "a1",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[20,20,100,80]".into(),
                    seed: 2,
                    filled: true,
                    text: Some("A".into()),
                },
                5,
            )?
            .unwrap()
            .update;
        let u_full = author.encode_update_v1()?;

        let extract_ids = |doc: &PageDocSession| -> Vec<String> {
            let snap = doc.read_page_snapshot().unwrap();
            let surf_node = snap
                .root
                .unwrap()
                .children
                .into_iter()
                .find(|c| c.id == surf)
                .unwrap();
            let BlockContent::Surface { elements, .. } = surf_node.content else {
                unreachable!()
            };
            elements.into_iter().map(|e| e.id).collect()
        };

        assert_eq!(extract_ids(&author), vec!["z", "a"]);

        let mut peer_single = PageDocSession::new("p-order", 2)?;
        peer_single.apply_remote_update_v1(&u_full)?;
        assert_eq!(extract_ids(&peer_single), vec!["z", "a"]);

        let mut peer_inc = PageDocSession::new("p-order", 3)?;
        peer_inc.apply_remote_update_v1(&u_base)?;
        peer_inc.apply_remote_update_v1(&u_z)?;
        peer_inc.apply_remote_update_v1(&u_a)?;
        assert_eq!(extract_ids(&peer_inc), vec!["z", "a"]);
        Ok(())
    }

    #[test]
    fn concurrent_two_peer_shape_label_splice_and_undo_redo_preserve_marks() -> DocResult<()> {
        let mut peer_a = PageDocSession::new("p-collab", 11)?;
        peer_a.add_block(
            "page-1",
            BlockSpec::Page {
                title: "Collab".into(),
            },
            None,
            None,
            1,
        )?;
        let surf = peer_a.ensure_surface_block(2)?;
        peer_a.add_surface_element(
            &surf,
            "s1",
            "a0",
            SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[0,0,160,80]".into(),
                seed: 7,
                filled: true,
                text: Some("Hello".into()),
            },
            3,
        )?;
        let target = TypeTarget::Path(
            TypePath::root("blocks")
                .key(&surf)
                .key("prop:elements")
                .key("value")
                .key("s1")
                .key("text"),
        );
        let mut bold = y_octo::TextAttributes::new();
        bold.insert("bold".into(), Any::True);
        peer_a.inner_mut().text_format(&target, 0, 5, bold)?;
        peer_a.stop_capturing()?;

        let mut peer_b = PageDocSession::new("p-collab", 22)?;
        peer_b.apply_remote_update_v1(&peer_a.encode_update_v1()?)?;

        let upd_b = peer_b
            .splice_surface_element_text(&surf, "s1", "text", 0, 0, "X ", 100)?
            .unwrap()
            .update;
        let upd_a = peer_a
            .splice_surface_element_text(&surf, "s1", "text", 5, 0, "!", 100)?
            .unwrap()
            .update;
        peer_a.apply_remote_update_v1(&upd_b)?;
        peer_b.apply_remote_update_v1(&upd_a)?;

        let read_shape_text = |doc: &PageDocSession| -> RichText {
            let snap = doc.read_page_snapshot().unwrap();
            let snode = snap
                .root
                .unwrap()
                .children
                .into_iter()
                .find(|c| c.id == surf)
                .unwrap();
            let BlockContent::Surface { elements, .. } = snode.content else {
                unreachable!()
            };
            let SurfaceElementKind::Shape(sh) = &elements[0].kind else {
                unreachable!()
            };
            sh.text.clone()
        };

        let ta = read_shape_text(&peer_a);
        let tb = read_shape_text(&peer_b);
        assert_eq!(ta.plain, "X Hello!");
        assert_eq!(tb.plain, "X Hello!");
        assert!(
            ta.delta.iter().any(|op| matches!(
                op,
                TextDeltaOp::Insert { insert: TextInsert::Text(t), format: Some(f) }
                    if t.contains("Hello") && f.get("bold") == Some(&Any::True)
            )),
            "untouched bold mark on 'Hello' must survive concurrent splices: {:?}",
            ta.delta
        );

        let u_undo = peer_a.undo()?.unwrap().update;
        peer_b.apply_remote_update_v1(&u_undo)?;
        assert_eq!(read_shape_text(&peer_a).plain, "X Hello");
        assert_eq!(read_shape_text(&peer_b).plain, "X Hello");

        let u_redo = peer_a.redo()?.unwrap().update;
        peer_b.apply_remote_update_v1(&u_redo)?;
        assert_eq!(read_shape_text(&peer_a).plain, "X Hello!");
        assert_eq!(read_shape_text(&peer_b).plain, "X Hello!");
        Ok(())
    }

    #[test]
    fn searchable_snapshot_bypasses_cache_and_matches_full_on_dags_cycles_hidden_notes_and_legacy_db()
    -> DocResult<()> {
        use crate::schema::{DatabaseColumnSpec, DatabaseSpec};
        use y_octo::TextAttributes;

        let mut page = PageDocSession::new("p-search-dag", 1)?;
        page.add_block(
            "page-1",
            BlockSpec::Page {
                title: "DAG & Cycle Test".into(),
            },
            None,
            None,
            1,
        )?;
        page.add_block("surface", BlockSpec::Surface, Some("page-1"), None, 2)?;
        page.add_block(
            "hidden-note",
            BlockSpec::Note { xywh: None },
            Some("page-1"),
            None,
            3,
        )?;
        page.set_block_prop(
            "hidden-note",
            "prop:hidden",
            SessionValue::Any(Any::True),
            4,
        )?;
        page.add_block(
            "hidden-para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "secret hidden note text".into(),
            },
            Some("hidden-note"),
            None,
            5,
        )?;
        page.add_edgeless_note(
            "page-1",
            "edgeless-note",
            "edgeless-para",
            "a1",
            [0.0; 4],
            "secret edgeless text",
            6,
        )?;
        page.add_raw_block(
            "unknown-1",
            "vendor:custom",
            1,
            vec![],
            Some("page-1"),
            None,
            7,
        )?;
        page.add_block(
            "note-1",
            BlockSpec::Note { xywh: None },
            Some("page-1"),
            None,
            8,
        )?;

        // Formatted paragraph with inline marks and an embed.
        page.add_block(
            "p-rich",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::H1,
                text: String::new(),
            },
            Some("note-1"),
            None,
            9,
        )?;
        let mut bold = TextAttributes::new();
        bold.insert("bold".into(), Any::True);
        page.apply_text_delta(
            "p-rich",
            "prop:text",
            &[
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("Hello ".into()),
                    format: Some(bold),
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(vec![Any::String("embed-ignored".into())]),
                    format: None,
                },
                TextDeltaOp::Insert {
                    insert: TextInsert::Text("World".into()),
                    format: None,
                },
            ],
            10,
        )?;

        // Shared child DAG blocks that appear first under excluded subtrees, then under note-1.
        for (id, parent) in [
            ("shared-surf", "surface"),
            ("shared-hidden", "hidden-note"),
            ("shared-edgeless", "edgeless-note"),
            ("shared-unknown", "unknown-1"),
        ] {
            page.add_block(
                id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("leaked {id}"),
                },
                Some(parent),
                None,
                11,
            )?;
            let target =
                TypeTarget::Path(TypePath::root("blocks").key("note-1").key("sys:children"));
            page.inner_mut()
                .array_push(&target, vec![SessionValue::Any(Any::String(id.into()))])?;
        }

        // Database with shared grandchild and duplicate row sibling, plus legacy Any::Object cells.
        page.add_block(
            "db-1",
            BlockSpec::Database(DatabaseSpec {
                title: "Legacy DB".into(),
                columns: vec![
                    DatabaseColumnSpec {
                        id: "title".into(),
                        column_type: "title".into(),
                        name: "Name".into(),
                        data: serde_json::json!({}),
                    },
                    DatabaseColumnSpec {
                        id: "c_rt".into(),
                        column_type: "rich-text".into(),
                        name: "Detail".into(),
                        data: serde_json::json!({}),
                    },
                ],
                views: Vec::new(),
                cells: BTreeMap::new(),
            }),
            Some("note-1"),
            None,
            12,
        )?;
        page.add_block(
            "db-r1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row One".into(),
            },
            Some("db-1"),
            None,
            13,
        )?;
        page.add_block(
            "db-r2",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Row Two".into(),
            },
            Some("db-r1"),
            None,
            14,
        )?;
        // Reference db-r2 both as db-1 child (after db-r1) and under note-1: visited by db-r1 first.
        for parent in ["db-1", "note-1"] {
            let target = TypeTarget::Path(TypePath::root("blocks").key(parent).key("sys:children"));
            page.inner_mut().array_push(
                &target,
                vec![SessionValue::Any(Any::String("db-r2".into()))],
            )?;
        }
        // Overwrite prop:cells with legacy Any::Object containing a legacy delta cell.
        let legacy_cells: Any = serde_json::from_value(serde_json::json!({
            "db-r1": {
                "c_rt": { "value": [{ "insert": "legacy " }, { "insert": "cell", "attributes": { "bold": true } }] }
            }
        }))
        .unwrap();
        page.set_block_prop("db-1", "prop:cells", SessionValue::Any(legacy_cells), 15)?;

        // Cycle under note-1: cyc-a -> cyc-b -> cyc-a.
        page.add_block(
            "cyc-a",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Cycle A".into(),
            },
            Some("note-1"),
            None,
            16,
        )?;
        page.add_block(
            "cyc-b",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "Cycle B".into(),
            },
            Some("cyc-a"),
            None,
            17,
        )?;
        let cyc_target =
            TypeTarget::Path(TypePath::root("blocks").key("cyc-b").key("sys:children"));
        page.inner_mut().array_push(
            &cyc_target,
            vec![SessionValue::Any(Any::String("cyc-a".into()))],
        )?;

        // Re-hydrate into a fresh disposable session and assert cache bypass.
        let mut disposable = PageDocSession::new("p-search-dag", 2)?;
        disposable.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let searchable = disposable.read_searchable_page_snapshot()?;
        assert!(
            !disposable.snapshot_cache_mut().is_initialized(),
            "read_searchable_page_snapshot must bypass SnapshotReadCache"
        );
        assert!(searchable.detached.is_empty());
        assert_eq!(searchable.title(), "DAG & Cycle Test");

        // Compare every Page-visible block ID and text against full uncached snapshot.
        let full = disposable.read_page_snapshot_uncached()?;
        let collect_visible = |snap: &PageSnapshot| -> Vec<(String, String)> {
            let mut out = Vec::new();
            let mut stack: Vec<&BlockNode> = snap.root.iter().collect();
            while let Some(node) = stack.pop() {
                if node.is_edgeless_only()
                    || matches!(node.content, BlockContent::Note { hidden: true, .. })
                {
                    continue;
                }
                if !matches!(
                    node.content,
                    BlockContent::Database(_) | BlockContent::Unknown(_)
                ) {
                    stack.extend(node.children.iter().rev());
                }
                match &node.content {
                    BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                        out.push((node.id.clone(), text.plain.clone()));
                    }
                    BlockContent::Database(db) => {
                        let rows: Vec<_> = db
                            .rows
                            .iter()
                            .map(|r| {
                                let cell = db
                                    .cell(&r.row_id, "c_rt")
                                    .and_then(DatabaseCellValue::as_str)
                                    .unwrap_or("");
                                format!("{}:{}:{}", r.row_id, r.title.plain, cell)
                            })
                            .collect();
                        out.push((
                            node.id.clone(),
                            format!("{}|{}", db.title.plain, rows.join(",")),
                        ));
                    }
                    _ => {}
                }
            }
            out
        };

        let expected = collect_visible(&full);
        let actual = collect_visible(&searchable);
        assert_eq!(actual, expected);
        assert_eq!(
            actual,
            vec![
                ("p-rich".into(), "Hello World".into()),
                ("db-1".into(), "Legacy DB|db-r1:Row One:legacy cell".into()),
                ("cyc-a".into(), "Cycle A".into()),
                ("cyc-b".into(), "Cycle B".into()),
            ]
        );
        // Confirm Searchable mode skips delta allocation on RichText.
        let p_rich = searchable.block("p-rich").expect("p-rich");
        let BlockContent::Paragraph { text, .. } = &p_rich.content else {
            panic!("expected paragraph");
        };
        assert!(text.delta.is_empty());
        assert!(p_rich.props.is_empty());
        Ok(())
    }
}
