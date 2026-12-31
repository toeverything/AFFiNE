mod blocks;
mod clone;
mod database;
mod export;
mod history_origin;
mod mention_anchor;
mod order;
mod replacement;
mod structure;
mod surface;
mod surface_frame;
mod surface_mindmap;
mod table_append;
mod table_axes;
mod table_cell;
mod table_cell_ops;
mod topology;
mod topology_graph;
mod v1_order;
mod workspace;

pub use blocks::{FormatWrite, PropWrite};
pub use mention_anchor::MentionAnchor;
pub use replacement::{
    TextReplacementSpans, delta_plain_and_utf16_len, is_inline_object_attrs, is_inline_object_run,
    normalize_single_line_text, sanitize_single_line_delta,
};
pub use surface::{PasteParent, PasteRoot, PastedBlockNode};
pub use table_cell::LiveTableCell;

pub use clone::VerifiedPageSnapshot;
pub(crate) use database::parse_legacy_delta_any;
pub use database::{DatabaseFillValue, DatabaseRowGroupUpdate};
pub use export::any_to_normalized_json;
pub use structure::LeafPaste;
pub use workspace::WorkspaceSession;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::crdt_v1::{TRUSTED_INTEGRATION_MAX_STEPS, new_doc_session};
use topology::TxChildGraph;

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

use serde::{Deserialize, Serialize};
use y_octo::{
    Any, DocOptions, DocSession, JwstCodecError, RelativePosition, SessionCommit, SessionConfig,
    SessionOriginKind, SessionTxOrigin, SessionUndoConfig, SessionValue, StateVector,
    TextAttributes, TextDeltaOp, TextInsert, TypePath, TypeTarget, UndoStackId, YTypeKind,
};

use crate::{
    DocError, DocResult,
    read::{MentionIndex, PageSnapshot, SnapshotReadCache},
    validate_client_id,
};

/// Default Undo capture merge timeout (500ms) driven by explicit `now_ms`.
pub const DEFAULT_UNDO_CAPTURE_TIMEOUT_MS: u64 = 500;

/// Identifies consecutive structural edits that share one undo step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryGroupId(u64);

impl HistoryGroupId {
    pub fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Relative-position selection snapshot stored on the page's undo stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionSnapshot {
    pub anchor_block_id: String,
    pub anchor: RelativePosition,
    pub focus_block_id: String,
    pub focus: RelativePosition,
}

/// Both endpoints in the current document, in their original directional order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSelection {
    pub anchor: (String, u64),
    pub focus: (String, u64),
}

/// Result of applying a remote V1 update to a session.
#[derive(Debug, Clone)]
pub struct RemoteApplyResult<M = SelectionSnapshot> {
    pub commits: Vec<SessionCommit<M>>,
    /// Any local `FormattingCleanup` commits produced during integration that
    /// MUST be forwarded to outbound sync.
    pub outbound_updates: Vec<Vec<u8>>,
}

/// Page metadata entry stored in the workspace root `meta.pages` `Y.Array`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageMeta {
    pub id: String,
    pub title: String,
    pub create_date: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_date: Option<i64>,
    pub tags: Vec<String>,
}

pub(super) type PageCommit = Option<SessionCommit<SelectionSnapshot>>;

struct ValidationShadow {
    page: PageDocSession,
    pending_deltas: Vec<Vec<u8>>,
    pending_bytes: usize,
    approx_doc_bytes: usize,
}

pub(super) fn block_target(id: &str) -> TypeTarget {
    TypeTarget::Path(TypePath::root("blocks").key(id))
}

pub(super) fn children_target(id: &str) -> TypeTarget {
    TypeTarget::Path(TypePath::root("blocks").key(id).key("sys:children"))
}

pub(super) fn child_values<S: AsRef<str>>(ids: &[S]) -> Vec<SessionValue> {
    ids.iter()
        .map(|id| SessionValue::Any(Any::String(id.as_ref().to_owned())))
        .collect()
}

/// Compute the inline formatting attributes inherited by text inserted at `offset_utf16`
/// within an insert-only `Y.Text` delta.
///
/// Mirrors BlockSuite's inline boundary rule:
/// - `offset_utf16 == 0` inherits nothing.
/// - Embeds, inline object runs (`"reference"`, `"latex"`, `"footnote"`, `"mention"`), and
///   each `"\u{fffc}"` never extend to adjacent text.
/// - Before a `"\u{fffc}"`, `"code"` and `"link"` are stripped as at the right edge of a run.
/// - At the right edge of a formatted run (`offset_utf16 == cursor`), `"code"` and `"link"`
///   are stripped so subsequent typing exits inline code capsules and links.
pub fn insertion_marks_at(delta: &[TextDeltaOp], offset_utf16: u64) -> TextAttributes {
    if offset_utf16 == 0 {
        return TextAttributes::new();
    }
    let mut cursor = 0u64;
    for op in delta {
        if let TextDeltaOp::Insert { insert, format } = op {
            cursor += match insert {
                TextInsert::Text(s) => s.encode_utf16().count(),
                TextInsert::Embed(v) => v.len(),
            } as u64;
            if offset_utf16 <= cursor {
                // A run with inline object marks and an embed are one object each. In other
                // runs, each U+FFFC is an object of its own between editable text.
                let (after_object, before_object) = match insert {
                    TextInsert::Text(s) if !format.as_ref().is_some_and(is_inline_object_attrs) => {
                        let units: Vec<u16> = s.encode_utf16().collect();
                        let local = units.len() - (cursor - offset_utf16) as usize;
                        (
                            units[local - 1] == 0xfffc,
                            units.get(local) == Some(&0xfffc),
                        )
                    }
                    _ => (true, false),
                };
                if after_object {
                    break;
                }
                let mut marks = format.clone().unwrap_or_default();
                if offset_utf16 == cursor || before_object {
                    marks.remove("code");
                    marks.remove("link");
                }
                return marks;
            }
        }
    }
    TextAttributes::new()
}

/// Split an insert-only delta at a UTF-16 boundary without discarding attributes or embeds.
pub fn split_delta(
    delta: &[TextDeltaOp],
    offset: u64,
) -> DocResult<(Vec<TextDeltaOp>, Vec<TextDeltaOp>)> {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut remaining = offset;
    for op in delta {
        let TextDeltaOp::Insert { insert, format } = op else {
            return Err(DocError::InvalidState("expected insert-only text".into()));
        };
        let len = match insert {
            TextInsert::Text(s) => s.encode_utf16().count(),
            TextInsert::Embed(items) => items.len(),
        } as u64;
        if remaining == 0 {
            right.push(op.clone());
        } else if remaining >= len {
            left.push(op.clone());
            remaining -= len;
        } else {
            let (before, after) = match insert {
                TextInsert::Text(s) => {
                    let mut count = 0;
                    let byte = s
                        .char_indices()
                        .find_map(|(byte, ch)| {
                            let found = count == remaining;
                            count += ch.len_utf16() as u64;
                            found.then_some(byte)
                        })
                        .ok_or_else(|| {
                            DocError::InvalidState("offset splits a surrogate pair".into())
                        })?;
                    (
                        TextInsert::Text(s[..byte].into()),
                        TextInsert::Text(s[byte..].into()),
                    )
                }
                TextInsert::Embed(v) => {
                    let (a, b) = v.split_at(remaining as usize);
                    (TextInsert::Embed(a.to_vec()), TextInsert::Embed(b.to_vec()))
                }
            };
            left.push(TextDeltaOp::Insert {
                insert: before,
                format: format.clone(),
            });
            right.push(TextDeltaOp::Insert {
                insert: after,
                format: format.clone(),
            });
            remaining = 0;
        }
    }
    if remaining != 0 {
        return Err(DocError::InvalidState("text offset outside block".into()));
    }
    Ok((left, right))
}

pub(super) type ChildGraph = HashMap<Arc<str>, Vec<Arc<str>>>;

pub(super) fn descendants<S: AsRef<str>>(
    graph: &ChildGraph,
    roots: impl IntoIterator<Item = S>,
) -> BTreeSet<String> {
    let mut pending: Vec<String> = roots.into_iter().map(|id| id.as_ref().to_owned()).collect();
    let mut found = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if found.insert(id.clone())
            && let Some(children) = graph.get(id.as_str())
        {
            pending.extend(children.iter().map(|c| c.as_ref().to_owned()));
        }
    }
    found
}

/// Per-page CRDT session wrapping `DocSession<SelectionSnapshot>` with an
/// `UndoStackId` scoped strictly to the `blocks` root `Y.Map`.
pub struct PageDocSession {
    instance_id: u64,
    session: DocSession<SelectionSnapshot>,
    undo_stack_id: UndoStackId,
    open_history_group: Option<HistoryGroupId>,
    blocks_target: TypeTarget,
    registration_order: RefCell<order::RegistrationOrder>,
    surface_element_order: RefCell<BTreeMap<String, Vec<String>>>,
    table_extra_axis_ids: RefCell<BTreeMap<String, (u64, Vec<String>, Vec<String>)>>,
    snapshot_cache: RefCell<SnapshotReadCache>,
    mention_index: RefCell<MentionIndex>,
    revision: Cell<u64>,
    local_commits: Cell<u64>,
    order_key_counter: Cell<u64>,
    in_untracked_tx: Cell<bool>,
    in_compound_graph_scope: Cell<bool>,
    tx_child_graph: RefCell<Option<TxChildGraph>>,
    clean_topology: RefCell<Option<TxChildGraph>>,
    history_splice_origins: RefCell<history_origin::HistorySpliceOriginTable>,
    last_history_topology_patch: Option<crate::read::DirectTopologyPatch>,
    in_direct_topology_commit: Cell<bool>,
    last_text_deletion: Option<(String, u64)>,
    validation_shadow: RefCell<Option<Box<ValidationShadow>>>,
    unclaimed_commits: Vec<SessionCommit<SelectionSnapshot>>,
    /// Set for good by [`Self::inner_mut`]: a raw write can skip the checks of a direct write.
    had_raw_inner_mut: bool,
    /// Set for good when a remote update fails: it can leave state that the checks of a
    /// direct write do not see.
    had_failed_remote_apply: bool,
}

impl PageDocSession {
    pub fn new(page_id: impl Into<String>, client_id: u64) -> DocResult<Self> {
        Self::with_undo(page_id.into(), client_id, true)
    }

    /// Open a page from V1 frames for one search snapshot.
    pub fn from_searchable_updates_v1(
        page_id: impl Into<String>,
        client_id: u64,
        frames: &[&[u8]],
    ) -> DocResult<Self> {
        let client_id = validate_client_id(client_id)?;
        let options = DocOptions::from_identity(client_id, page_id.into()).auto_gc(false);
        let mut page = Self::without_undo(new_doc_session(
            options,
            SessionConfig {
                undo: SessionUndoConfig::Disabled,
            },
        ))?;
        for frame in frames {
            page.session.apply_update_v1(frame)?;
        }
        Ok(page)
    }

    fn with_undo(page_id: String, client_id: u64, enable_undo: bool) -> DocResult<Self> {
        let client_id = validate_client_id(client_id)?;
        // Keep auto_gc disabled on y-octo 0.5.1. During undo, SessionHistoryHub::pop_stack calls
        // sync_retained before on_commit pushes the inverse redo stack item, so auto_gc collects a
        // newly created block map when any of its keys were overwritten in the same undo step.
        // Restore `.auto_gc(enable_undo)` after adopting y-octo 0.5.2 from crates.io.
        let options = DocOptions::from_identity(client_id, page_id).auto_gc(false);
        let undo = if enable_undo {
            SessionUndoConfig::Custom
        } else {
            SessionUndoConfig::Disabled
        };
        Self::from_session(
            new_doc_session(options, SessionConfig { undo }),
            enable_undo,
        )
    }

    #[cfg(test)]
    pub(crate) fn new_with_auto_gc(page_id: impl Into<String>, client_id: u64) -> DocResult<Self> {
        let client_id = validate_client_id(client_id)?;
        let options = DocOptions::from_identity(client_id, page_id.into()).auto_gc(true);
        Self::from_session(
            new_doc_session(
                options,
                SessionConfig {
                    undo: SessionUndoConfig::Custom,
                },
            ),
            true,
        )
    }

    fn from_validation_update_v1(&self, bytes: &[u8]) -> DocResult<Self> {
        let options =
            DocOptions::from_identity(self.client_id(), self.guid().to_owned()).auto_gc(false);
        let undo = SessionUndoConfig::Disabled;
        let session = DocSession::from_update_v1_with_max_remote_integration_steps(
            bytes,
            options,
            SessionConfig { undo },
            TRUSTED_INTEGRATION_MAX_STEPS,
        )?;
        Self::from_session(session, false)
    }

    fn from_session(session: DocSession<SelectionSnapshot>, enable_undo: bool) -> DocResult<Self> {
        let mut page = Self::without_undo(session)?;
        if enable_undo {
            page.undo_stack_id = page.session.create_undo_stack(
                std::slice::from_ref(&page.blocks_target),
                DEFAULT_UNDO_CAPTURE_TIMEOUT_MS,
                &[SessionTxOrigin::Tracked],
            )?;
        }
        Ok(page)
    }

    fn without_undo(mut session: DocSession<SelectionSnapshot>) -> DocResult<Self> {
        let blocks_target = TypeTarget::from(session.ensure_root("blocks", YTypeKind::Map)?);
        Ok(Self {
            instance_id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            session,
            undo_stack_id: UndoStackId(u32::MAX),
            blocks_target,
            registration_order: RefCell::default(),
            surface_element_order: RefCell::new(BTreeMap::new()),
            table_extra_axis_ids: RefCell::new(BTreeMap::new()),
            snapshot_cache: RefCell::default(),
            mention_index: RefCell::default(),
            revision: Cell::new(0),
            local_commits: Cell::new(0),
            order_key_counter: Cell::new(0),
            in_untracked_tx: Cell::new(false),
            in_compound_graph_scope: Cell::new(false),
            tx_child_graph: RefCell::new(None),
            clean_topology: RefCell::new(None),
            history_splice_origins: RefCell::default(),
            last_history_topology_patch: None,
            in_direct_topology_commit: Cell::new(false),
            last_text_deletion: None,
            validation_shadow: RefCell::new(None),
            open_history_group: None,
            unclaimed_commits: Vec::new(),
            had_raw_inner_mut: false,
            had_failed_remote_apply: false,
        })
    }

    pub(crate) fn read_history_snapshot_v1(doc_id: &str, bytes: &[u8]) -> DocResult<PageSnapshot> {
        let mut page = Self::with_undo(doc_id.into(), 1, false)?;
        page.apply_remote_update_v1(bytes)?;
        // The session owns the only document. Read the snapshot before taking the document
        // out of the session to check for pending updates.
        let snapshot = page.read_page_snapshot_uncached();
        if page.session.into_doc()?.has_pending_updates() {
            return Err(
                JwstCodecError::IncompleteDocument("snapshot has pending updates".into()).into(),
            );
        }
        snapshot
    }

    pub(super) fn next_jittered_order_key(
        &self,
        a: Option<&str>,
        b: Option<&str>,
    ) -> DocResult<String> {
        let counter = self.order_key_counter.get();
        self.order_key_counter.set(counter.wrapping_add(1));
        crate::fractional_index::generate_jittered_key_between(a, b, self.client_id(), counter)
            .map_err(DocError::InvalidState)
    }

    pub(super) fn session(&self) -> &DocSession<SelectionSnapshot> {
        &self.session
    }

    /// Monotonically increasing revision bumped on every applied local or remote mutation,
    /// including delete-only updates that leave the Yjs state vector unchanged.
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    /// Number of tracked local commits applied to this page.
    pub fn local_commits(&self) -> u64 {
        self.local_commits.get()
    }

    pub(super) fn bump_revision(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    pub(super) fn record_commit(&mut self, commit: PageCommit) -> PageCommit {
        if let Some(change) = &commit {
            let keep_shadow = match change.origin_kind {
                SessionOriginKind::LocalTransact => true,
                SessionOriginKind::Undo { stack_id } | SessionOriginKind::Redo { stack_id } => {
                    stack_id == self.undo_stack_id.0
                }
                _ => false,
            };
            if keep_shadow {
                Self::queue_validation_delta(self.validation_shadow.get_mut(), &change.update);
            } else {
                *self.validation_shadow.get_mut() = None;
            }
            self.local_commits
                .set(self.local_commits.get().wrapping_add(1));
            self.last_text_deletion = None;
            self.record_revision(commit.as_slice());
        }
        commit
    }

    fn queue_validation_delta(shadow: &mut Option<Box<ValidationShadow>>, bytes: &[u8]) {
        if let Some(existing) = shadow {
            if existing.pending_deltas.len() >= 32
                || bytes.len() > 64 * 1024 - existing.pending_bytes
            {
                *shadow = None;
            } else {
                existing.pending_deltas.push(bytes.to_vec());
                existing.pending_bytes += bytes.len();
            }
        }
    }

    pub fn guid(&self) -> &str {
        self.session.guid()
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn client_id(&self) -> u64 {
        self.session.client()
    }

    pub fn undo_stack_id(&self) -> UndoStackId {
        self.undo_stack_id
    }

    pub fn inner(&self) -> &DocSession<SelectionSnapshot> {
        &self.session
    }

    /// Target of the `blocks` root `Y.Map` holding every block of this page.
    pub fn blocks_target(&self) -> &TypeTarget {
        &self.blocks_target
    }

    pub(crate) fn mention_index(&self) -> &RefCell<MentionIndex> {
        &self.mention_index
    }

    pub(crate) fn snapshot_cache_mut(&self) -> std::cell::RefMut<'_, SnapshotReadCache> {
        self.snapshot_cache.borrow_mut()
    }

    /// Take the validated single-step topology patch from the most recent history step.
    pub fn take_last_history_topology_patch(&mut self) -> Option<crate::read::DirectTopologyPatch> {
        self.last_history_topology_patch.take()
    }

    pub(crate) fn surface_element_order_matches(
        &self,
        surface_id: &str,
        expected: &[String],
    ) -> bool {
        self.surface_element_order
            .borrow()
            .get(surface_id)
            .is_some_and(|order| order.as_slice() == expected)
    }

    pub fn inner_mut(&mut self) -> &mut DocSession<SelectionSnapshot> {
        self.had_raw_inner_mut = true;
        *self.validation_shadow.get_mut() = None;
        self.last_text_deletion = None;
        self.clear_tx_child_graph();
        self.clear_clean_topology();
        if self.session.tx_depth() == 0 {
            let _ = self.close_history_group();
            self.sync_raw_registration();
            self.registration_order.get_mut().raw_mutation = true;
        }
        self.invalidate_after_inner_mut();
        &mut self.session
    }

    pub(crate) fn session_mut_in_tx(&mut self) -> DocResult<&mut DocSession<SelectionSnapshot>> {
        if self.session.tx_depth() == 0 {
            return Err(DocError::InvalidState(
                "session_mut_in_tx requires an active transaction".into(),
            ));
        }
        *self.validation_shadow.get_mut() = None;
        self.last_text_deletion = None;
        self.clear_tx_child_graph();
        self.clear_clean_topology();
        Ok(&mut self.session)
    }

    /// Rotate this session's client ID via CSPRNG if an applied update reused the active
    /// client ID. Keeps `revision`, registration order, and `SnapshotReadCache` intact
    /// because changing the client ID only affects future local writes.
    pub fn rotate_client_id_if_required(&mut self) -> DocResult<bool> {
        if !self.session.client_required() {
            return Ok(false);
        }
        let next_id = crate::try_random_client_id()?;
        self.session.set_client(next_id);
        *self.validation_shadow.get_mut() = None;
        Ok(true)
    }

    /// Clear undo and redo history and close the current capture group.
    pub fn clear_undo_history(&mut self) -> DocResult {
        if self.session.tx_depth() != 0 {
            return Err(JwstCodecError::OpenTransactionFrame.into());
        }
        self.session
            .clear_stack_history(self.undo_stack_id, true, true)?;
        self.session.stop_capturing_stack(self.undo_stack_id)?;
        self.open_history_group = None;
        self.last_text_deletion = None;
        self.last_history_topology_patch = None;
        self.history_splice_origins.get_mut().clear();
        // Drop the shadow after clearing history so retained tombstones and queued deltas reset.
        *self.validation_shadow.get_mut() = None;
        Ok(())
    }

    /// An open group lets the next edit with the same ID extend its undo step.
    pub fn is_history_group_open(&self, group: HistoryGroupId) -> bool {
        self.open_history_group == Some(group)
    }

    fn close_history_group(&mut self) -> DocResult {
        if self.open_history_group.take().is_some() {
            self.session.stop_capturing_stack(self.undo_stack_id)?;
        }
        Ok(())
    }

    pub fn advance_time(&mut self, now_ms: u64) -> DocResult {
        if self.session.tx_depth() > 0 && self.open_history_group.is_some() {
            return Ok(());
        }
        self.close_history_group()?;
        // The undo manager reserves zero as its stop-capture value.
        self.session.advance_time(now_ms.saturating_add(1));
        Ok(())
    }

    pub fn encode_state_vector_v1(&self) -> DocResult<Vec<u8>> {
        Ok(self.session.encode_state_vector_v1()?)
    }

    pub fn encode_update_v1(&self) -> DocResult<Vec<u8>> {
        Ok(self.session.encode_update_v1()?)
    }

    pub fn encode_diff_v1(&self, remote_sv: &[u8]) -> DocResult<Vec<u8>> {
        Ok(self.session.encode_diff_v1(remote_sv)?)
    }

    fn finish_remote_commits(
        &mut self,
        commits: &[SessionCommit<SelectionSnapshot>],
        raw_was_dirty: bool,
        use_v1_order: bool,
    ) {
        self.record_revision(commits);
        if use_v1_order {
            self.registration_order.get_mut().v1_order.clear_batch();
        }
        self.refresh_surfaces_for_commits(commits, raw_was_dirty);
    }

    fn collect_outbound_updates(commits: &[SessionCommit<SelectionSnapshot>]) -> Vec<Vec<u8>> {
        commits
            .iter()
            .filter(|c| {
                c.origin_kind == SessionOriginKind::FormattingCleanup && !c.update.is_empty()
            })
            .map(|c| c.update.clone())
            .collect()
    }

    /// Apply a remote V1 update and collect any secondary `FormattingCleanup`
    /// commits so the caller can broadcast them back to the room.
    ///
    /// If integration fails partway through (such as on remote step budget
    /// exhaustion), any already-committed prefix commits are retained for
    /// [`Self::drain_unclaimed_commits`] and local revision, snapshot cache,
    /// and ordering state are updated before returning `Err`.
    pub fn apply_remote_update_v1(&mut self, bytes: &[u8]) -> DocResult<RemoteApplyResult> {
        let result = self.apply_remote_update_v1_once(bytes);
        self.had_failed_remote_apply |= result.is_err();
        result
    }

    fn apply_remote_update_v1_once(&mut self, bytes: &[u8]) -> DocResult<RemoteApplyResult> {
        self.unclaimed_commits.clear();
        let _ = self.session.drain_unclaimed_commits();
        let mut shadow = self.validation_shadow.get_mut().take();
        self.clear_tx_child_graph();
        self.clear_clean_topology();
        let raw_was_dirty = self.registration_order.borrow().raw_mutation;
        self.sync_raw_registration();
        self.ensure_surface_order_baselines(raw_was_dirty);
        let order = self.registration_order.get_mut();
        if self.session.tx_depth() > 0 {
            v1_order::scan_for_remote_apply(bytes, order.v1_order.has_pending())?;
            let result = self.session.apply_update_v1(bytes);
            order.v1_order.clear_batch();
            return result
                .map(|commits| RemoteApplyResult {
                    outbound_updates: Self::collect_outbound_updates(&commits),
                    commits,
                })
                .map_err(Into::into);
        }
        let track_flavour = !raw_was_dirty && order.can_filter_flavour();
        let mut scanned = v1_order::RemoteOrderScan::scan(bytes, &order.v1_order, track_flavour)?;
        let pre_state =
            scanned.prepare(|| StateVector::decode_v1(self.session.encode_state_vector_v1()?))?;
        let result = self.session.apply_update_v1(bytes);
        let partial = if result.is_err() {
            self.session.drain_unclaimed_commits()
        } else {
            Vec::new()
        };
        let use_v1_order = pre_state.is_some_and(|pre_state| {
            self.session
                .encode_state_vector_v1()
                .ok()
                .and_then(|encoded| StateVector::decode_v1(encoded).ok())
                .is_some_and(|post_state| {
                    scanned.publish(
                        &mut self.registration_order.get_mut().v1_order,
                        pre_state,
                        &post_state,
                        result.is_ok(),
                        result.as_ref().is_ok_and(|commits| !commits.is_empty())
                            || !partial.is_empty(),
                    )
                })
        });
        let new_commits = match result {
            Ok(commits) => commits,
            Err(err) => {
                if !partial.is_empty() {
                    self.finish_remote_commits(&partial, raw_was_dirty, use_v1_order);
                    self.unclaimed_commits.extend(partial);
                } else if use_v1_order {
                    self.registration_order.get_mut().v1_order.clear_batch();
                }
                return Err(err.into());
            }
        };
        self.finish_remote_commits(&new_commits, raw_was_dirty, use_v1_order);
        let outbound_updates = Self::collect_outbound_updates(&new_commits);
        if outbound_updates.is_empty() {
            // The input can include pending changes that do not yet appear in a commit.
            Self::queue_validation_delta(&mut shadow, bytes);
            *self.validation_shadow.get_mut() = shadow;
        }
        Ok(RemoteApplyResult {
            commits: new_commits,
            outbound_updates,
        })
    }

    /// Apply a remote V1 update under an explicit integration step budget for this call,
    /// restoring the session's previous budget before returning.
    pub fn apply_remote_update_v1_with_budget(
        &mut self,
        bytes: &[u8],
        max_steps: usize,
    ) -> DocResult<RemoteApplyResult> {
        let prev = self.session.max_remote_integration_steps();
        self.session.set_max_remote_integration_steps(max_steps);
        let res = self.apply_remote_update_v1(bytes);
        self.session.set_max_remote_integration_steps(prev);
        res
    }

    /// Drain commits retained from a partially committed remote update that returned `Err`.
    pub fn drain_unclaimed_commits(&mut self) -> RemoteApplyResult {
        let mut commits = std::mem::take(&mut self.unclaimed_commits);
        let extra = self.session.drain_unclaimed_commits();
        if !extra.is_empty() {
            let raw_was_dirty = self.registration_order.borrow().raw_mutation;
            self.sync_raw_registration();
            self.ensure_surface_order_baselines(raw_was_dirty);
            self.finish_remote_commits(&extra, raw_was_dirty, false);
            commits.extend(extra);
        }
        let outbound_updates = Self::collect_outbound_updates(&commits);
        RemoteApplyResult {
            commits,
            outbound_updates,
        }
    }
}

#[cfg(test)]
mod validation_tests {
    use super::{DocResult, PageDocSession};
    use crate::schema::BlockSpec;
    use std::cell::Cell;

    pub(super) fn page() -> DocResult<PageDocSession> {
        let mut page = PageDocSession::new("validation", 1)?;
        page.add_block("root", BlockSpec::Page { title: "A".into() }, None, None, 1)?;
        Ok(page)
    }

    pub(super) fn insert(page: &mut PageDocSession, at: usize, text: &str, time: u64) -> DocResult {
        page.splice_editable_text("root", &[(at..at, text)], time)
            .map(drop)
    }

    #[test]
    fn validation_replays_out_of_order_remote_updates() -> DocResult {
        let run = |cold| -> DocResult<_> {
            let mut live = page()?;
            let mut peer = PageDocSession::new(live.guid(), 2)?;
            peer.apply_remote_update_v1(&live.encode_update_v1()?)?;
            let first = peer.insert_text("root", "prop:title", 1, "B", 2)?.unwrap();
            let second = peer.insert_text("root", "prop:title", 2, "C", 3)?.unwrap();
            let mut updates = Vec::new();
            for (time, title, remote) in [
                (4, "A", None),
                (5, "A", Some(second)),
                (6, "ABC", Some(first)),
            ] {
                if let Some(remote) = remote {
                    let applied = live.apply_remote_update_v1(&remote.update)?;
                    assert_eq!(applied.commits.is_empty(), time == 5);
                }
                if cold {
                    *live.validation_shadow.get_mut() = None;
                }
                let id = time.to_string();
                let add_divider = |p: &mut PageDocSession| {
                    p.add_block(&id, BlockSpec::Divider, None, None, time)
                        .map(drop)
                };
                let commit = live.structural_edit_checked(time, None, add_divider, |p, _| {
                    assert_eq!(p.read_page_snapshot()?.title(), title);
                    Ok(())
                })?;
                assert!(live.validation_shadow.get_mut().is_some());
                updates.push(commit.unwrap().update);
            }
            let snapshot = live.read_page_snapshot()?;
            Ok((updates, live.encode_update_v1()?, snapshot))
        };
        assert_eq!(run(false)?, run(true)?);
        Ok(())
    }

    #[test]
    fn different_live_update_drops_shadow() -> DocResult {
        let mut page = page()?;
        let called = &Cell::new(false);
        page.structural_edit(2, |p| {
            let text = if !called.replace(true) { "V" } else { "L" };
            insert(p, 1, text, 2)
        })?;
        assert!(page.validation_shadow.get_mut().is_none());
        page.structural_edit(3, |p| insert(p, 2, "C", 3))?;
        assert_eq!(page.read_page_title()?.as_deref(), Some("ALC"));
        Ok(())
    }
}

#[cfg(test)]
mod undo_history_tests {
    use y_octo::{Any, SessionReadValue, TypePath, TypeTarget};

    use super::{
        DocError, DocResult, HistoryGroupId, JwstCodecError, PageDocSession, SessionTxOrigin,
        block_target,
        history_origin::{DirectHistoryOp, HistorySpliceOrigin},
        validation_tests,
    };
    use crate::{
        read::DirectTopologyPatch,
        schema::{BlockSpec, ParagraphType},
    };

    fn paragraph(paragraph_type: ParagraphType, text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type,
            text: text.into(),
        }
    }

    fn page_with_deletion() -> DocResult<PageDocSession> {
        let mut page = validation_tests::page()?;
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            1,
        )?;
        page.add_block(
            "p",
            paragraph(ParagraphType::Text, "abc"),
            Some("note"),
            None,
            1,
        )?;
        page.stop_capturing()?;
        page.remove_text("p", "prop:text", 1, 1, 2)?;
        Ok(page)
    }

    #[test]
    fn clear_undo_history_matches_raw_clear_through_the_next_edit_and_history() -> DocResult {
        let run = |raw| -> DocResult<_> {
            let mut page = page_with_deletion()?;
            page.structural_edit(3, |p| validation_tests::insert(p, 1, "B", 3))?;
            assert!(page.undo()?.is_some());
            assert!(page.can_undo() && page.can_redo());
            // The validation copy retains deleted items while the live document can collect them.
            page.structural_edit(4, |_| Ok(()))?;
            assert!(page.has_validation_shadow());
            let snapshot = page.read_page_snapshot()?;
            let state_vector = page.encode_state_vector_v1()?;
            if raw {
                let stack = page.undo_stack_id();
                page.inner_mut().clear_stack_history(stack, true, true)?;
                page.stop_capturing()?;
            } else {
                page.clear_undo_history()?;
            }
            assert!(!page.can_undo() && !page.can_redo());
            assert_eq!(page.encode_state_vector_v1()?, state_vector);
            assert_eq!(page.read_page_snapshot()?, snapshot);
            let before_edit = page.encode_update_v1()?;
            let mut steps = Vec::new();
            let first_edit =
                page.structural_edit(5, |p| p.insert_text("p", "prop:text", 1, "X", 5).map(drop))?;
            let edited = page.read_page_snapshot()?;
            steps.push((
                first_edit.unwrap().update,
                page.encode_update_v1()?,
                edited.clone(),
            ));
            let undo = page.undo()?.unwrap();
            assert!(!page.can_undo());
            let restored = page.read_page_snapshot()?;
            assert_eq!(restored, snapshot);
            steps.push((undo.update, page.encode_update_v1()?, restored));
            let redo = page.redo()?.unwrap();
            let redone = page.read_page_snapshot()?;
            assert_eq!(redone, edited);
            steps.push((redo.update, page.encode_update_v1()?, redone));
            Ok((before_edit, state_vector, steps))
        };
        assert_eq!(run(false)?, run(true)?);
        Ok(())
    }

    #[test]
    fn clear_undo_history_checks_transaction_before_resetting_history() -> DocResult {
        let mut page = page_with_deletion()?;
        let deletion = page.last_text_deletion.take();
        assert!(deletion.is_some());
        let group = HistoryGroupId::next();
        page.structural_edit_checked(
            3,
            Some(group),
            |p| validation_tests::insert(p, 1, "B", 3),
            |_, _| Ok(()),
        )?;
        let graph = page.build_child_graph(true)?;
        page.clean_topology.replace(Some(graph));
        let patch = DirectTopologyPatch::Merge {
            target_id: "p".into(),
            source_parent_id: "note".into(),
            source_slot: 1,
            source_id: "tail".into(),
        };
        page.last_history_topology_patch = Some(patch.clone());
        let origin = HistorySpliceOrigin::SplitMerge {
            survivor_id: "p".into(),
            parent_id: "note".into(),
            transient_id: "tail".into(),
            expected_op: DirectHistoryOp::Split,
        };
        page.history_splice_origins
            .get_mut()
            .push_direct(origin.clone());
        page.history_splice_origins
            .get_mut()
            .push_after_history(false, origin.clone());
        page.last_text_deletion.clone_from(&deletion);
        let revision = page.revision();
        let commits = page.local_commits();
        let bytes = page.encode_update_v1()?;

        page.session.begin_tx(SessionTxOrigin::Untracked)?;
        assert!(matches!(
            page.clear_undo_history(),
            Err(DocError::Codec(JwstCodecError::OpenTransactionFrame))
        ));
        assert_eq!(page.tx_depth(), 1);
        assert!(page.session.commit_tx()?.is_none());
        assert!(page.is_history_group_open(group));
        assert_eq!(page.last_text_deletion, deletion);
        assert_eq!(page.last_history_topology_patch.as_ref(), Some(&patch));
        assert!(page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        assert!(page.can_undo());
        assert_eq!(page.encode_update_v1()?, bytes);
        assert_eq!(page.revision(), revision);
        assert_eq!(page.local_commits(), commits);
        let origins = page.history_splice_origins.get_mut();
        assert_eq!(origins.pop_for_history(false).as_ref(), Some(&origin));
        assert_eq!(origins.pop_for_history(true).as_ref(), Some(&origin));
        origins.push_direct(origin.clone());
        origins.push_after_history(false, origin);

        page.clear_undo_history()?;
        assert_eq!(page.open_history_group, None);
        assert_eq!(page.last_text_deletion, None);
        assert_eq!(page.last_history_topology_patch, None);
        assert!(
            page.history_splice_origins
                .get_mut()
                .pop_for_history(false)
                .is_none()
        );
        assert!(
            page.history_splice_origins
                .get_mut()
                .pop_for_history(true)
                .is_none()
        );
        assert!(!page.has_validation_shadow());
        assert!(page.clean_topology.borrow().is_some());
        assert!(!page.had_raw_inner_mut && !page.had_failed_remote_apply);
        assert!(!page.registration_order.borrow().raw_mutation);
        assert_eq!(page.revision(), revision);
        assert_eq!(page.local_commits(), commits);
        assert!(
            page.convert_markdown_block("p", "p", paragraph(ParagraphType::H1, ""), 4)?
                .is_some()
        );
        assert!(!page.has_validation_shadow());
        Ok(())
    }

    #[test]
    fn clear_undo_history_accepts_disabled_undo_and_preserves_write_flags() -> DocResult {
        let mut disabled = PageDocSession::from_searchable_updates_v1("search", 1, &[])?;
        disabled.clear_undo_history()?;
        assert!(!disabled.can_undo() && !disabled.can_redo());

        let mut page = validation_tests::page()?;
        let _ = page.inner_mut();
        page.had_failed_remote_apply = true;
        page.clear_undo_history()?;
        assert!(page.had_raw_inner_mut && page.had_failed_remote_apply);
        assert!(page.registration_order.borrow().raw_mutation);
        Ok(())
    }

    fn read_block_prop_any(
        page: &PageDocSession,
        block_id: &str,
        key: &str,
    ) -> DocResult<Option<Any>> {
        match page.inner().get_map_value(&block_target(block_id), key)? {
            Some(SessionReadValue::Any(any)) => Ok(Some(any)),
            _ => Ok(None),
        }
    }

    fn assert_block_presence_on_local_and_replica(
        page: &PageDocSession,
        parent_id: &str,
        block_ids: &[&str],
        present: bool,
        label: &str,
    ) -> DocResult<crate::read::PageSnapshot> {
        let local_snap = page.read_page_snapshot()?;
        let mut replica = PageDocSession::new(page.guid(), page.client_id() + 1)?;
        replica.apply_remote_update_v1(&page.encode_update_v1()?)?;
        let remote_snap = replica.read_page_snapshot()?;
        assert_eq!(
            remote_snap, local_snap,
            "{label}: replica snapshot mismatch"
        );

        let children_target =
            TypeTarget::Path(TypePath::root("blocks").key(parent_id).key("sys:children"));
        for (side, doc) in [("local", page), ("replica", &replica)] {
            let raw_children = doc.inner().read_array(&children_target)?;
            for &id in block_ids {
                assert_eq!(
                    doc.read_unknown_block(id).is_ok(),
                    present,
                    "{label}: {side} blocks[{id}] presence"
                );
                let in_children = raw_children
                    .iter()
                    .any(|v| matches!(v, SessionReadValue::Any(Any::String(s)) if s == id));
                assert_eq!(
                    in_children, present,
                    "{label}: {side} {parent_id}.sys:children presence for {id}"
                );
            }
        }
        Ok(local_snap)
    }

    #[test]
    fn redo_preserves_blocks_after_same_step_map_key_overwrites() -> DocResult {
        use crate::schema::{ListType, json_to_session_value};

        // 1. Full 8-factor matrix: Note creation with same-tx xywh, displayMode, and index writes.
        for case in 0..8u8 {
            let has_xywh = case & 1 != 0;
            let set_display_mode = case & 2 != 0;
            let set_index = case & 4 != 0;
            let label = format!("note_case_{case}");
            let mut page = PageDocSession::new("redo-note", 42)?;
            page.structural_edit_checked(
                1,
                None,
                |p| {
                    p.add_block(
                        "root",
                        BlockSpec::Page {
                            title: "Redo".into(),
                        },
                        None,
                        None,
                        1,
                    )?;
                    p.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        1,
                    )?;
                    Ok(())
                },
                |_, _| Ok(()),
            )?;
            let before = page.read_page_snapshot()?;
            page.stop_capturing()?;

            page.structural_edit_checked(
                10,
                None,
                |p| {
                    p.add_block(
                        "new",
                        BlockSpec::Note {
                            xywh: has_xywh.then(|| "[1,2,498,92]".into()),
                        },
                        Some("root"),
                        None,
                        10,
                    )?;
                    if set_display_mode {
                        p.set_block_prop(
                            "new",
                            "prop:displayMode",
                            json_to_session_value(&"edgeless".into()),
                            10,
                        )?;
                    }
                    if set_index {
                        p.set_block_index("new", "a9", 10)?;
                    }
                    Ok(())
                },
                |_, _| Ok(()),
            )?;
            let after = assert_block_presence_on_local_and_replica(
                &page,
                "root",
                &["new"],
                true,
                &format!("{label} after"),
            )?;

            for cycle in 0..3 {
                assert!(page.can_undo(), "{label} cycle {cycle}: can_undo");
                page.stop_capturing()?;
                assert!(page.undo()?.is_some(), "{label} cycle {cycle}: undo");
                let undone = assert_block_presence_on_local_and_replica(
                    &page,
                    "root",
                    &["new"],
                    false,
                    &format!("{label} cycle {cycle} undone"),
                )?;
                assert_eq!(undone, before, "{label} cycle {cycle}: single-step undo");

                assert!(page.can_redo(), "{label} cycle {cycle}: can_redo");
                page.stop_capturing()?;
                assert!(page.redo()?.is_some(), "{label} cycle {cycle}: redo");
                let redone = assert_block_presence_on_local_and_replica(
                    &page,
                    "root",
                    &["new"],
                    true,
                    &format!("{label} cycle {cycle} redone"),
                )?;
                assert_eq!(redone, after, "{label} cycle {cycle}: redo snapshot");
                let expected_dm = if set_display_mode { "edgeless" } else { "both" };
                assert_eq!(
                    read_block_prop_any(&page, "new", "prop:displayMode")?,
                    Some(Any::String(expected_dm.into())),
                    "{label} cycle {cycle}: displayMode"
                );
                let expected_idx = if set_index { "a9" } else { "a0" };
                assert_eq!(
                    read_block_prop_any(&page, "new", "prop:index")?,
                    Some(Any::String(expected_idx.into())),
                    "{label} cycle {cycle}: index"
                );
                if has_xywh {
                    assert_eq!(
                        read_block_prop_any(&page, "new", "prop:xywh")?,
                        Some(Any::String("[1,2,498,92]".into())),
                        "{label} cycle {cycle}: xywh"
                    );
                }
            }
        }

        // 2. Same-tx List creation followed by correct_numbered_order_from overwriting prop:order.
        {
            let mut page = PageDocSession::new("redo-list", 42)?;
            page.structural_edit_checked(
                1,
                None,
                |p| {
                    p.add_block(
                        "root",
                        BlockSpec::Page {
                            title: "Redo".into(),
                        },
                        None,
                        None,
                        1,
                    )?;
                    p.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        1,
                    )?;
                    Ok(())
                },
                |_, _| Ok(()),
            )?;
            let before = page.read_page_snapshot()?;
            page.stop_capturing()?;

            page.structural_edit_checked(
                10,
                None,
                |p| {
                    for (i, id) in ["child", "child2"].into_iter().enumerate() {
                        p.add_block(
                            id,
                            BlockSpec::List {
                                list_type: ListType::Numbered,
                                text: id.into(),
                                checked: false,
                                order: Some(5 + i as i32),
                            },
                            Some("note"),
                            Some(i as u64),
                            10,
                        )?;
                    }
                    p.correct_numbered_order_from("note", 0, 1)?;
                    Ok(())
                },
                |_, _| Ok(()),
            )?;
            let after = assert_block_presence_on_local_and_replica(
                &page,
                "note",
                &["child", "child2"],
                true,
                "list after",
            )?;

            for cycle in 0..3 {
                page.stop_capturing()?;
                assert!(page.undo()?.is_some(), "list cycle {cycle}: undo");
                let undone = assert_block_presence_on_local_and_replica(
                    &page,
                    "note",
                    &["child", "child2"],
                    false,
                    &format!("list cycle {cycle} undone"),
                )?;
                assert_eq!(undone, before, "list cycle {cycle}: single-step undo");

                page.stop_capturing()?;
                assert!(page.redo()?.is_some(), "list cycle {cycle}: redo");
                let redone = assert_block_presence_on_local_and_replica(
                    &page,
                    "note",
                    &["child", "child2"],
                    true,
                    &format!("list cycle {cycle} redone"),
                )?;
                assert_eq!(redone, after, "list cycle {cycle}: redo snapshot");
                assert_eq!(
                    read_block_prop_any(&page, "child", "prop:order")?,
                    Some(Any::Integer(1)),
                    "list cycle {cycle}: child order"
                );
                assert_eq!(
                    read_block_prop_any(&page, "child2", "prop:order")?,
                    Some(Any::Integer(2)),
                    "list cycle {cycle}: child2 order"
                );
            }
        }

        // 3. Separate commits merged inside the 500 ms capture window (add_block + set_block_prop).
        {
            let mut page = PageDocSession::new("redo-window", 42)?;
            page.structural_edit_checked(
                1,
                None,
                |p| {
                    p.add_block(
                        "root",
                        BlockSpec::Page {
                            title: "Redo".into(),
                        },
                        None,
                        None,
                        1,
                    )?;
                    p.add_block(
                        "note",
                        BlockSpec::Note { xywh: None },
                        Some("root"),
                        None,
                        1,
                    )?;
                    Ok(())
                },
                |_, _| Ok(()),
            )?;
            let before = page.read_page_snapshot()?;
            page.stop_capturing()?;

            page.add_block(
                "new",
                BlockSpec::Note { xywh: None },
                Some("root"),
                None,
                100,
            )?;
            page.set_block_prop(
                "new",
                "prop:displayMode",
                json_to_session_value(&"edgeless".into()),
                200,
            )?;
            let after = assert_block_presence_on_local_and_replica(
                &page,
                "root",
                &["new"],
                true,
                "capture_window after",
            )?;

            for cycle in 0..3 {
                page.stop_capturing()?;
                assert!(page.undo()?.is_some(), "capture_window cycle {cycle}: undo");
                let undone = assert_block_presence_on_local_and_replica(
                    &page,
                    "root",
                    &["new"],
                    false,
                    &format!("capture_window cycle {cycle} undone"),
                )?;
                assert_eq!(
                    undone, before,
                    "capture_window cycle {cycle}: single-step undo"
                );

                page.stop_capturing()?;
                assert!(page.redo()?.is_some(), "capture_window cycle {cycle}: redo");
                let redone = assert_block_presence_on_local_and_replica(
                    &page,
                    "root",
                    &["new"],
                    true,
                    &format!("capture_window cycle {cycle} redone"),
                )?;
                assert_eq!(redone, after, "capture_window cycle {cycle}: redo snapshot");
                assert_eq!(
                    read_block_prop_any(&page, "new", "prop:displayMode")?,
                    Some(Any::String("edgeless".into())),
                    "capture_window cycle {cycle}: displayMode"
                );
            }
        }

        Ok(())
    }
}
