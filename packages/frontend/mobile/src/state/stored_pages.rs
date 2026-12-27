//! Pages that the shell shows from the store before the workspace session holds them.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{MobileDocBlock, WorkspaceData};

/// Why the shell holds no content of a stored page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub(crate) enum PageLoad {
    /// The page has no local content yet, and the server owes it.
    Loading,
    /// Neither the store nor the server has the page.
    Missing,
    /// The store did not read, or its content is damaged.
    Failed,
}

/// Content of one stored page that a worker decoded.
#[derive(Clone, Debug)]
pub(crate) struct StoredPage {
    pub(crate) update: Vec<u8>,
    pub(crate) state_vector: Vec<u8>,
    pub(crate) blocks: Vec<MobileDocBlock>,
}

#[derive(Clone, Debug)]
struct StoredBase {
    /// CRDT cache revision of the stored bytes.
    rev: u64,
    state_vector: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StoredPages {
    /// The cached pages that came from the store and not from the session. Their bytes are no
    /// local edit. An edit on top of them goes to the session as the change after this state.
    bases: HashMap<String, StoredBase>,
    loads: BTreeMap<String, PageLoad>,
    /// The shown page and the pages of waiting commands. They stay in the session and the cache.
    needed: BTreeSet<String>,
}

impl StoredPages {
    /// The cache got other bytes of `doc_id`, so its load is over.
    pub(super) fn stored(&mut self, doc_id: &str) {
        self.loads.remove(doc_id);
    }

    /// The cache dropped `doc_id`.
    pub(super) fn dropped(&mut self, doc_id: &str) {
        self.bases.remove(doc_id);
    }
}

#[cfg_attr(target_family = "wasm", allow(dead_code))]
impl WorkspaceData {
    /// Show the stored content of `doc_id` until the session holds the page. Bytes that the
    /// shell already holds win. Returns whether the page shows now.
    pub(crate) fn show_stored_page(&mut self, doc_id: &str, page: StoredPage) -> bool {
        if self.doc_crdt_updates().contains_key(doc_id) {
            return false;
        }
        let Some(doc) = self.doc(doc_id) else {
            return false;
        };
        if doc.blocks.is_empty()
            && !page.blocks.is_empty()
            && let Some(doc) = self.doc_mut(doc_id)
        {
            doc.blocks = page.blocks;
        }
        let rev = self.set_doc_crdt_update(doc_id, page.update);
        self.revisions.pages.bases.insert(
            doc_id.to_owned(),
            StoredBase {
                rev,
                state_vector: page.state_vector,
            },
        );
        true
    }

    /// State vector of the stored content that the cached bytes of `doc_id` started from, while
    /// the session has not given its own.
    pub(crate) fn stored_page_base(&self, doc_id: &str) -> Option<&[u8]> {
        self.revisions
            .pages
            .bases
            .get(doc_id)
            .map(|base| base.state_vector.as_slice())
    }

    /// Whether the cached bytes of `doc_id` are the stored ones without an edit.
    pub(crate) fn is_stored_page_unedited(&self, doc_id: &str) -> bool {
        self.revisions
            .pages
            .bases
            .get(doc_id)
            .is_some_and(|base| Some(base.rev) == self.doc_crdt_revision(doc_id))
    }

    /// The cached bytes of `doc_id` come from the session now.
    pub(crate) fn settle_stored_page(&mut self, doc_id: &str) {
        self.revisions.pages.bases.remove(doc_id);
    }

    /// Drop the content of a page that the store holds. Its title, summary, and links stay.
    pub(crate) fn release_page(&mut self, doc_id: &str) {
        self.remove_doc_crdt_update(doc_id);
        self.previews.release_live(doc_id);
        if self.doc(doc_id).is_some_and(|doc| !doc.blocks.is_empty())
            && let Some(doc) = self.doc_mut(doc_id)
        {
            doc.blocks = Vec::new();
        }
    }

    pub(crate) fn needed_pages(&self) -> &BTreeSet<String> {
        &self.revisions.pages.needed
    }

    pub(crate) fn set_needed_pages(&mut self, needed: BTreeSet<String>) {
        self.revisions.pages.needed = needed;
    }

    pub(crate) fn page_load(&self, doc_id: &str) -> Option<PageLoad> {
        self.revisions.pages.loads.get(doc_id).copied()
    }

    /// Set or forget why `doc_id` has no content. A page with cached content has no such state.
    pub(crate) fn set_page_load(&mut self, doc_id: &str, load: Option<PageLoad>) {
        match load {
            Some(load) if !self.doc_crdt_updates().contains_key(doc_id) => {
                self.revisions.pages.loads.insert(doc_id.to_owned(), load);
            }
            _ => {
                self.revisions.pages.loads.remove(doc_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seed_showcase_state;
    use ui_i18n::Locale;
    use ui_tokens::ThemeMode;

    fn page(update: Vec<u8>) -> StoredPage {
        StoredPage {
            update,
            state_vector: vec![0],
            blocks: vec![MobileDocBlock::Paragraph {
                id: "p".into(),
                text: "stored".into(),
            }],
        }
    }

    #[test]
    fn stored_page_shows_only_without_cached_bytes_and_ends_its_load() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-20");
        let ws = state.active_workspace_mut();
        let id = ws.docs()[0].id.clone();
        ws.remove_doc_crdt_update(&id);
        ws.set_page_load(&id, Some(PageLoad::Loading));
        assert!(ws.show_stored_page(&id, page(vec![1])));
        assert_eq!(ws.page_load(&id), None);
        assert!(ws.is_stored_page_unedited(&id));

        // An edit keeps the base, and a late stored answer changes nothing.
        ws.set_doc_crdt_update(&id, vec![2]);
        assert!(!ws.is_stored_page_unedited(&id));
        assert_eq!(ws.stored_page_base(&id), Some(&[0][..]));
        assert!(!ws.show_stored_page(&id, page(vec![3])));
        assert_eq!(ws.doc_crdt_updates()[&id], [2]);
        ws.set_page_load(&id, Some(PageLoad::Failed));
        assert_eq!(ws.page_load(&id), None);
    }

    #[test]
    fn released_page_keeps_its_metadata_and_shows_again() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-20");
        let ws = state.active_workspace_mut();
        let id = ws.docs()[0].id.clone();
        ws.remove_doc_crdt_update(&id);
        assert!(ws.show_stored_page(&id, page(vec![1])));
        let (title, preview, edges) = {
            let doc = ws.doc(&id).unwrap();
            (
                doc.title.clone(),
                doc.body_preview.clone(),
                doc.outgoing_edges.clone(),
            )
        };
        ws.release_page(&id);
        assert!(!ws.doc_crdt_updates().contains_key(&id));
        assert_eq!(ws.stored_page_base(&id), None);
        let doc = ws.doc(&id).unwrap();
        assert!(doc.blocks.is_empty());
        assert_eq!(
            (&doc.title, &doc.body_preview, &doc.outgoing_edges),
            (&title, &preview, &edges)
        );
        assert!(ws.show_stored_page(&id, page(vec![1])));
        assert_eq!(ws.doc(&id).unwrap().blocks.len(), 1);
    }
}
