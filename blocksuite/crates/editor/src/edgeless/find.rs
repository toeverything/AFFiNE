use std::{collections::BTreeSet, ops::Range};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText, SurfaceElementKind},
    text_search::TextSearch,
};

use unicode_segmentation::UnicodeSegmentation;
use y_octo::{TextDeltaOp, TextInsert};

use crate::rich_text::RichParagraph;

use super::spatial_blocks;

/// One UTF-16 match and the canvas element that contains it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgelessFindHit {
    pub element: String,
    pub block: Option<String>,
    pub cell: Option<(String, String)>,
    pub range: Range<usize>,
}

#[derive(Default)]
pub struct EdgelessFind {
    revision: Option<u64>,
    query: String,
    match_case: bool,
    whole_word: bool,
    hits: Vec<EdgelessFindHit>,
    active: usize,
}

impl EdgelessFind {
    /// Refresh the matches when the committed document or query changes.
    pub fn sync(
        &mut self,
        snapshot: &PageSnapshot,
        revision: u64,
        query: &str,
        match_case: bool,
        whole_word: bool,
    ) -> bool {
        let same_query =
            self.query == query && self.match_case == match_case && self.whole_word == whole_word;
        if same_query && self.revision == Some(revision) {
            return false;
        }
        let previous = self.active().cloned().filter(|_| same_query);
        self.revision = Some(revision);
        if !same_query {
            self.query.replace_range(.., query);
            self.match_case = match_case;
            self.whole_word = whole_word;
        }
        self.hits.clear();
        if !query.is_empty()
            && let Some(root) = &snapshot.root
        {
            let mut search = TextSearch::new(query, match_case);
            self.scan(root, &mut search);
        }
        self.active = previous
            .as_ref()
            .and_then(|old| {
                self.hits
                    .iter()
                    .enumerate()
                    .filter(|(_, hit)| {
                        hit.element == old.element && hit.block == old.block && hit.cell == old.cell
                    })
                    .min_by_key(|(_, hit)| hit.range.start.abs_diff(old.range.start))
                    .map(|(index, _)| index)
            })
            .unwrap_or(0);
        !same_query || self.active() != previous.as_ref()
    }

    fn scan(&mut self, root: &BlockNode, search: &mut TextSearch) {
        for container in spatial_blocks(root) {
            match &container.content {
                BlockContent::Note {
                    display_mode,
                    hidden,
                    ..
                } if !hidden && *display_mode != NoteDisplayMode::DocOnly => {
                    self.scan_children(container, search);
                }
                BlockContent::EdgelessText { .. } => self.scan_children(container, search),
                BlockContent::Frame { title, .. } => {
                    self.scan_text(search, &container.id, None, None, &title.plain);
                }
                _ => {}
            }
        }
        for block in root.walk() {
            if let BlockContent::Surface { elements, .. } = &block.content {
                let collapsed: BTreeSet<_> = elements
                    .iter()
                    .filter_map(|element| match &element.kind {
                        SurfaceElementKind::Mindmap(mindmap) => {
                            Some(crate::surface::collapsed_descendant_ids(mindmap))
                        }
                        _ => None,
                    })
                    .flatten()
                    .collect();
                for element in elements
                    .iter()
                    .filter(|element| !element.hidden && !collapsed.contains(&element.id))
                {
                    let text = match &element.kind {
                        SurfaceElementKind::Shape(shape) => &shape.text,
                        SurfaceElementKind::Connector(connector) if connector.label_display => {
                            &connector.text
                        }
                        SurfaceElementKind::Text(text) => &text.text,
                        SurfaceElementKind::Group { title, .. } => title,
                        _ => continue,
                    };
                    self.scan_rich_text(search, &element.id, None, None, text);
                }
            }
        }
    }

    fn scan_children(&mut self, container: &BlockNode, search: &mut TextSearch) {
        for block in container.children.iter().flat_map(BlockNode::walk) {
            match &block.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    self.scan_rich_text(search, &container.id, Some(&block.id), None, text);
                }
                BlockContent::Callout { text, .. } => {
                    self.scan_text(search, &container.id, Some(&block.id), None, &text.plain);
                }
                BlockContent::Code { text, .. } => {
                    self.scan_text(search, &container.id, Some(&block.id), None, text);
                }
                BlockContent::Table(table) => {
                    for row in &table.rows {
                        for column in &table.columns {
                            let key = (row.row_id.clone(), column.column_id.clone());
                            if let Some(cell) = table.cells.get(&key) {
                                self.scan_rich_text(
                                    search,
                                    &container.id,
                                    Some(&block.id),
                                    Some(&key),
                                    &cell.text,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn scan_rich_text(
        &mut self,
        search: &mut TextSearch,
        element: &str,
        block: Option<&str>,
        cell: Option<&(String, String)>,
        text: &RichText,
    ) {
        let has_embed = text.delta.iter().any(|op| {
            matches!(
                op,
                TextDeltaOp::Insert {
                    insert: TextInsert::Embed(_),
                    ..
                }
            )
        });
        let rich = has_embed
            .then(|| RichParagraph::from_delta(text.delta.clone()).ok())
            .flatten();
        let source = rich
            .as_ref()
            .map_or(text.plain.as_str(), RichParagraph::source_text);
        self.scan_text(search, element, block, cell, source);
    }

    fn scan_text(
        &mut self,
        search: &mut TextSearch,
        element: &str,
        block: Option<&str>,
        cell: Option<&(String, String)>,
        text: &str,
    ) {
        let mut boundaries = Vec::new();
        if self.whole_word {
            let mut offset = 0;
            for word in text.split_word_bounds() {
                boundaries.resize(offset + 1, false);
                boundaries[offset] = true;
                offset += word.encode_utf16().count();
            }
            boundaries.resize(offset + 1, false);
            boundaries[offset] = true;
        }
        search.matches(text, |range| {
            if self.whole_word && (!boundaries[range.start] || !boundaries[range.end]) {
                return;
            }
            self.hits.push(EdgelessFindHit {
                element: element.to_owned(),
                block: block.map(str::to_owned),
                cell: cell.cloned(),
                range,
            });
        });
    }

    pub fn step(&mut self, previous: bool) {
        let len = self.hits.len();
        if len > 0 {
            self.active = if previous {
                (self.active + len - 1) % len
            } else {
                (self.active + 1) % len
            };
        }
    }

    pub fn count(&self) -> (usize, usize) {
        (
            self.active().map_or(0, |_| self.active + 1),
            self.hits.len(),
        )
    }

    pub fn active(&self) -> Option<&EdgelessFindHit> {
        self.hits.get(self.active)
    }

    pub fn hits(&self) -> &[EdgelessFindHit] {
        &self.hits
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ListType, ParagraphType, SurfaceElementSpec},
        session::PageDocSession,
    };
    use y_octo::{Any, TypePath, TypeTarget};

    use super::*;

    fn linked_page_attrs(page_id: &str) -> y_octo::TextAttributes {
        y_octo::TextAttributes::from([(
            "reference".to_owned(),
            Any::Object(Box::new(
                [
                    ("type".to_owned(), Any::String("LinkedPage".to_owned())),
                    ("pageId".to_owned(), Any::String(page_id.to_owned())),
                ]
                .into_iter()
                .collect(),
            )),
        )])
    }

    fn embed_and_mention_delta(at: u64) -> Vec<TextDeltaOp> {
        let mut ops = Vec::new();
        if at > 0 {
            ops.push(TextDeltaOp::Retain {
                retain: at,
                format: None,
            });
        }
        ops.push(TextDeltaOp::Insert {
            insert: TextInsert::Embed(vec![Any::True]),
            format: None,
        });
        ops.push(TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(linked_page_attrs("linked-doc")),
        });
        ops
    }

    #[test]
    fn edgeless_find_aligns_utf16_ranges_with_rich_paragraph_source_text_for_embeds() {
        let mut page = PageDocSession::new("edgeless-find-embeds", 77).unwrap();
        page.structural_edit(1, |p| {
            p.add_block("page", BlockSpec::Page { title: "".into() }, None, None, 1)?;
            p.add_block(
                "note-1",
                BlockSpec::Note {
                    xywh: Some("[0,0,400,260]".into()),
                },
                Some("page"),
                None,
                1,
            )?;
            p.add_block(
                "note-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "fooTarget".into(),
                },
                Some("note-1"),
                None,
                1,
            )?;
            p.add_block(
                "note-list",
                BlockSpec::List {
                    list_type: ListType::Bulleted,
                    text: "itemTarget".into(),
                    checked: false,
                    order: None,
                },
                Some("note-1"),
                None,
                2,
            )?;
            p.add_block(
                "note-table",
                BlockSpec::Table {
                    rows: vec![vec!["cellTarget".into()]],
                },
                Some("note-1"),
                None,
                3,
            )?;
            p.add_block("surface-1", BlockSpec::Surface, Some("page"), None, 4)?;
            p.add_block(
                "etext-1",
                BlockSpec::EdgelessText {
                    xywh: Some("[500,0,300,100]".into()),
                },
                Some("surface-1"),
                None,
                5,
            )?;
            p.add_block(
                "etext-p",
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "boxTarget".into(),
                },
                Some("etext-1"),
                None,
                6,
            )?;
            p.add_surface_element(
                "surface-1",
                "shape-1",
                "a0",
                SurfaceElementSpec::Shape {
                    shape_type: "rect".into(),
                    xywh: "[0,400,200,80]".into(),
                    seed: 1,
                    filled: true,
                    text: Some("tagTarget".into()),
                },
                7,
            )?;
            Ok(())
        })
        .unwrap();

        page.apply_text_delta("note-p", "prop:text", &embed_and_mention_delta(3), 10)
            .unwrap();
        page.apply_text_delta("note-list", "prop:text", &embed_and_mention_delta(4), 11)
            .unwrap();
        let (row_id, col_id) = match &page
            .read_page_snapshot()
            .unwrap()
            .block("note-table")
            .unwrap()
            .content
        {
            BlockContent::Table(table) => (
                table.rows[0].row_id.clone(),
                table.columns[0].column_id.clone(),
            ),
            _ => unreachable!(),
        };
        page.apply_table_cell_text_delta(
            "note-table",
            &row_id,
            &col_id,
            &embed_and_mention_delta(4),
            12,
        )
        .unwrap();
        page.apply_text_delta("etext-p", "prop:text", &embed_and_mention_delta(3), 13)
            .unwrap();
        page.inner_mut()
            .text_apply_delta(
                &TypeTarget::Path(
                    TypePath::root("blocks")
                        .key("surface-1")
                        .key("prop:elements")
                        .key("value")
                        .key("shape-1")
                        .key("text"),
                ),
                &embed_and_mention_delta(3),
            )
            .unwrap();

        let snapshot = page.read_page_snapshot().unwrap();
        let mut find = EdgelessFind::default();
        assert!(find.sync(&snapshot, 1, "Target", true, true));
        assert!(!find.sync(&snapshot, 1, "Target", true, true));

        let expected = [
            ("note-1", Some("note-p"), false, 5..11),
            ("note-1", Some("note-list"), false, 6..12),
            ("note-1", Some("note-table"), true, 6..12),
            ("etext-1", Some("etext-p"), false, 5..11),
            ("shape-1", None, false, 5..11),
        ];
        assert_eq!(find.hits().len(), expected.len());
        for (hit, (element, block, is_cell, range)) in find.hits().iter().zip(expected) {
            assert_eq!(hit.element, element);
            assert_eq!(hit.block.as_deref(), block);
            assert_eq!(hit.cell.is_some(), is_cell);
            assert_eq!(hit.range, range);
        }
    }
}
