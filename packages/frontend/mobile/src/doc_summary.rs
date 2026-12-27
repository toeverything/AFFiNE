//! Document summaries as `0.27.5` `packages/common/reader/src/reader.ts` builds them for the
//! `summary` field of the document indexer.

use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot};

/// UTF-16 budget of a summary, as `maxSummaryLength` in `0.27.5` `reader.ts`.
const MAX_SUMMARY_UTF16: usize = 1000;

/// Return the summary of `snapshot` as `0.27.5` `reader.ts` builds it: the text of each
/// `affine:paragraph`, `affine:list`, and `affine:code` block in pre-order from the page root,
/// joined without a separator, up to the budget. `reader.ts` adds the whole text that crosses
/// the budget; this summary stops at the budget, so only the tail of a very long block differs
/// and a card never copies a large block.
pub(crate) fn doc_summary_from_snapshot(snapshot: &PageSnapshot) -> String {
    let mut summary = String::new();
    let mut budget = MAX_SUMMARY_UTF16;
    let mut stack: Vec<&BlockNode> = snapshot.root.iter().collect();
    while budget > 0
        && let Some(block) = stack.pop()
    {
        stack.extend(block.children.iter().rev());
        let text = match &block.content {
            BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                text.plain.as_str()
            }
            BlockContent::Code { text, .. } => text.as_str(),
            _ => continue,
        };
        for ch in text.chars() {
            let Some(rest) = budget.checked_sub(ch.len_utf16()) else {
                budget = 0;
                break;
            };
            summary.push(ch);
            budget = rest;
        }
    }
    summary
}

/// Summary and outgoing document links decoded from one stored `PageSnapshot`.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct DecodedDocPreview {
    pub(crate) summary: String,
    pub(crate) outgoing_edges: Vec<blocksuite_playground_doc::refs::DocRefEdge>,
}

/// Decode the stored Yjs V1 state of one page into its summary and outgoing links without the
/// workspace session.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn decode_doc_preview(doc_id: &str, bin: &[u8]) -> Option<DecodedDocPreview> {
    /// The reader never writes, so any client ID serves.
    const READER_CLIENT_ID: u64 = 1;
    let mut page =
        blocksuite_playground_doc::session::PageDocSession::new(doc_id, READER_CLIENT_ID).ok()?;
    page.apply_remote_update_v1(bin).ok()?;
    let snap = page.read_page_snapshot().ok()?;
    Some(DecodedDocPreview {
        summary: doc_summary_from_snapshot(&snap),
        outgoing_edges: blocksuite_playground_doc::refs::extract_outbound_doc_refs(&snap),
    })
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, DatabaseSpec, ParagraphType},
        session::PageDocSession,
    };

    use super::*;

    /// A page whose note holds `blocks`. A block with a parent index goes under that block.
    fn snapshot_of(blocks: Vec<(Option<usize>, BlockSpec)>) -> PageSnapshot {
        let mut page = PageDocSession::new("doc-1", 7).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        for (index, (parent, spec)) in blocks.into_iter().enumerate() {
            let parent = parent.map_or_else(|| "note".to_owned(), |p| format!("b{p}"));
            page.add_block(
                format!("b{index}"),
                spec,
                Some(&parent),
                None,
                3 + index as u64,
            )
            .unwrap();
        }
        page.read_page_snapshot().unwrap()
    }

    /// A page whose canvas holds an Edgeless text with `text`.
    fn edgeless_text_snapshot(text: &str) -> PageSnapshot {
        let mut page = PageDocSession::new("doc-2", 7).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Title".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block("surface", BlockSpec::Surface, Some("root"), None, 2)
            .unwrap();
        page.add_block(
            "text",
            BlockSpec::EdgelessText { xywh: None },
            Some("surface"),
            None,
            3,
        )
        .unwrap();
        page.add_block("p", paragraph(text), Some("text"), None, 4)
            .unwrap();
        page.read_page_snapshot().unwrap()
    }

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    #[test]
    fn summary_matches_js_reader_across_paragraph_code_and_image_caption() {
        let long = "a".repeat(999);
        let cases = [
            ("paragraph", vec![paragraph("Friday")], "Friday".to_owned()),
            (
                "a database row title counts and the database name does not",
                vec![
                    BlockSpec::Database(DatabaseSpec {
                        title: "Tasks".into(),
                        columns: Vec::new(),
                        views: Vec::new(),
                        cells: Default::default(),
                    }),
                    paragraph("Row title"),
                ],
                "Row title".to_owned(),
            ),
            (
                "paragraphs join without a separator",
                vec![paragraph("Friday"), paragraph(" next")],
                "Friday next".to_owned(),
            ),
            (
                "the summary stops at the budget",
                vec![paragraph(&long), paragraph("bcd"), paragraph("after")],
                format!("{long}b"),
            ),
            (
                "a character never splits at the budget",
                vec![paragraph(&long), paragraph("😀")],
                long.clone(),
            ),
            (
                "code",
                vec![BlockSpec::Code {
                    text: "fn main() {}".into(),
                    language: Some("rust".into()),
                    caption: "Example".into(),
                }],
                "fn main() {}".to_owned(),
            ),
            (
                "image with caption",
                vec![BlockSpec::Image {
                    source_id: "blob-1".into(),
                    caption: "Diagram caption".into(),
                    width: 100.0,
                    height: 100.0,
                    xywh: None,
                }],
                String::new(),
            ),
        ];
        for (name, blocks, expected) in cases {
            // A database row sits under the database block before it.
            let database_row = name.starts_with("a database row");
            let blocks = blocks
                .into_iter()
                .enumerate()
                .map(|(i, spec)| ((database_row && i == 1).then_some(0), spec))
                .collect();
            assert_eq!(
                doc_summary_from_snapshot(&snapshot_of(blocks)),
                expected,
                "{name}"
            );
        }
        assert_eq!(
            doc_summary_from_snapshot(&edgeless_text_snapshot("Board text")),
            "Board text",
            "an Edgeless text on the canvas"
        );
    }
}
