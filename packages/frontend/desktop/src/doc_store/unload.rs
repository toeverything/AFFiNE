//! Release of page bodies that the bound replica session no longer keeps open.

use std::collections::BTreeSet;

use affine_client::WorkspaceSession;

use super::DesktopDocStore;

impl DesktopDocStore {
    /// Release the page bodies that `session` closed and that its durable store holds. The count
    /// of open pages is that of the session, which every window of the workspace shares. A page
    /// in `shown` and a page with a queued edit stay. The metadata of a released page stays, and
    /// its next view reads the content again. The pages are checked only after the session
    /// released one or the shown pages changed. Return true when a page left, so that the caller
    /// lets the editor directory drop its snapshots too.
    pub(crate) fn unload_cold_docs(
        &mut self,
        session: &WorkspaceSession,
        shown: &BTreeSet<String>,
    ) -> bool {
        let mark = session.doc_release_mark();
        if !self
            .active_writer()
            .is_some_and(|writer| writer.take_release(mark, shown))
        {
            return false;
        }
        let queued = self.queued_edit_docs();
        let cold: Vec<String> = self
            .docs
            .iter()
            .filter(|(id, entry)| {
                entry.is_hydrated()
                    && !shown.contains(*id)
                    && !queued.contains(*id)
                    && session.is_stored_doc_cold(id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &cold {
            self.docs.unload(id);
        }
        !cold.is_empty()
    }
}
