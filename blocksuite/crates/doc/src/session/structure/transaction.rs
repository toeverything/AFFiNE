use y_octo::{SessionCommit, SessionTxOrigin, TextAttributes, TypePath, TypeTarget};

use super::{DocResult, PageCommit, PageDocSession, SelectionSnapshot};
use crate::DocError;

type ValidationCheck<'a> =
    dyn FnMut(&PageDocSession, &SessionCommit<SelectionSnapshot>) -> DocResult + 'a;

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
    pub fn structural_edit_checked(
        &mut self,
        now_ms: u64,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
        check: impl FnOnce(&Self, &SessionCommit<SelectionSnapshot>) -> DocResult,
    ) -> DocResult<PageCommit> {
        if self.session.tx_depth() > 0 {
            return Err(DocError::InvalidState(
                "cannot check a structural edit inside an open transaction".into(),
            ));
        }
        let mut check = Some(check);
        self.compound_edit_with_origin(
            SessionTxOrigin::Tracked,
            now_ms,
            true,
            true,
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
        self.compound_edit_with_origin(
            SessionTxOrigin::Tracked,
            now_ms,
            start_capture,
            close_capture_after,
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
        self.compound_edit_with_origin(SessionTxOrigin::Untracked, 0, false, false, apply, None)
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

    fn compound_edit_with_origin(
        &mut self,
        origin: SessionTxOrigin,
        now_ms: u64,
        start_capture: bool,
        close_capture_after: bool,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
        check: Option<&mut ValidationCheck<'_>>,
    ) -> DocResult<PageCommit> {
        // Validation consumes a copy. The live edit consumes the original closure.
        let mut apply = Some(apply);
        self.apply_compound_edit(
            origin,
            now_ms,
            start_capture,
            close_capture_after,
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

    #[inline(never)]
    fn apply_compound_edit(
        &mut self,
        origin: SessionTxOrigin,
        now_ms: u64,
        start_capture: bool,
        close_capture_after: bool,
        apply: &mut dyn FnMut(&mut Self, bool) -> DocResult,
        check: Option<&mut ValidationCheck<'_>>,
    ) -> DocResult<PageCommit> {
        let untracked = matches!(origin, SessionTxOrigin::Untracked);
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
            apply(self, false)?;
            return Ok(None);
        }
        {
            let mut validation = Self::new(self.guid(), self.client_id())?;
            validation.apply_remote_update_v1(&self.encode_update_v1()?)?;
            // The private replica continues the source clock and never publishes its writes.
            validation.session.set_client(self.client_id());
            validation.session.begin_tx(origin.clone())?;
            validation.in_untracked_tx.set(untracked);
            let valid = apply(&mut validation, true);
            validation.in_untracked_tx.set(false);
            valid?;
            if let Some(check) = check
                && let Some(commit) = validation.session.commit_tx()?
            {
                check(&validation, &commit)?;
            }
        }
        if !untracked {
            if start_capture {
                self.stop_capturing()?;
            }
            self.advance_time(now_ms);
        }
        self.session.begin_tx(origin)?;
        self.in_untracked_tx.set(untracked);
        let result = apply(self, false);
        self.in_untracked_tx.set(false);
        let commit = self.session.commit_tx();
        let stop_result = if !untracked && close_capture_after {
            self.stop_capturing()
        } else {
            Ok(())
        };
        if result.is_err() || commit.is_err() || stop_result.is_err() {
            if self.session.tx_depth() == 0 {
                self.registration_order.get_mut().raw_mutation = true;
            }
            self.invalidate_after_inner_mut();
        }
        stop_result?;
        result?;
        let commit = commit?;
        if untracked {
            self.record_revision(commit.as_slice());
            Ok(commit)
        } else {
            Ok(self.record_commit(commit))
        }
    }
}
