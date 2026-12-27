use std::collections::HashSet;

use y_octo::{
    Any, SessionCommit, SessionOriginKind, SessionReadValue, SessionTxOrigin, SessionValue,
    TextAttributes, TypePath, TypeTarget,
};

use super::{DocResult, PageCommit, PageDocSession, SelectionSnapshot};
use crate::{
    DocError,
    session::{HistoryGroupId, ValidationShadow, block_target},
};

const MAX_VALIDATION_DOC_BYTES: usize = 2 * 1024 * 1024;

type ValidationCheck<'a> =
    dyn FnMut(&PageDocSession, &SessionCommit<SelectionSnapshot>) -> DocResult + 'a;

#[derive(Clone, Copy)]
enum Capture {
    Tracked { start: bool, end: bool },
    Group(HistoryGroupId),
    Untracked,
}

impl PageDocSession {
    /// Current nesting depth of open local transactions (`0` when idle).
    pub fn tx_depth(&self) -> usize {
        self.session.tx_depth()
    }

    /// Return `true` when this session holds a cached validation shadow document.
    pub fn has_validation_shadow(&self) -> bool {
        self.validation_shadow.borrow().is_some()
    }

    /// Write one field on an existing map target as an independent tracked undo step without
    /// cloning a validation shadow document.
    pub(in crate::session) fn single_map_set_undo_step(
        &mut self,
        parent_target: Option<&TypeTarget>,
        target_key: &str,
        target: &TypeTarget,
        key: String,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        if self.session.tx_depth() > 0 {
            if self.in_untracked_tx.get() {
                return Err(DocError::InvalidState(
                    "cannot nest tracked structural_edit inside an untracked transaction".into(),
                ));
            }
            self.session.map_set(target, key, value)?;
            return Ok(None);
        }
        let parent = parent_target.unwrap_or(&self.blocks_target);
        if !matches!(
            self.session.get_map_value(parent, target_key)?,
            Some(SessionReadValue::Map(_))
        ) {
            return Err(DocError::InvalidState(format!(
                "map target {target_key} is missing or not a map"
            )));
        }
        self.stop_capturing()?;
        self.advance_time(now_ms)?;
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        let result = self.session.map_set(target, key, value);
        let commit = self.session.commit_tx();
        let stop_result = self.stop_capturing();
        if result.is_err() || commit.is_err() || stop_result.is_err() {
            *self.validation_shadow.get_mut() = None;
            if self.session.tx_depth() == 0 {
                self.registration_order.get_mut().raw_mutation = true;
            }
            self.invalidate_after_inner_mut();
        }
        stop_result?;
        result?;
        let commit = commit?;
        Ok(self.record_commit(commit))
    }

    /// Validate the entire compound operation against the same CRDT state before opening
    /// the live transaction. y-octo cannot roll back an open transaction. Nested commands
    /// run under the outer validation pass. The closure must only mutate its page argument.
    /// Ordinary single-text edits bypass this path.
    pub fn structural_edit(
        &mut self,
        now_ms: u64,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        self.structural_edit_with_capture(now_ms, true, apply)
    }

    /// [`Self::structural_edit`] for a structural command that updates the kept child graph
    /// itself. Nested in a compound edit, it keeps the graph unless `apply` fails.
    pub(super) fn structural_edit_keeping_graph(
        &mut self,
        now_ms: u64,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        if self.session.tx_depth() == 0 || self.in_untracked_tx.get() {
            return self.structural_edit(now_ms, apply);
        }
        let result = apply(self);
        if result.is_err() {
            self.clear_tx_child_graph();
        }
        result.map(|()| None)
    }

    pub(crate) fn structural_edit_with_capture(
        &mut self,
        now_ms: u64,
        close_capture_after: bool,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        self.compound_edit(now_ms, true, close_capture_after, apply)
    }

    /// Run [`Self::structural_edit`] and give the validated private copy and its changes to
    /// `check` before the live transaction opens. `check` runs only when the copy changed.
    /// When `check` returns an error, the document stays unchanged. The live pass runs only
    /// after `check` returns, so `check` is the last place where a host can refuse the edit.
    /// Give consecutive edits the same `group` to put them in one undo step.
    pub fn structural_edit_checked(
        &mut self,
        now_ms: u64,
        group: Option<HistoryGroupId>,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
        check: impl FnOnce(&Self, &SessionCommit<SelectionSnapshot>) -> DocResult,
    ) -> DocResult<PageCommit> {
        if self.session.tx_depth() > 0 {
            return Err(DocError::InvalidState(
                "cannot check a structural edit inside an open transaction".into(),
            ));
        }
        let mut check = Some(check);
        self.compound_edit_with_capture(
            now_ms,
            group.map_or(
                Capture::Tracked {
                    start: true,
                    end: true,
                },
                Capture::Group,
            ),
            apply,
            Some(&mut |page, commit| check.take().map_or(Ok(()), |check| check(page, commit))),
        )
    }

    pub(in crate::session) fn compound_edit(
        &mut self,
        now_ms: u64,
        start_capture: bool,
        close_capture_after: bool,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        self.compound_edit_with_capture(
            now_ms,
            Capture::Tracked {
                start: start_capture,
                end: close_capture_after,
            },
            apply,
            None,
        )
    }

    /// Run a compound operation with `SessionTxOrigin::Untracked` so it never enters the undo
    /// stack, clears the redo stack, advances the undo clock, or closes the capture window.
    ///
    /// Rejects nested calls (`tx_depth() > 0`) so an outer tracked transaction can never promote
    /// untracked writes into the undo stack.
    pub fn untracked_edit(
        &mut self,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        self.compound_edit_with_capture(0, Capture::Untracked, apply, None)
    }

    /// Apply inline formatting attributes to a range in a block's `Y.Text` property without
    /// entering the undo stack or advancing the undo capture clock.
    pub fn format_text_untracked(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        attrs: TextAttributes,
    ) -> DocResult<PageCommit> {
        if self.tx_depth() == 0 {
            return self.untracked_edit(move |page| {
                page.format_text_in_tx(block_id, prop_key, index, len, attrs.clone())
            });
        }
        if !self.in_untracked_tx.get() {
            return Err(DocError::InvalidState(
                "cannot run format_text_untracked inside a tracked transaction".into(),
            ));
        }
        self.format_text_in_tx(block_id, prop_key, index, len, attrs)?;
        Ok(None)
    }

    fn format_text_in_tx(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        attrs: TextAttributes,
    ) -> DocResult {
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let _ = self.session.text_format(&target, index, len, attrs)?;
        Ok(())
    }

    fn compound_edit_with_capture(
        &mut self,
        now_ms: u64,
        capture: Capture,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
        check: Option<&mut ValidationCheck<'_>>,
    ) -> DocResult<PageCommit> {
        // Validation consumes a copy. The live edit consumes the original closure.
        let mut apply = Some(apply);
        self.apply_compound_edit(
            now_ms,
            capture,
            &mut |page, validate| {
                let apply = if validate {
                    apply.as_ref().cloned()
                } else {
                    apply.take()
                }
                .ok_or_else(|| DocError::InvalidState("compound edit closure missing".into()))?;
                apply(page)
            },
            check,
        )
    }

    /// Add a block of any flavour from explicit `prop:*` entries, for flavours without a
    /// typed [`crate::schema::BlockSpec`]. `sys:id`, `sys:flavour`, `sys:version` and an empty
    /// `sys:children` are written alongside `props`; parent handling matches [`Self::add_block`].
    pub fn add_raw_block(
        &mut self,
        block_id: impl Into<String>,
        flavour: &str,
        version: i32,
        props: Vec<(String, SessionValue)>,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let block_id = block_id.into();
        let entries = Self::raw_block_entries(&block_id, flavour, version, props)?;
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    /// Insert consecutive leaf blocks under one parent inside a structural edit.
    /// The caller must propagate errors so the validation pass can discard the edit.
    pub fn add_raw_blocks_at(
        &mut self,
        parent: &str,
        index: u64,
        blocks: Vec<(String, &str, i32, Vec<(String, SessionValue)>)>,
        now_ms: u64,
    ) -> DocResult {
        if blocks.is_empty() {
            return Ok(());
        }
        if self.tx_depth() == 0 {
            return Err(DocError::InvalidState(
                "batch insert requires a structural edit".into(),
            ));
        }
        let Some(SessionReadValue::Array(children_id)) = self
            .session
            .get_map_value(&block_target(parent), "sys:children")
            .map_err(|_| DocError::BlockNotFound(parent.to_owned()))?
        else {
            return Err(DocError::BlockNotFound(parent.to_owned()));
        };
        let (unique, had_dups, irregular) = self.scan_children(parent)?;
        if index.checked_add(blocks.len() as u64).is_none() || index > unique.len() as u64 {
            return Err(y_octo::JwstCodecError::IndexOutOfBound(index).into());
        }
        let mut ids = HashSet::with_capacity(blocks.len());
        for (id, _, _, _) in &blocks {
            if !ids.insert(id.as_str())
                || self
                    .session
                    .get_map_value(&self.blocks_target, id)?
                    .is_some()
            {
                return Err(DocError::InvalidState(format!("duplicate block id: {id}")));
            }
        }
        let has_dangling_collision = unique.iter().any(|id| ids.contains(id.as_str()));
        let entries = blocks
            .into_iter()
            .map(|(id, flavour, version, props)| {
                let entries = Self::raw_block_entries(&id, flavour, version, props)?;
                Ok((id, entries))
            })
            .collect::<DocResult<Vec<_>>>()?;
        if had_dups || irregular || has_dangling_collision {
            for (at, (id, entries)) in (index..).zip(entries) {
                self.insert_block(id, entries, Some(parent), Some(at), now_ms)?;
            }
            return Ok(());
        }

        self.advance_time(now_ms)?;
        let children = TypeTarget::Identity(children_id);
        let mut graph = self.tx_child_graph.take();
        // Keep each map write before its child insert to preserve the CRDT clock order.
        for (at, (id, entries)) in (index..).zip(entries) {
            self.session
                .map_set(&self.blocks_target, id.clone(), SessionValue::Map(entries))?;
            if let Some(cached) = &mut graph
                && !cached.add_block(&id, Some(parent), Some(at))
            {
                graph = None;
            }
            self.session
                .array_insert(&children, at, vec![SessionValue::Any(Any::String(id))])?;
        }
        self.tx_child_graph.replace(graph);
        Ok(())
    }

    pub(super) fn raw_block_entries(
        block_id: &str,
        flavour: &str,
        version: i32,
        props: Vec<(String, SessionValue)>,
    ) -> DocResult<Vec<(String, SessionValue)>> {
        if let Some((key, _)) = props.iter().find(|(key, _)| !key.starts_with("prop:")) {
            return Err(DocError::InvalidState(format!(
                "raw block property {key:?} must start with \"prop:\""
            )));
        }
        let mut entries = vec![
            (
                "sys:id".to_string(),
                SessionValue::Any(Any::String(block_id.to_owned())),
            ),
            (
                "sys:flavour".to_string(),
                SessionValue::Any(Any::String(flavour.to_string())),
            ),
            (
                "sys:version".to_string(),
                SessionValue::Any(Any::Integer(version)),
            ),
            ("sys:children".to_string(), SessionValue::Array(Vec::new())),
        ];
        entries.extend(props);
        Ok(entries)
    }

    fn mark_validation_raw_dirty(&mut self) {
        self.invalidate_after_inner_mut();
        self.registration_order.get_mut().raw_mutation = true;
        self.surface_element_order.get_mut().clear();
    }

    #[inline(never)]
    fn apply_compound_edit(
        &mut self,
        now_ms: u64,
        capture: Capture,
        apply: &mut dyn FnMut(&mut Self, bool) -> DocResult,
        check: Option<&mut ValidationCheck<'_>>,
    ) -> DocResult<PageCommit> {
        let untracked = matches!(capture, Capture::Untracked);
        let origin = if untracked {
            SessionTxOrigin::Untracked
        } else {
            SessionTxOrigin::Tracked
        };
        if self.session.tx_depth() > 0 {
            if untracked {
                return Err(DocError::InvalidState(
                    "cannot nest untracked_edit inside an active transaction".into(),
                ));
            }
            if self.in_untracked_tx.get() {
                return Err(DocError::InvalidState(
                    "cannot nest tracked structural_edit inside an untracked transaction".into(),
                ));
            }
            // Writes of a nested edit do not update the child graph, so the edit runs without
            // one and drops what it reads.
            let guard = TxChildGraphGuard::enter(self, false);
            let result = apply(guard.page, false);
            drop(guard);
            result?;
            return Ok(None);
        }
        let taken_shadow = self.validation_shadow.borrow_mut().take();
        let mut shadow = match taken_shadow.and_then(ValidationShadow::replay) {
            Some(shadow) => shadow,
            None => {
                let bytes = self.encode_update_v1()?;
                Box::new(ValidationShadow {
                    page: self.from_validation_update_v1(&bytes)?,
                    pending_deltas: Vec::new(),
                    pending_bytes: 0,
                    approx_doc_bytes: bytes.len(),
                })
            }
        };
        let validation = &mut shadow.page;
        validation.mark_validation_raw_dirty();
        // Replay can require a reset even when the client ID did not change.
        validation.session.set_client(self.client_id());
        validation
            .order_key_counter
            .set(self.order_key_counter.get());
        validation.last_text_deletion = None;
        if !untracked {
            validation.advance_time(now_ms)?;
        }
        validation.session.begin_tx(origin.clone())?;
        validation.in_untracked_tx.set(untracked);
        let guard = TxChildGraphGuard::enter(validation, true);
        let valid = apply(guard.page, true);
        drop(guard);
        validation.in_untracked_tx.set(false);
        valid?;
        let val_commit = validation.session.commit_tx()?;
        validation.mark_validation_raw_dirty();
        if let (Some(check), Some(commit)) = (check, &val_commit) {
            check(validation, commit)?;
        }
        match capture {
            Capture::Group(_) if val_commit.is_none() => {
                if shadow.approx_doc_bytes <= MAX_VALIDATION_DOC_BYTES {
                    *self.validation_shadow.get_mut() = Some(shadow);
                }
                return Ok(None);
            }
            Capture::Group(group) if !self.is_history_group_open(group) => {
                self.stop_capturing()?;
                self.advance_time(now_ms)?;
            }
            Capture::Tracked { start, .. } => {
                if start {
                    self.stop_capturing()?;
                }
                self.advance_time(now_ms)?;
            }
            _ => {}
        }
        self.session.begin_tx(origin)?;
        if let Capture::Group(group) = capture {
            self.open_history_group = Some(group);
        }
        self.in_untracked_tx.set(untracked);
        let guard = TxChildGraphGuard::enter(self, true);
        let result = apply(guard.page, false);
        drop(guard);
        self.in_untracked_tx.set(false);
        let commit = self.session.commit_tx();
        let stop_result = if matches!(capture, Capture::Tracked { end: true, .. }) {
            self.stop_capturing()
        } else {
            Ok(())
        };
        if result.is_err() || commit.is_err() || stop_result.is_err() {
            *self.validation_shadow.get_mut() = None;
            if self.session.tx_depth() == 0 {
                self.registration_order.get_mut().raw_mutation = true;
            }
            self.invalidate_after_inner_mut();
        }
        stop_result?;
        result?;
        let commit = commit?;
        let commit = if untracked {
            self.record_revision(commit.as_slice());
            commit
        } else {
            self.record_commit(commit)
        };
        let val_update = val_commit.as_ref().map(|c| c.update.as_slice());
        shadow.approx_doc_bytes = shadow
            .approx_doc_bytes
            .saturating_add(val_update.map_or(0, <[u8]>::len));
        if shadow.approx_doc_bytes <= MAX_VALIDATION_DOC_BYTES
            && val_update == commit.as_ref().map(|c| c.update.as_slice())
            && validation.tx_depth() == 0
            && self.tx_depth() == 0
            && validation.client_id() == self.client_id()
            && validation.order_key_counter.get() == self.order_key_counter.get()
        {
            *self.validation_shadow.get_mut() = Some(shadow);
        }
        Ok(commit)
    }
}

/// Shadow document invariant:
/// - After replaying queued deltas from `LocalTransact`, `apply_remote_update_v1`,
///   and primary-stack `Undo` or `Redo` commits, the shadow matches the struct set
///   and visible state of the live document.
/// - Garbage collection state and merged tombstone boundaries can differ from the live
///   document because the shadow runs with `auto_gc(false)`.
/// - The shadow omits `store.redone`. Closures in `structural_edit` and
///   `structural_edit_checked` must not call `resolve_relative_position(..., true)`
///   or read `type_status` of deleted items.
impl ValidationShadow {
    fn replay(mut self: Box<Self>) -> Option<Box<Self>> {
        for delta in self.pending_deltas.drain(..) {
            let commits = self.page.session.apply_update_v1(&delta).ok()?;
            if commits
                .iter()
                .any(|c| c.origin_kind == SessionOriginKind::FormattingCleanup)
            {
                return None;
            }
        }
        self.approx_doc_bytes = self.approx_doc_bytes.saturating_add(self.pending_bytes);
        self.pending_bytes = 0;
        Some(self)
    }
}

/// Sets for its lifetime whether structural commands keep the child graph between them: on
/// for the body of a top-level compound edit, off for a nested edit, whose writes do not
/// update the graph. The guard drops the graph when it starts and when it ends, also on a
/// panic, and then restores the outer setting.
struct TxChildGraphGuard<'a> {
    page: &'a mut PageDocSession,
    outer: bool,
}

impl<'a> TxChildGraphGuard<'a> {
    fn enter(page: &'a mut PageDocSession, keep: bool) -> Self {
        page.clear_tx_child_graph();
        let outer = page.in_compound_graph_scope.replace(keep);
        Self { page, outer }
    }
}

impl Drop for TxChildGraphGuard<'_> {
    fn drop(&mut self) {
        self.page.in_compound_graph_scope.set(self.outer);
        self.page.clear_tx_child_graph();
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use y_octo::{TextDeltaOp, TextInsert};

    use super::{Any, DocError, DocResult, HistoryGroupId, PageDocSession, SessionValue};
    use crate::{
        schema::{BlockSpec, DatabaseSpec},
        session::{
            block_target,
            blocks::CHILD_SCANS,
            children_target,
            validation_tests::{insert, page},
        },
    };

    fn history_page() -> DocResult<PageDocSession> {
        let mut page = page()?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        Ok(page)
    }

    fn paste_page(count: usize) -> DocResult<PageDocSession> {
        let mut page = history_page()?;
        page.untracked_edit(|p| {
            p.add_block(
                "note",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                2,
            )?;
            for n in 0..count {
                p.add_raw_block(
                    format!("old-{n}"),
                    "affine:paragraph",
                    1,
                    vec![],
                    Some("note"),
                    None,
                    2,
                )?;
            }
            Ok(())
        })?;
        Ok(page)
    }

    fn raw_paragraph(
        id: impl Into<String>,
    ) -> (String, &'static str, i32, Vec<(String, SessionValue)>) {
        let text = TextDeltaOp::Insert {
            insert: TextInsert::Text("A😀".into()),
            format: None,
        };
        (
            id.into(),
            "affine:paragraph",
            3,
            vec![("prop:text".into(), SessionValue::Text(vec![text]))],
        )
    }

    #[test]
    fn batch_paste_scans_the_10k_parent_once_per_pass_with_or_without_a_child_graph() -> DocResult {
        for warm_graph in [false, true] {
            let mut page = paste_page(10_000)?;
            let live_id = page.instance_id;
            let scans = std::cell::Cell::new([0, 0]);
            let block_ids = (1..50).map(|n| format!("paste-{n}")).collect::<Vec<_>>();
            let commit = page.structural_edit(10, |p| {
                if warm_graph {
                    p.with_child_graph(true, |_| Ok(()))?;
                }
                assert_eq!(p.tx_child_graph.borrow().is_some(), warm_graph);
                CHILD_SCANS.set(0);
                p.add_raw_blocks_at(
                    "note",
                    5001,
                    block_ids.iter().map(raw_paragraph).collect(),
                    10,
                )?;
                let mut measured = scans.get();
                measured[usize::from(p.instance_id == live_id)] = CHILD_SCANS.replace(0);
                scans.set(measured);
                let graph = p.tx_child_graph.borrow();
                assert_eq!(graph.is_some(), warm_graph);
                if let Some(graph) = graph.as_ref() {
                    let slots = graph.children("note").unwrap();
                    assert_eq!(
                        slots[5001..5050]
                            .iter()
                            .map(std::sync::Arc::as_ref)
                            .collect::<Vec<_>>(),
                        block_ids.iter().map(String::as_str).collect::<Vec<_>>()
                    );
                    assert_eq!(graph.parent_slot("paste-49")?, ("note", 5049));
                }
                Ok(())
            })?;
            assert!(commit.is_some());
            assert_eq!(scans.get(), [1, 1]);
            assert_eq!(&page.unique_children("note")?[5001..5050], block_ids);
            assert!(page.tx_child_graph.borrow().is_none());
        }
        Ok(())
    }

    #[test]
    fn batch_paste_preserves_v1_bytes_remote_tree_and_same_ms_history() -> DocResult {
        for count in [1, 2, 50, 500] {
            for index in [0, 2, 4] {
                let mut batch = paste_page(4)?;
                let mut serial = paste_page(4)?;
                let mut peer = PageDocSession::new(batch.guid(), 2)?;
                let blocks = (0..count)
                    .map(|n| raw_paragraph(format!("new-{n}")))
                    .collect::<Vec<_>>();
                for page in [&mut batch, &mut serial] {
                    insert(page, 1, "B", 10)?;
                }
                let before = batch.read_page_snapshot_arc()?;
                peer.apply_remote_update_v1(&batch.encode_update_v1()?)?;
                let batched = batch
                    .structural_edit(10, |p| {
                        p.add_raw_blocks_at("note", index, blocks.clone(), 10)
                    })?
                    .unwrap();
                let sequential = serial
                    .structural_edit(10, |p| {
                        for (at, (id, flavour, version, props)) in (index..).zip(blocks.clone()) {
                            p.add_raw_block(
                                id,
                                flavour,
                                version,
                                props,
                                Some("note"),
                                Some(at),
                                10,
                            )?;
                        }
                        Ok(())
                    })?
                    .unwrap();
                assert_eq!(batched.update, sequential.update, "{count} at {index}");
                assert_eq!(batch.encode_update_v1()?, serial.encode_update_v1()?);
                let after = batch.read_page_snapshot_arc()?;
                peer.apply_remote_update_v1(&batched.update)?;
                assert_eq!(*after, peer.read_page_snapshot_uncached()?);
                assert_eq!(before.block("note").unwrap().children.len(), 4);
                assert_eq!(after.block("note").unwrap().children.len(), 4 + count);

                insert(&mut batch, 2, "C", 10)?;
                assert!(batch.undo()?.is_some());
                assert_eq!(batch.read_page_snapshot()?, *after);
                assert!(batch.undo()?.is_some());
                assert_eq!(batch.read_page_snapshot()?, *before);
                assert!(batch.redo()?.is_some());
                assert_eq!(batch.read_page_snapshot()?, *after);
                assert!(batch.redo()?.is_some());
                assert_eq!(batch.read_page_title()?.as_deref(), Some("ABC"));
            }
        }
        Ok(())
    }

    #[test]
    fn batch_paste_matches_serial_with_dirty_or_dangling_children() -> DocResult {
        for dirty in [
            Any::String("old-0".into()),
            Any::Integer(9),
            Any::String("orphan".into()),
            Any::String("new-0".into()),
            Any::String("new-1".into()),
        ] {
            let mut batch = paste_page(3)?;
            let mut serial = paste_page(3)?;
            for page in [&mut batch, &mut serial] {
                page.inner_mut().array_insert(
                    &children_target("note"),
                    1,
                    vec![SessionValue::Any(dirty.clone())],
                )?;
            }
            let blocks = vec![raw_paragraph("new-0"), raw_paragraph("new-1")];
            let batched = batch
                .structural_edit(10, |p| p.add_raw_blocks_at("note", 2, blocks.clone(), 10))?
                .unwrap();
            let sequential = serial
                .structural_edit(10, |p| {
                    for (at, (id, flavour, version, props)) in (2..).zip(blocks.clone()) {
                        p.add_raw_block(id, flavour, version, props, Some("note"), Some(at), 10)?;
                    }
                    Ok(())
                })?
                .unwrap();
            assert_eq!(batched.update, sequential.update, "{dirty:?}");
            assert_eq!(
                batch.encode_update_v1()?,
                serial.encode_update_v1()?,
                "{dirty:?}"
            );
            assert_eq!(
                batch.read_page_snapshot_uncached()?,
                serial.read_page_snapshot_uncached()?,
                "{dirty:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn batch_paste_rejects_invalid_input_before_any_live_write() -> DocResult {
        for case in [
            "duplicate",
            "existing",
            "property",
            "last value",
            "index",
            "overflow",
            "parent",
        ] {
            let mut page = paste_page(3)?;
            if case == "parent" {
                page.inner_mut().map_set(
                    &block_target("note"),
                    "sys:children".into(),
                    SessionValue::Any(Any::Integer(1)),
                )?;
            }
            let before = page.encode_update_v1()?;
            let sv = page.encode_state_vector_v1()?;
            let history = (page.can_undo(), page.can_redo());
            let blocks = || {
                let mut last = raw_paragraph(match case {
                    "duplicate" => "new-0",
                    "existing" => "old-2",
                    _ => "new-1",
                });
                if case == "property" {
                    last.3.push(("sys:id".into(), SessionValue::Any(Any::Null)));
                } else if case == "last value" {
                    last.3[0].1 = SessionValue::Text(vec![TextDeltaOp::Retain {
                        retain: 1,
                        format: None,
                    }]);
                }
                vec![raw_paragraph("new-0"), last]
            };
            let index = match case {
                "index" => 4,
                "overflow" => u64::MAX,
                _ => 1,
            };
            let live_id = page.instance_id;
            let result = page.structural_edit(10, |p| {
                assert_ne!(p.instance_id, live_id, "{case}");
                p.add_raw_blocks_at("note", index, blocks(), 10)
            });
            assert!(result.is_err(), "{case}");
            assert_eq!(page.encode_update_v1()?, before, "{case}");
            assert_eq!(page.encode_state_vector_v1()?, sv, "{case}");
            assert_eq!(page.tx_depth(), 0, "{case}");
            assert_eq!((page.can_undo(), page.can_redo()), history, "{case}");
        }
        Ok(())
    }

    fn grouped_insert(
        page: &mut PageDocSession,
        group: HistoryGroupId,
        at: usize,
        text: &str,
        time: u64,
    ) -> DocResult {
        assert!(
            page.structural_edit_checked(
                time,
                Some(group),
                |p| insert(p, at, text, time),
                |_, _| Ok(()),
            )?
            .is_some()
        );
        Ok(())
    }

    #[test]
    fn history_group_undo_and_redo_all_edits_across_capture_timeout() -> DocResult {
        let mut page = history_page()?;
        let group = HistoryGroupId::next();
        grouped_insert(&mut page, group, 1, "B", 2)?;
        grouped_insert(&mut page, group, 2, "C", 2000)?;
        assert_eq!(page.read_page_title()?.as_deref(), Some("ABC"));
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_page_title()?.as_deref(), Some("A"));
        assert!(!page.can_undo());
        assert!(page.redo()?.is_some());
        assert_eq!(page.read_page_title()?.as_deref(), Some("ABC"));
        assert!(!page.can_redo());
        Ok(())
    }

    #[test]
    fn history_group_starts_a_new_undo_step_after_a_user_edit_or_undo() -> DocResult {
        for (undo_first, resume_at, undo_titles) in [
            (false, None, &["ABC", "A"][..]),
            (false, Some(4), &["ABCD", "ABC", "A"]),
            (true, Some(1), &["A"]),
        ] {
            let mut page = history_page()?;
            let group = HistoryGroupId::next();
            grouped_insert(&mut page, group, 1, "B", 2)?;
            grouped_insert(&mut page, group, 2, "C", 3)?;
            if undo_first {
                assert!(page.undo()?.is_some());
                assert_eq!(page.read_page_title()?.as_deref(), Some("A"));
                assert!(page.can_redo());
            } else {
                insert(&mut page, 3, "D", 4)?;
            }
            assert!(!page.is_history_group_open(group));
            if let Some(at) = resume_at {
                grouped_insert(&mut page, group, at, "E", 5)?;
                assert!(!page.can_redo());
            }
            for title in undo_titles {
                assert!(page.undo()?.is_some());
                assert_eq!(page.read_page_title()?.as_deref(), Some(*title));
            }
            assert!(!page.can_undo());
        }
        Ok(())
    }

    #[test]
    fn history_group_failed_or_empty_last_edit_leaves_document_and_undo_intact() -> DocResult {
        for fails in [false, true] {
            let mut page = history_page()?;
            let group = HistoryGroupId::next();
            grouped_insert(&mut page, group, 1, "B", 2)?;
            grouped_insert(&mut page, group, 2, "C", 3)?;
            let before = page.encode_update_v1()?;
            let result = page.structural_edit_checked(
                1000,
                Some(group),
                |p| {
                    if fails {
                        insert(p, 3, "X", 1000)?;
                        return Err(DocError::InvalidState("Reject edit.".into()));
                    }
                    Ok(())
                },
                |_, _| Ok(()),
            );
            if fails {
                assert!(result.is_err());
            } else {
                assert!(result?.is_none());
            }
            assert_eq!(page.encode_update_v1()?, before);
            assert!(page.is_history_group_open(group));
            insert(&mut page, 3, "D", 1001)?;
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("ABC"));
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("A"));
            assert!(!page.can_undo());
        }
        Ok(())
    }

    #[test]
    fn history_group_keeps_adjacent_groups_separate_and_empty_edit_preserves_redo() -> DocResult {
        let mut page = history_page()?;
        let first_group = HistoryGroupId::next();
        let second_group = HistoryGroupId::next();
        grouped_insert(&mut page, first_group, 1, "B", 2)?;
        grouped_insert(&mut page, second_group, 2, "C", 3)?;
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_page_title()?.as_deref(), Some("AB"));
        assert!(
            page.structural_edit_checked(
                4,
                Some(HistoryGroupId::next()),
                |_| Ok(()),
                |_, _| Ok(()),
            )?
            .is_none()
        );
        assert!(page.redo()?.is_some());
        assert_eq!(page.read_page_title()?.as_deref(), Some("ABC"));
        for title in ["AB", "A"] {
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some(title));
        }
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn validation_replays_text_and_history_edits_without_rebuilding_shadow() -> DocResult {
        let mut page = page()?;
        page.structural_edit(2, |p| insert(p, 1, "B", 2))?;
        let shadow_id = page
            .validation_shadow
            .borrow()
            .as_ref()
            .expect("warm shadow after structural_edit")
            .page
            .instance_id();
        page.splice_editable_text("root", &[(2..2, "C")], 3)?;
        page.structural_edit(4, |p| insert(p, 3, "D", 4))?;
        assert_eq!(page.read_page_title()?.as_deref(), Some("ABCD"));
        assert_eq!(
            page.validation_shadow
                .borrow()
                .as_ref()
                .map(|s| s.page.instance_id()),
            Some(shadow_id)
        );
        assert!(page.undo()?.is_some());
        assert!(page.has_validation_shadow());
        assert_eq!(
            page.validation_shadow
                .borrow()
                .as_ref()
                .map(|s| s.page.instance_id()),
            Some(shadow_id)
        );
        page.untracked_edit(|p| {
            p.add_block("divider", BlockSpec::Divider, None, None, 0)
                .map(drop)
        })?;
        assert!(page.has_validation_shadow());
        assert_eq!(
            page.validation_shadow
                .borrow()
                .as_ref()
                .map(|s| s.page.instance_id()),
            Some(shadow_id)
        );
        assert!(page.redo()?.is_some());
        assert!(page.has_validation_shadow());
        assert_eq!(
            page.validation_shadow
                .borrow()
                .as_ref()
                .map(|s| s.page.instance_id()),
            Some(shadow_id)
        );
        page.structural_edit(5, |p| insert(p, 4, "E", 5))?;
        assert!(page.has_validation_shadow());
        assert_eq!(
            page.validation_shadow
                .borrow()
                .as_ref()
                .map(|s| s.page.instance_id()),
            Some(shadow_id)
        );
        assert_eq!(page.read_page_title()?.as_deref(), Some("ABCDE"));
        Ok(())
    }

    #[test]
    fn checked_edit_reads_fresh_database_and_title_after_warm_snapshot() -> DocResult {
        let mut page = page()?;
        page.structural_edit_checked(
            2,
            None,
            |p| insert(p, 1, "B", 2),
            |p, _| {
                let snapshot = p.read_page_snapshot()?;
                assert_eq!(snapshot.title(), "AB");
                assert!(snapshot.block("db").is_none());
                Ok(())
            },
        )?;
        assert!(page.validation_shadow.get_mut().is_some());
        let before = page.encode_update_v1()?;
        let result = page.structural_edit_checked(
            3,
            None,
            |p| {
                let db = BlockSpec::Database(DatabaseSpec::default());
                p.add_block("db", db, None, None, 3)?;
                insert(p, 2, "C", 3)?;
                Ok(())
            },
            |p, _| {
                let snapshot = p.read_page_snapshot()?;
                assert_eq!(snapshot.title(), "ABC");
                assert_eq!(
                    snapshot.block("db").map(|b| b.flavour.as_str()),
                    Some("affine:database")
                );
                Err(DocError::InvalidState("Database is read-only.".into()))
            },
        );
        assert!(result.is_err());
        assert!(page.validation_shadow.get_mut().is_none());
        assert_eq!(page.encode_update_v1()?, before);
        Ok(())
    }

    #[test]
    fn validation_failure_drops_shadow_and_keeps_live_document() -> DocResult {
        for panics in [false, true] {
            let mut page = page()?;
            page.structural_edit(2, |p| insert(p, 1, "B", 2))?;
            let before = page.encode_update_v1()?;
            let result = catch_unwind(AssertUnwindSafe(|| {
                page.structural_edit(3, |p| {
                    insert(p, 2, "X", 3)?;
                    assert!(!panics, "Test unwind");
                    Err(DocError::InvalidState("Reject edit.".into()))
                })
            }));
            assert!(matches!(result, Err(_) | Ok(Err(_))));
            assert_eq!(result.is_err(), panics);
            assert_eq!(page.tx_depth(), 0);
            assert_eq!(page.encode_update_v1()?, before);
            assert!(page.validation_shadow.get_mut().is_none());
            page.structural_edit(4, |p| insert(p, 2, "C", 4))?;
            assert_eq!(page.read_page_title()?.as_deref(), Some("ABC"));
        }
        Ok(())
    }

    fn spatial_page() -> DocResult<PageDocSession> {
        let mut page = page()?;
        page.add_block(
            "note",
            BlockSpec::Note {
                xywh: Some("[10,20,300,200]".into()),
            },
            Some("root"),
            None,
            1,
        )?;
        page.add_block("surf", BlockSpec::Surface, Some("root"), None, 1)?;
        page.add_surface_element(
            "surf",
            "shape-1",
            "a0",
            crate::schema::SurfaceElementSpec::Shape {
                shape_type: "rect".into(),
                xywh: "[40,50,120,80]".into(),
                seed: 7,
                filled: true,
                text: None,
            },
            1,
        )?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        assert!(!page.has_validation_shadow());
        Ok(page)
    }

    #[derive(Clone, Copy)]
    enum SingleWriteKind {
        BlockXywh,
        BlockRotate,
        SurfaceXywh,
        SurfaceRotate,
    }

    fn run_single_write(
        page: &mut PageDocSession,
        kind: SingleWriteKind,
        now_ms: u64,
    ) -> DocResult<super::PageCommit> {
        use y_octo::{Any, SessionValue};
        match kind {
            SingleWriteKind::BlockXywh => {
                page.set_block_xywh_undo_step("note", [110.0, 120.0, 300.0, 200.0], now_ms)
            }
            SingleWriteKind::BlockRotate => page.set_block_rotate_undo_step("note", 45.0, now_ms),
            SingleWriteKind::SurfaceXywh => page.set_surface_element_field_undo_step(
                "surf",
                "shape-1",
                "xywh",
                SessionValue::Any(Any::String(PageDocSession::format_xywh([
                    140.0, 150.0, 120.0, 80.0,
                ]))),
                now_ms,
            ),
            SingleWriteKind::SurfaceRotate => page.set_surface_element_field_undo_step(
                "surf",
                "shape-1",
                "rotate",
                SessionValue::Any(Any::Float64(30.0.into())),
                now_ms,
            ),
        }
    }

    #[test]
    fn single_map_set_undo_step_isolates_same_ms_typing_without_shadow() -> DocResult {
        for kind in [
            SingleWriteKind::BlockXywh,
            SingleWriteKind::BlockRotate,
            SingleWriteKind::SurfaceXywh,
            SingleWriteKind::SurfaceRotate,
        ] {
            let mut page = spatial_page()?;
            insert(&mut page, 1, "B", 100)?;
            assert!(run_single_write(&mut page, kind, 100)?.is_some());
            assert!(!page.has_validation_shadow());
            insert(&mut page, 2, "C", 100)?;

            assert_eq!(page.read_page_title()?.as_deref(), Some("ABC"));
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("AB"));
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("AB"));
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("A"));
            assert!(!page.can_undo());
        }
        Ok(())
    }

    #[test]
    fn single_map_set_undo_step_closes_open_history_group() -> DocResult {
        let mut page = spatial_page()?;
        let group = HistoryGroupId::next();
        grouped_insert(&mut page, group, 1, "B", 10)?;
        assert!(page.is_history_group_open(group));
        assert!(
            page.set_block_xywh_undo_step("note", [50.0, 60.0, 300.0, 200.0], 11)?
                .is_some()
        );
        assert!(!page.is_history_group_open(group));

        assert!(page.undo()?.is_some());
        assert_eq!(page.read_page_title()?.as_deref(), Some("AB"));
        assert!(page.undo()?.is_some());
        assert_eq!(page.read_page_title()?.as_deref(), Some("A"));
        assert!(!page.can_undo());
        Ok(())
    }

    #[test]
    fn single_map_set_undo_step_handles_nested_tracked_and_untracked_tx() -> DocResult {
        let mut page = spatial_page()?;
        let nested_commit = page.structural_edit(20, |p| {
            assert!(
                p.set_block_xywh_undo_step("note", [80.0, 90.0, 300.0, 200.0], 20)?
                    .is_none()
            );
            assert!(
                p.set_surface_element_field_undo_step(
                    "surf",
                    "shape-1",
                    "rotate",
                    y_octo::SessionValue::Any(y_octo::Any::Float64(15.0.into())),
                    20,
                )?
                .is_none()
            );
            Ok(())
        })?;
        assert!(nested_commit.is_some());

        let untracked_err =
            page.untracked_edit(|p| p.set_block_rotate_undo_step("note", 10.0, 30).map(drop));
        assert!(untracked_err.is_err());
        Ok(())
    }

    #[test]
    fn single_map_set_undo_step_missing_or_non_map_target_has_zero_side_effects() -> DocResult {
        use y_octo::{Any, SessionValue, TypePath, TypeTarget};
        for case in [
            "missing_block",
            "non_map_block",
            "missing_surface",
            "missing_element",
            "non_map_element",
        ] {
            let mut page = spatial_page()?;
            if case == "non_map_block" {
                page.inner_mut().map_set(
                    &TypeTarget::Path(TypePath::root("blocks")),
                    "scalar-block".into(),
                    SessionValue::Any(Any::String("bad".into())),
                )?;
            } else if case == "non_map_element" {
                page.inner_mut().map_set(
                    &TypeTarget::Path(
                        TypePath::root("blocks")
                            .key("surf")
                            .key("prop:elements")
                            .key("value"),
                    ),
                    "scalar-elem".into(),
                    SessionValue::Any(Any::String("bad".into())),
                )?;
            }
            page.session
                .clear_stack_history(page.undo_stack_id, true, true)?;
            let group = HistoryGroupId::next();
            grouped_insert(&mut page, group, 1, "B", 100)?;
            insert(&mut page, 2, "C", 200)?;

            let err = match case {
                "missing_block" => {
                    page.set_block_xywh_undo_step("missing", [1.0, 2.0, 3.0, 4.0], 10_000)
                }
                "non_map_block" => page.set_block_rotate_undo_step("scalar-block", 12.0, 10_000),
                "missing_surface" => page.set_surface_element_field_undo_step(
                    "missing-surf",
                    "shape-1",
                    "rotate",
                    SessionValue::Any(Any::Float64(12.0.into())),
                    10_000,
                ),
                "missing_element" => page.set_surface_element_field_undo_step(
                    "surf",
                    "missing-elem",
                    "rotate",
                    SessionValue::Any(Any::Float64(12.0.into())),
                    10_000,
                ),
                _ => page.set_surface_element_field_undo_step(
                    "surf",
                    "scalar-elem",
                    "rotate",
                    SessionValue::Any(Any::Float64(12.0.into())),
                    10_000,
                ),
            };
            assert!(err.is_err(), "{case}");

            // Clock and capture window stay intact so typing at 250 ms merges with 200 ms.
            insert(&mut page, 3, "D", 250)?;
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("AB"), "{case}");
            assert!(page.undo()?.is_some());
            assert_eq!(page.read_page_title()?.as_deref(), Some("A"), "{case}");
            assert!(!page.can_undo(), "{case}");
        }
        Ok(())
    }

    #[test]
    fn single_map_set_undo_step_matches_structural_edit_and_replays_warm_shadow() -> DocResult {
        let mut fast = spatial_page()?;
        let base_bytes = fast.encode_update_v1()?;
        let mut structural = spatial_page()?;

        let fast_commit = fast
            .set_block_xywh_undo_step("note", [200.0, 210.0, 300.0, 200.0], 50)?
            .unwrap();
        let structural_commit = structural
            .structural_edit(50, |p| {
                p.set_block_xywh("note", [200.0, 210.0, 300.0, 200.0], 50)
                    .map(drop)
            })?
            .unwrap();
        assert_eq!(fast_commit.update, structural_commit.update);
        assert!(!fast.has_validation_shadow());

        let mut peer_fast = PageDocSession::new(fast.guid(), 2)?;
        let mut peer_structural = PageDocSession::new(fast.guid(), 2)?;
        peer_fast.apply_remote_update_v1(&base_bytes)?;
        peer_structural.apply_remote_update_v1(&base_bytes)?;
        peer_fast.apply_remote_update_v1(&fast_commit.update)?;
        peer_structural.apply_remote_update_v1(&structural_commit.update)?;
        assert_eq!(
            peer_fast.encode_state_vector_v1()?,
            peer_structural.encode_state_vector_v1()?
        );
        assert_eq!(
            peer_fast.read_page_snapshot()?,
            peer_structural.read_page_snapshot()?
        );

        let fast_undo = fast.undo()?.unwrap();
        let structural_undo = structural.undo()?.unwrap();
        assert_eq!(fast_undo.update, structural_undo.update);
        let fast_redo = fast.redo()?.unwrap();
        let structural_redo = structural.redo()?.unwrap();
        assert_eq!(fast_redo.update, structural_redo.update);

        // Warm shadow receives queued delta and replays cleanly on the next structural_edit.
        fast.structural_edit(60, |p| insert(p, 1, "B", 60))?;
        assert!(fast.has_validation_shadow());
        assert!(
            fast.set_surface_element_field_undo_step(
                "surf",
                "shape-1",
                "rotate",
                y_octo::SessionValue::Any(y_octo::Any::Float64(60.0.into())),
                70,
            )?
            .is_some()
        );
        assert!(fast.has_validation_shadow());
        fast.structural_edit(80, |p| insert(p, 2, "C", 80))?;
        assert_eq!(fast.read_page_title()?.as_deref(), Some("ABC"));
        Ok(())
    }
}
