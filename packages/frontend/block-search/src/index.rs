//! The in-memory block index of one workspace.
//!
//! A page is one marker record with the stamp of the indexed content, and one record for each
//! searchable block. All records of a page carry its ID in an indexed field, so one query
//! replaces or removes the page.

use std::collections::BTreeMap;

use memory_indexer::{
    Document, FieldId, FieldOptions, MemoryIndex, PositionEncoding, Query, Schema, SearchMode,
    SearchOptions, TextOptions, Value,
};

use crate::{BLOCK_SEARCH_LIMIT, BlockSearchHit, snippet_from_highlights};

/// The revision of `searchable_blocks`. It is part of the text field name, so an index file
/// that an earlier revision wrote does not match the schema and does not load.
pub const EXTRACT_REVISION: u32 = 5;

/// The unused terms that an index keeps before a checkpoint removes them.
const DEAD_TERMS_BEFORE_OPTIMIZE: usize = 4_096;

/// How the index recalls text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockIndexOptions {
    pub pinyin: bool,
    pub prefix: bool,
    pub fuzzy: bool,
}

impl Default for BlockIndexOptions {
    fn default() -> Self {
        Self {
            pinyin: true,
            prefix: true,
            fuzzy: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Fields {
    doc_id: FieldId,
    block_id: FieldId,
    text: FieldId,
    clock: FieldId,
}

fn schema(options: BlockIndexOptions, revision: u32) -> Result<(Schema, Fields), String> {
    // Byte offsets cut a Rust string without a conversion.
    let mut builder = Schema::builder().position_encoding(PositionEncoding::Bytes);
    let mut text = TextOptions::multilingual().with_positions();
    text.pinyin = options.pinyin;
    text.prefix = options.prefix;
    text.fuzzy = options.fuzzy;
    let fields = Fields {
        doc_id: builder.keyword("doc_id", FieldOptions::indexed_stored()),
        block_id: builder.keyword("block_id", FieldOptions::new().stored()),
        text: builder.text(
            format!("text@{revision}"),
            text,
            FieldOptions::indexed_stored(),
        ),
        clock: builder.i64("clock", FieldOptions::indexed_stored()),
    };
    let schema = builder.build().map_err(|error| error.to_string())?;
    Ok((schema, fields))
}

pub struct BlockIndex {
    index: MemoryIndex,
    fields: Fields,
    /// The stamp of each indexed page, as its marker record holds it.
    stamps: BTreeMap<String, i64>,
}

impl BlockIndex {
    pub fn new(options: BlockIndexOptions) -> Result<Self, String> {
        Self::with_revision(options, EXTRACT_REVISION)
    }

    fn with_revision(options: BlockIndexOptions, revision: u32) -> Result<Self, String> {
        let (schema, fields) = schema(options, revision)?;
        Ok(Self {
            index: MemoryIndex::new(schema),
            fields,
            stamps: BTreeMap::new(),
        })
    }

    /// Load the index that [`Self::checkpoint`] wrote. Bytes that are damaged, or that another
    /// analyzer, extract revision, or set of options wrote, give an error.
    pub fn from_checkpoint(options: BlockIndexOptions, bytes: &[u8]) -> Result<Self, String> {
        let (schema, fields) = schema(options, EXTRACT_REVISION)?;
        let index =
            MemoryIndex::from_checkpoint(schema, bytes).map_err(|error| error.to_string())?;
        let mut all = SearchOptions::new(index.len());
        all.stored_fields = vec![fields.clock];
        let stamps = index
            .search(&Query::Exists(fields.clock), all)
            .map_err(|error| error.to_string())?
            .hits
            .into_iter()
            .filter_map(|hit| match hit.fields.first()?.1.first()? {
                Value::I64(stamp) => Some((hit.id, *stamp)),
                _ => None,
            })
            .collect();
        Ok(Self {
            index,
            fields,
            stamps,
        })
    }

    /// The bytes of the index and their change sequence. It first removes unused terms when
    /// the index keeps many of them.
    pub fn checkpoint(&mut self) -> Result<(u64, Vec<u8>), String> {
        if self.index.dead_term_count() >= DEAD_TERMS_BEFORE_OPTIMIZE {
            self.index.optimize();
        }
        let checkpoint = self.index.checkpoint().map_err(|error| error.to_string())?;
        Ok((checkpoint.sequence, checkpoint.bytes))
    }

    /// Record that the checkpoint of `sequence` is on disk.
    pub fn mark_persisted(&mut self, sequence: u64) {
        // The sequence comes from `checkpoint`, so it is never in the future.
        let _ = self.index.mark_checkpoint_persisted(sequence);
    }

    pub fn has_unpersisted_changes(&self) -> bool {
        self.index.has_unpersisted_changes()
    }

    /// The stamp of each indexed page.
    pub fn stamps(&self) -> &BTreeMap<String, i64> {
        &self.stamps
    }

    /// The number of indexed blocks.
    pub fn block_count(&self) -> usize {
        self.index.len().saturating_sub(self.stamps.len())
    }

    pub fn memory_usage_bytes(&self) -> usize {
        self.index.memory_usage_bytes()
    }

    /// Replace the records of page `doc_id` with its marker of `stamp` and `blocks`
    /// (`(block ID, text)`), as one index change.
    pub fn replace_doc(
        &mut self,
        doc_id: &str,
        stamp: i64,
        blocks: impl IntoIterator<Item = (String, String)>,
    ) -> Result<(), String> {
        let fields = self.fields;
        let mut marker = Document::new(doc_id);
        marker.add(fields.doc_id, doc_id);
        marker.add(fields.clock, stamp);
        let documents = std::iter::once(marker)
            .chain(blocks.into_iter().map(|(block_id, text)| {
                let mut block = Document::new(format!("{doc_id}\0{block_id}"));
                block.add(fields.doc_id, doc_id);
                block.add(fields.block_id, block_id);
                block.add(fields.text, text);
                block
            }))
            .collect();
        self.index
            .replace_by_query(&Query::term(fields.doc_id, doc_id), documents)
            .map_err(|error| error.to_string())?;
        self.stamps.insert(doc_id.to_owned(), stamp);
        Ok(())
    }

    /// Remove the marker and the blocks of page `doc_id`, as one index change.
    pub fn remove_doc(&mut self, doc_id: &str) -> Result<(), String> {
        self.index
            .delete_by_query(&Query::term(self.fields.doc_id, doc_id))
            .map_err(|error| error.to_string())?;
        self.stamps.remove(doc_id);
        Ok(())
    }

    /// The best [`BLOCK_SEARCH_LIMIT`] blocks for `query`, each with a snippet of at most
    /// `snippet_chars` characters from the stored text.
    pub fn search(&self, query: &str, snippet_chars: usize) -> Result<Vec<BlockSearchHit>, String> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let fields = self.fields;
        let mut options = SearchOptions::new(BLOCK_SEARCH_LIMIT as usize);
        options.stored_fields = vec![fields.doc_id, fields.block_id, fields.text];
        options.highlight_fields = vec![fields.text];
        let result = self
            .index
            .search(
                &Query::text(fields.text, query, SearchMode::Hybrid),
                options,
            )
            .map_err(|error| error.to_string())?;
        Ok(result
            .hits
            .into_iter()
            .filter_map(|hit| {
                let stored = |field: FieldId| {
                    hit.fields
                        .iter()
                        .find_map(|(id, values)| match values.first() {
                            Some(Value::String(value)) if *id == field => Some(value.as_str()),
                            _ => None,
                        })
                };
                let text = stored(fields.text)?;
                let spans = hit
                    .highlights
                    .iter()
                    .find(|highlight| highlight.field == fields.text)
                    .map_or(&[][..], |highlight| &highlight.spans);
                Some(BlockSearchHit {
                    doc_id: stored(fields.doc_id)?.to_owned(),
                    block_id: stored(fields.block_id)?.to_owned(),
                    snippet: snippet_from_highlights(text, spans, snippet_chars),
                })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocks(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(id, text)| ((*id).to_owned(), (*text).to_owned()))
            .collect()
    }

    fn found(index: &BlockIndex, query: &str) -> Vec<(String, String)> {
        let mut hits: Vec<_> = index
            .search(query, 80)
            .unwrap()
            .into_iter()
            .map(|hit| (hit.doc_id, hit.block_id))
            .collect();
        hits.sort();
        hits
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        blocks(items)
    }

    #[test]
    fn pages_replace_and_remove_as_a_whole_and_survive_a_checkpoint() {
        let mut index = BlockIndex::new(BlockIndexOptions::default()).unwrap();
        index
            .replace_doc(
                "a",
                1,
                blocks(&[("b1", "violet quasar"), ("b2", "telescope")]),
            )
            .unwrap();
        index
            .replace_doc("b", 7, blocks(&[("b1", "quasar survey")]))
            .unwrap();
        // An empty page keeps a marker, so a restart does not read it again.
        index.replace_doc("empty", 3, Vec::new()).unwrap();
        assert_eq!(index.block_count(), 3);
        assert_eq!(found(&index, "quasar"), pairs(&[("a", "b1"), ("b", "b1")]));

        // A replacement drops the blocks that the page no longer has.
        index
            .replace_doc("a", 2, blocks(&[("b2", "telescope mount")]))
            .unwrap();
        assert_eq!(found(&index, "quasar"), pairs(&[("b", "b1")]));
        assert_eq!(found(&index, "mount"), pairs(&[("a", "b2")]));

        let (sequence, bytes) = index.checkpoint().unwrap();
        assert!(index.has_unpersisted_changes());
        index.mark_persisted(sequence);
        assert!(!index.has_unpersisted_changes());

        let mut restored =
            BlockIndex::from_checkpoint(BlockIndexOptions::default(), &bytes).unwrap();
        assert!(!restored.has_unpersisted_changes());
        let stamps: Vec<_> = restored
            .stamps()
            .iter()
            .map(|(id, stamp)| (id.as_str(), *stamp))
            .collect();
        assert_eq!(stamps, [("a", 2), ("b", 7), ("empty", 3)]);
        assert_eq!(restored.block_count(), 2);
        assert_eq!(found(&restored, "quasar"), pairs(&[("b", "b1")]));

        restored.remove_doc("b").unwrap();
        assert!(found(&restored, "quasar").is_empty());
        assert!(!restored.stamps().contains_key("b"));
        assert!(restored.has_unpersisted_changes());
    }

    #[test]
    fn a_checkpoint_of_other_options_revision_or_damaged_bytes_does_not_load() {
        let options = BlockIndexOptions::default();
        let mut index = BlockIndex::new(options).unwrap();
        index
            .replace_doc("a", 1, blocks(&[("b", "quasar")]))
            .unwrap();
        let (_, good) = index.checkpoint().unwrap();
        assert!(BlockIndex::from_checkpoint(options, &good).is_ok());

        // Revision 2 skipped database, bookmark, embed, attachment, equation, and caption text,
        // revision 3 skipped the child blocks of `affine:transcription`, and revision 4 indexed
        // every `affine:transcription` child instead of only the last one. The index rejects their
        // files, so it reads each page again.
        assert_eq!(EXTRACT_REVISION, 5);
        let revision_checkpoint = |revision: u32| {
            let mut index = BlockIndex::with_revision(options, revision).unwrap();
            index
                .replace_doc("a", 1, blocks(&[("b", "quasar")]))
                .unwrap();
            index.checkpoint().unwrap().1
        };

        let mut flipped = good.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xff;
        let cases: Vec<(&str, BlockIndexOptions, Vec<u8>)> = vec![
            ("extract revision 2", options, revision_checkpoint(2)),
            ("extract revision 3", options, revision_checkpoint(3)),
            ("extract revision 4", options, revision_checkpoint(4)),
            (
                "next extract revision",
                options,
                revision_checkpoint(EXTRACT_REVISION + 1),
            ),
            (
                "other recall options",
                BlockIndexOptions {
                    pinyin: false,
                    ..options
                },
                good.clone(),
            ),
            ("truncated", options, good[..good.len() / 2].to_vec()),
            ("damaged payload", options, flipped),
            ("empty", options, Vec::new()),
            ("not a checkpoint", options, b"not an index".to_vec()),
        ];
        for (name, options, bytes) in cases {
            assert!(
                BlockIndex::from_checkpoint(options, &bytes).is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn search_recalls_by_the_enabled_options_and_highlights_stored_text() {
        let text = "我们在北京看星星 and observe the violet quasar";
        let cases = [
            (
                BlockIndexOptions::default(),
                "beijing",
                cfg!(feature = "pinyin"),
            ),
            (BlockIndexOptions::default(), "quas", true),
            (BlockIndexOptions::default(), "quasr", true),
            (BlockIndexOptions::default(), "北京", true),
            (
                BlockIndexOptions {
                    pinyin: false,
                    ..BlockIndexOptions::default()
                },
                "beijing",
                false,
            ),
            (
                BlockIndexOptions {
                    pinyin: false,
                    prefix: false,
                    fuzzy: false,
                },
                "quasar",
                true,
            ),
        ];
        for (options, query, hit) in cases {
            let mut index = BlockIndex::new(options).unwrap();
            index.replace_doc("a", 1, blocks(&[("b", text)])).unwrap();
            let hits = index.search(query, 80).unwrap();
            assert_eq!(hits.len(), usize::from(hit), "{options:?} {query}");
            for found in hits {
                let whole: String = found
                    .snippet
                    .iter()
                    .map(|part| part.text.as_str())
                    .collect();
                assert_eq!(whole, text);
                assert!(found.snippet.iter().any(|part| part.matched), "{query}");
            }
        }
        let mut index = BlockIndex::new(BlockIndexOptions::default()).unwrap();
        index.replace_doc("a", 1, blocks(&[("b", text)])).unwrap();
        assert!(index.search("  ", 80).unwrap().is_empty());
    }

    #[cfg(feature = "pinyin")]
    #[test]
    fn pinyin_feature_recalls_chinese_text_from_pinyin_queries() {
        let cases = [("中文搜索", "zhongwen"), ("你好世界", "nihao")];
        for (text, query) in cases {
            let mut enabled = BlockIndex::new(BlockIndexOptions::default()).unwrap();
            enabled.replace_doc("a", 1, blocks(&[("b", text)])).unwrap();
            assert_eq!(found(&enabled, query), pairs(&[("a", "b")]), "{query}");

            let mut disabled = BlockIndex::new(BlockIndexOptions {
                pinyin: false,
                ..BlockIndexOptions::default()
            })
            .unwrap();
            disabled
                .replace_doc("a", 1, blocks(&[("b", text)]))
                .unwrap();
            assert!(found(&disabled, query).is_empty(), "{query}");
        }
    }

    #[test]
    fn search_returns_at_most_the_block_limit() {
        let mut index = BlockIndex::new(BlockIndexOptions::default()).unwrap();
        let many: Vec<_> = (0..BLOCK_SEARCH_LIMIT + 20)
            .map(|at| (format!("b{at}"), "shared quasar".to_owned()))
            .collect();
        index.replace_doc("a", 1, many).unwrap();
        assert_eq!(
            index.search("quasar", 80).unwrap().len(),
            BLOCK_SEARCH_LIMIT as usize
        );
    }
}
