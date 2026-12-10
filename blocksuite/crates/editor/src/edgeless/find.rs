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
            let mut scanner = FindScanner {
                search: TextSearch::new(query, match_case),
                whole_word: self.whole_word,
                boundaries: Vec::new(),
                hits: &mut self.hits,
            };
            scanner.scan(root);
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

struct FindScanner<'a> {
    search: TextSearch,
    whole_word: bool,
    boundaries: Vec<bool>,
    hits: &'a mut Vec<EdgelessFindHit>,
}

impl FindScanner<'_> {
    fn scan(&mut self, root: &BlockNode) {
        let mut cell_key = (String::new(), String::new());
        let mut stack = Vec::new();
        for container in spatial_blocks(root) {
            match &container.content {
                BlockContent::Note {
                    display_mode,
                    hidden,
                    ..
                } if !hidden && *display_mode != NoteDisplayMode::DocOnly => {
                    self.scan_children(container, &mut cell_key, &mut stack);
                }
                BlockContent::EdgelessText { .. } => {
                    self.scan_children(container, &mut cell_key, &mut stack);
                }
                BlockContent::Frame { title, .. } => {
                    self.scan_text(&container.id, None, None, &title.plain);
                }
                _ => {}
            }
        }
        stack.clear();
        stack.push(root);
        while let Some(block) = stack.pop() {
            stack.extend(block.children.iter().rev());
            if let BlockContent::Surface { elements, .. } = &block.content {
                let mut collapsed: Option<BTreeSet<String>> = None;
                for element in elements {
                    if let SurfaceElementKind::Mindmap(mindmap) = &element.kind {
                        let ids = crate::surface::collapsed_descendant_ids(mindmap);
                        if !ids.is_empty() {
                            match &mut collapsed {
                                Some(set) => set.extend(ids),
                                None => collapsed = Some(ids),
                            }
                        }
                    }
                }
                for element in elements.iter().filter(|element| {
                    !element.hidden
                        && collapsed
                            .as_ref()
                            .is_none_or(|ids| !ids.contains(&element.id))
                }) {
                    let text = match &element.kind {
                        SurfaceElementKind::Shape(shape) => &shape.text,
                        SurfaceElementKind::Connector(connector) if connector.label_display => {
                            &connector.text
                        }
                        SurfaceElementKind::Text(text) => &text.text,
                        SurfaceElementKind::Group { title, .. } => title,
                        _ => continue,
                    };
                    self.scan_rich_text(&element.id, None, None, text);
                }
            }
        }
    }

    fn scan_children<'b>(
        &mut self,
        container: &'b BlockNode,
        cell_key: &mut (String, String),
        stack: &mut Vec<&'b BlockNode>,
    ) {
        stack.clear();
        stack.extend(container.children.iter().rev());
        while let Some(block) = stack.pop() {
            stack.extend(block.children.iter().rev());
            match &block.content {
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    self.scan_rich_text(&container.id, Some(&block.id), None, text);
                }
                BlockContent::Callout { text, .. } => {
                    self.scan_text(&container.id, Some(&block.id), None, &text.plain);
                }
                BlockContent::Code { text, .. } => {
                    self.scan_text(&container.id, Some(&block.id), None, text);
                }
                BlockContent::Table(table) => {
                    if table.cells.is_empty() {
                        continue;
                    }
                    for row in &table.rows {
                        cell_key.0.clear();
                        cell_key.0.push_str(&row.row_id);
                        for column in &table.columns {
                            cell_key.1.clear();
                            cell_key.1.push_str(&column.column_id);
                            if let Some(cell) = table.cells.get(cell_key) {
                                self.scan_rich_text(
                                    &container.id,
                                    Some(&block.id),
                                    Some(&*cell_key),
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
        self.scan_text(element, block, cell, source);
    }

    fn scan_text(
        &mut self,
        element: &str,
        block: Option<&str>,
        cell: Option<&(String, String)>,
        text: &str,
    ) {
        let whole_word = self.whole_word;
        let boundaries = &mut self.boundaries;
        let hits = &mut self.hits;
        let mut boundaries_ready = false;
        self.search.matches(text, |range| {
            if whole_word {
                if !boundaries_ready {
                    fill_word_boundaries(text, boundaries);
                    boundaries_ready = true;
                }
                if !boundaries.get(range.start).copied().unwrap_or(false)
                    || !boundaries.get(range.end).copied().unwrap_or(false)
                {
                    return;
                }
            }
            hits.push(EdgelessFindHit {
                element: element.to_owned(),
                block: block.map(str::to_owned),
                cell: cell.cloned(),
                range,
            });
        });
    }
}

fn fill_word_boundaries(text: &str, boundaries: &mut Vec<bool>) {
    boundaries.clear();
    boundaries.resize(text.len() + 1, false);
    let mut offset = 0;
    if text.is_ascii() {
        for word in text.split_word_bounds() {
            if let Some(slot) = boundaries.get_mut(offset) {
                *slot = true;
            }
            offset += word.len();
        }
    } else {
        for word in text.split_word_bounds() {
            if let Some(slot) = boundaries.get_mut(offset) {
                *slot = true;
            }
            offset += word.encode_utf16().count();
        }
    }
    if let Some(slot) = boundaries.get_mut(offset) {
        *slot = true;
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

    fn plain_rich_text(text: &str) -> RichText {
        RichText {
            plain: text.to_owned(),
            delta: Vec::new(),
        }
    }

    fn block_node(
        id: &str,
        flavour: &str,
        content: BlockContent,
        children: Vec<BlockNode>,
    ) -> BlockNode {
        BlockNode {
            id: id.to_owned(),
            flavour: flavour.to_owned(),
            version: None,
            content,
            props: std::collections::BTreeMap::new(),
            children,
        }
    }

    fn page_snapshot(children: Vec<BlockNode>) -> PageSnapshot {
        PageSnapshot {
            doc_id: "find-test".to_owned(),
            root: Some(block_node(
                "page",
                "affine:page",
                BlockContent::Page {
                    title: RichText::default(),
                },
                children,
            )),
            detached: Vec::new(),
            surface_ref_registration: std::sync::Arc::default(),
        }
    }

    fn note_with_children(id: &str, children: Vec<BlockNode>) -> BlockNode {
        block_node(
            id,
            "affine:note",
            BlockContent::Note {
                display_mode: NoteDisplayMode::Both,
                xywh: "[0,0,400,260]".to_owned(),
                background: serde_json::Value::Null,
                hidden: false,
            },
            children,
        )
    }

    fn paragraph_node(id: &str, text: &str) -> BlockNode {
        block_node(
            id,
            "affine:paragraph",
            BlockContent::Paragraph {
                kind: ParagraphType::Text,
                text: plain_rich_text(text),
                collapsed: false,
                text_align: None,
            },
            Vec::new(),
        )
    }

    fn reference_matches(
        text: &str,
        query: &str,
        match_case: bool,
        whole_word: bool,
    ) -> Vec<Range<usize>> {
        let mut boundaries = Vec::new();
        if whole_word {
            let mut offset = 0;
            for word in text.split_word_bounds() {
                boundaries.resize(offset + 1, false);
                boundaries[offset] = true;
                offset += word.encode_utf16().count();
            }
            boundaries.resize(offset + 1, false);
            boundaries[offset] = true;
        }
        let mut search = TextSearch::new(query, match_case);
        let mut out = Vec::new();
        search.matches(text, |range| {
            if whole_word && (!boundaries[range.start] || !boundaries[range.end]) {
                return;
            }
            out.push(range);
        });
        out
    }

    #[test]
    fn edgeless_find_whole_word_matches_reference_across_unicode_and_multi_hit_blocks() {
        let texts = [
            (
                "p-pre",
                "preceding unrelated long paragraph 0123456789 without hits",
            ),
            ("p-dotted-i", "İstanbul İ i\u{307}x İ"),
            ("p-eszett", "Straße ß ss ßx"),
            ("p-sigma", "Σίγμα Σ σ ς"),
            ("p-cjk", "你好测试世界 测试 测"),
            ("p-emoji", "🚀alpha alpha🚀 beta🚀alpha"),
            ("p-multi", "fooX foo bar-foo foo's foo"),
            ("p-overlap", "ababab aba ab"),
            ("p-short", "foo"),
            ("p-post", "trailing unrelated block after matches"),
        ];
        let mut children: Vec<_> = texts
            .iter()
            .map(|(id, text)| paragraph_node(id, text))
            .collect();
        // Attach a nested child under p-multi to verify depth-first pre-order traversal.
        children[6]
            .children
            .push(paragraph_node("p-nested", "nested foo child"));
        let expected_order = [
            ("p-pre", texts[0].1),
            ("p-dotted-i", texts[1].1),
            ("p-eszett", texts[2].1),
            ("p-sigma", texts[3].1),
            ("p-cjk", texts[4].1),
            ("p-emoji", texts[5].1),
            ("p-multi", texts[6].1),
            ("p-nested", "nested foo child"),
            ("p-overlap", texts[7].1),
            ("p-short", texts[8].1),
            ("p-post", texts[9].1),
        ];
        let snapshot = page_snapshot(vec![note_with_children("note-1", children)]);

        let cases = [
            ("i\u{307}", false, true),
            ("İ", false, true),
            ("İ", true, true),
            ("ss", false, true),
            ("ß", false, true),
            ("ss", false, false),
            ("σ", false, true),
            ("Σ", false, true),
            ("测试", false, true),
            ("测", false, true),
            ("alpha", false, true),
            ("foo", false, true),
            ("foo", true, true),
            ("foo", false, false),
            ("aba", false, true),
            ("ab", false, true),
            ("ab", false, false),
        ];

        let mut find = EdgelessFind::default();
        for (idx, &(query, match_case, whole_word)) in cases.iter().enumerate() {
            find.sync(&snapshot, idx as u64 + 1, query, match_case, whole_word);
            let mut expected = Vec::new();
            for &(block_id, text) in &expected_order {
                for range in reference_matches(text, query, match_case, whole_word) {
                    expected.push(EdgelessFindHit {
                        element: "note-1".to_owned(),
                        block: Some(block_id.to_owned()),
                        cell: None,
                        range,
                    });
                }
            }
            assert_eq!(
                find.hits(),
                expected.as_slice(),
                "mismatch for query={query:?} match_case={match_case} whole_word={whole_word}"
            );
        }

        // Verify active hit retention when the document revision bumps for the same query.
        find.sync(&snapshot, 100, "foo", false, true);
        find.step(false);
        let kept = find.active().cloned();
        assert!(kept.is_some());
        assert!(!find.sync(&snapshot, 101, "foo", false, true));
        assert_eq!(find.active(), kept.as_ref());
    }

    #[test]
    fn edgeless_find_table_preserves_visual_row_column_order_over_id_order() {
        use blocksuite_playground_doc::read::{TableCell, TableColumn, TableData, TableRow};

        let mut cells = std::collections::BTreeMap::new();
        for ((r, c), text) in [
            (("r_a", "c_1"), "target tail"),
            (("r_a", "c_9"), "targetX only"),
            (("r_m", "c_5"), ""),
            (("r_z", "c_1"), "second target"),
            (("r_z", "c_9"), "first target"),
        ] {
            cells.insert(
                (r.to_owned(), c.to_owned()),
                TableCell {
                    text: plain_rich_text(text),
                },
            );
        }
        let table = TableData {
            rows: vec![
                TableRow {
                    row_id: "r_z".to_owned(),
                    order: "a0".to_owned(),
                    background_color: None,
                },
                TableRow {
                    row_id: "r_m".to_owned(),
                    order: "a1".to_owned(),
                    background_color: None,
                },
                TableRow {
                    row_id: "r_a".to_owned(),
                    order: "a2".to_owned(),
                    background_color: None,
                },
            ],
            columns: vec![
                TableColumn {
                    column_id: "c_9".to_owned(),
                    order: "a0".to_owned(),
                    width: None,
                    background_color: None,
                },
                TableColumn {
                    column_id: "c_5".to_owned(),
                    order: "a1".to_owned(),
                    width: None,
                    background_color: None,
                },
                TableColumn {
                    column_id: "c_1".to_owned(),
                    order: "a2".to_owned(),
                    width: None,
                    background_color: None,
                },
            ],
            cells,
        };
        let table_block = block_node(
            "tbl-1",
            "affine:table",
            BlockContent::Table(table),
            Vec::new(),
        );
        let snapshot = page_snapshot(vec![note_with_children("note-1", vec![table_block])]);

        let mut find = EdgelessFind::default();
        find.sync(&snapshot, 1, "target", false, false);
        let substr_cells: Vec<_> = find
            .hits()
            .iter()
            .map(|h| h.cell.clone().unwrap())
            .collect();
        assert_eq!(
            substr_cells,
            vec![
                ("r_z".to_owned(), "c_9".to_owned()),
                ("r_z".to_owned(), "c_1".to_owned()),
                ("r_a".to_owned(), "c_9".to_owned()),
                ("r_a".to_owned(), "c_1".to_owned()),
            ]
        );

        find.sync(&snapshot, 2, "target", false, true);
        let whole_cells: Vec<_> = find
            .hits()
            .iter()
            .map(|h| h.cell.clone().unwrap())
            .collect();
        assert_eq!(
            whole_cells,
            vec![
                ("r_z".to_owned(), "c_9".to_owned()),
                ("r_z".to_owned(), "c_1".to_owned()),
                ("r_a".to_owned(), "c_1".to_owned()),
            ]
        );
    }

    #[test]
    fn edgeless_find_skips_collapsed_mindmap_descendants_and_handles_no_mindmap_surface() {
        use blocksuite_playground_doc::read::{
            ColorValue, MindmapLayoutType, MindmapNodeDetail, MindmapStyle, ShapeStyle, ShapeType,
            StrokeStyle, SurfaceElement, SurfaceMindmap, SurfaceShape, TextAlign, VerticalAlign,
        };

        let make_shape = |id: &str, text: &str, hidden: bool| SurfaceElement {
            id: id.to_owned(),
            index: "a0".to_owned(),
            hidden,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: std::collections::BTreeMap::new(),
            kind: SurfaceElementKind::Shape(SurfaceShape {
                shape_type: ShapeType::Rect,
                radius: 0.0,
                xywh: [0.0, 0.0, 100.0, 40.0],
                filled: false,
                fill_color: ColorValue::Single("#ffffff".to_owned()),
                stroke_color: ColorValue::Single("#000000".to_owned()),
                stroke_width: 1.0,
                stroke_style: StrokeStyle::Solid,
                shape_style: ShapeStyle::General,
                roughness: 1.0,
                text: plain_rich_text(text),
                text_display: true,
                color: ColorValue::Single("#000000".to_owned()),
                font_family: String::new(),
                font_size: 14.0,
                font_weight: String::new(),
                font_style: String::new(),
                text_align: TextAlign::Left,
                text_vertical_align: VerticalAlign::Center,
                padding: [0.0, 0.0],
            }),
        };

        // Surface without any Mindmap element.
        let no_mindmap_surface = block_node(
            "surface-plain",
            "affine:surface",
            BlockContent::Surface {
                element_count: 2,
                elements: vec![
                    make_shape("visible-shape", "find me", false),
                    make_shape("hidden-shape", "find me", true),
                ],
            },
            Vec::new(),
        );
        let snapshot_plain = page_snapshot(vec![no_mindmap_surface]);
        let mut find = EdgelessFind::default();
        find.sync(&snapshot_plain, 1, "find", false, true);
        let plain_ids: Vec<_> = find.hits().iter().map(|h| h.element.as_str()).collect();
        assert_eq!(plain_ids, vec!["visible-shape"]);

        // Surface with a Mindmap whose collapsed branch hides its descendant.
        let mut nodes = std::collections::BTreeMap::new();
        nodes.insert(
            "mm-root".to_owned(),
            MindmapNodeDetail {
                index: "a0".to_owned(),
                parent: None,
                collapsed: false,
            },
        );
        nodes.insert(
            "mm-collapsed".to_owned(),
            MindmapNodeDetail {
                index: "a1".to_owned(),
                parent: Some("mm-root".to_owned()),
                collapsed: true,
            },
        );
        nodes.insert(
            "mm-hidden-child".to_owned(),
            MindmapNodeDetail {
                index: "a2".to_owned(),
                parent: Some("mm-collapsed".to_owned()),
                collapsed: false,
            },
        );
        nodes.insert(
            "mm-open".to_owned(),
            MindmapNodeDetail {
                index: "a3".to_owned(),
                parent: Some("mm-root".to_owned()),
                collapsed: false,
            },
        );
        let mindmap_elem = SurfaceElement {
            id: "mm-1".to_owned(),
            index: "a0".to_owned(),
            hidden: false,
            locked_by_self: false,
            seed: 1,
            rotate: 0.0,
            props: std::collections::BTreeMap::new(),
            kind: SurfaceElementKind::Mindmap(SurfaceMindmap {
                layout_type: MindmapLayoutType::Right,
                style: MindmapStyle::One,
                nodes,
            }),
        };
        let mindmap_surface = block_node(
            "surface-mm",
            "affine:surface",
            BlockContent::Surface {
                element_count: 5,
                elements: vec![
                    mindmap_elem,
                    make_shape("mm-root", "find root", false),
                    make_shape("mm-collapsed", "find branch", false),
                    make_shape("mm-hidden-child", "find hidden", false),
                    make_shape("mm-open", "find open", false),
                ],
            },
            Vec::new(),
        );
        let snapshot_mm = page_snapshot(vec![mindmap_surface]);
        find.sync(&snapshot_mm, 2, "find", false, true);
        let mm_ids: Vec<_> = find.hits().iter().map(|h| h.element.as_str()).collect();
        assert_eq!(mm_ids, vec!["mm-root", "mm-collapsed", "mm-open"]);
    }
}
