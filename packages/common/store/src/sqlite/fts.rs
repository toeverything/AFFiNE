//! Local full-text search for persisted document blocks.

use chrono::NaiveDateTime;
use sqlx::Row;

use crate::error::StoreResult;

use super::{DocClock, SqliteDocStorage, migrations::prepare_block_search};

pub const BLOCK_SEARCH_LIMIT: u32 = 50;
const CJK_SEPARATOR: char = '\u{1f}';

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

impl SqliteDocStorage {
    pub async fn prepare_block_search(&self) -> StoreResult<()> {
        prepare_block_search(&self.pool).await
    }

    /// Read the latest content clock and the last indexed clock for each persisted document.
    pub async fn pending_block_search_docs(&self) -> StoreResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            "WITH content AS (\
                SELECT doc_id, timestamp AS clock FROM clocks \
                UNION ALL SELECT doc_id, updated_at FROM snapshots\
             ) \
             SELECT content.doc_id FROM content \
             LEFT JOIN affine_search_clock USING (doc_id) \
             GROUP BY content.doc_id \
             HAVING indexed_clock IS NULL OR indexed_clock <> MAX(clock) \
             UNION ALL \
             SELECT doc_id FROM affine_search_clock AS indexed \
             WHERE NOT EXISTS (SELECT 1 FROM content WHERE doc_id = indexed.doc_id)",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn indexed_block_search_docs(&self) -> StoreResult<Vec<String>> {
        Ok(sqlx::query_scalar("SELECT doc_id FROM affine_search_clock")
            .fetch_all(&self.pool)
            .await?)
    }

    /// Replace the rows only if the content still has the clock the caller read.
    pub async fn replace_block_search_doc(
        &self,
        doc: &DocClock,
        blocks: &[(String, String)],
    ) -> StoreResult<bool> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let current: Option<NaiveDateTime> = sqlx::query_scalar(
            "SELECT MAX(clock) FROM (\
                SELECT timestamp AS clock FROM clocks WHERE doc_id = ?1 \
                UNION ALL SELECT updated_at FROM snapshots WHERE doc_id = ?1\
             )",
        )
        .bind(&doc.doc_id)
        .fetch_one(&mut *tx)
        .await?;
        if current != Some(doc.timestamp) {
            return Ok(false);
        }

        sqlx::query("DELETE FROM affine_search_blocks WHERE doc_id = ?")
            .bind(&doc.doc_id)
            .execute(&mut *tx)
            .await?;
        for (block_id, text) in blocks {
            sqlx::query(
                "INSERT INTO affine_search_blocks (doc_id, block_id, tokenized_text) VALUES (?, ?, ?)",
            )
            .bind(&doc.doc_id)
            .bind(block_id)
            .bind(tokenized_text(text))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO affine_search_clock (doc_id, indexed_clock) VALUES (?, ?) \
             ON CONFLICT(doc_id) DO UPDATE SET indexed_clock = excluded.indexed_clock",
        )
        .bind(&doc.doc_id)
        .bind(doc.timestamp)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn remove_block_search_doc(&self, doc_id: &str) -> StoreResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM affine_search_blocks WHERE doc_id = ?")
            .bind(doc_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM affine_search_clock WHERE doc_id = ?")
            .bind(doc_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn search_blocks(&self, query: &str, limit: u32) -> StoreResult<Vec<BlockSearchHit>> {
        let query = fts_query(query);
        if query.is_empty() || limit == 0 || self.is_read_only() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT blocks.doc_id, blocks.block_id, \
                 snippet(affine_search_fts, 0, char(1), char(2), '…', 18) AS excerpt \
             FROM affine_search_fts \
             JOIN affine_search_blocks AS blocks ON blocks.rowid = affine_search_fts.rowid \
             JOIN affine_search_clock AS indexed ON indexed.doc_id = blocks.doc_id \
             LEFT JOIN clocks ON clocks.doc_id = blocks.doc_id \
             LEFT JOIN snapshots ON snapshots.doc_id = blocks.doc_id \
             WHERE affine_search_fts MATCH ? \
                 AND indexed_clock = MAX(COALESCE(clocks.timestamp, snapshots.updated_at), \
                                         COALESCE(snapshots.updated_at, clocks.timestamp)) \
             ORDER BY rank, blocks.rowid LIMIT ?",
        )
        .bind(query)
        .bind(limit.min(BLOCK_SEARCH_LIMIT))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let mut snippet: String = row.try_get("excerpt")?;
                snippet.retain(|c| c != CJK_SEPARATOR);
                Ok(BlockSearchHit {
                    doc_id: row.try_get("doc_id")?,
                    block_id: row.try_get("block_id")?,
                    snippet: snippet
                        .split_inclusive(['\u{1}', '\u{2}'])
                        .scan(false, |matched, chunk| {
                            let part = SnippetPart {
                                text: chunk.trim_end_matches(['\u{1}', '\u{2}']).to_owned(),
                                matched: *matched,
                            };
                            *matched = chunk.ends_with('\u{1}');
                            Some(part)
                        })
                        .filter(|part| !part.text.is_empty())
                        .collect(),
                })
            })
            .collect()
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{1100}'..='\u{11ff}' | '\u{3005}' | '\u{3040}'..='\u{30ff}' |
        '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' |
        '\u{ac00}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9d}' |
        '\u{20000}'..='\u{2fa1f}' | '\u{30000}'..='\u{323af}'
    )
}

// Give unicode61 one token per CJK character. Keep its word tokens for other scripts.
fn tokenized_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut previous_cjk = false;
    for c in text.chars() {
        let cjk = is_cjk(c);
        if (previous_cjk || cjk) && !output.is_empty() {
            output.push(CJK_SEPARATOR);
        }
        output.push(match c {
            '\0' | '\u{1}' | '\u{2}' | CJK_SEPARATOR => ' ',
            _ => c,
        });
        previous_cjk = cjk;
    }
    output
}

fn fts_query(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric() && !is_cjk(c))
        .filter(|term| !term.is_empty())
        .take(32)
        .map(|term| {
            let term: String = term.chars().take(128).collect();
            format!("\"{}\"", tokenized_text(&term))
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cjk_search_highlights_continuous_phrases_after_upgrading_the_legacy_index() {
        let store = SqliteDocStorage::new(":memory:");
        store.connect().await.unwrap();
        store.push_update("doc", [0, 0], 100).await.unwrap();
        let clock = store.get_doc_clock("doc").await.unwrap().unwrap();
        sqlx::raw_sql(
            "CREATE TABLE affine_search_clock (doc_id TEXT PRIMARY KEY, indexed_clock TIMESTAMP);
             CREATE TABLE affine_search_blocks (rowid INTEGER PRIMARY KEY, doc_id TEXT, block_id TEXT, text TEXT);
             CREATE VIRTUAL TABLE affine_search_fts USING fts5(text);
             INSERT INTO affine_search_clock SELECT doc_id, timestamp FROM clocks;
             INSERT INTO affine_search_blocks VALUES (1, 'doc', 'old', '本周讨论移动端同步方案');
             INSERT INTO affine_search_fts VALUES ('本周讨论移动端同步方案');",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        store.prepare_block_search().await.unwrap();
        assert!(store.indexed_block_search_docs().await.unwrap().is_empty());
        assert_eq!(store.pending_block_search_docs().await.unwrap(), ["doc"]);
        let blocks = [
            ("zh".to_owned(), "本周讨论移动端同步方案".to_owned()),
            ("ja".to_owned(), "今日はデータ同期を確認する".to_owned()),
            ("ko".to_owned(), "오늘동기화를검토한다".to_owned()),
        ];
        assert!(
            store
                .replace_block_search_doc(&clock, &blocks)
                .await
                .unwrap()
        );
        for (doc_block, query, matched) in [
            ("zh", "移动端同步", "移动端同步"),
            ("zh", "同步", "同步"),
            ("zh", "\"同步\"*", "同步"),
            ("ja", "データ同期", "データ同期"),
            ("ko", "동기화", "동기화"),
        ] {
            let hits = store.search_blocks(query, 50).await.unwrap();
            let [hit] = hits.as_slice() else {
                panic!("Expected one block for {query}.");
            };
            assert_eq!(hit.block_id, doc_block);
            let highlighted: String = hit
                .snippet
                .iter()
                .filter(|part| part.matched)
                .map(|part| part.text.as_str())
                .collect();
            assert_eq!(highlighted, matched);
            let snippet: String = hit.snippet.iter().map(|part| part.text.as_str()).collect();
            assert_eq!(
                snippet,
                blocks.iter().find(|(id, _)| id == doc_block).unwrap().1
            );
        }
        assert_eq!(
            store.pending_block_search_docs().await.unwrap(),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn block_search_bounds_matches_rebuilds_and_rejects_stale_clocks() {
        let store = SqliteDocStorage::new(":memory:");
        store.connect().await.unwrap();
        store.prepare_block_search().await.unwrap();
        store.push_update("doc", [0, 0], 100).await.unwrap();
        let clock = store.get_doc_clock("doc").await.unwrap().unwrap();
        let blocks: Vec<_> = (0..55)
            .map(|id| (id.to_string(), "A quasar and a café".into()))
            .collect();
        assert!(
            store
                .replace_block_search_doc(&clock, &blocks)
                .await
                .unwrap()
        );

        for (query, count) in [
            ("\"quasar\"*", 50),
            ("quasar cafe", 50),
            ("quasar OR cafe", 0),
            ("^*:\"-()", 0),
            ("quasar\0café", 50),
        ] {
            assert_eq!(store.search_blocks(query, 900).await.unwrap().len(), count);
        }

        sqlx::query("DROP TABLE affine_search_fts")
            .execute(&store.pool)
            .await
            .unwrap();
        store.prepare_block_search().await.unwrap();
        let hits = store.search_blocks("quasar", 3).await.unwrap();
        assert_eq!(hits.len(), 3);
        assert_eq!(
            hits[0]
                .snippet
                .iter()
                .find(|part| part.matched)
                .unwrap()
                .text,
            "quasar"
        );

        store.push_update("doc", [0, 0], 101).await.unwrap();
        assert!(
            !store
                .replace_block_search_doc(&clock, &blocks)
                .await
                .unwrap()
        );
        assert!(store.search_blocks("quasar", 3).await.unwrap().is_empty());
        assert_eq!(store.pending_block_search_docs().await.unwrap(), ["doc"]);

        store.delete_doc("doc").await.unwrap();
        assert_eq!(store.pending_block_search_docs().await.unwrap(), ["doc"]);
        store.remove_block_search_doc("doc").await.unwrap();
        assert!(store.indexed_block_search_docs().await.unwrap().is_empty());
    }
}
