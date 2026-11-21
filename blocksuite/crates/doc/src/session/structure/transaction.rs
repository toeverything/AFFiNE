use y_octo::{
    SessionCommit, SessionOriginKind, SessionTxOrigin, TextAttributes, TypePath, TypeTarget,
};

use super::{DocResult, PageCommit, PageDocSession, SelectionSnapshot};
use crate::{
    DocError,
    session::{HistoryGroupId, ValidationShadow},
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

    use super::{DocError, DocResult, HistoryGroupId, PageDocSession};
    use crate::{
        schema::{BlockSpec, DatabaseSpec},
        session::validation_tests::{insert, page},
    };

    fn history_page() -> DocResult<PageDocSession> {
        let mut page = page()?;
        page.session
            .clear_stack_history(page.undo_stack_id, true, true)?;
        Ok(page)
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
    fn validation_replays_text_edits_and_rebuilds_after_undo_and_redo() -> DocResult {
        let mut page = page()?;
        page.structural_edit(2, |p| insert(p, 1, "B", 2))?;
        assert!(page.validation_shadow.get_mut().is_some());
        page.splice_editable_text("root", &[(2..2, "C")], 3)?;
        page.structural_edit(4, |p| insert(p, 3, "D", 4))?;
        assert_eq!(page.read_page_title()?.as_deref(), Some("ABCD"));
        assert!(page.undo()?.is_some());
        assert!(page.validation_shadow.get_mut().is_none());
        page.untracked_edit(|p| {
            p.add_block("divider", BlockSpec::Divider, None, None, 0)
                .map(drop)
        })?;
        assert!(page.validation_shadow.get_mut().is_some());
        assert!(page.redo()?.is_some());
        assert!(page.validation_shadow.get_mut().is_none());
        page.structural_edit(5, |p| insert(p, 4, "E", 5))?;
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
}
