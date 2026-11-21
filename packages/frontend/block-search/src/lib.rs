//! Block search data types, the text extraction of a page, and the in-memory block index.

#![forbid(unsafe_code)]

#[cfg(feature = "extract")]
mod extract;
#[cfg(feature = "index")]
pub mod index;
#[cfg(feature = "index")]
mod snippet;

#[cfg(feature = "extract")]
pub use extract::searchable_blocks;
#[cfg(feature = "index")]
pub use index::{BlockIndex, BlockIndexOptions, EXTRACT_REVISION};
#[cfg(feature = "index")]
pub use snippet::snippet_from_highlights;

/// The most block hits that one search returns.
pub const BLOCK_SEARCH_LIMIT: u32 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSearchHit {
    pub doc_id: String,
    pub block_id: String,
    pub snippet: Vec<SnippetPart>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetPart {
    pub text: String,
    pub matched: bool,
}
