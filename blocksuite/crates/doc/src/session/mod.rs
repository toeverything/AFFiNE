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
mod v1_order;
mod workspace;

pub use blocks::{FormatWrite, PropWrite};
pub use mention_anchor::MentionAnchor;
pub use replacement::{
    TextReplacementSpans, delta_plain_and_utf16_len, is_inline_object_attrs, is_inline_object_run,
    normalize_single_line_text, sanitize_single_line_delta,
};
pub use surface::PastedBlockNode;
pub use table_cell::LiveTableCell;

pub use clone::VerifiedPageSnapshot;
pub(crate) use database::parse_legacy_delta_any;
pub use database::{DatabaseFillValue, DatabaseRowGroupUpdate};
pub use export::any_to_normalized_json;
pub use structure::LeafPaste;
pub use workspace::WorkspaceSession;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::crdt_v1::{TRUSTED_INTEGRATION_MAX_STEPS, new_doc_session};
use topology::TxChildGraph;

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

use serde::{Deserialize, Serialize};
use y_octo::{
    Any, DocOptions, DocSession, JwstCodecError, PathSegment, RelativePosition, SessionCommit,
    SessionConfig, SessionOriginKind, SessionTxOrigin, SessionUndoConfig, SessionValue,
    StateVector, TextAttributes, TextDeltaOp, TextInsert, TypePath, TypeTarget, UndoStackId,
    YTypeKind,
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

pub(super) fn child_values(ids: &[String]) -> Vec<SessionValue> {
    ids.iter()
        .map(|id| SessionValue::Any(Any::String(id.clone())))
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

pub(super) type ChildGraph = BTreeMap<String, Vec<String>>;

pub(super) fn descendants(
    graph: &ChildGraph,
    roots: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut found = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if found.insert(id.clone())
            && let Some(children) = graph.get(&id)
        {
            pending.extend(children.iter().cloned());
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
        let options = DocOptions::from_identity(client_id, page_id).auto_gc(enable_undo);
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
            if change.origin_kind == SessionOriginKind::LocalTransact {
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
    /// client ID. Keeps `revision`, registration order, and [`SnapshotReadCache`] intact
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
        // Clearing history can collect deleted items without emitting a delta.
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
        let use_v1_order = self.registration_order.borrow().v1_order.has_pending()
            || v1_order::has_map_or_key(bytes)?;
        let apply_res = if use_v1_order {
            let pre_state = StateVector::decode_v1(self.session.encode_state_vector_v1()?)?;
            let headers = v1_order::scan_update(bytes)?;
            let res = self.session.apply_update_v1(bytes);
            if let Ok(post_sv) = self.session.encode_state_vector_v1()
                && let Ok(post_state) = StateVector::decode_v1(&post_sv)
            {
                self.registration_order.get_mut().v1_order.ingest_remote_v1(
                    headers,
                    pre_state,
                    &post_state,
                );
            }
            res
        } else {
            self.session.apply_update_v1(bytes)
        };
        let new_commits = match apply_res {
            Ok(commits) => commits,
            Err(err) => {
                let partial = self.session.drain_unclaimed_commits();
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

pub(super) fn surface_refresh_candidates(
    commits: &[SessionCommit<SelectionSnapshot>],
) -> Option<BTreeSet<&str>> {
    let mut candidates = BTreeSet::new();
    for commit in commits {
        if commit.changed.is_empty() {
            return None;
        }
        for change in &commit.changed {
            let path = change.path.as_ref()?;
            if path.root != "blocks" {
                continue;
            }
            let empty = change.keys.is_empty();
            let has = |k: &str| change.keys.iter().any(|field| field == k);
            use PathSegment::{Index, Key};
            match path.segments.as_slice() {
                [] if empty => return None,
                [] => candidates.extend(change.keys.iter().map(String::as_str)),
                [Index(_), ..] | [Key(_), Index(_), ..] => return None,
                [Key(_), Key(p), Index(_), ..] if p == "prop:elements" => return None,
                [Key(_)] if empty => return None,
                [Key(_), Key(p)] if p == "prop:elements" && empty => return None,
                [Key(_), Key(p), Key(v)] if p == "prop:elements" && v == "value" && empty => {
                    return None;
                }
                [Key(id)] if has("sys:flavour") || has("prop:elements") => {
                    candidates.insert(id.as_str());
                }
                [Key(id), Key(p)] if p == "prop:elements" && has("value") => {
                    candidates.insert(id.as_str());
                }
                [Key(id), Key(p), Key(v)] if p == "prop:elements" && v == "value" => {
                    candidates.insert(id.as_str());
                }
                _ => {}
            }
        }
    }
    Some(candidates)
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
    use super::{
        DocError, DocResult, HistoryGroupId, JwstCodecError, PageDocSession, SessionTxOrigin,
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
}
