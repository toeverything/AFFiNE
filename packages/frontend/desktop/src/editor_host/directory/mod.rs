//! Workspace catalog and editor-originated creation requests shared by the mounted panes.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
};

use affine_client::domain::CivilDate;
#[cfg(test)]
use affine_store::directory::DocMode;
use blocksuite_editor::directory::{
    DirectoryError, DocQueryPage, DocQueryRequest, EditorDocDisplay, EditorDocId, EditorDocMode,
    EditorDocPreview, EditorDocSummary, JournalDay, WorkspaceDocDirectory, surface_ref_owner,
};
use blocksuite_playground_doc::{
    read::{BlockContent, PageSnapshot},
    try_random_client_id,
};

use crate::workbench::DesktopShellView;

mod catalog_docs;
mod linked_create;
mod probes;
mod projected;
mod shown;
use catalog_docs::CatalogDocs;
use probes::Probes;
pub(super) use projected::{PageFolds, ProjectionRoot};

use crate::doc_store::DesktopDocStore;

struct CreateRequest {
    intent: String,
    doc: EditorDocSummary,
    update_v1: Option<Vec<u8>>,
    journal: Option<(String, JournalDay)>,
}

#[derive(Default)]
struct Catalog {
    docs: CatalogDocs,
    journal_dates: HashMap<String, EditorDocId>,
    meta_revision: Option<u64>,
    doc_cursor: Option<(u64, u64, u64)>,
    explicit_today: Option<CivilDate>,
    last_today: Option<CivilDate>,
    readonly: bool,
    store_readonly: bool,
    workspace_readonly: bool,
    now_ms: i64,
    pending: VecDeque<CreateRequest>,
    intents: HashMap<String, (EditorDocId, bool)>,
    probes: Probes,
    projected: projected::ProjectedReferences,
    scanned: HashMap<String, ShownReferences>,
    pending_synced: VecDeque<(Rc<str>, usize)>,
    visited_synced: HashSet<Rc<str>>,
    surface_references: HashSet<Rc<str>>,
    previous_targets: HashMap<String, HashSet<String>>,
    unreported_targets: HashMap<String, HashSet<String>>,
    /// Documents whose content changed at a [`DesktopDirectory::refresh_before_mount`], for the
    /// next [`DesktopDirectory::refresh`] to return.
    unreported: BTreeSet<String>,
    /// Documents whose display metadata (`mode`, `journal`, or `title`) changed since the last
    /// refresh, for mounted editors showing references to them.
    unreported_displays: BTreeSet<String>,
}

struct ShownReferences {
    instance_id: u64,
    revision: u64,
    synced: Vec<Rc<str>>,
    /// Targets of `vertical` linked cards, which preview the blocks of their target.
    vertical: Vec<Rc<str>>,
    unresolved_surfaces: Vec<Rc<str>>,
    has_surface_refs: bool,
    links: HashSet<String>,
}

#[derive(Clone)]
pub(super) struct DesktopDirectory {
    pub(super) workspace_id: String,
    catalog: Rc<RefCell<Catalog>>,
    mentions: Rc<RefCell<Option<affine_client::mention_members::MentionDirectory>>>,
}

/// Resolve `store`'s workspace directory and synchronize `today` without borrowing `&mut DesktopEditorHost`.
pub(super) fn resolve_workspace_directory<'a>(
    directories: &'a mut HashMap<String, DesktopDirectory>,
    readonly_workspaces: &HashSet<String>,
    today: &mut Option<CivilDate>,
    last_store_today: &mut Option<CivilDate>,
    store: &DesktopDocStore,
) -> &'a DesktopDirectory {
    let store_today = store.today();
    if store_today != *last_store_today {
        *last_store_today = store_today;
        *today = store_today;
    }
    let effective_today = today.or(store_today);
    let workspace_id = store.active_workspace().id.as_str();
    if !directories.contains_key(workspace_id) {
        directories.insert(
            workspace_id.to_owned(),
            DesktopDirectory::new(workspace_id.to_owned()),
        );
    }
    let directory = &directories[workspace_id];
    directory.set_workspace_readonly(readonly_workspaces.contains(workspace_id));
    directory.sync_today(effective_today);
    directory
}

impl DesktopDirectory {
    pub(super) fn new(workspace_id: String) -> Self {
        Self {
            workspace_id,
            catalog: Rc::default(),
            mentions: Rc::default(),
        }
    }

    pub(in crate::editor_host) fn set_mention_directory(
        &self,
        directory: Option<&affine_client::mention_members::MentionDirectory>,
    ) {
        let mut current = self.mentions.borrow_mut();
        let unchanged = match (current.as_ref(), directory) {
            (Some(current), Some(next)) => current.is_same(next),
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            *current = directory.cloned();
        }
    }

    pub(in crate::editor_host) fn mention_scope(
        &self,
    ) -> Option<(affine_client::mention_members::MentionScope, u64)> {
        self.mentions.borrow().as_ref()?.scope()
    }

    pub(super) fn set_workspace_readonly(&self, readonly: bool) {
        let mut catalog = self.catalog.borrow_mut();
        catalog.workspace_readonly = readonly;
        catalog.readonly = catalog.store_readonly || catalog.workspace_readonly;
    }

    #[cfg(test)]
    pub(in crate::editor_host) fn is_readonly(&self) -> bool {
        self.catalog.borrow().readonly
    }

    pub(super) fn sync_today(&self, today: Option<CivilDate>) {
        self.catalog.borrow_mut().explicit_today = today;
    }

    /// Release the published copy of this revision before the store patches its snapshot.
    pub(super) fn release_text_snapshot(&self, id: &str, instance: u64, revision: u64) {
        let mut catalog = self.catalog.borrow_mut();
        if catalog
            .docs
            .snapshots
            .get(id)
            .is_some_and(|(cached_instance, cached_rev, _)| {
                (*cached_instance, *cached_rev) == (instance, revision)
            })
        {
            catalog.docs.release_snapshot(id);
        }
    }

    /// Bring the catalog in line with `store`. Returns `(content_changed, display_changed)` since
    /// the last call, so mounted editors lay out updated cards and link icons again.
    pub(super) fn refresh_changes(
        &self,
        store: &DesktopDocStore,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut changed = self.read_store(store);
        let mut catalog = self.catalog.borrow_mut();
        changed.append(&mut catalog.unreported);
        let display_changed = std::mem::take(&mut catalog.unreported_displays);
        catalog.previous_targets = std::mem::take(&mut catalog.unreported_targets);
        (changed, display_changed)
    }

    /// Bring the catalog in line with `store`. Returns the IDs of the documents whose content
    /// changed since the last call, so that the editors that show them lay out again.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn refresh(&self, store: &DesktopDocStore) -> BTreeSet<String> {
        self.refresh_changes(store).0
    }

    /// Bring the catalog in line with `store` before an editor mounts a document, so that the
    /// first frame shows the documents that it loaded. The next [`Self::refresh`] returns the
    /// changes.
    pub(super) fn refresh_before_mount(&self, store: &DesktopDocStore) {
        let changed = self.read_store(store);
        self.catalog.borrow_mut().unreported.extend(changed);
    }

    /// Read the document list on a metadata change, and the snapshot and preview of every loaded
    /// document whose content changed. Returns the IDs of the documents whose content changed.
    fn read_store(&self, store: &DesktopDocStore) -> BTreeSet<String> {
        self.catalog.borrow_mut().read_store(store)
    }

    /// Load the known targets of the mounted documents and queue unresolved surface references.
    pub(super) fn load_shown_docs<'a>(
        &self,
        store: &mut DesktopDocStore,
        roots: impl Iterator<Item = ProjectionRoot<'a>> + Clone,
        cx: &ui::Context<DesktopShellView>,
    ) -> bool {
        let missing = self.load_known_docs(store, roots.clone().map(|root| root.doc_id));
        #[cfg(not(target_family = "wasm"))]
        let owner_loaded = {
            let mut missing = missing;
            self.probe_surfaces(store, &mut missing, cx)
        };
        #[cfg(target_family = "wasm")]
        let owner_loaded = {
            let _ = (missing, cx);
            false
        };
        self.load_projected_docs(store, roots) | owner_loaded
    }

    fn load_known_docs<'a>(
        &self,
        store: &mut DesktopDocStore,
        roots: impl IntoIterator<Item = &'a str, IntoIter: Clone>,
    ) -> HashSet<String> {
        let mut catalog = self.catalog.borrow_mut();
        let Catalog {
            scanned,
            probes,
            projected,
            pending_synced,
            visited_synced,
            surface_references,
            ..
        } = &mut *catalog;
        probes.begin_synced_pass();
        projected.has_surface_refs = false;
        let mut checked_stamp = false;
        let roots = roots.into_iter();
        let mut remaining_roots = roots.clone().enumerate();
        loop {
            let target;
            let (id, depth) = if let Some((index, root)) = remaining_roots.next() {
                if roots.clone().take(index).any(|earlier| earlier == root) {
                    continue;
                }
                (root, 0)
            } else if let Some((queued, depth)) = pending_synced.pop_front() {
                if roots.clone().any(|root| root == queued.as_ref())
                    || !visited_synced.insert(Rc::clone(&queued))
                {
                    continue;
                }
                target = queued;
                (target.as_ref(), depth)
            } else {
                break;
            };
            let Some(shown) = shown_references(scanned, store, id) else {
                continue;
            };
            projected.has_surface_refs |= shown.has_surface_refs;
            surface_references.extend(shown.unresolved_surfaces.iter().cloned());
            if depth < MAX_SYNCED_DEPTH {
                for target in &shown.synced {
                    if probes.load_synced_doc(store, &mut checked_stamp, target) {
                        pending_synced.push_back((Rc::clone(target), depth + 1));
                    }
                }
            }
            // A vertical card shows one level of its target and never loads further.
            for target in &shown.vertical {
                probes.load_synced_doc(store, &mut checked_stamp, target);
            }
        }

        visited_synced.clear();
        surface_references
            .drain()
            .filter(|reference| {
                !store.docs.values().any(|entry| {
                    entry.is_hydrated()
                        && !entry.meta.trashed
                        && surface_ref_owner(entry.snapshot(), None, reference).is_some()
                })
            })
            .map(|reference| reference.to_string())
            .collect()
    }

    /// Whether the document shows content or link metadata from a changed document.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn shows_any(
        &self,
        store: &DesktopDocStore,
        doc_id: &str,
        changed: &BTreeSet<String>,
    ) -> bool {
        self.shows_any_with_display(store, doc_id, changed, &BTreeSet::new())
    }

    /// Whether the document shows content from `content_changed` or links/embeds to `display_changed`.
    pub(super) fn shows_any_with_display(
        &self,
        store: &DesktopDocStore,
        doc_id: &str,
        content_changed: &BTreeSet<String>,
        display_changed: &BTreeSet<String>,
    ) -> bool {
        if content_changed.iter().all(|other| other == doc_id) && display_changed.is_empty() {
            return false;
        }
        let mut catalog = self.catalog.borrow_mut();
        if catalog
            .projected
            .shows_change(doc_id, content_changed, display_changed)
        {
            return true;
        }
        let Catalog {
            scanned,
            previous_targets,
            ..
        } = &mut *catalog;
        let mut visited = HashSet::new();
        let mut pending = VecDeque::from([(doc_id.to_owned(), 0)]);
        while let Some((id, depth)) = pending.pop_front() {
            if !visited.insert(id.clone()) {
                continue;
            }
            let Some(shown) = shown_references(scanned, store, &id) else {
                continue;
            };
            if shown
                .links
                .iter()
                .any(|target| display_changed.contains(target))
            {
                return true;
            }
            if shown.unresolved_surfaces.iter().any(|reference| {
                content_changed.iter().any(|other| {
                    other != doc_id
                        && other != &id
                        && (previous_targets
                            .get(other)
                            .is_some_and(|ids| ids.contains(reference.as_ref()))
                            || store.get_doc(other).is_some_and(|entry| {
                                entry.is_hydrated()
                                    && !entry.meta.trashed
                                    && surface_ref_owner(entry.snapshot(), None, reference)
                                        .is_some()
                            }))
                })
            }) {
                return true;
            }
            for target in &shown.synced {
                if target.as_ref() != doc_id && content_changed.contains(target.as_ref()) {
                    return true;
                }
                if depth < MAX_SYNCED_DEPTH {
                    pending.push_back((target.to_string(), depth + 1));
                }
            }
            // A vertical card shows the blocks of its target and the references in them.
            for target in shown.vertical.clone() {
                if (target.as_ref() != doc_id && content_changed.contains(target.as_ref()))
                    || shown_references(scanned, store, &target)
                        .is_some_and(|t| t.links.iter().any(|l| display_changed.contains(l)))
                {
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn has_pending_creates(&self) -> bool {
        !self.catalog.borrow().pending.is_empty()
    }
}

impl WorkspaceDocDirectory for DesktopDirectory {
    fn resolve_mention_user(
        &self,
        user_id: &str,
    ) -> blocksuite_editor::directory::MentionUserState {
        self.mentions.borrow().as_ref().map_or(
            blocksuite_editor::directory::MentionUserState::Unknown,
            |directory| directory.identity(user_id),
        )
    }

    fn search_members(
        &self,
        query: &str,
    ) -> Vec<blocksuite_editor::directory::EditorMemberSummary> {
        self.mentions
            .borrow()
            .as_ref()
            .map_or_else(Vec::new, |directory| directory.menu(query).members)
    }

    fn can_invite_members(&self) -> bool {
        self.mentions
            .borrow()
            .as_ref()
            .is_some_and(|dir| dir.can_invite())
    }

    fn member_search_loading(&self, query: &str) -> bool {
        self.mentions
            .borrow()
            .as_ref()
            .is_some_and(|dir| dir.menu_loading(query))
    }

    fn member_search_raw_count(&self, query: &str) -> usize {
        self.mentions
            .borrow()
            .as_ref()
            .map_or(0, |dir| dir.menu_raw_count(query))
    }

    fn member_search_has_more(&self, query: &str) -> bool {
        self.mentions
            .borrow()
            .as_ref()
            .is_some_and(|directory| directory.menu_has_more(query))
    }

    fn members_revision(&self) -> u64 {
        self.mentions
            .borrow()
            .as_ref()
            .map_or(0, |directory| directory.revision())
    }

    fn has_doc(&self, id: &EditorDocId) -> bool {
        self.catalog.borrow().docs.has_doc(id)
    }

    fn doc_presence(&self, id: &EditorDocId) -> blocksuite_editor::directory::DocPresence {
        self.catalog.borrow().docs.doc_presence(id)
    }

    fn query_linked_docs(&self, req: &DocQueryRequest) -> Result<DocQueryPage, DirectoryError> {
        self.catalog.borrow().docs.query_linked_docs(req)
    }

    fn rename_doc_title(
        &mut self,
        id: &EditorDocId,
        title: &str,
    ) -> Result<EditorDocSummary, DirectoryError> {
        // The editor applies this title to Y.Text and the shell projects that edit.
        let mut catalog = self.catalog.borrow_mut();
        let summary = catalog.docs.rename_doc_title(id, title)?;
        if let Some(request) = catalog
            .pending
            .iter_mut()
            .find(|request| request.doc.id == *id)
        {
            request.doc.title = summary.title.clone();
        }
        Ok(summary)
    }

    fn create_linked_doc(
        &mut self,
        title: &str,
        mode: EditorDocMode,
        intent_id: Option<&str>,
    ) -> Result<EditorDocSummary, DirectoryError> {
        self.create_linked_doc_inner(title, mode, intent_id, None)
    }

    fn seed_created_doc(
        &mut self,
        id: &EditorDocId,
        update_v1: Vec<u8>,
    ) -> Result<(), DirectoryError> {
        let mut catalog = self.catalog.borrow_mut();
        let request = catalog
            .pending
            .iter_mut()
            .find(|request| request.doc.id == *id)
            .ok_or_else(|| DirectoryError::NotFound(id.clone()))?;
        request.update_v1 = Some(update_v1.clone());
        // Cards that embed the new document show its content before the store has it.
        catalog.docs.seed_pending(id, &update_v1)
    }

    fn has_create_intent(&self, intent_id: &str) -> bool {
        self.catalog.borrow().intents.contains_key(intent_id)
    }

    fn is_create_intent_linked(&self, intent_id: &str) -> bool {
        self.catalog
            .borrow()
            .intents
            .get(intent_id)
            .is_some_and(|(_, linked)| *linked)
    }

    fn mark_create_intent_linked(&mut self, intent_id: &str) {
        if let Some((_, linked)) = self.catalog.borrow_mut().intents.get_mut(intent_id) {
            *linked = true;
        }
    }

    fn mark_doc_root_registered(&mut self, _id: &EditorDocId) {}

    fn doc_preview(&self, id: &EditorDocId) -> Option<EditorDocPreview> {
        self.catalog.borrow().docs.doc_preview(id)
    }

    fn doc_display(&self, id: &EditorDocId) -> Option<EditorDocDisplay> {
        self.catalog.borrow().docs.doc_display(id)
    }

    fn doc_snapshot(&self, id: &EditorDocId) -> Option<Arc<PageSnapshot>> {
        self.catalog.borrow().docs.doc_snapshot(id)
    }

    fn snapshot_doc_ids(&self) -> Vec<EditorDocId> {
        self.catalog.borrow().docs.snapshot_doc_ids()
    }

    fn ensure_journal_doc(
        &mut self,
        date: &str,
        relative: JournalDay,
    ) -> Result<EditorDocSummary, DirectoryError> {
        let title = format!("Journal {date}");
        self.create_linked_doc_inner(
            &title,
            EditorDocMode::Page,
            None,
            Some((date.to_string(), relative)),
        )
    }
}

/// The nesting depth to which synced cards show the content of their targets
/// (`MAX_SYNCED_RECURSION_DEPTH`).
const MAX_SYNCED_DEPTH: usize = 2;

fn surface_targets(snapshot: &PageSnapshot) -> impl Iterator<Item = &str> {
    snapshot
        .root
        .iter()
        .flat_map(|root| root.walk())
        .flat_map(|node| {
            let (frame, elements) = match &node.content {
                BlockContent::Frame { .. } => (Some(node.id.as_str()), [].as_slice()),
                BlockContent::Surface { elements, .. } => (None, elements.as_slice()),
                _ => (None, [].as_slice()),
            };
            frame.into_iter().chain(
                elements
                    .iter()
                    .filter(|element| !element.hidden)
                    .map(|element| element.id.as_str()),
            )
        })
}

fn remember_targets(
    previous: &mut HashMap<String, HashSet<String>>,
    id: &str,
    snapshot: &PageSnapshot,
) {
    let mut targets = surface_targets(snapshot).peekable();
    if targets.peek().is_some() {
        previous
            .entry(id.to_owned())
            .or_default()
            .extend(targets.map(str::to_owned));
    }
}

fn collect_rich_text_refs(
    text: &blocksuite_playground_doc::read::RichText,
    links: &mut HashSet<String>,
) {
    for op in &text.delta {
        if let y_octo::TextDeltaOp::Insert {
            format: Some(attrs),
            ..
        } = op
            && let Some(y_octo::Any::Object(obj)) = attrs.get("reference")
            && let Some(y_octo::Any::String(page_id)) = obj.get("pageId")
        {
            links.insert(page_id.clone());
        }
    }
}

fn shown_references<'a>(
    scanned: &'a mut HashMap<String, ShownReferences>,
    store: &DesktopDocStore,
    id: &str,
) -> Option<&'a ShownReferences> {
    let entry = store.get_doc(id).filter(|entry| entry.is_hydrated())?;
    let (instance_id, revision) = store.docs.projection_key(id, entry);
    if scanned
        .get(id)
        .is_none_or(|shown| shown.instance_id != instance_id || shown.revision != revision)
    {
        let snapshot = entry.snapshot();
        let mut shown = ShownReferences {
            instance_id,
            revision,
            synced: Vec::new(),
            vertical: Vec::new(),
            unresolved_surfaces: Vec::new(),
            has_surface_refs: false,
            links: HashSet::new(),
        };
        for node in snapshot.root.iter().flat_map(|root| root.walk()) {
            match &node.content {
                BlockContent::EmbedLinkedDoc { page_id, style, .. } => {
                    if style == "vertical" {
                        shown.vertical.push(Rc::from(page_id.as_str()));
                    }
                    shown.links.insert(page_id.clone());
                }
                BlockContent::EmbedSyncedDoc { page_id, .. } => {
                    shown.synced.push(Rc::from(page_id.as_str()));
                    shown.links.insert(page_id.clone());
                }
                BlockContent::Paragraph { text, .. } | BlockContent::List { text, .. } => {
                    collect_rich_text_refs(text, &mut shown.links);
                }
                BlockContent::Table(table) => {
                    for cell in table.cells.values() {
                        collect_rich_text_refs(&cell.text, &mut shown.links);
                    }
                }
                BlockContent::SurfaceRef { reference, .. } => {
                    shown.has_surface_refs = true;
                    if surface_ref_owner(snapshot, None, reference).is_none() {
                        shown.unresolved_surfaces.push(Rc::from(reference.as_str()));
                    }
                }
                _ => {}
            }
        }
        scanned.insert(id.to_owned(), shown);
    }
    scanned.get(id)
}

/// Replace the initial blocks that the store wrote for the new document `id` with the blocks of
/// `seed`, and queue the change for the connected session like an editor edit.
fn seed_store_doc(store: &mut DesktopDocStore, id: &str, seed: &[u8]) {
    let diff = store.get_doc(id).and_then(|entry| {
        let client_id = try_random_client_id().ok()?;
        entry
            .try_session()?
            .replace_blocks_update_v1(seed, client_id)
            .ok()
    });
    if let Some(diff) = diff {
        store.apply_remote_doc_update(id, &diff);
    }
}

#[cfg(test)]
mod display_tests;
#[cfg(test)]
mod synced_embed_tests;

#[cfg(test)]
mod tests {
    #![cfg(not(target_family = "wasm"))]

    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    use affine_client::{HostKind, SqliteWorkspaceStore, WorkspaceSession};
    use blocksuite_playground_doc::{
        read::{BlockNode, RichText},
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use playground::overlays::OverlayEvent;
    use ui_tokens::ThemeMode;
    use y_octo::{Any, TextAttributes, TextDeltaOp, TextInsert};

    use super::{probes::SqliteDiskStamp, *};
    use crate::{
        DesktopAppState,
        doc_store::{PendingUpdates, SessionWriter, merge_pending_updates},
        editor_host::tests::open_test_shell,
    };

    const DATE: &str = "2026-12-04";

    #[test]
    fn published_snapshot_and_shown_references_follow_a_mounted_text_edit() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let id = store.create_doc("Target", affine_store::directory::DocMode::Page, None, 1);
        store.append_paragraph(&id, "Excerpt", 2).unwrap();
        let body = store.append_paragraph(&id, "Body", 3).unwrap();
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        directory.refresh(&store);

        let before = store.get_doc(&id).unwrap();
        let address = Arc::as_ptr(before.snapshot());
        let mut editor = PageDocSession::new(&id, 314).unwrap();
        editor
            .apply_remote_update_v1(&before.try_session().unwrap().encode_update_v1().unwrap())
            .unwrap();
        let vector = editor.encode_state_vector_v1().unwrap();
        let cached_revision = {
            let mut catalog = directory.catalog.borrow_mut();
            shown_references(&mut catalog.scanned, &store, &id)
                .unwrap()
                .revision
        };

        editor.insert_text(&body, "prop:text", 0, "x", 4).unwrap();
        let update = editor.encode_diff_v1(&vector).unwrap();
        assert_eq!(
            store.apply_mounted_doc_update(&id, &update, &|instance, revision| {
                directory.release_text_snapshot(&id, instance, revision);
            }),
            Some(crate::doc_store::DocEditImpact::Editor),
        );
        assert_eq!(directory.refresh(&store), BTreeSet::from([id.clone()]));
        let published = directory.doc_snapshot(&EditorDocId::new(&id)).unwrap();
        assert_eq!(Arc::as_ptr(&published), address);
        assert_eq!(*published, editor.read_page_snapshot().unwrap());

        let mut cold = HashMap::new();
        let projected = shown_references(&mut cold, &store, &id).unwrap();
        let mut catalog = directory.catalog.borrow_mut();
        let cached = shown_references(&mut catalog.scanned, &store, &id).unwrap();
        assert_eq!(cached.revision, cached_revision);
        assert_eq!(cached.synced, projected.synced);
        assert_eq!(cached.vertical, projected.vertical);
        assert_eq!(cached.unresolved_surfaces, projected.unresolved_surfaces);
        assert_eq!(cached.links, projected.links);
    }

    #[test]
    fn catalog_normalizes_linked_doc_timestamps() {
        for (input, expected) in [
            (1_764_300_700, 1_764_300_700_000),
            (1_764_300_700_000, 1_764_300_700_000),
            (100, 100),
            (0, 0),
            (-1, 0),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, DATE);
            let store = &mut state.store;
            let id = store.views().visible.first().unwrap().clone();
            for entry in store.docs.values_mut() {
                entry.meta.updated_at_ms = input;
            }
            let directory = DesktopDirectory::new(store.active_workspace().id.clone());
            directory.refresh_changes(store);
            let entry = store.get_doc(&id).unwrap();
            let matches = directory
                .query_linked_docs(&DocQueryRequest::new(&entry.meta.title, 100))
                .unwrap();
            let summary = matches
                .items
                .iter()
                .find(|item| item.doc.id.as_str() == id)
                .unwrap();
            assert_eq!(summary.doc.updated_at_ms, expected);
            assert_eq!(
                directory
                    .doc_preview(&EditorDocId::new(&id))
                    .unwrap()
                    .updated_at_ms,
                expected,
            );
            assert_eq!(directory.catalog.borrow().now_ms, expected);
        }
    }

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    /// The complete state of a page `doc_id` titled `title` whose note holds `blocks`.
    fn page_update(doc_id: &str, title: &str, blocks: &[(&str, BlockSpec)]) -> Vec<u8> {
        let mut page = PageDocSession::new(doc_id, 31).unwrap();
        let root = BlockSpec::Page {
            title: title.into(),
        };
        page.add_block("seed-root", root, None, None, 0).unwrap();
        page.add_block(
            "seed-surface",
            BlockSpec::Surface,
            Some("seed-root"),
            None,
            1,
        )
        .unwrap();
        let note = BlockSpec::Note { xywh: None };
        page.add_block("seed-note", note, Some("seed-root"), None, 2)
            .unwrap();
        for (id, spec) in blocks {
            page.add_block(*id, spec.clone(), Some("seed-note"), None, 3)
                .unwrap();
        }
        page.encode_update_v1().unwrap()
    }

    fn texts(root: &BlockNode) -> Vec<String> {
        root.walk()
            .filter_map(|block| match &block.content {
                BlockContent::Paragraph { text, .. } => Some(text.plain.clone()),
                _ => None,
            })
            .collect()
    }

    /// A SQLite workspace whose session the store writes through, as the native host binds it.
    struct SqliteWorkspace {
        dir: PathBuf,
        sqlite: SqliteWorkspaceStore,
        session: Arc<Mutex<WorkspaceSession>>,
        pending: PendingUpdates,
    }

    impl SqliteWorkspace {
        async fn open(tag: &str, workspace: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("affine-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", workspace)
                .await
                .unwrap();
            let session = sqlite
                .load_workspace_session("user", 42, HostKind::Native, "", "", 1_000)
                .await
                .unwrap();
            Self {
                dir,
                sqlite,
                session: Arc::new(Mutex::new(session)),
                pending: PendingUpdates::default(),
            }
        }

        fn writer(&self, workspace: &str) -> SessionWriter {
            SessionWriter::new(workspace, self.session.clone(), self.pending.clone(), 1_010)
        }

        /// Write the queued edits to the file after the store dropped its writer, and open the
        /// file again read-only, as a cold start does.
        async fn reopen(self) -> (DesktopDocStore, PathBuf) {
            let mut session = Arc::into_inner(self.session).unwrap().into_inner().unwrap();
            merge_pending_updates(&self.pending, &mut session, 1_020).unwrap();
            let written = self
                .sqlite
                .flush_session_mutations(&mut session, None, 1_030)
                .await
                .unwrap();
            assert!(written > 0);
            let file = self.sqlite.storage().path().to_owned();
            self.sqlite.close().await;
            let (store, _) = crate::sqlite_loader::open_sqlite_workspace(file).unwrap();
            (store, self.dir)
        }
    }

    thread_local! {
        static COLD_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn record_cold_read() {
        COLD_READS.with(|count| count.set(count.get() + 1));
    }

    const SCALE_DOCS: usize = 72;
    const LAST_COLD_DOC: &str = "cold-0071";
    const BENCH_SCALE_DOCS: usize = 1_000;
    const SURFACE_TARGET: &str = "target-frame";

    async fn cold_workspace(
        tag: &str,
        root_blocks: &[(&str, BlockSpec)],
        cold_docs: usize,
        write_cold_content: bool,
    ) -> (DesktopDocStore, SqliteWorkspaceStore, PathBuf) {
        use affine_store::workspace_db::{PageIdSource, PendingDocUpdate, WorkspaceDb};

        let workspace = "directory-workspace";
        let dir = std::env::temp_dir().join(format!("affine-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sqlite = SqliteWorkspaceStore::open(&dir, "workspace", "local", workspace)
            .await
            .unwrap();
        let mut db = WorkspaceDb::new(workspace, "user", 30);
        db.initialize_meta().unwrap();
        db.create_page(PageIdSource::Explicit("open"), "Open", 1_000)
            .unwrap();
        let mut updates = vec![PendingDocUpdate {
            doc_id: "open".into(),
            update: page_update("open", "Open", root_blocks),
        }];
        for i in 0..cold_docs {
            let id = format!("cold-{i:04}");
            db.create_page(PageIdSource::Explicit(&id), &id, 1_000)
                .unwrap();
            if write_cold_content {
                let update = page_update(&id, &id, &[("line", paragraph("Cold text"))]);
                updates.push(PendingDocUpdate { doc_id: id, update });
            }
        }
        updates.push(PendingDocUpdate {
            doc_id: workspace.into(),
            update: db.root().encode_update_v1().unwrap(),
        });
        sqlite
            .storage()
            .push_updates_batch(&updates, None, 1_010)
            .await
            .unwrap();
        let (mut store, _) =
            crate::sqlite_loader::open_sqlite_workspace(sqlite.storage().path()).unwrap();
        assert!(store.ensure_doc_hydrated("open").unwrap());
        (store, sqlite, dir)
    }

    fn surface_reference() -> BlockSpec {
        BlockSpec::SurfaceRef {
            reference: SURFACE_TARGET.into(),
            ref_flavour: "affine:frame".into(),
            caption: String::new(),
        }
    }

    fn add_surface_target(page: &mut PageDocSession) {
        page.add_block(
            SURFACE_TARGET,
            BlockSpec::Frame {
                title: "Target frame".into(),
                xywh: Some("[0,0,640,360]".into()),
                presentation_index: None,
            },
            Some("seed-surface"),
            None,
            2_000,
        )
        .unwrap();
    }

    fn doc_edit(
        store: &DesktopDocStore,
        id: &str,
        client_id: u64,
        edit: impl FnOnce(&mut PageDocSession),
    ) -> Vec<u8> {
        let mut page = PageDocSession::new(id, client_id).unwrap();
        let bytes = store
            .get_doc(id)
            .unwrap()
            .try_session()
            .unwrap()
            .encode_update_v1()
            .unwrap();
        page.apply_remote_update_v1(&bytes).unwrap();
        let base = page.encode_state_vector_v1().unwrap();
        edit(&mut page);
        page.encode_diff_v1(&base).unwrap()
    }

    fn hydrated_count(store: &DesktopDocStore) -> usize {
        store
            .docs
            .values()
            .filter(|entry| entry.is_hydrated())
            .count()
    }

    #[tokio::test]
    async fn synced_card_retries_on_metadata_change_and_late_wal_commit() {
        let blocks = [(
            "synced",
            BlockSpec::EmbedSyncedDoc {
                page_id: "cold-0000".into(),
                caption: String::new(),
            },
        )];
        let (mut store, sqlite, dir) = cold_workspace("late-sync", &blocks, 1, false).await;
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let target = EditorDocId::new("cold-0000");
        COLD_READS.take();
        directory.load_known_docs(&mut store, ["open"]);
        let changed = directory.refresh(&store);
        assert!(store.get_doc(target.as_str()).unwrap().is_loading());
        assert_eq!(COLD_READS.take(), 1);
        assert!(!directory.shows_any(&store, "open", &changed));

        directory.load_known_docs(&mut store, ["open"]);
        assert_eq!(COLD_READS.take(), 0);
        assert!(directory.refresh(&store).is_empty());

        store.touch_meta();
        directory.load_known_docs(&mut store, ["open"]);
        assert_eq!(COLD_READS.take(), 1);
        assert!(directory.refresh(&store).is_empty());
        assert!(directory.doc_snapshot(&target).is_none());

        let revision = store.derived.meta_rev;
        let path = std::path::Path::new(sqlite.storage().path());
        let before = SqliteDiskStamp::read(path);
        let update = page_update(
            target.as_str(),
            "Late",
            &[("line", paragraph("Synced text"))],
        );
        sqlite
            .persist_doc_update(target.as_str(), &update, 2_000)
            .await
            .unwrap();
        let after = SqliteDiskStamp::read(path);
        assert!(
            before.database == after.database,
            "main database remains unchanged"
        );
        assert!(before.wal != after.wal && after.wal.is_some());
        assert_eq!(store.derived.meta_rev, revision);
        directory.load_known_docs(&mut store, ["open"]);
        let changed = directory.refresh(&store);
        assert!(directory.shows_any(&store, "open", &changed));
        let snapshot = directory.doc_snapshot(&target).unwrap();
        assert_eq!(texts(snapshot.root.as_ref().unwrap()), ["Synced text"]);
        assert!(directory.doc_preview(&target).unwrap().revision > 0);
        assert_eq!(COLD_READS.take(), 1);
        drop(store);
        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn dangling_surface_reference_keeps_cold_docs_cold_and_tracks_only_its_owner() {
        let blocks = [("reference", surface_reference())];
        let (mut store, sqlite, dir) =
            cold_workspace("surface-owners", &blocks, SCALE_DOCS, true).await;
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let mut missing = directory.load_known_docs(&mut store, ["open"]);
        assert_eq!(
            directory.finish_surface_probes(&mut store, &mut missing),
            SCALE_DOCS
        );
        directory.refresh(&store);
        assert_eq!(hydrated_count(&store), 1);
        assert_eq!(directory.snapshot_doc_ids().len(), 1);
        assert_eq!(
            directory.catalog.borrow().probes.surface_targets.len(),
            SCALE_DOCS
        );

        let mut missing = directory.load_known_docs(&mut store, ["open"]);
        assert_eq!(directory.finish_surface_probes(&mut store, &mut missing), 0);
        assert!(directory.refresh(&store).is_empty());
        assert_eq!(hydrated_count(&store), 1);

        assert!(store.ensure_doc_hydrated("cold-0000").unwrap());
        let edit = doc_edit(&store, "cold-0000", 32, |page| {
            page.add_block(
                "edit",
                paragraph("Unrelated"),
                Some("seed-note"),
                None,
                2_001,
            )
            .unwrap();
        });
        assert!(store.apply_remote_doc_update("cold-0000", &edit));
        let changed = directory.refresh(&store);
        assert_eq!(changed, BTreeSet::from(["cold-0000".into()]));
        assert!(!directory.shows_any(&store, "open", &changed));

        let revision = store.derived.meta_rev;
        const OWNER: &str = LAST_COLD_DOC;
        let owner_bytes = store
            .sqlite_backing
            .as_ref()
            .unwrap()
            .load_doc_update(OWNER)
            .unwrap()
            .unwrap();
        let mut page = PageDocSession::new(OWNER, 32).unwrap();
        page.apply_remote_update_v1(&owner_bytes).unwrap();
        let state_vector = page.encode_state_vector_v1().unwrap();
        add_surface_target(&mut page);
        let diff = page.encode_diff_v1(&state_vector).unwrap();
        sqlite
            .persist_doc_update(OWNER, &diff, 2_000)
            .await
            .unwrap();

        assert_eq!(store.derived.meta_rev, revision);
        let mut missing = directory.load_known_docs(&mut store, ["open"]);
        directory.finish_surface_probes(&mut store, &mut missing);
        let changed = directory.refresh(&store);
        assert_eq!(hydrated_count(&store), 3);
        assert_eq!(changed, BTreeSet::from([OWNER.into()]));
        assert!(directory.shows_any(&store, "open", &changed));
        let owner = directory.doc_snapshot(&EditorDocId::new(OWNER)).unwrap();
        assert!(surface_ref_owner(&owner, None, SURFACE_TARGET).is_some());

        let removal = doc_edit(&store, OWNER, 33, |page| {
            page.delete_block_subtree("seed-surface", SURFACE_TARGET, 2_002)
                .unwrap();
        });
        assert!(store.apply_remote_doc_update(OWNER, &removal));
        directory.refresh_before_mount(&store);
        let changed = directory.refresh(&store);
        assert!(directory.shows_any(&store, "open", &changed));
        let owner = directory.doc_snapshot(&EditorDocId::new(OWNER)).unwrap();
        assert!(surface_ref_owner(&owner, None, SURFACE_TARGET).is_none());
        assert!(!directory.shows_any(&store, "open", &directory.refresh(&store)));

        drop(store);
        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn open_reference_window(
        store: DesktopDocStore,
    ) -> (
        Rc<ui::HeadlessPlatform>,
        ui::ApplicationHandle,
        ui::WindowHandle<DesktopShellView>,
        ui::HeadlessWindow,
        f64,
    ) {
        let mut state = DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, DATE);
        state.sidebar.open = false;
        state.navigate_active_pane(crate::DesktopRoute::AllDocs);
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let start = ui::clock_now();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state_mut().open_doc_in_active_pane("open");
                    cx.notify();
                })
                .unwrap();
        });
        window.request_frame();
        let first_frame_ms = start.elapsed().as_secs_f64() * 1_000.0;
        (platform, app, handle, window, first_frame_ms)
    }

    #[tokio::test]
    async fn window_paints_before_cold_probes_and_refreshes_when_the_last_owner_arrives() {
        const OWNER: &str = LAST_COLD_DOC;
        let blocks = [("reference", surface_reference())];
        for has_owner in [false, true] {
            let tag = if has_owner {
                "window-last-owner"
            } else {
                "window-dangling"
            };
            let (store, sqlite, dir) = cold_workspace(tag, &blocks, SCALE_DOCS, true).await;
            if has_owner {
                let backing = store.sqlite_backing.as_ref().unwrap();
                let mut page = PageDocSession::new(OWNER, 32).unwrap();
                page.apply_remote_update_v1(&backing.load_doc_update(OWNER).unwrap().unwrap())
                    .unwrap();
                let base = page.encode_state_vector_v1().unwrap();
                add_surface_target(&mut page);
                sqlite
                    .persist_doc_update(OWNER, &page.encode_diff_v1(&base).unwrap(), 2_000)
                    .await
                    .unwrap();
            }
            COLD_READS.take();
            let (platform, app, handle, window, _) = open_reference_window(store);
            let read_pane = || {
                app.update(|cx| {
                    handle
                        .update(cx, |shell, _, cx| {
                            let state = shell.state();
                            let host = shell.editor_host();
                            let directory = &host.directories[&state.store.active_workspace().id];
                            let catalog = directory.catalog.borrow();
                            let editor = host.pane_entity(state.split.active().id).unwrap();
                            let layout = editor.read(cx).flow_layout().unwrap();
                            let title = layout.block("reference").unwrap().body.plain.clone();
                            (
                                hydrated_count(&state.store),
                                catalog.probes.surface_targets.len(),
                                catalog.probes.running,
                                title,
                            )
                        })
                        .unwrap()
                })
            };
            assert_eq!(read_pane(), (1, 0, true, "This Frame not available".into()));
            assert_eq!(COLD_READS.take(), 0);

            // The scheduler runs the same background task and shell callback as a desktop host.
            platform.run_until_parked();
            window.request_frame();
            platform.run_until_parked();
            let (hydrated, probed, running, title) = read_pane();
            assert_eq!(probed, SCALE_DOCS);
            assert_eq!(COLD_READS.take(), SCALE_DOCS);
            assert!(!running);
            if has_owner {
                assert_eq!((hydrated, title.as_str()), (2, "Target frame"));
            } else {
                assert_eq!((hydrated, title.as_str()), (1, "This Frame not available"));
            }

            drop((platform, app, handle, window));
            sqlite.close().await;
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn linked_graphic_surface_reference_loses_target_actions_when_deleted() {
        use playground::{
            HOME_PAGE_ID, PlaygroundView,
            overlays::{BlockToolbarSubmenu, EmbedToolbarAction},
        };
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions,
            point, px, size,
        };

        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = Application::with_platform(platform.clone())
            .run_embedded(|cx| playground::register_bundled_fonts(cx).unwrap());
        let handle = app.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                |_, cx| cx.new(PlaygroundView::new),
            )
            .unwrap()
        });
        let window = platform.windows().into_iter().next().unwrap();
        let frame = || {
            window.request_frame();
            platform.run_until_parked();
        };
        let opened = Rc::new(RefCell::new(None));
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let opened = Rc::clone(&opened);
                    view.set_open_doc_handler(move |request, _, _| {
                        opened.replace(Some(request));
                    });
                    view.edit_document(cx, |doc| {
                        let workspace = &mut doc.workspace;
                        workspace
                            .create_page("graphic-board", "Board", 2_000)
                            .unwrap();
                        let board = workspace.ensure_page("graphic-board").unwrap();
                        for (id, spec, parent, stamp) in [
                            (
                                "graphic-root",
                                BlockSpec::Page {
                                    title: "Board".into(),
                                },
                                None,
                                2_001,
                            ),
                            (
                                "graphic-surface",
                                BlockSpec::Surface,
                                Some("graphic-root"),
                                2_002,
                            ),
                            (
                                "graphic-text",
                                BlockSpec::EdgelessText {
                                    xywh: Some("[40,40,160,120]".into()),
                                },
                                Some("graphic-surface"),
                                2_003,
                            ),
                        ] {
                            board.add_block(id, spec, parent, None, stamp).unwrap();
                        }
                        workspace
                            .page_mut(HOME_PAGE_ID)
                            .unwrap()
                            .add_block(
                                "graphic-reference",
                                BlockSpec::SurfaceRef {
                                    reference: "graphic-text".into(),
                                    ref_flavour: "affine:edgeless-text".into(),
                                    caption: String::new(),
                                },
                                Some("showcase-note"),
                                Some(0),
                                2_004,
                            )
                            .unwrap();
                    })
                })
                .unwrap();
        });
        frame();
        let overlay = |event| {
            app.update(|cx| {
                handle
                    .update(cx, |view, window, cx| {
                        view.dispatch_overlay(event, window, cx)
                    })
                    .unwrap();
            });
            frame();
        };
        overlay(OverlayEvent::SelectBlock("graphic-reference".into()));
        let open_more = || {
            overlay(OverlayEvent::ToggleBlockSubmenu(
                BlockToolbarSubmenu::EmbedMore("graphic-reference".into()),
            ));
        };
        open_more();
        let inspect = || {
            app.update(|cx| {
                handle
                    .update(cx, |view, window, _| {
                        let layout = view.flow_layout().unwrap();
                        let height = layout
                            .block("graphic-reference")
                            .unwrap()
                            .body
                            .content_height();
                        let elements = &window.frame_snapshot().elements;
                        (
                            height,
                            elements.contains_key("overlay.embed_toolbar.open_menu_trigger"),
                            elements.contains_key("overlay.embed_toolbar.more.copy_link"),
                            elements.contains_key("overlay.embed_toolbar.more.delete"),
                        )
                    })
                    .unwrap()
            })
        };
        assert_eq!(inspect(), (160.0, true, true, true));
        overlay(OverlayEvent::EmbedToolbarAction {
            block_id: "graphic-reference".into(),
            action: EmbedToolbarAction::Open,
        });
        let request = opened.take().unwrap();
        assert_eq!(request.doc_id, "graphic-board");
        assert_eq!(request.element_ids, ["graphic-text"]);
        open_more();

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.edit_document(cx, |doc| {
                        doc.workspace
                            .page_mut("graphic-board")
                            .unwrap()
                            .delete_block_subtree("graphic-surface", "graphic-text", 2_005)
                            .unwrap();
                    })
                })
                .unwrap()
        });
        frame();
        assert_eq!(inspect(), (80.0, false, false, true));
    }

    #[tokio::test]
    #[ignore = "run on a dedicated benchmark machine"]
    async fn directory_sqlite_benchmark() {
        for sample in 0..5 {
            let blocks = [("reference", surface_reference())];
            let (mut edit_store, sqlite, dir) =
                cold_workspace("directory-bench", &blocks, BENCH_SCALE_DOCS, true).await;
            let directory = DesktopDirectory::new(edit_store.active_workspace().id.clone());
            directory.refresh(&edit_store);
            let mut edit_ms = 0.0;
            for edit in 0..50 {
                let update = doc_edit(&edit_store, "open", 40 + edit, |page| {
                    page.add_block(
                        &format!("edit-{edit}"),
                        paragraph("Edit text"),
                        Some("seed-note"),
                        None,
                        3_000 + edit,
                    )
                    .unwrap();
                });
                assert!(edit_store.apply_remote_doc_update("open", &update));
                let start = ui::clock_now();
                let changed = directory.read_store(&edit_store);
                edit_ms += start.elapsed().as_secs_f64() * 1_000.0;
                assert_eq!(changed, BTreeSet::from(["open".into()]));
            }
            drop(edit_store);
            let (store, _) =
                crate::sqlite_loader::open_sqlite_workspace(sqlite.storage().path()).unwrap();
            let (platform, app, handle, window, first_frame_ms) = open_reference_window(store);
            let (hydrated, snapshots) = app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let store = &shell.state().store;
                        let directory =
                            &shell.editor_host().directories[&store.active_workspace().id];
                        (hydrated_count(store), directory.snapshot_doc_ids().len())
                    })
                    .unwrap()
            });
            let start = ui::clock_now();
            platform.run_until_parked();
            let async_ms = start.elapsed().as_secs_f64() * 1_000.0;
            eprintln!(
                "directory sample {sample}: first_frame_ms={first_frame_ms:.3} async_ms={async_ms:.3} edit_ms={:.3} hydrated={hydrated} snapshots={snapshots}",
                edit_ms / 50.0
            );
            drop((platform, app, handle, window));
            sqlite.close().await;
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn seeded_linked_doc_keeps_its_blocks_and_card_snapshot_across_refresh_and_sqlite_reopen()
    {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let workspace = store.active_workspace().id.clone();
        let sqlite = SqliteWorkspace::open("seeded-doc", &workspace).await;
        store.bind_writer(sqlite.writer(&workspace));

        let mut directory = DesktopDirectory::new(workspace);
        directory.refresh(&store);
        let doc = directory
            .create_linked_doc("Moved", EditorDocMode::Page, None)
            .unwrap();
        let missing = EditorDocId::new("absent");
        assert_eq!(
            directory.seed_created_doc(&missing, Vec::new()),
            Err(DirectoryError::NotFound(missing))
        );
        let seed = page_update(
            doc.id.as_str(),
            "Moved",
            &[("seed-p", paragraph("Moved body"))],
        );
        directory.seed_created_doc(&doc.id, seed).unwrap();
        let card_shows_seed = |directory: &DesktopDirectory| {
            directory
                .doc_snapshot(&doc.id)
                .is_some_and(|snapshot| snapshot.block("seed-p").is_some())
        };
        let store_texts = |store: &DesktopDocStore| {
            let entry = store.get_doc(doc.id.as_str()).unwrap();
            let root = entry.snapshot().root.as_ref().unwrap();
            assert_eq!(root.id, "seed-root");
            texts(root)
        };
        assert!(card_shows_seed(&directory));
        directory.catalog.borrow_mut().meta_revision = None;
        directory.refresh(&store);
        assert!(card_shows_seed(&directory));
        assert!(directory.commit_creates(&mut store));
        assert_eq!(store_texts(&store), ["Moved body"]);
        directory.refresh(&store);
        assert!(card_shows_seed(&directory));

        store.unbind_writer();
        let (mut reopened, dir) = sqlite.reopen().await;
        reopened.ensure_doc_hydrated(doc.id.as_str()).unwrap();
        assert_eq!(store_texts(&reopened), ["Moved body"]);
        let cold = DesktopDirectory::new(reopened.active_workspace().id.clone());
        cold.refresh(&reopened);
        assert!(card_shows_seed(&cold));
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refresh_reads_a_loaded_doc_again_when_only_its_content_revision_moves() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        store.ensure_doc_hydrated("doc-sync").unwrap();
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let id = EditorDocId::new("doc-sync");
        directory.refresh(&store);
        assert!(directory.refresh(&store).is_empty(), "nothing changed");
        let preview = directory.doc_preview(&id).unwrap().revision;
        let (meta_rev, revision) = (
            store.derived.meta_rev,
            store.get_doc("doc-sync").unwrap().revision,
        );

        let entry = store.get_doc("doc-sync").unwrap();
        let mut writer = PageDocSession::new("doc-sync", 77).unwrap();
        writer
            .apply_remote_update_v1(&entry.try_session().unwrap().encode_update_v1().unwrap())
            .unwrap();
        let base = writer.encode_state_vector_v1().unwrap();
        let note = entry.note_id.clone();
        writer
            .add_block(
                "p-appended",
                paragraph("Appended line"),
                Some(&note),
                None,
                5_000,
            )
            .unwrap();
        let update = writer.encode_diff_v1(&base).unwrap();
        assert!(store.apply_remote_doc_update("doc-sync", &update));
        assert_eq!(store.derived.meta_rev, meta_rev, "a content edit only");
        assert!(store.get_doc("doc-sync").unwrap().revision > revision);

        assert_eq!(
            directory.refresh(&store),
            BTreeSet::from(["doc-sync".to_string()])
        );
        let snapshot = directory.doc_snapshot(&id).unwrap();
        assert_eq!(
            snapshot
                .block("p-appended")
                .map(|block| match &block.content {
                    BlockContent::Paragraph { text, .. } => text.plain.as_str(),
                    _ => "",
                }),
            Some("Appended line")
        );
        assert_ne!(directory.doc_preview(&id).unwrap().revision, preview);
        assert!(directory.refresh(&store).is_empty(), "nothing changed");
    }

    #[tokio::test]
    async fn surface_ref_owner_loads_cold_note_previews_and_tracks_their_changes() {
        check_cold_surface_ref_note_dependencies(false).await;
    }

    #[tokio::test]
    async fn surface_ref_block_link_reveal_loads_cold_note_dependencies() {
        check_cold_surface_ref_note_dependencies(true).await;
    }

    async fn check_cold_surface_ref_note_dependencies(collapsed: bool) {
        use affine_store::sqlite::SetBlob;

        const OWNER: &str = "cold-0000";
        const SYNCED: &str = "cold-0001";
        const VERTICAL: &str = "cold-0002";
        const LINKED: &str = "cold-0003";
        const UNRELATED: &str = "cold-0004";
        let (store, sqlite, dir) = cold_workspace(
            if collapsed {
                "surface-note-reveal"
            } else {
                "surface-note-dependencies"
            },
            &[("reference", surface_reference())],
            5,
            false,
        )
        .await;
        if collapsed {
            let update = doc_edit(&store, "open", 76, |page| {
                page.add_block(
                    "heading",
                    BlockSpec::Paragraph {
                        paragraph_type: blocksuite_playground_doc::schema::ParagraphType::H1,
                        text: "Section".into(),
                    },
                    Some("seed-note"),
                    Some(0),
                    20,
                )
                .unwrap();
                page.set_block_prop(
                    "heading",
                    "prop:collapsed",
                    y_octo::SessionValue::Any(Any::True),
                    21,
                )
                .unwrap();
            });
            sqlite
                .persist_doc_update("open", &update, 2_009)
                .await
                .unwrap();
        }
        let owner_seed = page_update(
            OWNER,
            "Board",
            &[
                (
                    "synced",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: SYNCED.into(),
                        caption: String::new(),
                    },
                ),
                (
                    "vertical",
                    BlockSpec::EmbedLinkedDoc {
                        page_id: VERTICAL.into(),
                        style: "vertical".into(),
                        caption: String::new(),
                    },
                ),
                (
                    "link",
                    BlockSpec::EmbedLinkedDoc {
                        page_id: LINKED.into(),
                        style: "horizontal".into(),
                        caption: String::new(),
                    },
                ),
            ],
        );
        let mut board = PageDocSession::new(OWNER, 77).unwrap();
        board.apply_remote_update_v1(&owner_seed).unwrap();
        add_surface_target(&mut board);
        board
            .set_block_prop(
                "seed-note",
                "prop:xywh",
                y_octo::SessionValue::Any(Any::String("[20,20,480,260]".into())),
                21,
            )
            .unwrap();
        board
            .add_block(
                "far-note",
                BlockSpec::Note {
                    xywh: Some("[950,0,500,300]".into()),
                },
                Some("seed-root"),
                None,
                21,
            )
            .unwrap();
        board
            .add_block(
                "far-synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: UNRELATED.into(),
                    caption: String::new(),
                },
                Some("far-note"),
                None,
                22,
            )
            .unwrap();
        sqlite
            .persist_doc_update(OWNER, &board.encode_update_v1().unwrap(), 2_010)
            .await
            .unwrap();
        for (id, source) in [(SYNCED, "synced-image"), (VERTICAL, "vertical-image")] {
            let update = page_update(
                id,
                id,
                &[(
                    "image",
                    BlockSpec::Image {
                        source_id: source.into(),
                        caption: String::new(),
                        width: 64.0,
                        height: 40.0,
                        xywh: None,
                    },
                )],
            );
            sqlite.persist_doc_update(id, &update, 2_011).await.unwrap();
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(2, 2, image::Rgba([40, 50, 60, 255]))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            sqlite
                .storage()
                .set_blob(SetBlob {
                    key: source.into(),
                    data: png.into_inner(),
                    mime: "image/png".into(),
                })
                .await
                .unwrap();
        }
        for id in [LINKED, UNRELATED] {
            sqlite
                .persist_doc_update(id, &page_update(id, id, &[("text", paragraph(id))]), 2_012)
                .await
                .unwrap();
        }
        assert!(!store.get_doc(OWNER).unwrap().is_hydrated());
        let workspace = store.active_workspace().id.clone();
        // The backing opened before the fixture added blobs. Reopen it with the current metadata.
        let (store, _) =
            crate::sqlite_loader::open_sqlite_workspace(sqlite.storage().path()).unwrap();
        let mut state = DesktopAppState::from_doc_store_in_memory(store, ThemeMode::Light, DATE);
        state.sidebar.open = false;
        state.open_doc_in_active_pane("open");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
        platform.run_until_parked();
        if collapsed {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        assert!(shell.state.store.get_doc(OWNER).unwrap().is_hydrated());
                        for id in [SYNCED, VERTICAL, UNRELATED] {
                            assert!(
                                !shell.state.store.get_doc(id).unwrap().is_hydrated(),
                                "{id}"
                            );
                        }
                        let editor = shell
                            .editor_host
                            .pane_entity(shell.state.split.active().id)
                            .unwrap();
                        editor.update(cx, |view, cx| {
                            assert!(!view.references_image_source("synced-image"));
                            view.reveal_linked_block("reference".into(), cx);
                        });
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            window.request_frame();
            platform.run_until_parked();
        }
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let directory = shell.editor_host.directories[&workspace].clone();
                    let editor = shell
                        .editor_host
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    let view = editor.read(cx);
                    assert_eq!(view.active_page_id(), Some("open"));
                    for source in ["synced-image", "vertical-image"] {
                        assert!(view.references_image_source(source), "{source}");
                        assert!(view.document().blobs.contains_key(source), "{source}");
                    }
                    let store = &mut shell.state.store;
                    for id in [OWNER, SYNCED, VERTICAL] {
                        assert!(store.get_doc(id).unwrap().is_hydrated(), "{id}");
                    }
                    assert!(!store.get_doc(UNRELATED).unwrap().is_hydrated());
                    for id in [SYNCED, VERTICAL] {
                        let update = doc_edit(store, id, 40, |page| {
                            page.add_block(
                                "new",
                                paragraph("Changed"),
                                Some("seed-note"),
                                None,
                                3_000,
                            )
                            .unwrap();
                        });
                        assert!(store.apply_remote_doc_update(id, &update));
                        let (content, display) = directory.refresh_changes(store);
                        assert!(
                            directory.shows_any_with_display(store, "open", &content, &display),
                            "{id}"
                        );
                    }
                    assert!(store.ensure_doc_hydrated(LINKED).is_ok());
                    let backing = store.sqlite_backing.take();
                    assert!(store.rename_doc(LINKED, "New title", 3_010));
                    store.sqlite_backing = backing;
                    let (_, display) = directory.refresh_changes(store);
                    assert_eq!(display, BTreeSet::from([LINKED.into()]));
                    assert!(directory.shows_any_with_display(
                        store,
                        "open",
                        &BTreeSet::new(),
                        &display
                    ));
                })
                .unwrap()
        });
        drop(app);
        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn cold_sqlite_parent_loads_and_renders_its_synced_child_without_opening_it() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let workspace = store.active_workspace().id.clone();
        let sqlite = SqliteWorkspace::open("synced-cold", &workspace).await;
        store.bind_writer(sqlite.writer(&workspace));
        let mut directory = DesktopDirectory::new(workspace.clone());
        directory.refresh(&store);
        let lines = ["Child line one", "Child line two", "Child line three"];
        let child = directory
            .create_linked_doc("Child", EditorDocMode::Page, None)
            .unwrap();
        let blocks: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(index, line)| (["c-1", "c-2", "c-3"][index], paragraph(line)))
            .collect();
        directory
            .seed_created_doc(&child.id, page_update(child.id.as_str(), "Child", &blocks))
            .unwrap();
        let parent = directory
            .create_linked_doc("Parent", EditorDocMode::Page, None)
            .unwrap();
        let card = BlockSpec::EmbedSyncedDoc {
            page_id: child.id.as_str().into(),
            caption: String::new(),
        };
        let parent_blocks = [("p-intro", paragraph("Parent intro")), ("synced", card)];
        directory
            .seed_created_doc(
                &parent.id,
                page_update(parent.id.as_str(), "Parent", &parent_blocks),
            )
            .unwrap();
        assert!(directory.commit_creates(&mut store));
        store.unbind_writer();

        let (reopened, dir) = sqlite.reopen().await;
        assert!(!reopened.get_doc(child.id.as_str()).unwrap().is_hydrated());
        let mut state = DesktopAppState::from_doc_store_in_memory(reopened, ThemeMode::Light, DATE);
        state.sidebar.open = false;
        state.open_doc_in_active_pane(parent.id.as_str());
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        for _ in 0..3 {
            window.request_frame();
            platform.run_until_parked();
        }
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let store = &shell.state.store;
                    assert!(store.get_doc(child.id.as_str()).unwrap().is_hydrated());
                    let host = shell.editor_host();
                    let snapshot = host.directories[&store.active_workspace().id]
                        .doc_snapshot(&child.id)
                        .unwrap();
                    assert_eq!(texts(snapshot.root.as_ref().unwrap()), lines);
                    let editor = host.pane_entity(shell.state.split.active().id).unwrap();
                    let layout = editor.read(cx).flow_layout().unwrap();
                    let card = layout.block("synced").unwrap();
                    // The fallback card without the child content is 50 px tall.
                    assert!(card.body.height > 3.0 * 24.0, "{}", card.body.height);
                })
                .unwrap();
        });
        if let Some(out) = std::env::var_os("DESKTOP_REFERENCE_EVIDENCE") {
            let out = PathBuf::from(out);
            std::fs::create_dir_all(&out).unwrap();
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().unwrap())
                    .unwrap()
            });
            image.save(out.join("synced-cold-parent.png")).unwrap();
        }
        drop((platform, app, handle, window));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn cold_page_loads_its_vertical_card_target_and_follows_its_body_edits() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let workspace = store.active_workspace().id.clone();
        let sqlite = SqliteWorkspace::open("vertical-cold", &workspace).await;
        store.bind_writer(sqlite.writer(&workspace));
        let mut directory = DesktopDirectory::new(workspace.clone());
        directory.refresh(&store);
        let child = directory
            .create_linked_doc("Child", EditorDocMode::Page, None)
            .unwrap();
        let child_blocks = [("c-1", paragraph("Child line one"))];
        directory
            .seed_created_doc(
                &child.id,
                page_update(child.id.as_str(), "Child", &child_blocks),
            )
            .unwrap();
        let parent = directory
            .create_linked_doc("Parent", EditorDocMode::Page, None)
            .unwrap();
        let card = BlockSpec::EmbedLinkedDoc {
            page_id: child.id.as_str().into(),
            style: "vertical".into(),
            caption: String::new(),
        };
        let parent_blocks = [("p-intro", paragraph("Parent intro")), ("card", card)];
        directory
            .seed_created_doc(
                &parent.id,
                page_update(parent.id.as_str(), "Parent", &parent_blocks),
            )
            .unwrap();
        assert!(directory.commit_creates(&mut store));
        store.unbind_writer();

        let (reopened, dir) = sqlite.reopen().await;
        assert!(!reopened.get_doc(child.id.as_str()).unwrap().is_hydrated());
        let mut state = DesktopAppState::from_doc_store_in_memory(reopened, ThemeMode::Light, DATE);
        state.sidebar.open = false;
        state.open_doc_in_active_pane(parent.id.as_str());
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let settle = || {
            for _ in 0..3 {
                window.request_frame();
                platform.run_until_parked();
            }
        };
        settle();
        // The card body and the pixels of its band in the window.
        let read_card = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let editor = shell
                            .editor_host()
                            .pane_entity(shell.state.split.active().id)
                            .unwrap();
                        let view = editor.read(cx);
                        let layout = view.flow_layout().unwrap();
                        let card = layout.block("card").unwrap();
                        let (origin, _) = view.canvas_rect(window);
                        let top = (f32::from(origin.y) + card.y).max(0.0) as u32;
                        let image = window.render_to_image().unwrap();
                        let band: Vec<_> = (top..(top + 390).min(image.height()))
                            .flat_map(|y| (0..image.width()).map(move |x| (x, y)))
                            .map(|(x, y)| *image.get_pixel(x, y))
                            .collect();
                        (card.body.clone(), band)
                    })
                    .unwrap()
            })
        };
        let child_id = child.id.as_str().to_owned();
        let hydrated = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell.state.store.get_doc(&child_id).unwrap().is_hydrated()
                })
                .unwrap()
        });
        assert!(hydrated, "showing the vertical card loads its cold target");
        let (before, band_before) = read_card();
        assert_eq!(before.height, 390.0);

        // An edit of the child body alone (title and mode unchanged) refreshes the preview.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let store = &mut shell.state.store;
                    let diff = doc_edit(store, &child_id, 77, |page| {
                        page.add_block(
                            "c-2",
                            paragraph("Child line two"),
                            Some("seed-note"),
                            None,
                            5_000,
                        )
                        .unwrap();
                    });
                    assert!(store.apply_remote_doc_update(&child_id, &diff));
                    cx.notify();
                })
                .unwrap();
        });
        settle();
        let (after, band_after) = read_card();
        assert!(!Rc::ptr_eq(&before, &after), "the card is laid out again");
        assert_ne!(band_before, band_after, "the preview shows the new line");
        drop((platform, app, handle, window));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn opening_a_doc_deep_in_a_cold_synced_chain_loads_its_own_synced_child() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let workspace = store.active_workspace().id.clone();
        let sqlite = SqliteWorkspace::open("synced-chain", &workspace).await;
        store.bind_writer(sqlite.writer(&workspace));
        let mut directory = DesktopDirectory::new(workspace.clone());
        directory.refresh(&store);
        // A -> B -> C -> D: each doc shows a synced card of the next doc. D shows three lines.
        let mut ids: Vec<EditorDocId> = Vec::new();
        for title in ["D", "C", "B", "A"] {
            let doc = directory
                .create_linked_doc(title, EditorDocMode::Page, None)
                .unwrap();
            let mut blocks = vec![("line", paragraph(&format!("{title} line")))];
            if let Some(next) = ids.last() {
                let card = BlockSpec::EmbedSyncedDoc {
                    page_id: next.as_str().into(),
                    caption: String::new(),
                };
                blocks.push(("synced", card));
            } else {
                blocks.extend([
                    ("two", paragraph("D line two")),
                    ("three", paragraph("D line three")),
                ]);
            }
            directory
                .seed_created_doc(&doc.id, page_update(doc.id.as_str(), title, &blocks))
                .unwrap();
            ids.push(doc.id);
        }
        assert!(directory.commit_creates(&mut store));
        store.unbind_writer();
        let [d, c, _, a] = [&ids[0], &ids[1], &ids[2], &ids[3]];

        let (reopened, dir) = sqlite.reopen().await;
        let mut state = DesktopAppState::from_doc_store_in_memory(reopened, ThemeMode::Light, DATE);
        state.sidebar.open = false;
        state.open_doc_in_active_pane(a.as_str());
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        for _ in 0..3 {
            window.request_frame();
            platform.run_until_parked();
        }
        let hydrated = |id: &EditorDocId| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        shell
                            .state
                            .store
                            .get_doc(id.as_str())
                            .unwrap()
                            .is_hydrated()
                    })
                    .unwrap()
            })
        };
        assert!(hydrated(c), "A shows C through B");
        assert!(!hydrated(d), "D is past the synced card depth of A");

        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.state.open_doc_in_active_pane(c.as_str());
                    cx.notify();
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        if let Some(out) = std::env::var_os("DESKTOP_REFERENCE_EVIDENCE") {
            let out = PathBuf::from(out);
            std::fs::create_dir_all(&out).unwrap();
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().unwrap())
                    .unwrap()
            });
            image.save(out.join("synced-chain-open-c.png")).unwrap();
        }
        assert!(hydrated(d), "C shows D");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let host = shell.editor_host();
                    let editor = host.pane_entity(shell.state.split.active().id).unwrap();
                    let layout = editor.read(cx).flow_layout().unwrap();
                    // The fallback card without the content of D is 50 px tall.
                    let card = layout.block("synced").unwrap();
                    assert!(card.body.height > 3.0 * 24.0, "{}", card.body.height);
                })
                .unwrap();
        });
        drop((platform, app, handle, window));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_remote_synced_card_in_a_shown_child_loads_its_cold_target_while_the_parent_stays_open()
     {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let workspace = store.active_workspace().id.clone();
        let sqlite = SqliteWorkspace::open("synced-remote", &workspace).await;
        store.bind_writer(sqlite.writer(&workspace));
        let mut directory = DesktopDirectory::new(workspace.clone());
        directory.refresh(&store);
        // A shows B, B shows only a line, and C is a cold doc of three lines.
        let lines = ["C line one", "C line two", "C line three"];
        let mut ids: Vec<EditorDocId> = Vec::new();
        for title in ["C", "B", "A"] {
            let doc = directory
                .create_linked_doc(title, EditorDocMode::Page, None)
                .unwrap();
            let blocks = match title {
                "C" => vec![
                    ("one", paragraph(lines[0])),
                    ("two", paragraph(lines[1])),
                    ("three", paragraph(lines[2])),
                ],
                "B" => vec![("line", paragraph("B line"))],
                _ => vec![(
                    "synced",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: ids[1].as_str().into(),
                        caption: String::new(),
                    },
                )],
            };
            directory
                .seed_created_doc(&doc.id, page_update(doc.id.as_str(), title, &blocks))
                .unwrap();
            ids.push(doc.id);
        }
        assert!(directory.commit_creates(&mut store));
        store.unbind_writer();
        let [c, b, a] = [&ids[0], &ids[1], &ids[2]];

        let (reopened, dir) = sqlite.reopen().await;
        let mut state = DesktopAppState::from_doc_store_in_memory(reopened, ThemeMode::Light, DATE);
        state.sidebar.open = false;
        state.open_doc_in_active_pane(a.as_str());
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let settle = || {
            for _ in 0..3 {
                window.request_frame();
                platform.run_until_parked();
            }
        };
        settle();
        // (B hydrated, C hydrated, height of the card of B in A)
        let read = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        let store = &shell.state.store;
                        let hydrated =
                            |id: &EditorDocId| store.get_doc(id.as_str()).unwrap().is_hydrated();
                        let host = shell.editor_host();
                        let editor = host.pane_entity(shell.state.split.active().id).unwrap();
                        let layout = editor.read(cx).flow_layout().unwrap();
                        let height = layout.block("synced").unwrap().body.height;
                        (hydrated(b), hydrated(c), height)
                    })
                    .unwrap()
            })
        };
        let (b_loaded, c_loaded, before) = read();
        assert!(b_loaded && !c_loaded, "A shows B, and no doc shows C");

        // A remote update adds a synced card of C to B. A does not change.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let store = &mut shell.state.store;
                    let a_revision = store.get_doc(a.as_str()).unwrap().revision;
                    let entry = store.get_doc(b.as_str()).unwrap();
                    let mut writer = PageDocSession::new(b.as_str(), 77).unwrap();
                    writer
                        .apply_remote_update_v1(
                            &entry.try_session().unwrap().encode_update_v1().unwrap(),
                        )
                        .unwrap();
                    let base = writer.encode_state_vector_v1().unwrap();
                    let card = BlockSpec::EmbedSyncedDoc {
                        page_id: c.as_str().into(),
                        caption: String::new(),
                    };
                    let note = entry.note_id.clone();
                    writer
                        .add_block("synced-c", card, Some(&note), None, 5_000)
                        .unwrap();
                    let update = writer.encode_diff_v1(&base).unwrap();
                    assert!(store.apply_remote_doc_update(b.as_str(), &update));
                    assert_eq!(store.get_doc(a.as_str()).unwrap().revision, a_revision);
                    cx.notify();
                })
                .unwrap();
        });
        settle();
        if let Some(out) = std::env::var_os("DESKTOP_REFERENCE_EVIDENCE") {
            let out = PathBuf::from(out);
            std::fs::create_dir_all(&out).unwrap();
            let image = app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.render_to_image().unwrap())
                    .unwrap()
            });
            image
                .save(out.join("synced-remote-grandchild.png"))
                .unwrap();
        }
        let (_, c_loaded, after) = read();
        assert!(c_loaded, "B shows C");
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let workspace = &shell.state.store.active_workspace().id;
                    let snapshot = shell.editor_host().directories[workspace]
                        .doc_snapshot(c)
                        .unwrap();
                    assert_eq!(texts(snapshot.root.as_ref().unwrap()), lines);
                })
                .unwrap();
        });
        // The card of C in the card of B shows three lines of C, not the 50 px fallback card.
        assert!(after - before > 3.0 * 24.0, "{before} -> {after}");
        drop((platform, app, handle, window));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn create_linked_doc_keeps_object_and_string_embeds_with_marks_across_sqlite_reopen() {
        let mark = |key: &str| Some(TextAttributes::from([(key.to_string(), Any::True)]));
        let object = Any::Object(Box::new(
            [
                ("type".to_string(), Any::String("mention".into())),
                ("id".to_string(), Any::String("u1".into())),
            ]
            .into_iter()
            .collect(),
        ));
        let insert = |insert, format| TextDeltaOp::Insert { insert, format };
        let delta = vec![
            insert(TextInsert::Text("A".into()), None),
            insert(TextInsert::Embed(vec![object]), mark("bold")),
            insert(TextInsert::Text("B".into()), mark("bold")),
            insert(
                TextInsert::Embed(vec![Any::String("inline-object".into())]),
                mark("italic"),
            ),
            insert(TextInsert::Text("Anchor".into()), mark("italic")),
        ];

        let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, DATE);
        state.sidebar.open = false;
        let workspace = state.store.active_workspace().id.clone();
        let sqlite = SqliteWorkspace::open("embed-move", &workspace).await;
        state.store.bind_writer(sqlite.writer(&workspace));
        state.open_doc_in_active_pane("doc-arch");
        let (platform, app, handle, window) = open_test_shell(state, 1440, 900);
        let frame = || {
            for _ in 0..3 {
                window.request_frame();
                platform.run_until_parked();
            }
        };
        frame();
        let editor = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap()
                })
                .unwrap()
        });
        let overlay = |event: OverlayEvent| {
            app.update(|cx| {
                handle
                    .update(cx, |_, window, cx| {
                        editor.update(cx, |view, cx| view.dispatch_overlay(event, window, cx));
                    })
                    .unwrap();
            });
            frame();
        };
        app.update(|cx| {
            editor.update(cx, |view, cx| {
                view.edit_document(cx, |doc| {
                    let page = doc.workspace.page_mut("doc-arch").unwrap();
                    page.add_block("embeds", paragraph(""), Some("note-arch"), Some(0), 9_000)
                        .unwrap();
                    page.apply_text_delta("embeds", "prop:text", &delta, 9_001)
                        .unwrap();
                });
            });
        });
        frame();
        overlay(OverlayEvent::SelectBlock("embeds".into()));
        overlay(OverlayEvent::Format(
            playground::overlays::FormatAction::CreateLinkedDoc,
        ));
        overlay(OverlayEvent::BookmarkApply);
        let moved_to = app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let store = &mut shell.state.store;
                    let arch = &store.get_doc("doc-arch").unwrap().snapshot();
                    assert!(arch.block("embeds").is_none(), "the paragraph moved");
                    let page_id = arch
                        .root
                        .iter()
                        .flat_map(|root| root.walk())
                        .find_map(|block| match &block.content {
                            BlockContent::EmbedLinkedDoc { page_id, .. } => Some(page_id.clone()),
                            _ => None,
                        })
                        .unwrap();
                    store.unbind_writer();
                    page_id
                })
                .unwrap()
        });
        drop((platform, app, handle, window, editor));

        let (mut reopened, dir) = sqlite.reopen().await;
        reopened.ensure_doc_hydrated(&moved_to).unwrap();
        let root = reopened
            .get_doc(&moved_to)
            .unwrap()
            .snapshot()
            .root
            .clone()
            .unwrap();
        let moved: Vec<&RichText> = root
            .walk()
            .filter_map(|block| match &block.content {
                BlockContent::Paragraph { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].delta, delta);
        drop(reopened);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn split_pane_cold_navigation_keeps_cached_cold_probes_with_zero_rescans() {
        let (store, sqlite, dir) = cold_workspace(
            "split-cold-nav",
            &[("reference", surface_reference())],
            SCALE_DOCS,
            true,
        )
        .await;
        COLD_READS.take();
        let (platform, app, handle, window, _) = open_reference_window(store);
        assert_eq!(COLD_READS.take(), 0);
        let inspect = || {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| {
                        let st = shell.state();
                        let directory =
                            &shell.editor_host().directories[&st.store.active_workspace().id];
                        (
                            st.store.derived.meta_rev,
                            hydrated_count(&st.store),
                            st.split.is_split(),
                            directory.catalog.borrow().probes.surface_targets.len(),
                        )
                    })
                    .unwrap()
            })
        };

        // Initial background drain probes all cold candidates once.
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
        platform.run_until_parked();
        assert_eq!(COLD_READS.take(), SCALE_DOCS);
        let (rev0, hydrated0, split0, cached0) = inspect();
        assert_eq!((hydrated0, split0, cached0), (1, false, SCALE_DOCS));

        // Open 3 unrelated cold documents in the right split pane, then revisit 2 warm ones.
        let steps = [
            ("cold-0000", true, 2),
            ("cold-0001", false, 3),
            ("cold-0002", false, 4),
            ("cold-0001", false, 4),
            ("cold-0002", false, 4),
        ];
        let mut prev_rev = rev0;
        for (idx, &(id, split_open, expected_hydrated)) in steps.iter().enumerate() {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        if split_open {
                            shell.state_mut().open_doc_in_split(id);
                        } else {
                            shell.state_mut().open_doc_in_active_pane(id);
                        }
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            platform.run_until_parked();
            window.request_frame();
            platform.run_until_parked();
            let reads = COLD_READS.take();
            let (rev, hydrated, is_split, cached) = inspect();
            assert!(is_split, "step {idx}: split pane remains active");
            assert_eq!(hydrated, expected_hydrated, "step {idx}: hydrated count");
            assert!(
                cached >= SCALE_DOCS - 3,
                "step {idx}: cached cold targets should not be wiped ({cached})"
            );
            if idx < 3 {
                assert!(
                    rev > prev_rev,
                    "step {idx}: summary hydration bumped meta_rev"
                );
            }
            assert_eq!(reads, 0, "step {idx}: zero extra cold probe reads");
            prev_rev = rev;
        }

        drop((platform, app, handle, window));
        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn sqlite_busy_read_retries_with_backoff_and_recovers_after_unlock() {
        use std::{
            io::{BufRead, BufReader},
            process::{Command, Stdio},
        };

        let blocks = [
            ("reference", surface_reference()),
            (
                "synced",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "cold-0000".into(),
                    caption: String::new(),
                },
            ),
        ];
        let (original, sqlite, dir) = cold_workspace("busy-read-retry", &blocks, 2, true).await;
        const OWNER: &str = "cold-0001";
        let backing = original.sqlite_backing.as_ref().unwrap();
        let mut page = PageDocSession::new(OWNER, 32).unwrap();
        page.apply_remote_update_v1(&backing.load_doc_update(OWNER).unwrap().unwrap())
            .unwrap();
        let base = page.encode_state_vector_v1().unwrap();
        add_surface_target(&mut page);
        sqlite
            .persist_doc_update(OWNER, &page.encode_diff_v1(&base).unwrap(), 2_000)
            .await
            .unwrap();

        let path = dir.join("backup.affine");
        let copy = Command::new("python3")
            .args([
                "-c",
                "import sys,sqlite3; a=sqlite3.connect(sys.argv[1]); b=sqlite3.connect(sys.argv[2]); a.backup(b); b.execute('PRAGMA journal_mode=DELETE'); b.close(); a.close()",
                sqlite.storage().path(),
                path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(copy.status.success(), "{copy:?}");

        let (mut store, _) = crate::sqlite_loader::open_sqlite_workspace_with_busy_timeout(
            &path,
            std::time::Duration::from_millis(50),
        )
        .unwrap();
        assert!(store.ensure_doc_hydrated("open").unwrap());
        let backing = store.sqlite_backing.clone().unwrap();
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let stamp = SqliteDiskStamp::read(&path);
        let generation = store.derived.meta_rev;

        let lock_db = || {
            let mut lock = Command::new("python3")
                .args([
                    "-u",
                    "-c",
                    "import sys,sqlite3; db=sqlite3.connect(sys.argv[1]); db.execute('BEGIN EXCLUSIVE'); print('locked'); sys.stdin.readline(); db.rollback(); db.close()",
                    path.to_str().unwrap(),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut ready = String::new();
            BufReader::new(lock.stdout.take().unwrap())
                .read_line(&mut ready)
                .unwrap();
            assert_eq!(ready.trim(), "locked");
            lock
        };

        // 1. Transient SQLITE_BUSY during lock must not permanently negative-cache candidates.
        let mut lock = lock_db();
        assert!(backing.load_doc_update(OWNER).is_err());
        COLD_READS.take();
        let mut miss = directory.load_known_docs(&mut store, ["open"]);
        assert_eq!(COLD_READS.take(), 1);
        let reads = directory.finish_surface_probes(&mut store, &mut miss);
        assert_eq!(reads, 2);
        assert_eq!(COLD_READS.take(), 2);
        assert_eq!(hydrated_count(&store), 1);
        assert_eq!(miss, HashSet::from([SURFACE_TARGET.into()]));
        drop(lock.stdin.take());
        assert!(lock.wait().unwrap().success());

        assert!(stamp == SqliteDiskStamp::read(&path));
        assert_eq!(generation, store.derived.meta_rev);

        // 2. Zero-write unlock recovers both the synced child and surface owner on refresh 0.
        for refresh in 0..3 {
            let mut miss = directory.load_known_docs(&mut store, ["open"]);
            let reads = directory.finish_surface_probes(&mut store, &mut miss);
            assert_eq!(hydrated_count(&store), 3, "refresh {refresh}");
            assert!(miss.is_empty(), "refresh {refresh}");
            if refresh == 0 {
                assert_eq!(reads, 1);
                assert_eq!(COLD_READS.take(), 2);
            } else {
                assert_eq!(reads, 0);
                assert_eq!(COLD_READS.take(), 0);
            }
        }

        drop((store, original));

        // 3. Long-lived SQLITE_BUSY locks back off across passes and still recover after unlock.
        let (mut backoff_store, _) = crate::sqlite_loader::open_sqlite_workspace_with_busy_timeout(
            &path,
            std::time::Duration::from_millis(50),
        )
        .unwrap();
        assert!(backoff_store.ensure_doc_hydrated("open").unwrap());
        let backoff_dir = DesktopDirectory::new(backoff_store.active_workspace().id.clone());
        let mut lock = lock_db();
        COLD_READS.take();
        for round in 1..=6 {
            let mut miss = backoff_dir.load_known_docs(&mut backoff_store, ["open"]);
            let reads = backoff_dir.finish_surface_probes(&mut backoff_store, &mut miss);
            let total_reads = COLD_READS.take();
            assert_eq!(hydrated_count(&backoff_store), 1);
            if matches!(round, 1 | 2 | 4) {
                assert_eq!(reads, 2, "round {round}");
                assert_eq!(total_reads, 3, "round {round}");
            } else {
                assert_eq!(reads, 0, "round {round} should back off");
                assert_eq!(total_reads, 0, "round {round} should back off");
            }
        }
        drop(lock.stdin.take());
        assert!(lock.wait().unwrap().success());

        // Round 7 is still in backoff; round 8 retries and recovers all 3 docs; round 9 does 0.
        for round in 7..=9 {
            let mut miss = backoff_dir.load_known_docs(&mut backoff_store, ["open"]);
            let reads = backoff_dir.finish_surface_probes(&mut backoff_store, &mut miss);
            let total_reads = COLD_READS.take();
            match round {
                7 => {
                    assert_eq!(reads, 0);
                    assert_eq!(total_reads, 0);
                    assert_eq!(hydrated_count(&backoff_store), 1);
                    assert_eq!(miss, HashSet::from([SURFACE_TARGET.into()]));
                }
                8 => {
                    assert_eq!(reads, 1);
                    assert_eq!(total_reads, 2);
                    assert_eq!(hydrated_count(&backoff_store), 3);
                    assert!(miss.is_empty());
                }
                _ => {
                    assert_eq!(reads, 0);
                    assert_eq!(total_reads, 0);
                    assert_eq!(hydrated_count(&backoff_store), 3);
                    assert!(miss.is_empty());
                }
            }
        }

        drop(backoff_store);
        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn in_flight_surface_batch_survives_unrelated_split_hydration() {
        let (store, sqlite, dir) = cold_workspace(
            "inflight-split-hydration",
            &[("reference", surface_reference())],
            SCALE_DOCS,
            true,
        )
        .await;
        COLD_READS.take();
        let (platform, app, handle, window, _) = open_reference_window(store);
        assert_eq!(COLD_READS.take(), 0);

        // Hydrate the last cold doc in a split pane while the first batch is still in flight.
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let directory = &shell.editor_host().directories
                        [&shell.state().store.active_workspace().id];
                    assert!(directory.catalog.borrow().probes.running);
                    shell.state_mut().open_doc_in_split(LAST_COLD_DOC);
                    cx.notify();
                })
                .unwrap();
        });
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();
        platform.run_until_parked();

        assert_eq!(COLD_READS.take(), SCALE_DOCS - 1);
        app.update(|cx| {
            handle
                .update(cx, |shell, _, _| {
                    let st = shell.state();
                    let directory =
                        &shell.editor_host().directories[&st.store.active_workspace().id];
                    let probes = &directory.catalog.borrow().probes;
                    assert!(!probes.running);
                    assert_eq!(hydrated_count(&st.store), 2);
                    assert_eq!(probes.surface_targets.len(), SCALE_DOCS - 1);
                })
                .unwrap();
        });

        drop((platform, app, handle, window));
        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "release A/B benchmark"]
    fn steady_frame_bench() {
        use crate::doc_store::{DocHydrationState, LiveDocEntry};

        for doc_count in [5_000usize, 10_000] {
            let mut store = DesktopDocStore::seed_showcase(DATE);
            let template_id = store.views().visible.first().unwrap().clone();
            let template = store.docs.get(&template_id).unwrap();
            let template_meta = template.meta.clone();
            let template_snapshot = template.snapshot().clone();
            let template_note = template.note_id.clone();
            let template_surface = template.surface_id.clone();

            store.docs.clear();
            for i in 0..doc_count {
                let id = format!("bench-{i:05}");
                let mut meta = template_meta.clone();
                meta.id = id.clone();
                meta.title = format!("Doc {i}");
                let session = PageDocSession::new(&id, 1 + i as u64).unwrap();
                let mut entry = LiveDocEntry::loaded(
                    meta,
                    session,
                    template_snapshot.clone(),
                    DocHydrationState::Hydrated,
                );
                entry.note_id = template_note.clone();
                entry.surface_id = template_surface.clone();
                entry.revision = 1;
                store.docs.insert(id, entry);
            }
            store.touch_meta();

            let directory = DesktopDirectory::new(store.active_workspace().id.clone());
            let _ = directory.refresh(&store);

            let start = ui::clock_now();
            for _ in 0..120 {
                directory.refresh_before_mount(&store);
            }
            let elapsed = start.elapsed();
            let total_ms = elapsed.as_secs_f64() * 1_000.0;
            let per_frame_us = (elapsed.as_secs_f64() * 1_000_000.0) / 120.0;
            eprintln!(
                "STEADY_BENCH docs={doc_count} frames=120 total_ms={total_ms:.3} per_frame_us={per_frame_us:.3}"
            );
        }
    }

    #[test]
    fn tier0_steady_frame_skips_doc_scan_and_preserves_readonly_and_pending() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let ws_id = store.active_workspace().id.clone();
        let mut directory = DesktopDirectory::new(ws_id.clone());
        let _ = directory.refresh(&store);

        let before_cursor = directory.catalog.borrow().doc_cursor;
        assert_eq!(before_cursor, Some(store.docs.cursor()));
        assert!(directory.read_store(&store).is_empty());

        store.set_workspace_frozen(Some(ws_id));
        assert!(directory.read_store(&store).is_empty());
        assert!(directory.catalog.borrow().readonly);
        store.set_workspace_frozen(None);
        assert!(directory.read_store(&store).is_empty());
        assert!(!directory.catalog.borrow().readonly);

        directory.set_workspace_readonly(true);
        assert!(directory.catalog.borrow().readonly);
        assert!(directory.read_store(&store).is_empty());
        assert!(
            directory.catalog.borrow().readonly,
            "workspace_readonly must survive read_store on a writable sqlite store"
        );
        assert!(
            directory
                .create_linked_doc("Blocked", EditorDocMode::Page, Some("intent-ro"))
                .is_err(),
            "linked doc creation must be rejected when workspace_readonly is true"
        );
        directory.set_workspace_readonly(false);
        assert!(!directory.catalog.borrow().readonly);
        let queued = directory
            .create_linked_doc("Queued", EditorDocMode::Page, Some("intent-ro-commit"))
            .expect("linked doc creation succeeds once workspace_readonly clears");
        directory.set_workspace_readonly(true);
        assert!(
            !directory.commit_creates(&mut store),
            "commit_creates must drop pending requests if workspace turns readonly before commit"
        );
        assert!(store.get_doc(queued.id.as_str()).is_none());
        assert!(
            directory.catalog.borrow().docs.get(&queued.id).is_none(),
            "dropped pending doc must be removed from catalog"
        );
        assert!(
            !directory
                .catalog
                .borrow()
                .intents
                .contains_key("intent-ro-commit"),
            "dropped create intent must not poison retries"
        );
        directory.set_workspace_readonly(false);
        let retried = directory
            .create_linked_doc("Queued", EditorDocMode::Page, Some("intent-ro-commit"))
            .expect("retrying same intent after writable restore succeeds");
        assert_eq!(retried.id, queued.id);
        assert!(directory.commit_creates(&mut store));
        assert!(store.get_doc(retried.id.as_str()).is_some());

        let doc_id = store.views().visible.first().unwrap().clone();
        let note_id = store
            .get_doc(&doc_id)
            .unwrap()
            .snapshot()
            .root
            .iter()
            .flat_map(|r| r.walk())
            .find(|n| matches!(n.content, BlockContent::Note { .. }))
            .unwrap()
            .id
            .clone();
        let update = doc_edit(&store, &doc_id, 99, |page| {
            page.add_block("p-tier0", paragraph("Updated"), Some(&note_id), None, 200)
                .unwrap();
        });
        assert!(store.apply_remote_doc_update(&doc_id, &update));
        directory.refresh_before_mount(&store);
        assert!(directory.read_store(&store).is_empty());
        assert!(directory.catalog.borrow().unreported.contains(&doc_id));
        let (changed, _) = directory.refresh_changes(&store);
        assert!(changed.contains(&doc_id));
    }

    #[test]
    fn unrelated_doc_changes_and_favorites_projection_preserve_snapshots_without_spurious_changed()
    {
        use crate::doc_store::{DesktopDocMeta, DocHydrationState, LiveDocEntry};
        use affine_store::directory::DocMode;

        let mut store = DesktopDocStore::seed_showcase(DATE);
        let (doc_a, doc_b) = {
            let views = store.views();
            let mut ids = views.visible.iter();
            (ids.next().unwrap().clone(), ids.next().unwrap().clone())
        };
        let note_a = store
            .get_doc(&doc_a)
            .unwrap()
            .snapshot()
            .root
            .iter()
            .flat_map(|r| r.walk())
            .find(|n| matches!(n.content, BlockContent::Note { .. }))
            .unwrap()
            .id
            .clone();
        let embed_update = doc_edit(&store, &doc_a, 71, |page| {
            page.add_block(
                "embed-b",
                BlockSpec::EmbedSyncedDoc {
                    page_id: doc_b.clone(),
                    caption: String::new(),
                },
                Some(&note_a),
                None,
                300,
            )
            .unwrap();
        });
        assert!(store.apply_remote_doc_update(&doc_a, &embed_update));

        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let _ = directory.refresh(&store);
        let snap_b_before = Arc::clone(
            &directory
                .catalog
                .borrow()
                .docs
                .snapshots
                .get(&doc_b)
                .unwrap()
                .2,
        );

        let mut session_c = PageDocSession::new("unrelated-c", 88).unwrap();
        let update_c = page_update("unrelated-c", "Doc C", &[("c-p", paragraph("Body C"))]);
        session_c.apply_remote_update_v1(&update_c).unwrap();
        let snapshot_c = session_c.read_page_snapshot().unwrap();
        let mut entry = LiveDocEntry::loaded(
            DesktopDocMeta {
                id: "unrelated-c".into(),
                title: "Doc C".into(),
                summary: String::new(),
                default_mode: DocMode::Page,
                page_width: None,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_date_ms: None,
                updated_at_ms: 0,
                outgoing_refs: Vec::new(),
            },
            session_c,
            snapshot_c.into(),
            DocHydrationState::Hydrated,
        );
        entry.revision = 1;
        store.docs.insert("unrelated-c".into(), entry);
        store.touch_meta();
        let changed = directory.read_store(&store);
        assert!(changed.contains("unrelated-c"));
        assert!(!changed.contains(&doc_a));
        assert!(!changed.contains(&doc_b));
        assert!(Arc::ptr_eq(
            &snap_b_before,
            &directory
                .catalog
                .borrow()
                .docs
                .snapshots
                .get(&doc_b)
                .unwrap()
                .2
        ));

        assert!(store.docs.remove("unrelated-c").is_some());
        store.touch_meta();
        let changed = directory.read_store(&store);
        assert!(!changed.contains(&doc_a));
        assert!(!changed.contains(&doc_b));
        assert!(Arc::ptr_eq(
            &snap_b_before,
            &directory
                .catalog
                .borrow()
                .docs
                .snapshots
                .get(&doc_b)
                .unwrap()
                .2
        ));

        for (id, entry) in store.docs.iter_mut() {
            if id == &doc_a {
                entry.meta.is_favorite = true;
            }
        }
        let changed = directory.read_store(&store);
        assert!(changed.is_empty());
        assert!(Arc::ptr_eq(
            &snap_b_before,
            &directory
                .catalog
                .borrow()
                .docs
                .snapshots
                .get(&doc_b)
                .unwrap()
                .2
        ));
    }

    #[tokio::test]
    async fn same_id_same_revision_replacement_reloads_shown_refs_before_read_store_and_updates_snapshot()
     {
        use crate::doc_store::DocMap;

        let initial_blocks = [
            (
                SURFACE_TARGET,
                BlockSpec::Frame {
                    title: "Old Frame".into(),
                    xywh: Some("[0,0,100,100]".into()),
                    presentation_index: None,
                },
            ),
            (
                "sync-0",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "cold-0000".into(),
                    caption: String::new(),
                },
            ),
        ];
        let (mut store, sqlite, dir) =
            cold_workspace("p1-2-replace", &initial_blocks, 4, true).await;
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        directory.load_known_docs(&mut store, ["open"]);
        let _ = directory.refresh(&store);
        assert!(store.get_doc("cold-0000").unwrap().is_hydrated());
        assert!(!store.get_doc("cold-0001").unwrap().is_hydrated());

        let fixed_revision = store.get_doc("open").unwrap().revision;
        let make_replacement = |client_id: u64, blocks: &[(&str, BlockSpec)], title: &str| {
            let mut session = PageDocSession::new("open", client_id).unwrap();
            let update = page_update("open", title, blocks);
            session.apply_remote_update_v1(&update).unwrap();
            let snapshot = session.read_page_snapshot().unwrap();
            (session, snapshot)
        };

        // 1. remove + insert at the same revision
        let (session_1, snapshot_1) = make_replacement(
            41,
            &[(
                "sync-1",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "cold-0001".into(),
                    caption: String::new(),
                },
            )],
            "Replaced 1",
        );
        let mut entry_1 = store.docs.remove("open").unwrap();
        entry_1.replace_session(session_1);
        entry_1.set_snapshot(snapshot_1.into());
        entry_1.revision = fixed_revision;
        store.docs.insert("open".into(), entry_1);

        directory.load_known_docs(&mut store, ["open"]);
        assert!(store.get_doc("cold-0001").unwrap().is_hydrated());
        let (changed, _) = directory.refresh_changes(&store);
        assert!(changed.contains("open"));
        assert!(
            directory
                .catalog
                .borrow()
                .previous_targets
                .get("open")
                .is_some_and(|set| set.contains(SURFACE_TARGET))
        );

        // 2. *docs.get_mut("open") = new_entry at the same revision
        let (session_2, snapshot_2) = make_replacement(
            42,
            &[
                (
                    SURFACE_TARGET,
                    BlockSpec::Frame {
                        title: "Old Frame 2".into(),
                        xywh: Some("[0,0,100,100]".into()),
                        presentation_index: None,
                    },
                ),
                (
                    "sync-2",
                    BlockSpec::EmbedSyncedDoc {
                        page_id: "cold-0002".into(),
                        caption: String::new(),
                    },
                ),
            ],
            "Replaced 2",
        );
        let entry_2 = {
            let old = store.docs.get("open").unwrap();
            let mut entry = crate::doc_store::LiveDocEntry::loaded(
                old.meta.clone(),
                session_2,
                snapshot_2.into(),
                old.hydration,
            );
            entry.note_id = old.note_id.clone();
            entry.surface_id = old.surface_id.clone();
            entry.revision = fixed_revision;
            entry
        };
        *store.docs.get_mut("open").unwrap() = entry_2;

        directory.load_known_docs(&mut store, ["open"]);
        assert!(store.get_doc("cold-0002").unwrap().is_hydrated());
        let (changed, _) = directory.refresh_changes(&store);
        assert!(changed.contains("open"));

        // 3. Bucket swap replacing "open" at the same revision
        let (session_3, snapshot_3) = make_replacement(
            43,
            &[(
                "sync-3",
                BlockSpec::EmbedSyncedDoc {
                    page_id: "cold-0003".into(),
                    caption: String::new(),
                },
            )],
            "Replaced 3",
        );
        let mut replacement = Some((session_3, snapshot_3));
        let mut swapped = DocMap::new();
        for (id, mut entry) in std::mem::take(&mut store.docs) {
            if id == "open"
                && let Some((session, snapshot)) = replacement.take()
            {
                entry.replace_session(session);
                entry.set_snapshot(snapshot.into());
                entry.revision = fixed_revision;
            }
            swapped.insert(id, entry);
        }
        store.docs = swapped;

        directory.load_known_docs(&mut store, ["open"]);
        assert!(store.get_doc("cold-0003").unwrap().is_hydrated());
        let (changed, _) = directory.refresh_changes(&store);
        assert!(changed.contains("open"));
        assert!(
            directory
                .catalog
                .borrow()
                .previous_targets
                .get("open")
                .is_some_and(|set| set.contains(SURFACE_TARGET))
        );

        sqlite.close().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bucket_swap_with_same_meta_rev_rebuilds_directory_metadata_and_reuses_preserved_snapshots() {
        use crate::doc_store::DocMap;

        let mut store = DesktopDocStore::seed_showcase(DATE);
        let (doc_a, doc_b) = {
            let views = store.views();
            let mut ids = views.visible.iter();
            (ids.next().unwrap().clone(), ids.next().unwrap().clone())
        };
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let _ = directory.refresh(&store);
        let snap_b_before = Arc::clone(
            &directory
                .catalog
                .borrow()
                .docs
                .snapshots
                .get(&doc_b)
                .unwrap()
                .2,
        );

        let mut swapped = DocMap::new();
        for (id, mut entry) in std::mem::take(&mut store.docs) {
            if id == doc_a {
                entry.meta.title = "Bucket Swapped Title".into();
            }
            swapped.insert(id, entry);
        }
        store.docs = swapped;

        let changed = directory.read_store(&store);
        assert!(!changed.contains(&doc_b));
        assert!(Arc::ptr_eq(
            &snap_b_before,
            &directory
                .catalog
                .borrow()
                .docs
                .snapshots
                .get(&doc_b)
                .unwrap()
                .2
        ));
        assert_eq!(
            directory
                .catalog
                .borrow()
                .docs
                .get(&EditorDocId::new(&doc_a))
                .unwrap()
                .title,
            "Bucket Swapped Title"
        );
    }

    #[test]
    fn failed_hydration_after_document_loading_advances_cursor_and_refreshes_directory() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let doc_id = store.views().visible.first().unwrap().clone();
        let directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let _ = directory.refresh(&store);
        let before_cursor = store.docs.cursor();

        if let Some(entry) = store.docs.get_mut(&doc_id) {
            entry.hydration = crate::doc_store::DocHydrationState::Unchecked;
        }
        let _ = directory.refresh(&store);
        let mid_cursor = store.docs.cursor();
        assert!(mid_cursor.1 > before_cursor.1);

        let result = store.hydrate_doc(&doc_id, None);
        assert!(result.is_err());
        assert!(store.docs.cursor().1 > mid_cursor.1);
        assert!(store.get_doc(&doc_id).unwrap().is_loading());
        let changed = directory.read_store(&store);
        assert!(changed.is_empty());
        assert_eq!(
            directory.catalog.borrow().doc_cursor,
            Some(store.docs.cursor())
        );
    }

    #[test]
    fn comment_mutation_without_meta_rev_syncs_snapshot_without_clearing_locally_renamed_title() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let (renamed_id, other_id) = {
            let views = store.views();
            let mut ids = views.visible.iter();
            (ids.next().unwrap().clone(), ids.next().unwrap().clone())
        };
        let mut directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let _ = directory.refresh(&store);
        let meta_rev_before = store.derived.meta_rev;

        directory
            .rename_doc_title(&EditorDocId::new(&renamed_id), "Locally Renamed")
            .unwrap();
        let other_note_id = store
            .get_doc(&other_id)
            .unwrap()
            .snapshot()
            .root
            .iter()
            .flat_map(|r| r.walk())
            .find(|n| matches!(n.content, BlockContent::Note { .. }))
            .unwrap()
            .id
            .clone();
        let update = doc_edit(&store, &other_id, 55, |page| {
            page.add_block(
                "comment-block",
                paragraph("Comment text"),
                Some(&other_note_id),
                None,
                500,
            )
            .unwrap();
        });
        assert!(store.apply_remote_doc_update(&other_id, &update));
        assert_eq!(store.derived.meta_rev, meta_rev_before);

        let changed = directory.refresh(&store);
        assert!(changed.contains(&other_id));
        assert_eq!(
            directory
                .catalog
                .borrow()
                .docs
                .get(&EditorDocId::new(&renamed_id))
                .unwrap()
                .title,
            "Locally Renamed"
        );
    }

    #[test]
    fn ensure_journal_doc_recreates_fresh_doc_after_trashing_previous_journal() {
        let mut store = DesktopDocStore::seed_showcase(DATE);
        let mut directory = DesktopDirectory::new(store.active_workspace().id.clone());
        let _ = directory.refresh(&store);

        let first = directory
            .ensure_journal_doc("2026-12-20", JournalDay::Future)
            .expect("create initial journal");
        assert!(directory.commit_creates(&mut store));
        let _ = directory.refresh(&store);
        let first_entry = store.get_doc(first.id.as_str()).expect("first in store");
        assert!(!first_entry.meta.trashed);
        assert_eq!(first_entry.meta.journal_date.as_deref(), Some("2026-12-20"));

        assert!(store.trash_doc(first.id.as_str(), 900_000));
        let _ = directory.refresh(&store);

        let recreated = directory
            .ensure_journal_doc("2026-12-20", JournalDay::Future)
            .expect("recreate journal after trash");
        assert_ne!(
            recreated.id, first.id,
            "trashing a journal must not reuse its old deterministic doc id"
        );
        assert!(directory.commit_creates(&mut store));
        let _ = directory.refresh(&store);
        let second_entry = store
            .get_doc(recreated.id.as_str())
            .expect("recreated journal in store");
        assert!(!second_entry.meta.trashed);
        assert_eq!(
            second_entry.meta.journal_date.as_deref(),
            Some("2026-12-20")
        );
    }

    #[test]
    fn ensure_journal_doc_applies_journal_template_and_fallbacks() {
        use crate::doc_store::TemplateDocSettings;
        use blocksuite_playground_doc::read::BlockContent;

        let mut store = DesktopDocStore::seed_showcase(DATE);
        let j_tpl = store.create_doc("Journal Template", DocMode::Page, None, 100);
        store.append_paragraph(&j_tpl, "Daily focus:", 101);
        assert!(store.set_doc_is_template(&j_tpl, true));

        let p_tpl = store.create_doc("Page Template", DocMode::Page, None, 102);
        store.append_paragraph(&p_tpl, "Default page:", 103);
        assert!(store.set_doc_is_template(&p_tpl, true));

        let body_texts = |store: &DesktopDocStore, doc_id: &str| -> Vec<String> {
            store
                .get_doc(doc_id)
                .and_then(|e| e.snapshot().root.as_ref())
                .into_iter()
                .flat_map(|r| r.children.iter())
                .filter(|c| c.is_page_visible_note())
                .flat_map(|c| c.walk())
                .filter_map(|n| match &n.content {
                    BlockContent::Paragraph { text, .. } if !text.plain.is_empty() => {
                        Some(text.plain.clone())
                    }
                    _ => None,
                })
                .collect()
        };

        let cases = [
            (
                "2026-12-21",
                TemplateDocSettings {
                    enable_page_template: false,
                    page_template_id: None,
                    journal_template_id: Some(j_tpl.clone()),
                },
                false,
                vec!["Daily focus:".to_string()],
            ),
            (
                "2026-12-22",
                TemplateDocSettings {
                    enable_page_template: true,
                    page_template_id: Some(p_tpl.clone()),
                    journal_template_id: Some(j_tpl.clone()),
                },
                false,
                vec!["Daily focus:".to_string()],
            ),
            (
                "2026-12-23",
                TemplateDocSettings {
                    enable_page_template: true,
                    page_template_id: Some(p_tpl.clone()),
                    journal_template_id: None,
                },
                false,
                vec!["Default page:".to_string()],
            ),
            (
                "2026-12-24",
                TemplateDocSettings {
                    enable_page_template: false,
                    page_template_id: Some(p_tpl.clone()),
                    journal_template_id: None,
                },
                false,
                Vec::new(),
            ),
            (
                "2026-12-25",
                TemplateDocSettings {
                    enable_page_template: false,
                    page_template_id: None,
                    journal_template_id: None,
                },
                false,
                Vec::new(),
            ),
            (
                "2026-12-26",
                TemplateDocSettings {
                    enable_page_template: true,
                    page_template_id: Some(p_tpl.clone()),
                    journal_template_id: Some("missing-template".into()),
                },
                false,
                Vec::new(),
            ),
            (
                "2026-12-27",
                TemplateDocSettings {
                    enable_page_template: true,
                    page_template_id: Some(p_tpl.clone()),
                    journal_template_id: Some(j_tpl.clone()),
                },
                true,
                Vec::new(),
            ),
        ];

        for (date, settings, trash_journal_tpl, expected_texts) in cases {
            assert!(store.set_template_settings(settings));
            if trash_journal_tpl {
                assert!(store.trash_doc(&j_tpl, 200));
            }
            let mut directory = DesktopDirectory::new(store.active_workspace().id.clone());
            let _ = directory.refresh(&store);

            let created = directory
                .ensure_journal_doc(date, JournalDay::Future)
                .expect("ensure_journal_doc");
            let repeated = directory
                .ensure_journal_doc(date, JournalDay::Future)
                .expect("idempotent ensure_journal_doc");
            assert_eq!(
                repeated.id, created.id,
                "must reuse existing journal for {date}"
            );

            assert!(directory.commit_creates(&mut store));
            let _ = directory.refresh(&store);
            let after_commit = directory
                .ensure_journal_doc(date, JournalDay::Future)
                .expect("idempotent after commit");
            assert_eq!(after_commit.id, created.id);
            let entry = store
                .get_doc(created.id.as_str())
                .expect("created journal in store");
            assert_eq!(entry.meta.journal_date.as_deref(), Some(date));
            assert_eq!(
                body_texts(&store, created.id.as_str()),
                expected_texts,
                "template content mismatch for {date}"
            );
        }
    }
}
