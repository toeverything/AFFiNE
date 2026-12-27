//! Incremental content summary for the root tree of a [`PageSnapshot`].
//!
//! Tracks exact counts of root-tree blocks matching the four hot-path predicates
//! (math, blob reference, embedded PDF, preview host) plus a global monotonic
//! `blob_rev` bumped whenever a root blob-referencing block is added, removed,
//! or updated in place.

use std::sync::atomic::{AtomicU64, Ordering};

use y_octo::{Any, TextDeltaOp};

use super::{
    BlockContent, BlockNode, DatabaseCellValue, DatabaseData, RichText, is_pdf_attachment,
};

static NEXT_BLOB_REV: AtomicU64 = AtomicU64::new(1);

fn next_blob_rev() -> u64 {
    NEXT_BLOB_REV.fetch_add(1, Ordering::Relaxed)
}

/// Whether `text` contains at least one inline LaTeX run.
pub fn rich_text_has_inline_latex(text: &RichText) -> bool {
    text.delta.iter().any(|op| {
        matches!(
            op,
            TextDeltaOp::Insert {
                format: Some(attrs),
                ..
            } if matches!(attrs.get("latex"), Some(Any::String(_)))
        )
    })
}

/// Every rich text an `affine:database` block renders: its title, row titles,
/// and rich-text cells.
pub fn database_rich_texts(db: &DatabaseData) -> impl Iterator<Item = &RichText> {
    let cells = db.cells.values().filter_map(|cell| match cell {
        DatabaseCellValue::RichText(text) => Some(text),
        _ => None,
    });
    std::iter::once(&db.title)
        .chain(db.rows.iter().map(|row| &row.title))
        .chain(cells)
}

/// Whether `node` itself, without its children, holds block or inline LaTeX.
pub fn node_has_math(node: &BlockNode) -> bool {
    match &node.content {
        BlockContent::Latex { .. } => true,
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => rich_text_has_inline_latex(text),
        BlockContent::Table(table) => table
            .cells
            .values()
            .any(|cell| rich_text_has_inline_latex(&cell.text)),
        BlockContent::Database(db) => database_rich_texts(db).any(rich_text_has_inline_latex),
        _ => false,
    }
}

/// Whether `node` directly references a non-empty blob `source_id`.
pub fn node_is_blob_ref(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::Image { source_id, .. } | BlockContent::Attachment { source_id, .. }
            if !source_id.is_empty()
    )
}

/// Whether `node` is an embedded PDF attachment with a non-empty `source_id`.
pub fn node_is_embedded_pdf(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::Attachment {
            name,
            mime_type,
            source_id,
            embed: true,
            ..
        } if !source_id.is_empty() && is_pdf_attachment(name, mime_type)
    )
}

/// Whether `node` can project external or canvas blocks into Page previews.
pub fn node_is_preview_host(node: &BlockNode) -> bool {
    matches!(
        &node.content,
        BlockContent::SurfaceRef { .. }
            | BlockContent::EmbedSyncedDoc { .. }
            | BlockContent::EmbedLinkedDoc { .. }
    )
}

/// Predicate flags for a single [`BlockNode`] (excluding its children).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NodeContentFlags {
    pub has_math: bool,
    pub is_blob_ref: bool,
    pub is_embedded_pdf: bool,
    pub is_preview_host: bool,
}

impl NodeContentFlags {
    /// Classify `node` across all four root-summary predicates.
    pub fn of(node: &BlockNode) -> Self {
        match &node.content {
            BlockContent::Latex { .. } => Self {
                has_math: true,
                ..Self::default()
            },
            BlockContent::Paragraph { text, .. }
            | BlockContent::List { text, .. }
            | BlockContent::Callout { text, .. } => Self {
                has_math: rich_text_has_inline_latex(text),
                ..Self::default()
            },
            BlockContent::Table(table) => Self {
                has_math: table
                    .cells
                    .values()
                    .any(|cell| rich_text_has_inline_latex(&cell.text)),
                ..Self::default()
            },
            BlockContent::Database(db) => Self {
                has_math: database_rich_texts(db).any(rich_text_has_inline_latex),
                ..Self::default()
            },
            BlockContent::Image { source_id, .. } => Self {
                is_blob_ref: !source_id.is_empty(),
                ..Self::default()
            },
            BlockContent::Attachment {
                name,
                mime_type,
                source_id,
                embed,
                ..
            } => {
                let is_blob_ref = !source_id.is_empty();
                Self {
                    is_blob_ref,
                    is_embedded_pdf: is_blob_ref && *embed && is_pdf_attachment(name, mime_type),
                    ..Self::default()
                }
            }
            BlockContent::SurfaceRef { .. }
            | BlockContent::EmbedSyncedDoc { .. }
            | BlockContent::EmbedLinkedDoc { .. } => Self {
                is_preview_host: true,
                ..Self::default()
            },
            BlockContent::Page { .. }
            | BlockContent::Surface { .. }
            | BlockContent::Note { .. }
            | BlockContent::Divider
            | BlockContent::Code { .. }
            | BlockContent::Bookmark { .. }
            | BlockContent::Frame { .. }
            | BlockContent::EdgelessText { .. }
            | BlockContent::ExternalEmbed { .. }
            | BlockContent::Transcription(_)
            | BlockContent::Unknown(_) => Self::default(),
        }
    }
}

/// Aggregated counts for one inserted or removed subtree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SubtreeSummary {
    pub(super) math_blocks: u32,
    pub(super) blob_ref_blocks: u32,
    pub(super) embedded_pdf_blocks: u32,
    pub(super) preview_host_blocks: u32,
    pub(super) overflowed: bool,
}

impl SubtreeSummary {
    fn add_flags(&mut self, flags: NodeContentFlags) {
        if self.overflowed {
            return;
        }
        let add = |slot: &mut u32, flag: bool| -> bool {
            if !flag {
                return true;
            }
            match slot.checked_add(1) {
                Some(next) => {
                    *slot = next;
                    true
                }
                None => false,
            }
        };
        if !(add(&mut self.math_blocks, flags.has_math)
            && add(&mut self.blob_ref_blocks, flags.is_blob_ref)
            && add(&mut self.embedded_pdf_blocks, flags.is_embedded_pdf)
            && add(&mut self.preview_host_blocks, flags.is_preview_host))
        {
            self.overflowed = true;
        }
    }

    pub(super) fn of(node: &BlockNode) -> Self {
        let mut summary = Self::default();
        for n in node.walk() {
            summary.add_flags(NodeContentFlags::of(n));
        }
        summary
    }

    pub(super) fn of_slice(nodes: &[BlockNode]) -> Self {
        let mut summary = Self::default();
        for node in nodes {
            for n in node.walk() {
                summary.add_flags(NodeContentFlags::of(n));
            }
        }
        summary
    }
}

/// Exact counts of special blocks in `PageSnapshot::root`, plus a monotonic
/// `blob_rev` that changes whenever a root blob reference is added, removed,
/// or updated in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootContentSummary {
    pub math_blocks: u32,
    pub blob_ref_blocks: u32,
    pub embedded_pdf_blocks: u32,
    pub preview_host_blocks: u32,
    pub blob_rev: u64,
}

impl RootContentSummary {
    pub(super) fn empty() -> Self {
        Self {
            math_blocks: 0,
            blob_ref_blocks: 0,
            embedded_pdf_blocks: 0,
            preview_host_blocks: 0,
            blob_rev: next_blob_rev(),
        }
    }

    /// The four block counts as a tuple for equality checks independent of `blob_rev`.
    pub fn counts(self) -> (u32, u32, u32, u32) {
        (
            self.math_blocks,
            self.blob_ref_blocks,
            self.embedded_pdf_blocks,
            self.preview_host_blocks,
        )
    }

    /// Compute an exact summary by walking `root` once.
    pub fn scan(root: &BlockNode) -> Option<Self> {
        let mut summary = Self::empty();
        for node in root.walk() {
            if !summary.add_cold_flags(NodeContentFlags::of(node)) {
                return None;
            }
        }
        Some(summary)
    }

    pub(super) fn add_cold_flags(&mut self, flags: NodeContentFlags) -> bool {
        let add = |slot: &mut u32, flag: bool| -> bool {
            if !flag {
                return true;
            }
            match slot.checked_add(1) {
                Some(next) => {
                    *slot = next;
                    true
                }
                None => false,
            }
        };
        add(&mut self.math_blocks, flags.has_math)
            && add(&mut self.blob_ref_blocks, flags.is_blob_ref)
            && add(&mut self.embedded_pdf_blocks, flags.is_embedded_pdf)
            && add(&mut self.preview_host_blocks, flags.is_preview_host)
    }

    /// Update counts for one node changing from `old` to `new`.
    /// Returns `false` on arithmetic overflow or underflow.
    pub(super) fn replace(
        &mut self,
        old: Option<NodeContentFlags>,
        new: Option<NodeContentFlags>,
    ) -> bool {
        let old_f = old.unwrap_or_default();
        let new_f = new.unwrap_or_default();
        let step = |slot: &mut u32, had: bool, has: bool| -> bool {
            match (had, has) {
                (false, true) => match slot.checked_add(1) {
                    Some(next) => {
                        *slot = next;
                        true
                    }
                    None => false,
                },
                (true, false) => match slot.checked_sub(1) {
                    Some(next) => {
                        *slot = next;
                        true
                    }
                    None => false,
                },
                _ => true,
            }
        };
        if !(step(&mut self.math_blocks, old_f.has_math, new_f.has_math)
            && step(
                &mut self.blob_ref_blocks,
                old_f.is_blob_ref,
                new_f.is_blob_ref,
            )
            && step(
                &mut self.embedded_pdf_blocks,
                old_f.is_embedded_pdf,
                new_f.is_embedded_pdf,
            )
            && step(
                &mut self.preview_host_blocks,
                old_f.is_preview_host,
                new_f.is_preview_host,
            ))
        {
            return false;
        }
        if old_f.is_blob_ref || new_f.is_blob_ref {
            self.blob_rev = next_blob_rev();
        }
        true
    }

    pub(super) fn add_subtree(&mut self, delta: SubtreeSummary) -> bool {
        if delta.overflowed {
            return false;
        }
        let Some(math) = self.math_blocks.checked_add(delta.math_blocks) else {
            return false;
        };
        let Some(blob) = self.blob_ref_blocks.checked_add(delta.blob_ref_blocks) else {
            return false;
        };
        let Some(pdf) = self
            .embedded_pdf_blocks
            .checked_add(delta.embedded_pdf_blocks)
        else {
            return false;
        };
        let Some(host) = self
            .preview_host_blocks
            .checked_add(delta.preview_host_blocks)
        else {
            return false;
        };
        self.math_blocks = math;
        self.blob_ref_blocks = blob;
        self.embedded_pdf_blocks = pdf;
        self.preview_host_blocks = host;
        if delta.blob_ref_blocks > 0 {
            self.blob_rev = next_blob_rev();
        }
        true
    }

    pub(super) fn remove_subtree(&mut self, delta: SubtreeSummary) -> bool {
        if delta.overflowed {
            return false;
        }
        let Some(math) = self.math_blocks.checked_sub(delta.math_blocks) else {
            return false;
        };
        let Some(blob) = self.blob_ref_blocks.checked_sub(delta.blob_ref_blocks) else {
            return false;
        };
        let Some(pdf) = self
            .embedded_pdf_blocks
            .checked_sub(delta.embedded_pdf_blocks)
        else {
            return false;
        };
        let Some(host) = self
            .preview_host_blocks
            .checked_sub(delta.preview_host_blocks)
        else {
            return false;
        };
        self.math_blocks = math;
        self.blob_ref_blocks = blob;
        self.embedded_pdf_blocks = pdf;
        self.preview_host_blocks = host;
        if delta.blob_ref_blocks > 0 {
            self.blob_rev = next_blob_rev();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{
        read::{
            BlockContent, BlockNode, DatabaseCellValue, DatabaseData, DatabaseRow,
            ExternalEmbedKind, NoteDisplayMode, RichText, TableCell, TableData, TranscriptionData,
        },
        schema::{ListType, ParagraphType, UnknownBlock},
    };
    use y_octo::{Any, TextDeltaOp, TextInsert};

    use super::*;

    fn rich(latex: bool) -> RichText {
        let format = latex.then(|| {
            [("latex".to_string(), Any::String("x^2".to_string()))]
                .into_iter()
                .collect()
        });
        RichText {
            plain: "a".to_string(),
            delta: vec![TextDeltaOp::Insert {
                insert: TextInsert::Text("a".to_string()),
                format,
            }],
        }
    }

    fn node(id: &str, content: BlockContent) -> BlockNode {
        BlockNode {
            id: id.to_string(),
            flavour: String::new(),
            version: None,
            content,
            props: BTreeMap::new(),
            children: Vec::new(),
        }
    }

    #[test]
    fn flags_match_individual_predicates_across_all_block_variants() {
        let mut table_with_math = TableData::default();
        table_with_math.cells.insert(
            ("r".to_string(), "c".to_string()),
            TableCell { text: rich(true) },
        );
        let db_with_row_math = DatabaseData {
            rows: vec![DatabaseRow {
                row_id: "r".to_string(),
                title: rich(true),
                created_at: None,
            }],
            ..DatabaseData::default()
        };
        let db_with_cell_math = DatabaseData {
            cells: [(
                ("r".to_string(), "c".to_string()),
                DatabaseCellValue::RichText(rich(true)),
            )]
            .into_iter()
            .collect(),
            ..DatabaseData::default()
        };
        let cases: Vec<(&str, BlockContent, (bool, bool, bool, bool))> = vec![
            (
                "page",
                BlockContent::Page { title: rich(true) },
                (false, false, false, false),
            ),
            (
                "surface",
                BlockContent::Surface {
                    element_count: 0,
                    elements: Vec::new(),
                },
                (false, false, false, false),
            ),
            (
                "note",
                BlockContent::Note {
                    display_mode: NoteDisplayMode::Both,
                    xywh: String::new(),
                    background: serde_json::Value::Null,
                    hidden: false,
                },
                (false, false, false, false),
            ),
            (
                "plain paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich(false),
                    collapsed: false,
                    text_align: None,
                },
                (false, false, false, false),
            ),
            (
                "math paragraph",
                BlockContent::Paragraph {
                    kind: ParagraphType::Text,
                    text: rich(true),
                    collapsed: false,
                    text_align: None,
                },
                (true, false, false, false),
            ),
            (
                "math list",
                BlockContent::List {
                    kind: ListType::Bulleted,
                    checked: false,
                    collapsed: false,
                    text: rich(true),
                    order: None,
                    numbered_index: None,
                    text_align: None,
                },
                (true, false, false, false),
            ),
            (
                "divider",
                BlockContent::Divider,
                (false, false, false, false),
            ),
            (
                "code",
                BlockContent::Code {
                    language: String::new(),
                    wrap: false,
                    text: String::new(),
                    caption: String::new(),
                },
                (false, false, false, false),
            ),
            (
                "image empty source",
                BlockContent::Image {
                    source_id: String::new(),
                    width: None,
                    height: None,
                    caption: String::new(),
                    text_align: None,
                },
                (false, false, false, false),
            ),
            (
                "image with source",
                BlockContent::Image {
                    source_id: "blob-1".to_string(),
                    width: None,
                    height: None,
                    caption: String::new(),
                    text_align: None,
                },
                (false, true, false, false),
            ),
            (
                "bookmark",
                BlockContent::Bookmark {
                    url: String::new(),
                    title: None,
                    description: None,
                    caption: String::new(),
                },
                (false, false, false, false),
            ),
            (
                "frame",
                BlockContent::Frame {
                    title: rich(true),
                    xywh: String::new(),
                },
                (false, false, false, false),
            ),
            (
                "edgeless text",
                BlockContent::EdgelessText {
                    xywh: String::new(),
                },
                (false, false, false, false),
            ),
            (
                "latex",
                BlockContent::Latex {
                    latex: "x".to_string(),
                },
                (true, false, false, false),
            ),
            (
                "callout math",
                BlockContent::Callout {
                    icon: String::new(),
                    text: rich(true),
                    background_color: None,
                },
                (true, false, false, false),
            ),
            (
                "table math",
                BlockContent::Table(table_with_math),
                (true, false, false, false),
            ),
            (
                "attachment pdf card",
                BlockContent::Attachment {
                    name: "doc.pdf".to_string(),
                    size: 10,
                    mime_type: "application/pdf".to_string(),
                    source_id: "pdf-1".to_string(),
                    caption: String::new(),
                    embed: false,
                },
                (false, true, false, false),
            ),
            (
                "attachment pdf embedded",
                BlockContent::Attachment {
                    name: "doc.pdf".to_string(),
                    size: 10,
                    mime_type: "application/pdf".to_string(),
                    source_id: "pdf-1".to_string(),
                    caption: String::new(),
                    embed: true,
                },
                (false, true, true, false),
            ),
            (
                "linked doc",
                BlockContent::EmbedLinkedDoc {
                    page_id: "p2".to_string(),
                    style: "horizontal".to_string(),
                    caption: String::new(),
                },
                (false, false, false, true),
            ),
            (
                "synced doc",
                BlockContent::EmbedSyncedDoc {
                    page_id: "p2".to_string(),
                    caption: String::new(),
                },
                (false, false, false, true),
            ),
            (
                "surface ref",
                BlockContent::SurfaceRef {
                    reference: "f1".to_string(),
                    ref_flavour: "affine:frame".to_string(),
                    caption: String::new(),
                },
                (false, false, false, true),
            ),
            (
                "external embed",
                BlockContent::ExternalEmbed {
                    kind: ExternalEmbedKind::Web,
                    url: String::new(),
                    title: None,
                    description: None,
                    html: None,
                    caption: String::new(),
                },
                (false, false, false, false),
            ),
            (
                "database row math",
                BlockContent::Database(db_with_row_math),
                (true, false, false, false),
            ),
            (
                "database cell math",
                BlockContent::Database(db_with_cell_math),
                (true, false, false, false),
            ),
            (
                "transcription",
                BlockContent::Transcription(TranscriptionData::default()),
                (false, false, false, false),
            ),
            (
                "unknown",
                BlockContent::Unknown(UnknownBlock {
                    id: "u".to_string(),
                    flavour: "x:y".to_string(),
                    version: None,
                    children: Vec::new(),
                    prop_keys: Vec::new(),
                }),
                (false, false, false, false),
            ),
        ];

        for (label, content, expected) in cases {
            let n = node("n", content);
            let flags = NodeContentFlags::of(&n);
            assert_eq!(
                (
                    flags.has_math,
                    flags.is_blob_ref,
                    flags.is_embedded_pdf,
                    flags.is_preview_host,
                ),
                expected,
                "{label}"
            );
            assert_eq!(flags.has_math, node_has_math(&n), "{label}");
            assert_eq!(flags.is_blob_ref, node_is_blob_ref(&n), "{label}");
            assert_eq!(flags.is_embedded_pdf, node_is_embedded_pdf(&n), "{label}");
            assert_eq!(flags.is_preview_host, node_is_preview_host(&n), "{label}");
        }
    }

    #[test]
    fn summary_arithmetic_fails_closed_on_underflow_and_overflow_and_bumps_blob_rev() {
        let mut s = RootContentSummary::empty();
        let rev0 = s.blob_rev;
        let plain = NodeContentFlags::default();
        let blob = NodeContentFlags {
            is_blob_ref: true,
            ..Default::default()
        };
        assert!(s.replace(Some(plain), Some(plain)));
        assert_eq!(s.blob_rev, rev0);

        assert!(s.replace(Some(plain), Some(blob)));
        assert_eq!(s.blob_ref_blocks, 1);
        assert!(s.blob_rev > rev0);
        let rev1 = s.blob_rev;

        // Updating an existing blob node in place must bump blob_rev.
        assert!(s.replace(Some(blob), Some(blob)));
        assert_eq!(s.blob_ref_blocks, 1);
        assert!(s.blob_rev > rev1);
        let rev2 = s.blob_rev;

        // Removing the blob bumps blob_rev and returns count to 0.
        assert!(s.replace(Some(blob), None));
        assert_eq!(s.blob_ref_blocks, 0);
        assert!(s.blob_rev > rev2);

        // Underflow returns false.
        assert!(!s.replace(Some(blob), None));

        // Overflow returns false.
        let mut maxed = RootContentSummary {
            math_blocks: u32::MAX,
            ..RootContentSummary::empty()
        };
        let math = NodeContentFlags {
            has_math: true,
            ..Default::default()
        };
        assert!(!maxed.replace(None, Some(math)));
    }

    #[test]
    fn database_row_inline_math_tracks_both_id_orders_without_underflow() -> crate::DocResult {
        use crate::{
            schema::{BlockSpec, DatabaseSpec, ParagraphType},
            session::PageDocSession,
        };
        use y_octo::{SessionValue, TextAttributes, TextDeltaOp, TextInsert};

        let inline_math_delta = |with_math: bool| {
            let format = with_math.then(|| {
                TextAttributes::from([("latex".to_string(), Any::String("a+b".to_string()))])
            });
            SessionValue::Text(vec![TextDeltaOp::Insert {
                insert: TextInsert::Text(" ".to_string()),
                format,
            }])
        };

        for (db_id, row_id) in [("a_db", "z_row"), ("z_db", "a_row")] {
            let mut page = PageDocSession::new("doc-db-math", 1)?;
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Title".into(),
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
                1,
            )?;
            page.add_block(
                "latex-1",
                BlockSpec::Latex {
                    latex: "x^2".into(),
                },
                Some("note"),
                None,
                2,
            )?;
            page.add_block(
                db_id,
                BlockSpec::Database(DatabaseSpec {
                    title: "DB".into(),
                    ..DatabaseSpec::default()
                }),
                Some("note"),
                None,
                3,
            )?;
            page.add_block(
                row_id,
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "".into(),
                },
                Some(db_id),
                None,
                4,
            )?;
            page.set_block_prop(row_id, "prop:text", inline_math_delta(true), 5)?;

            // Cold assemble: latex-1 (+1), db (+1 via row.title), row (+1) => 3.
            let cold = page.read_page_snapshot_arc()?;
            let s0 = cold.root_content_summary().expect("cold summary present");
            assert_eq!(s0.math_blocks, 3, "{db_id}/{row_id} cold");
            assert_eq!(
                s0.counts(),
                RootContentSummary::scan(cold.root.as_ref().unwrap())
                    .unwrap()
                    .counts(),
                "{db_id}/{row_id} cold oracle"
            );
            let ptr = std::sync::Arc::as_ptr(&cold);
            drop(cold);

            // In-place patch removing row inline math: both db and row lose math (3 -> 1).
            page.set_block_prop(row_id, "prop:text", inline_math_delta(false), 6)?;
            let after_remove = page.read_page_snapshot_arc()?;
            assert_eq!(std::sync::Arc::as_ptr(&after_remove), ptr);
            let s1 = after_remove
                .root_content_summary()
                .expect("summary after remove");
            assert_eq!(s1.math_blocks, 1, "{db_id}/{row_id} after remove");
            assert_eq!(
                s1.counts(),
                RootContentSummary::scan(after_remove.root.as_ref().unwrap())
                    .unwrap()
                    .counts(),
                "{db_id}/{row_id} remove oracle"
            );
            drop(after_remove);

            // Simultaneously dirty both db and row in one transaction.
            page.structural_edit(7, |p| {
                p.set_block_prop(db_id, "prop:title", inline_math_delta(false), 7)?;
                p.set_block_prop(row_id, "prop:text", inline_math_delta(true), 7)?;
                Ok(())
            })?;
            let after_both = page.read_page_snapshot_arc()?;
            let s2 = after_both
                .root_content_summary()
                .expect("summary after both dirty");
            assert_eq!(s2.math_blocks, 3, "{db_id}/{row_id} after both");
            assert_eq!(
                s2.counts(),
                RootContentSummary::scan(after_both.root.as_ref().unwrap())
                    .unwrap()
                    .counts(),
                "{db_id}/{row_id} both oracle"
            );
        }
        Ok(())
    }

    #[test]
    fn detached_blocks_and_cross_tree_merge_keep_root_summary_exact() -> crate::DocResult {
        use crate::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("doc-detached", 1)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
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
            1,
        )?;
        page.add_block(
            "p-root",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "root".into(),
            },
            Some("note"),
            None,
            2,
        )?;
        // Detached parent with special blocks must not pollute root summary.
        page.add_block("det-note", BlockSpec::Note { xywh: None }, None, None, 3)?;
        page.add_block(
            "det-latex",
            BlockSpec::Latex { latex: "y".into() },
            Some("det-note"),
            None,
            4,
        )?;
        page.add_block(
            "det-img",
            BlockSpec::Image {
                source_id: "blob-det".into(),
                caption: "".into(),
                width: 100.0,
                height: 100.0,
                xywh: None,
            },
            Some("det-note"),
            None,
            5,
        )?;
        page.add_block(
            "det-para",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "tail".into(),
            },
            Some("det-note"),
            None,
            6,
        )?;

        let snap0 = page.read_page_snapshot_arc()?;
        let s0 = snap0.root_content_summary().expect("summary");
        assert_eq!(s0.counts(), (0, 0, 0, 0));
        drop(snap0);

        // Merge detached paragraph into root paragraph: source is Detached, target is Root.
        page.merge_with_previous_text_block("p-root", "det-para", "det-note", 7)?;
        let snap1 = page.read_page_snapshot_arc()?;
        let s1 = snap1.root_content_summary().expect("summary after merge");
        assert_eq!(
            s1.counts(),
            RootContentSummary::scan(snap1.root.as_ref().unwrap())
                .unwrap()
                .counts()
        );
        assert_eq!(s1.counts(), (0, 0, 0, 0));
        Ok(())
    }

    #[test]
    fn clone_clears_summary_and_reset_index_preserves_it() -> crate::DocResult {
        use crate::{
            schema::{BlockSpec, ParagraphType},
            session::PageDocSession,
        };

        let mut page = PageDocSession::new("doc-clone", 1)?;
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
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
            1,
        )?;
        for i in 0..80 {
            page.add_block(
                format!("p{i}"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: format!("line {i}"),
                },
                Some("note"),
                None,
                2,
            )?;
        }
        let arc = page.read_page_snapshot_arc()?;
        assert!(arc.root_content_summary().is_some());
        assert!(arc.ensure_indexed());

        // Cloning PageSnapshot or calling read_page_snapshot() clears content_summary.
        let cloned = (*arc).clone();
        assert!(cloned.root_content_summary().is_none());
        let owned = page.read_page_snapshot()?;
        assert!(owned.root_content_summary().is_none());

        // reset_index() must preserve content_summary.
        let mut lookup = crate::read::BlockLookup::with_trimmed_and_summary(
            Default::default(),
            arc.root_content_summary(),
        );
        lookup.reset_index();
        assert_eq!(lookup.content_summary, arc.root_content_summary());
        Ok(())
    }
}
