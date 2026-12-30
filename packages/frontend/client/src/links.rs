//! In-memory incremental forward/reverse document link graph (`LinkGraph`).
//!
//! Consumes pure read-only [`extract_outbound_doc_refs`] edges, removes edges immediately
//! when a source document is trashed or deleted, reports honest [`BacklinkCompleteness`],
//! and merges read-only cloud `aggregate` hits so up-to-date local snapshots always
//! override stale cloud responses. Never touches `<spaceId>.db` `idx_snapshots`/`indexer_sync`.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use blocksuite_playground_doc::refs::{
    DocRefEdge, DocSnapshot, OutboundRefKind, extract_outbound_doc_refs,
};
use serde::{Deserialize, Serialize};

/// Completeness honesty indicator for backlink queries.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BacklinkCompleteness {
    /// Every live root document has been indexed locally at `indexed_clock == current_clock`.
    Ready,
    /// At least one live document is unindexed or behind `current_clock`.
    Partial,
}

/// One resolved incoming backlink pointing to a target document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacklinkItem {
    pub source_doc_id: String,
    pub source_block_id: String,
    pub kind: OutboundRefKind,
    pub from_cloud_supplement: bool,
}

/// Optional read-only cloud `aggregate` backlink hit merged as a union supplement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudBacklinkHit {
    pub source_doc_id: String,
    pub source_block_id: String,
    pub kind: OutboundRefKind,
    pub source_version: u64,
}

/// Result of querying incoming backlinks for a target document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BacklinksResult {
    pub items: Vec<BacklinkItem>,
    pub completeness: BacklinkCompleteness,
}

/// Incremental in-memory forward and reverse reference graph.
#[derive(Clone, Debug, Default)]
pub struct LinkGraph {
    forward: BTreeMap<String, Vec<DocRefEdge>>,
    reverse: BTreeMap<String, Vec<DocRefEdge>>,
    indexed_clocks: BTreeMap<String, u64>,
}

impl LinkGraph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Incrementally index `snapshot` at `doc_clock` with zero writeback.
    pub fn index_doc(&mut self, snapshot: &DocSnapshot, doc_clock: u64) {
        let edges = extract_outbound_doc_refs(snapshot);
        self.replace_edges(&snapshot.doc_id, edges, doc_clock);
    }

    /// Replace outbound edges for `source_doc_id` at `doc_clock`.
    ///
    /// Ignores stale out-of-order snapshots (`doc_clock < indexed_clock`) so deleted edges
    /// are never resurrected and revision clocks never move backward.
    pub fn replace_edges(&mut self, source_doc_id: &str, edges: Vec<DocRefEdge>, doc_clock: u64) {
        if self
            .indexed_clocks
            .get(source_doc_id)
            .is_some_and(|&prev| doc_clock < prev)
        {
            return;
        }
        if self
            .forward
            .get(source_doc_id)
            .is_some_and(|prev| prev == &edges)
        {
            if let Some(clock) = self.indexed_clocks.get_mut(source_doc_id) {
                *clock = doc_clock;
            } else {
                self.indexed_clocks
                    .insert(source_doc_id.to_string(), doc_clock);
            }
            return;
        }
        let old_edges = self
            .forward
            .get_mut(source_doc_id)
            .map(std::mem::take)
            .unwrap_or_default();
        if old_edges.is_empty() {
            for edge in &edges {
                self.reverse
                    .entry(edge.target_doc_id.clone())
                    .or_default()
                    .push(edge.clone());
            }
        } else if edges.is_empty() {
            self.remove_reverse_edges(source_doc_id, &old_edges);
        } else {
            let prefix = old_edges
                .iter()
                .zip(edges.iter())
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = old_edges[prefix..]
                .iter()
                .rev()
                .zip(edges[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let old_mid = &old_edges[prefix..old_edges.len() - suffix];
            let new_mid = &edges[prefix..edges.len() - suffix];
            let mut seen_targets = HashSet::with_capacity(old_mid.len() + new_mid.len());
            for edge in old_mid.iter().chain(new_mid.iter()) {
                let target = edge.target_doc_id.as_str();
                if !seen_targets.insert(target) {
                    continue;
                }
                if old_mid
                    .iter()
                    .filter(|e| e.target_doc_id == target)
                    .eq(new_mid.iter().filter(|e| e.target_doc_id == target))
                {
                    continue;
                }
                if let Some(rev) = self.reverse.get_mut(target) {
                    rev.retain(|e| e.source_doc_id != source_doc_id);
                    for new_edge in edges.iter().filter(|e| e.target_doc_id == target) {
                        rev.push(new_edge.clone());
                    }
                    if rev.is_empty() {
                        self.reverse.remove(target);
                    }
                } else {
                    let new_for_target: Vec<DocRefEdge> = edges
                        .iter()
                        .filter(|e| e.target_doc_id == target)
                        .cloned()
                        .collect();
                    if !new_for_target.is_empty() {
                        self.reverse.insert(target.to_string(), new_for_target);
                    }
                }
            }
        }
        if let Some(slot) = self.forward.get_mut(source_doc_id) {
            *slot = edges;
        } else {
            self.forward.insert(source_doc_id.to_string(), edges);
        }
        if let Some(clock) = self.indexed_clocks.get_mut(source_doc_id) {
            *clock = doc_clock;
        } else {
            self.indexed_clocks
                .insert(source_doc_id.to_string(), doc_clock);
        }
    }

    /// Immediately detach all outbound edges when a document moves to Trash.
    pub fn mark_trashed(&mut self, doc_id: &str) {
        self.remove_doc(doc_id);
    }

    /// Immediately remove a deleted/revoked document from both forward and reverse indices.
    pub fn remove_doc(&mut self, doc_id: &str) {
        self.remove_outbound_only(doc_id);
        self.indexed_clocks.remove(doc_id);
    }

    pub fn outbound_edges(&self, source_doc_id: &str) -> &[DocRefEdge] {
        self.forward
            .get(source_doc_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn inbound_edges(&self, target_doc_id: &str) -> &[DocRefEdge] {
        self.reverse.get(target_doc_id).map_or(&[], Vec::as_slice)
    }

    /// Get the source IDs of links to `target`, in document ID order.
    /// A link can have a `#` or `?` suffix. Return `None` if `target` contains either delimiter.
    pub fn inbound_source_ids_for_base_target<'a>(
        &'a self,
        target: &str,
    ) -> Option<BTreeSet<&'a str>> {
        if target.contains(['?', '#']) {
            return None;
        }
        let mut sources = BTreeSet::new();
        let mut add_sources = |edges: &'a [DocRefEdge]| {
            sources.extend(edges.iter().map(|edge| edge.source_doc_id.as_str()));
        };
        add_sources(self.inbound_edges(target));
        // Each upper bound uses the ASCII character after the delimiter.
        for (delimiter, next) in [('#', '$'), ('?', '@')] {
            let lower = format!("{target}{delimiter}");
            let upper = format!("{target}{next}");
            for (_, edges) in self.reverse.range(lower..upper) {
                add_sources(edges);
            }
        }
        Some(sources)
    }

    pub fn indexed_clock(&self, doc_id: &str) -> Option<u64> {
        self.indexed_clocks.get(doc_id).copied()
    }

    /// Query incoming backlinks to `target_doc_id` with honest completeness and authoritative
    /// local-over-stale-cloud merging.
    ///
    /// When `workspace_index_seeded` is `false`, returns [`BacklinkCompleteness::Partial`] even
    /// if `live_doc_clocks` is empty so an uninitialized workspace never claims `"No backlinks"`.
    pub fn backlinks(
        &self,
        target_doc_id: &str,
        live_doc_clocks: &BTreeMap<String, u64>,
        workspace_index_seeded: bool,
        cloud_aggregate: Option<&[CloudBacklinkHit]>,
    ) -> BacklinksResult {
        let is_ready = workspace_index_seeded
            && live_doc_clocks.iter().all(|(doc_id, current_clock)| {
                self.indexed_clocks
                    .get(doc_id)
                    .is_some_and(|indexed| indexed == current_clock)
            });

        let mut items: Vec<BacklinkItem> = Vec::new();
        let mut seen: BTreeSet<(&str, &str, OutboundRefKind)> = BTreeSet::new();

        if let Some(edges) = self.reverse.get(target_doc_id) {
            for edge in edges {
                if !live_doc_clocks.contains_key(&edge.source_doc_id) {
                    continue;
                }
                let key = (
                    edge.source_doc_id.as_str(),
                    edge.source_block_id.as_str(),
                    edge.kind,
                );
                if seen.insert(key) {
                    items.push(BacklinkItem {
                        source_doc_id: edge.source_doc_id.clone(),
                        source_block_id: edge.source_block_id.clone(),
                        kind: edge.kind,
                        from_cloud_supplement: false,
                    });
                }
            }
        }

        // Merge read-only cloud aggregate hits only for live sources whose local index is
        // missing or older than the cloud hit. An up-to-date local snapshot (even empty after
        // deleting the last `@`) authoritatively overrides stale cloud results.
        if let Some(cloud_hits) = cloud_aggregate {
            for hit in cloud_hits {
                let Some(&live_clock) = live_doc_clocks.get(&hit.source_doc_id) else {
                    continue;
                };
                if hit.source_doc_id == target_doc_id {
                    continue;
                }
                if let Some(&local_clock) = self.indexed_clocks.get(&hit.source_doc_id)
                    && (local_clock >= live_clock || local_clock >= hit.source_version)
                {
                    continue;
                }
                let key = (
                    hit.source_doc_id.as_str(),
                    hit.source_block_id.as_str(),
                    hit.kind,
                );
                if seen.insert(key) {
                    items.push(BacklinkItem {
                        source_doc_id: hit.source_doc_id.clone(),
                        source_block_id: hit.source_block_id.clone(),
                        kind: hit.kind,
                        from_cloud_supplement: true,
                    });
                }
            }
        }

        crate::sort_slice_by(&mut items, |a, b| {
            a.source_doc_id
                .cmp(&b.source_doc_id)
                .then_with(|| a.source_block_id.cmp(&b.source_block_id))
                .then_with(|| a.kind.cmp(&b.kind))
        });

        BacklinksResult {
            items,
            completeness: if is_ready {
                BacklinkCompleteness::Ready
            } else {
                BacklinkCompleteness::Partial
            },
        }
    }

    fn remove_outbound_only(&mut self, source_doc_id: &str) {
        if let Some(old_edges) = self.forward.remove(source_doc_id) {
            self.remove_reverse_edges(source_doc_id, &old_edges);
        }
    }

    fn remove_reverse_edges(&mut self, source_doc_id: &str, old_edges: &[DocRefEdge]) {
        if old_edges.is_empty() {
            return;
        }
        if let [only] = old_edges {
            self.retain_other_sources(only.target_doc_id.as_str(), source_doc_id);
            return;
        }
        let mut seen = HashSet::with_capacity(old_edges.len());
        for edge in old_edges {
            let target = edge.target_doc_id.as_str();
            if seen.insert(target) {
                self.retain_other_sources(target, source_doc_id);
            }
        }
    }

    fn retain_other_sources(&mut self, target: &str, source_doc_id: &str) {
        if let Some(rev) = self.reverse.get_mut(target) {
            rev.retain(|e| e.source_doc_id != source_doc_id);
            if rev.is_empty() {
                self.reverse.remove(target);
            }
        }
    }
}

/// Append a paragraph with a JS-compatible inline LinkedPage reference to the given note.
pub fn append_linked_doc(
    page: &mut blocksuite_playground_doc::session::PageDocSession,
    note: &str,
    child: &str,
    block: &str,
    now: u64,
) -> blocksuite_playground_doc::DocResult<Option<Vec<u8>>> {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    let delta: [_; 1] = serde_json::from_value(serde_json::json!([{
        "insert": " ",
        "format": { "reference": { "type": "LinkedPage", "pageId": child } },
    }]))?;
    Ok(page
        .untracked_edit(|page| {
            let spec = BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: String::new(),
            };
            page.add_block(block, spec, Some(note), None, now)?;
            page.apply_text_delta(block, "prop:text", &delta, now)?;
            Ok(())
        })?
        .map(|commit| commit.update))
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::{BlockContent, BlockNode, PageSnapshot, RichText};
    use y_octo::{AHashMap, Any, HashMapExt, TextDeltaOp, TextInsert};

    use super::*;

    fn snapshot_with_link(source_id: &str, target_id: Option<&str>) -> PageSnapshot {
        let delta = match target_id {
            Some(target) => {
                let mut r = AHashMap::new();
                r.insert("type".to_string(), Any::String("LinkedPage".into()));
                r.insert("pageId".to_string(), Any::String(target.into()));
                let mut attrs = BTreeMap::new();
                attrs.insert("reference".to_string(), Any::Object(Box::new(r)));
                vec![TextDeltaOp::Insert {
                    insert: TextInsert::Text(" ".into()),
                    format: Some(attrs),
                }]
            }
            None => Vec::new(),
        };
        PageSnapshot {
            doc_id: source_id.into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "b-p1".into(),
                flavour: "affine:paragraph".into(),
                version: Some(1),
                content: BlockContent::Paragraph {
                    kind: blocksuite_playground_doc::schema::ParagraphType::Text,
                    text: RichText {
                        plain: String::new(),
                        delta,
                    },
                    collapsed: false,
                    text_align: None,
                },
                props: BTreeMap::new(),
                children: Vec::new(),
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        }
    }

    #[test]
    fn inbound_source_ranges_match_the_forward_scan() {
        let links: &[(&str, &[&str])] = &[
            ("source-z", &["doc-é", "doc-é?mode=page"]),
            (
                "source-a",
                &["doc-é#block?mode=page", "doc-é?mode=page#block"],
            ),
            ("source-b", &["doc-é?", "doc-é#", "doc-é#🦀"]),
            ("source-c", &["doc-é-suffix", "doc-é%3Ffoo", "doc-é%23bar"]),
            ("source-d", &["doc-é$", "doc-é@", "doc-ê#block"]),
            ("source-e", &["#block", "?mode=page"]),
        ];
        let mut graph = LinkGraph::new();
        for &(source, targets) in links {
            let edges = targets
                .iter()
                .flat_map(|target| {
                    extract_outbound_doc_refs(&snapshot_with_link(source, Some(target)))
                })
                .collect();
            graph.replace_edges(source, edges, 1);
        }
        for target in [
            "doc-é",
            "doc-é-suffix",
            "doc-é%3Ffoo",
            "doc-é%23bar",
            "doc-é$",
            "doc-é@",
            "doc-ê",
            "missing",
            "",
        ] {
            let expected = links
                .iter()
                .map(|&(source, _)| source)
                .filter(|source| {
                    graph
                        .outbound_edges(source)
                        .iter()
                        .any(|edge| edge.target_doc_id.split(['?', '#']).next() == Some(target))
                })
                .collect();
            assert_eq!(
                graph.inbound_source_ids_for_base_target(target),
                Some(expected),
                "{target}"
            );
        }
        for target in ["doc-é?mode=page", "doc-é#block"] {
            assert_eq!(
                graph.inbound_source_ids_for_base_target(target),
                None,
                "{target}"
            );
        }
    }

    #[test]
    fn link_graph_honest_completeness_trash_removal_and_local_overrides_stale_cloud() {
        let mut graph = LinkGraph::new();
        let live_clocks = BTreeMap::from([
            ("doc-a".to_string(), 2_u64),
            ("doc-b".to_string(), 1_u64),
            ("doc-target".to_string(), 1_u64),
        ]);

        // Only doc-a indexed so far -> Partial.
        graph.index_doc(&snapshot_with_link("doc-a", Some("doc-target")), 2);
        let partial = graph.backlinks("doc-target", &live_clocks, true, None);
        assert_eq!(partial.completeness, BacklinkCompleteness::Partial);
        assert_eq!(partial.items.len(), 1);

        // Cloud supplements unindexed doc-b.
        let cloud = vec![
            CloudBacklinkHit {
                source_doc_id: "doc-b".into(),
                source_block_id: "b-cloud".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 1,
            },
            CloudBacklinkHit {
                source_doc_id: "doc-a".into(),
                source_block_id: "b-p1".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 1,
            },
        ];
        let with_cloud = graph.backlinks("doc-target", &live_clocks, true, Some(&cloud));
        assert_eq!(with_cloud.items.len(), 2);
        assert!(
            with_cloud
                .items
                .iter()
                .any(|i| i.source_doc_id == "doc-b" && i.from_cloud_supplement)
        );

        // Now delete the last `@` in doc-a locally at clock 2: stale cloud MUST NOT resurrect it!
        graph.index_doc(&snapshot_with_link("doc-a", None), 2);
        graph.index_doc(&snapshot_with_link("doc-b", Some("doc-target")), 1);
        graph.index_doc(&snapshot_with_link("doc-target", None), 1);

        // Out-of-order stale snapshot at clock 1 MUST be ignored (no edge resurrection, no rev rollback).
        graph.index_doc(&snapshot_with_link("doc-a", Some("doc-target")), 1);
        assert_eq!(graph.indexed_clock("doc-a"), Some(2));

        let ready = graph.backlinks("doc-target", &live_clocks, true, Some(&cloud));
        assert_eq!(ready.completeness, BacklinkCompleteness::Ready);
        assert_eq!(ready.items.len(), 1);
        assert_eq!(ready.items[0].source_doc_id, "doc-b");
        assert!(!ready.items[0].from_cloud_supplement);

        // Moving doc-b to Trash immediately removes its edge.
        graph.mark_trashed("doc-b");
        let after_trash = graph.backlinks(
            "doc-target",
            &BTreeMap::from([("doc-a".into(), 2), ("doc-target".into(), 1)]),
            true,
            Some(&cloud),
        );
        assert_eq!(after_trash.completeness, BacklinkCompleteness::Ready);
        assert!(after_trash.items.is_empty());

        // Unseeded empty workspace MUST report Partial instead of claiming "No backlinks".
        let unseeded = graph.backlinks("doc-target", &BTreeMap::new(), false, None);
        assert_eq!(unseeded.completeness, BacklinkCompleteness::Partial);
    }

    fn edge(source: &str, target: &str, block: &str, kind: OutboundRefKind) -> DocRefEdge {
        DocRefEdge {
            source_doc_id: source.into(),
            target_doc_id: target.into(),
            source_block_id: block.into(),
            kind,
        }
    }

    #[test]
    fn replace_edges_and_remove_doc_clear_consecutive_and_non_consecutive_same_target_edges() {
        let mut graph = LinkGraph::new();
        let live_clocks = BTreeMap::from([
            ("doc-src".to_string(), 2_u64),
            ("doc-other".to_string(), 1_u64),
            ("target-a".to_string(), 1_u64),
            ("target-b".to_string(), 1_u64),
        ]);

        graph.replace_edges(
            "doc-other",
            vec![edge(
                "doc-other",
                "target-a",
                "b-other",
                OutboundRefKind::InlineMention,
            )],
            1,
        );
        graph.replace_edges(
            "doc-src",
            vec![
                edge("doc-src", "target-a", "b1", OutboundRefKind::InlineMention),
                edge("doc-src", "target-a", "b2", OutboundRefKind::EmbedLinkedDoc),
                edge("doc-src", "target-b", "b3", OutboundRefKind::InlineMention),
                edge("doc-src", "target-a", "b4", OutboundRefKind::DatabaseCell),
                edge("doc-src", "target-a", "b1", OutboundRefKind::InlineMention),
            ],
            1,
        );

        let initial_a = graph.backlinks("target-a", &live_clocks, true, None);
        assert_eq!(
            initial_a.items,
            vec![
                BacklinkItem {
                    source_doc_id: "doc-other".into(),
                    source_block_id: "b-other".into(),
                    kind: OutboundRefKind::InlineMention,
                    from_cloud_supplement: false,
                },
                BacklinkItem {
                    source_doc_id: "doc-src".into(),
                    source_block_id: "b1".into(),
                    kind: OutboundRefKind::InlineMention,
                    from_cloud_supplement: false,
                },
                BacklinkItem {
                    source_doc_id: "doc-src".into(),
                    source_block_id: "b2".into(),
                    kind: OutboundRefKind::EmbedLinkedDoc,
                    from_cloud_supplement: false,
                },
                BacklinkItem {
                    source_doc_id: "doc-src".into(),
                    source_block_id: "b4".into(),
                    kind: OutboundRefKind::DatabaseCell,
                    from_cloud_supplement: false,
                },
            ]
        );
        assert_eq!(
            graph
                .backlinks("target-b", &live_clocks, true, None)
                .items
                .len(),
            1
        );

        // Updating doc-src at clock 2 must clear all old edges to target-a and target-b.
        graph.replace_edges(
            "doc-src",
            vec![edge(
                "doc-src",
                "target-a",
                "b5",
                OutboundRefKind::InlineMention,
            )],
            2,
        );
        // Out-of-order stale clock 1 must be ignored.
        graph.replace_edges(
            "doc-src",
            vec![edge(
                "doc-src",
                "target-b",
                "b-stale",
                OutboundRefKind::InlineMention,
            )],
            1,
        );
        assert_eq!(graph.indexed_clock("doc-src"), Some(2));
        assert!(
            graph
                .backlinks("target-b", &live_clocks, true, None)
                .items
                .is_empty()
        );
        assert_eq!(
            graph.backlinks("target-a", &live_clocks, true, None).items,
            vec![
                BacklinkItem {
                    source_doc_id: "doc-other".into(),
                    source_block_id: "b-other".into(),
                    kind: OutboundRefKind::InlineMention,
                    from_cloud_supplement: false,
                },
                BacklinkItem {
                    source_doc_id: "doc-src".into(),
                    source_block_id: "b5".into(),
                    kind: OutboundRefKind::InlineMention,
                    from_cloud_supplement: false,
                },
            ]
        );

        // Removing doc-src clears its remaining edge while preserving doc-other's edge.
        graph.remove_doc("doc-src");
        assert_eq!(graph.indexed_clock("doc-src"), None);
        assert!(graph.outbound_edges("doc-src").is_empty());
        assert!(graph.inbound_edges("target-b").is_empty());
        assert_eq!(graph.inbound_edges("target-a").len(), 1);
        assert_eq!(
            graph.inbound_edges("target-a")[0].source_doc_id,
            "doc-other"
        );
        assert_eq!(
            graph.backlinks("target-a", &live_clocks, true, None).items,
            vec![BacklinkItem {
                source_doc_id: "doc-other".into(),
                source_block_id: "b-other".into(),
                kind: OutboundRefKind::InlineMention,
                from_cloud_supplement: false,
            }]
        );
    }

    #[test]
    fn backlinks_deduplicates_local_and_cloud_overlap_with_local_precedence_and_clock_filter() {
        let mut graph = LinkGraph::new();
        graph.replace_edges(
            "doc-local-behind",
            vec![edge(
                "doc-local-behind",
                "target",
                "b1",
                OutboundRefKind::InlineMention,
            )],
            1,
        );
        graph.replace_edges("doc-local-current", Vec::new(), 5);

        let live_clocks = BTreeMap::from([
            ("doc-local-behind".to_string(), 3_u64),
            ("doc-local-current".to_string(), 5_u64),
            ("doc-unindexed".to_string(), 2_u64),
            ("target".to_string(), 1_u64),
        ]);
        let cloud = vec![
            CloudBacklinkHit {
                source_doc_id: "doc-local-behind".into(),
                source_block_id: "b1".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 3,
            },
            CloudBacklinkHit {
                source_doc_id: "doc-local-behind".into(),
                source_block_id: "b2".into(),
                kind: OutboundRefKind::EmbedLinkedDoc,
                source_version: 3,
            },
            CloudBacklinkHit {
                source_doc_id: "doc-unindexed".into(),
                source_block_id: "b3".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 2,
            },
            CloudBacklinkHit {
                source_doc_id: "doc-unindexed".into(),
                source_block_id: "b3".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 2,
            },
            CloudBacklinkHit {
                source_doc_id: "doc-trashed".into(),
                source_block_id: "b4".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 9,
            },
            CloudBacklinkHit {
                source_doc_id: "target".into(),
                source_block_id: "b5".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 9,
            },
            CloudBacklinkHit {
                source_doc_id: "doc-local-current".into(),
                source_block_id: "b6".into(),
                kind: OutboundRefKind::InlineMention,
                source_version: 5,
            },
        ];

        let res = graph.backlinks("target", &live_clocks, true, Some(&cloud));
        assert_eq!(res.completeness, BacklinkCompleteness::Partial);
        assert_eq!(
            res.items,
            vec![
                BacklinkItem {
                    source_doc_id: "doc-local-behind".into(),
                    source_block_id: "b1".into(),
                    kind: OutboundRefKind::InlineMention,
                    from_cloud_supplement: false,
                },
                BacklinkItem {
                    source_doc_id: "doc-local-behind".into(),
                    source_block_id: "b2".into(),
                    kind: OutboundRefKind::EmbedLinkedDoc,
                    from_cloud_supplement: true,
                },
                BacklinkItem {
                    source_doc_id: "doc-unindexed".into(),
                    source_block_id: "b3".into(),
                    kind: OutboundRefKind::InlineMention,
                    from_cloud_supplement: true,
                },
            ]
        );
    }

    #[test]
    fn replace_edges_handles_empty_noop_duplicate_multisets_and_repeated_hub_removal() {
        let mut graph = LinkGraph::new();

        // First-time empty edge insertion stores forward entry and advances clock on repeat no-op.
        graph.replace_edges("doc-empty", Vec::new(), 1);
        assert_eq!(graph.indexed_clock("doc-empty"), Some(1));
        assert!(graph.outbound_edges("doc-empty").is_empty());
        graph.replace_edges("doc-empty", Vec::new(), 4);
        assert_eq!(graph.indexed_clock("doc-empty"), Some(4));
        assert!(graph.outbound_edges("doc-empty").is_empty());

        // Seed another source on `hub` to ensure remove/delta preserves other sources' edges.
        let other_hub = edge("doc-other", "hub", "b-o", OutboundRefKind::InlineMention);
        graph.replace_edges("doc-other", vec![other_hub.clone()], 1);

        let e1 = edge("doc-src", "hub", "b1", OutboundRefKind::InlineMention);
        let e2 = edge("doc-src", "hub", "b2", OutboundRefKind::EmbedLinkedDoc);
        let ea = edge("doc-src", "a", "ba", OutboundRefKind::InlineMention);
        let eb = edge("doc-src", "b", "bb", OutboundRefKind::DatabaseCell);

        // Duplicate same-target edges [e1, e1] + no-op clock advance + reorder + add/remove.
        graph.replace_edges("doc-src", vec![e1.clone(), e1.clone()], 1);
        assert_eq!(
            graph.inbound_edges("hub"),
            &[other_hub.clone(), e1.clone(), e1.clone()]
        );
        graph.replace_edges("doc-src", vec![e1.clone(), e1.clone()], 2);
        assert_eq!(graph.indexed_clock("doc-src"), Some(2));
        assert_eq!(
            graph.inbound_edges("hub"),
            &[other_hub.clone(), e1.clone(), e1.clone()]
        );

        // [e1, e1] -> [e1, e2] -> [e2, e1] -> [e2] -> [hub, a, hub, b, hub].
        let steps: [(Vec<DocRefEdge>, &[DocRefEdge]); 4] = [
            (vec![e1.clone(), e2.clone()], &[e1.clone(), e2.clone()]),
            (vec![e2.clone(), e1.clone()], &[e2.clone(), e1.clone()]),
            (vec![e2.clone()], std::slice::from_ref(&e2)),
            (
                vec![e1.clone(), ea, e2.clone(), eb, e1.clone()],
                &[e1.clone(), e2.clone(), e1],
            ),
        ];
        for (idx, (next_edges, expected_src_hub)) in steps.into_iter().enumerate() {
            graph.replace_edges("doc-src", next_edges, (idx + 3) as u64);
            let mut expected = vec![other_hub.clone()];
            expected.extend_from_slice(expected_src_hub);
            assert_eq!(graph.inbound_edges("hub"), expected.as_slice());
        }
        assert_eq!(graph.inbound_edges("a").len(), 1);
        assert_eq!(graph.inbound_edges("b").len(), 1);

        // Removing [hub, a, hub, b, hub] clears all reverse entries for doc-src without touching doc-other.
        graph.remove_doc("doc-src");
        assert!(graph.inbound_edges("a").is_empty());
        assert!(graph.inbound_edges("b").is_empty());
        assert_eq!(graph.inbound_edges("hub"), &[other_hub]);
    }
}
