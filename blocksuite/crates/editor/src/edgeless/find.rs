use std::{collections::BTreeSet, ops::Range};

use blocksuite_playground_doc::{
    read::{BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, SurfaceElementKind},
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
                    self.scan_text(search, &element.id, None, None, source);
                }
            }
        }
    }

    fn scan_children(&mut self, container: &BlockNode, search: &mut TextSearch) {
        for block in container.children.iter().flat_map(BlockNode::walk) {
            let text = match &block.content {
                BlockContent::Paragraph { text, .. }
                | BlockContent::List { text, .. }
                | BlockContent::Callout { text, .. } => &text.plain,
                BlockContent::Code { text, .. } => text,
                BlockContent::Table(table) => {
                    for row in &table.rows {
                        for column in &table.columns {
                            let key = (row.row_id.clone(), column.column_id.clone());
                            if let Some(cell) = table.cells.get(&key) {
                                self.scan_text(
                                    search,
                                    &container.id,
                                    Some(&block.id),
                                    Some(&key),
                                    &cell.text.plain,
                                );
                            }
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            self.scan_text(search, &container.id, Some(&block.id), None, text);
        }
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
