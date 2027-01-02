use std::{
    cell::Ref,
    collections::{BTreeMap, BTreeSet},
};

use y_octo::{Any, PathSegment, SessionCommit, SessionOriginKind, TextDeltaOp, TextInsert};

use crate::{
    DocResult,
    session::{PageDocSession, SelectionSnapshot},
};

use super::{BlockContent, PageSnapshot, RichText, cache_assemble::resolve_node_ref};

#[derive(Default)]
pub(crate) struct MentionIndex {
    initialized: bool,
    dirty: BTreeSet<String>,
    topology: BTreeSet<String>,
    children: BTreeMap<String, BTreeSet<String>>,
    root_id: Option<String>,
    blocks: BTreeMap<String, BTreeSet<String>>,
    counts: BTreeMap<String, usize>,
    ids: BTreeSet<String>,
    #[cfg(test)]
    full_scans: usize,
}

impl MentionIndex {
    pub(crate) fn invalidate(&mut self) {
        self.initialized = false;
        self.dirty.clear();
        self.topology.clear();
    }

    pub(crate) fn record(&mut self, commits: &[SessionCommit<SelectionSnapshot>]) {
        if !self.initialized {
            return;
        }
        for commit in commits {
            if commit.changed.is_empty() {
                return self.invalidate();
            }
            for change in &commit.changed {
                let Some(path) = change.path.as_ref() else {
                    return self.invalidate();
                };
                if path.root != "blocks" {
                    continue;
                }
                let remote = commit.origin_kind == SessionOriginKind::RemoteSync;
                match path.segments.as_slice() {
                    [] if !remote && !change.keys.is_empty() => {
                        self.topology.extend(change.keys.iter().cloned());
                    }
                    [PathSegment::Key(id), ..] => {
                        let children_changed = matches!(
                            path.segments.get(1),
                            Some(PathSegment::Key(key)) if key == "sys:children"
                        ) || (path.segments.len() == 1
                            && change.keys.iter().any(|key| key == "sys:children"));
                        if children_changed {
                            if remote {
                                return self.invalidate();
                            }
                            self.topology.insert(id.clone());
                        } else {
                            self.dirty.insert(id.clone());
                        }
                    }
                    _ => return self.invalidate(),
                }
            }
        }
    }

    fn update(&mut self, id: &str, content: Option<&BlockContent>) {
        let next = content.map(mention_ids).unwrap_or_default();
        if self.blocks.get(id) == Some(&next) {
            return;
        }
        for user in self.blocks.remove(id).into_iter().flatten() {
            if let Some(count) = self.counts.get_mut(&user) {
                *count -= 1;
                if *count == 0 {
                    self.counts.remove(&user);
                    self.ids.remove(&user);
                }
            }
        }
        if !next.is_empty() {
            for user in &next {
                if let Some(count) = self.counts.get_mut(user) {
                    *count += 1;
                } else {
                    self.counts.insert(user.clone(), 1);
                    self.ids.insert(user.clone());
                }
            }
            self.blocks.insert(id.to_owned(), next);
        }
    }

    fn rebuild(&mut self, page: &PageSnapshot) {
        self.initialized = true;
        self.root_id = page.root.as_ref().map(|node| node.id.clone());
        self.dirty.clear();
        self.topology.clear();
        self.children.clear();
        self.blocks.clear();
        self.counts.clear();
        self.ids.clear();
        #[cfg(test)]
        {
            self.full_scans += 1;
        }
        for node in page.root.iter().flat_map(|root| root.walk()) {
            self.update(&node.id, Some(&node.content));
            if !node.children.is_empty() {
                self.children.insert(
                    node.id.clone(),
                    node.children.iter().map(|child| child.id.clone()).collect(),
                );
            }
        }
    }

    fn update_children<'a>(&mut self, mut node: impl FnMut(&str) -> Option<&'a super::BlockNode>) {
        let mut visited = BTreeSet::new();
        while let Some(id) = self.topology.pop_first() {
            let old = self.children.remove(&id).unwrap_or_default();
            let new: BTreeSet<_> = node(&id)
                .into_iter()
                .flat_map(|node| &node.children)
                .map(|child| child.id.clone())
                .collect();
            visited.insert(id.clone());
            self.topology.extend(
                old.symmetric_difference(&new)
                    .filter(|child| !visited.contains(*child))
                    .cloned(),
            );
            if !new.is_empty() {
                self.children.insert(id.clone(), new);
            }
            self.dirty.insert(id);
        }
    }
}

impl PageDocSession {
    /// Read the mention IDs in the current committed body.
    ///
    /// Returns `Ok(None)` while a transaction is open and returns snapshot read errors without
    /// poisoning the index.
    pub fn try_referenced_mention_ids(&self) -> DocResult<Option<Ref<'_, BTreeSet<String>>>> {
        if self.tx_depth() != 0 {
            return Ok(None);
        }
        let index = self.mention_index().borrow();
        if index.initialized && index.dirty.is_empty() && index.topology.is_empty() {
            return Ok(Some(Ref::map(index, |index| &index.ids)));
        }
        drop(index);
        let page = match self.read_page_snapshot_arc() {
            Ok(page) => page,
            Err(err) => {
                self.mention_index().borrow_mut().invalidate();
                return Err(err);
            }
        };
        {
            let mut index = self.mention_index().borrow_mut();
            let cache = self.snapshot_cache_mut();
            if !index.initialized
                || cache.assembled_paths.is_empty()
                || index.root_id.as_deref() != page.root.as_ref().map(|node| node.id.as_str())
            {
                index.rebuild(&page);
            } else {
                let node = |id: &str| {
                    let paths = &cache.assembled_paths;
                    if !paths.is_in_root(id) {
                        return None;
                    }
                    let block = resolve_node_ref(&page, &paths.get(id)?)?;
                    (block.id == id).then_some(block)
                };
                index.update_children(node);
                for id in std::mem::take(&mut index.dirty) {
                    index.update(&id, node(&id).map(|node| &node.content));
                }
            }
        }
        Ok(Some(Ref::map(self.mention_index().borrow(), |index| {
            &index.ids
        })))
    }

    /// Read only the mention IDs in the current committed body.
    pub fn referenced_mention_ids(&self) -> Option<Ref<'_, BTreeSet<String>>> {
        self.try_referenced_mention_ids().ok().flatten()
    }

    #[cfg(test)]
    fn mention_full_scans(&self) -> usize {
        self.mention_index().borrow().full_scans
    }
}

fn mention_ids(content: &BlockContent) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut scan = |text: &RichText| {
        for op in &text.delta {
            if let TextDeltaOp::Insert {
                insert: TextInsert::Text(text),
                format: Some(attrs),
            } = op
                && !text.is_empty()
                && text.bytes().all(|byte| byte == b' ')
                && let Some(Any::Object(mention)) = attrs.get("mention")
                && let Some(Any::String(id)) = mention.get("member")
                && !id.trim().is_empty()
                && !ids.contains(id)
            {
                ids.insert(id.clone());
            }
        }
    };
    match content {
        BlockContent::Page { title } | BlockContent::Frame { title, .. } => scan(title),
        BlockContent::Paragraph { text, .. }
        | BlockContent::List { text, .. }
        | BlockContent::Callout { text, .. } => scan(text),
        BlockContent::Table(table) => {
            for cell in table.cells.values() {
                scan(&cell.text);
            }
        }
        _ => {}
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DocResult,
        schema::{BlockSpec, ParagraphType},
    };
    use y_octo::TextAttributes;

    #[test]
    fn mention_index_shares_clean_borrows_and_ignores_non_placeholder_inserts() -> DocResult {
        let mut page = PageDocSession::new("marks", 299)?;
        page.add_block("root", BlockSpec::Page { title: "".into() }, None, None, 1)?;
        page.add_block(
            "body",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "".into(),
            },
            Some("root"),
            None,
            2,
        )?;
        let op = |id: &str, insert| TextDeltaOp::Insert {
            insert,
            format: Some(TextAttributes::from([(
                "mention".into(),
                Any::Object(Box::new(
                    [("member".into(), Any::String(id.into()))]
                        .into_iter()
                        .collect(),
                )),
            )])),
        };
        page.apply_text_delta(
            "body",
            "prop:text",
            &[
                op("ordinary", TextInsert::Text("x".into())),
                op("embed", TextInsert::Embed(vec![Any::True])),
                op("valid", TextInsert::Text("  ".into())),
            ],
            3,
        )?;
        let first = page.referenced_mention_ids().unwrap();
        let second = page.referenced_mention_ids().unwrap();
        assert_eq!(*first, BTreeSet::from(["valid".into()]));
        assert_eq!(*first, *second);
        Ok(())
    }

    #[test]
    fn ordinary_edits_in_4096_paragraphs_never_rescan_the_tree_and_mentions_follow_peers()
    -> DocResult {
        let mut page = PageDocSession::new("large", 108)?;
        page.structural_edit(1, |page| {
            page.add_block(
                "root",
                BlockSpec::Page {
                    title: "Large".into(),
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
            for n in 0..4096 {
                page.add_block(
                    &format!("p{n}"),
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: "x".into(),
                    },
                    Some("note"),
                    None,
                    1,
                )?;
            }
            Ok(())
        })?;
        assert!(page.referenced_mention_ids().unwrap().is_empty());
        let scans = page.mention_full_scans();
        let mut peer = PageDocSession::new("large", 109)?;
        peer.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let mention = TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(TextAttributes::from([(
                "mention".into(),
                Any::Object(Box::new(
                    [("member".into(), Any::String("lin".into()))]
                        .into_iter()
                        .collect(),
                )),
            )])),
        };
        for initially_has_mention in [false, true] {
            page.insert_text("p4095", "prop:text", 0, "ordinary", 10)?;
            assert_eq!(
                page.referenced_mention_ids().unwrap().contains("lin"),
                initially_has_mention
            );
            assert_eq!(page.mention_full_scans(), scans);
            if !initially_has_mention {
                let commit = peer
                    .apply_text_delta("p0", "prop:text", std::slice::from_ref(&mention), 11)?
                    .unwrap();
                page.apply_remote_update_v1(&commit.update)?;
                assert!(page.referenced_mention_ids().unwrap().contains("lin"));
            }
        }
        page.apply_text_delta("p1", "prop:text", &[mention], 12)?;
        let removed = peer.remove_text("p0", "prop:text", 0, 1, 13)?.unwrap();
        page.apply_remote_update_v1(&removed.update)?;
        assert!(page.referenced_mention_ids().unwrap().contains("lin"));
        page.remove_text("p1", "prop:text", 0, 1, 14)?;
        assert!(page.referenced_mention_ids().unwrap().is_empty());
        assert_eq!(page.mention_full_scans(), scans);
        Ok(())
    }

    #[test]
    fn try_referenced_mention_ids_reports_errors_separately_from_open_tx_and_recovers() -> DocResult
    {
        let mut page = PageDocSession::new("mention-errors", 311)?;
        page.add_block("root", BlockSpec::Page { title: "".into() }, None, None, 1)?;
        page.add_block(
            "p0",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "".into(),
            },
            Some("root"),
            None,
            2,
        )?;
        page.add_block(
            "p1",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: "".into(),
            },
            Some("root"),
            None,
            3,
        )?;
        let mention = |id: &str| TextDeltaOp::Insert {
            insert: TextInsert::Text(" ".into()),
            format: Some(TextAttributes::from([(
                "mention".into(),
                Any::Object(Box::new(
                    [("member".into(), Any::String(id.into()))]
                        .into_iter()
                        .collect(),
                )),
            )])),
        };
        page.apply_text_delta("p0", "prop:text", &[mention("alice")], 4)?;

        // Open transaction returns Ok(None), distinct from a snapshot decode error.
        page.structural_edit(5, |tx| {
            assert!(tx.try_referenced_mention_ids()?.is_none());
            Ok(())
        })?;

        // Cold decode failure returns Err and does not poison the index for later reads.
        page.snapshot_cache_mut().clear();
        crate::read::decode_leaf::TEST_FAIL_DECODE_BLOCK_ID.with(|cell| {
            *cell.borrow_mut() = Some("p0".into());
        });
        assert!(page.try_referenced_mention_ids().is_err());
        let after_cold_err = page.try_referenced_mention_ids()?.expect("recovered cold");
        assert_eq!(*after_cold_err, BTreeSet::from(["alice".into()]));
        drop(after_cold_err);
        let scans_after_cold = page.mention_full_scans();
        assert_eq!(scans_after_cold, 1);

        // Warm dirty failure invalidates the index so the next read rebuilds with a full scan.
        page.apply_text_delta("p1", "prop:text", &[mention("bob")], 6)?;
        crate::read::decode_leaf::TEST_FAIL_DECODE_BLOCK_ID.with(|cell| {
            *cell.borrow_mut() = Some("p1".into());
        });
        assert!(page.try_referenced_mention_ids().is_err());
        let after_warm_err = page.try_referenced_mention_ids()?.expect("recovered warm");
        assert_eq!(
            *after_warm_err,
            BTreeSet::from(["alice".into(), "bob".into()])
        );
        drop(after_warm_err);
        assert_eq!(page.mention_full_scans(), scans_after_cold + 1);

        // Legacy Option wrapper also invalidates on error and rebuilds on the next read.
        let scans_before_opt = page.mention_full_scans();
        page.apply_text_delta("p1", "prop:text", &[mention("carol")], 7)?;
        crate::read::decode_leaf::TEST_FAIL_DECODE_BLOCK_ID.with(|cell| {
            *cell.borrow_mut() = Some("p1".into());
        });
        assert!(page.referenced_mention_ids().is_none());
        let after_opt_err = page.referenced_mention_ids().expect("recovered option");
        assert_eq!(
            *after_opt_err,
            BTreeSet::from(["alice".into(), "bob".into(), "carol".into()])
        );
        drop(after_opt_err);
        assert_eq!(page.mention_full_scans(), scans_before_opt + 1);
        Ok(())
    }
}
