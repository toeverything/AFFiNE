use y_octo::SessionTxOrigin;

use super::{DocResult, PageCommit, PageDocSession};
use crate::DocError;

impl PageDocSession {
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

    pub(in crate::session) fn compound_edit(
        &mut self,
        now_ms: u64,
        start_capture: bool,
        close_capture_after: bool,
        apply: impl FnOnce(&mut Self) -> DocResult + Clone,
    ) -> DocResult<PageCommit> {
        // Validation consumes a copy. The live edit consumes the original closure.
        let mut apply = Some(apply);
        self.apply_compound_edit(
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
        )
    }

    #[inline(never)]
    fn apply_compound_edit(
        &mut self,
        now_ms: u64,
        start_capture: bool,
        close_capture_after: bool,
        apply: &mut dyn FnMut(&mut Self, bool) -> DocResult,
    ) -> DocResult<PageCommit> {
        if self.session.tx_depth() > 0 {
            apply(self, false)?;
            return Ok(None);
        }
        {
            let mut validation = Self::new(self.guid(), self.client_id())?;
            validation.apply_remote_update_v1(&self.encode_update_v1()?)?;
            // The private replica continues the source clock and never publishes its writes.
            validation.session.set_client(self.client_id());
            validation.session.begin_tx(SessionTxOrigin::Tracked)?;
            apply(&mut validation, true)?;
        }
        if start_capture {
            self.stop_capturing()?;
        }
        self.advance_time(now_ms);
        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        let result = apply(self, false);
        let commit = self.session.commit_tx();
        if close_capture_after {
            self.stop_capturing()?;
        }
        result?;
        Ok(self.record_commit(commit?))
    }
}
