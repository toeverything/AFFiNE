mod clone;
mod database;
mod export;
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
mod v1_order;
mod workspace;

pub use replacement::{TextReplacementSpans, is_inline_object_attrs, is_inline_object_run};
pub use surface::PastedBlockNode;
pub use table_cell::LiveTableCell;

pub use clone::VerifiedPageSnapshot;
pub use database::DatabaseRowGroupUpdate;
pub(crate) use database::parse_legacy_delta_any;
pub use export::any_to_normalized_json;
pub use workspace::WorkspaceSession;

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

use serde::{Deserialize, Serialize};
use y_octo::{
    Any, DocOptions, DocSession, JwstCodecError, RelativePosition, SessionCommit, SessionConfig,
    SessionOriginKind, SessionReadValue, SessionTxOrigin, SessionUndoConfig, SessionValue,
    StateVector, TextAttributes, TextDeltaOp, TextInsert, TypePath, TypeTarget, UndoStackId,
    YTypeKind,
};

use crate::{DocError, DocResult, read::PageSnapshot, schema::BlockSpec, validate_client_id};

/// Default Undo capture merge timeout (500ms) driven by explicit `now_ms`.
pub const DEFAULT_UNDO_CAPTURE_TIMEOUT_MS: u64 = 500;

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
    blocks_target: TypeTarget,
    registration_order: RefCell<order::RegistrationOrder>,
    surface_element_order: RefCell<BTreeMap<String, Vec<String>>>,
    table_extra_axis_ids: RefCell<BTreeMap<String, (u64, Vec<String>, Vec<String>)>>,
    revision: Cell<u64>,
    local_commits: Cell<u64>,
    order_key_counter: Cell<u64>,
    in_untracked_tx: Cell<bool>,
    last_text_deletion: Option<(String, u64)>,
}

impl PageDocSession {
    pub fn new(page_id: impl Into<String>, client_id: u64) -> DocResult<Self> {
        Self::with_undo(page_id.into(), client_id, true)
    }

    fn with_undo(page_id: String, client_id: u64, enable_undo: bool) -> DocResult<Self> {
        let client_id = validate_client_id(client_id)?;
        let options = DocOptions::from_identity(client_id, page_id).auto_gc(enable_undo);
        let undo = if enable_undo {
            SessionUndoConfig::Custom
        } else {
            SessionUndoConfig::Disabled
        };
        let mut session = DocSession::with_config(options, SessionConfig { undo });
        let blocks_id = session.ensure_root("blocks", YTypeKind::Map)?;
        let blocks_target = TypeTarget::from(blocks_id);
        let undo_stack_id = if enable_undo {
            session.create_undo_stack(
                std::slice::from_ref(&blocks_target),
                DEFAULT_UNDO_CAPTURE_TIMEOUT_MS,
                &[SessionTxOrigin::Tracked],
            )?
        } else {
            // The read-only page never leaves read_history_snapshot_v1.
            UndoStackId(u32::MAX)
        };
        Ok(Self {
            instance_id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            session,
            undo_stack_id,
            blocks_target,
            registration_order: RefCell::default(),
            surface_element_order: RefCell::new(BTreeMap::new()),
            table_extra_axis_ids: RefCell::new(BTreeMap::new()),
            revision: Cell::new(0),
            local_commits: Cell::new(0),
            order_key_counter: Cell::new(0),
            in_untracked_tx: Cell::new(false),
            last_text_deletion: None,
        })
    }

    pub(crate) fn read_history_snapshot_v1(doc_id: &str, bytes: &[u8]) -> DocResult<PageSnapshot> {
        let mut page = Self::with_undo(doc_id.into(), 1, false)?;
        page.apply_remote_update_v1(bytes)?;
        // The session owns the only document. Read the snapshot before taking the document
        // out of the session to check for pending updates.
        let snapshot = page.read_page_snapshot();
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
        if commit.is_some() {
            self.local_commits
                .set(self.local_commits.get().wrapping_add(1));
            self.last_text_deletion = None;
            self.record_revision(commit.as_slice());
        }
        commit
    }

    pub fn guid(&self) -> &str {
        self.session.guid()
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

    pub fn inner_mut(&mut self) -> &mut DocSession<SelectionSnapshot> {
        self.last_text_deletion = None;
        if self.session.tx_depth() == 0 {
            self.sync_raw_registration();
            self.registration_order.get_mut().raw_mutation = true;
        }
        self.invalidate_after_inner_mut();
        &mut self.session
    }

    pub fn advance_time(&self, now_ms: u64) {
        // Zero is the undo manager's stop-capturing sentinel. Preserve clock differences at scheduler startup.
        self.session.advance_time(now_ms.saturating_add(1));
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

    /// Apply a remote V1 update and collect any secondary `FormattingCleanup`
    /// commits so the caller can broadcast them back to the room.
    pub fn apply_remote_update_v1(&mut self, bytes: &[u8]) -> DocResult<RemoteApplyResult> {
        self.sync_raw_registration();
        let state = StateVector::decode_v1(self.session.encode_state_vector_v1()?)?;
        let headers = v1_order::scan_update(bytes)?;
        let commits = self.session.apply_update_v1(bytes)?;
        self.registration_order
            .get_mut()
            .v1_order
            .ingest_remote_v1(headers, state);
        self.record_revision(&commits);
        self.registration_order.get_mut().v1_order.clear_batch();
        self.refresh_all_surface_orders();
        let outbound_updates = commits
            .iter()
            .filter(|c| {
                c.origin_kind == SessionOriginKind::FormattingCleanup && !c.update.is_empty()
            })
            .map(|c| c.update.clone())
            .collect();
        Ok(RemoteApplyResult {
            commits,
            outbound_updates,
        })
    }

    /// Add a typed block of a supported flavour with all BlockSuite default properties populated.
    /// If `parent_id` is `Some`, appends `block_id` to `parent.sys:children` (or inserts at `index`).
    pub fn add_block(
        &mut self,
        block_id: impl Into<String>,
        spec: BlockSpec,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let block_id = block_id.into();
        let entries = spec.into_yblock_entries(&block_id);
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    /// Add a block of any flavour from explicit `prop:*` entries, for flavours without a
    /// typed [`BlockSpec`]. `sys:id`, `sys:flavour`, `sys:version` and an empty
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
        if let Some((key, _)) = props.iter().find(|(key, _)| !key.starts_with("prop:")) {
            return Err(DocError::InvalidState(format!(
                "raw block property {key:?} must start with \"prop:\""
            )));
        }
        let mut entries = vec![
            (
                "sys:id".to_string(),
                SessionValue::Any(Any::String(block_id.clone())),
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
        self.insert_block(block_id, entries, parent_id, index, now_ms)
    }

    pub(super) fn insert_block(
        &mut self,
        block_id: String,
        entries: Vec<(String, SessionValue)>,
        parent_id: Option<&str>,
        index: Option<u64>,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        if self
            .session
            .get_map_value(&self.blocks_target, &block_id)
            .ok()
            .flatten()
            .is_some()
        {
            return Err(DocError::InvalidState(format!(
                "duplicate block id: {block_id}"
            )));
        }
        let mut index_had_dups = false;
        if let Some(pid) = parent_id {
            let parent_target = TypeTarget::Path(TypePath::root("blocks").key(pid));
            let children_val = self
                .session
                .get_map_value(&parent_target, "sys:children")
                .map_err(|_| DocError::BlockNotFound(pid.to_string()))?;
            let Some(SessionReadValue::Array(_)) = children_val else {
                return Err(DocError::BlockNotFound(pid.to_string()));
            };
            if let Some(idx) = index {
                let (unique, had_dups) = self.unique_children_with_dups(pid)?;
                index_had_dups = had_dups;
                if idx > unique.len() as u64 {
                    return Err(DocError::Codec(y_octo::JwstCodecError::IndexOutOfBound(
                        idx,
                    )));
                }
            }
        }

        self.advance_time(now_ms);

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        self.session.map_set(
            &self.blocks_target,
            block_id.clone(),
            SessionValue::Map(entries),
        )?;
        if let Some(pid) = parent_id {
            let children_target =
                TypeTarget::Path(TypePath::root("blocks").key(pid).key("sys:children"));
            let child_val = vec![SessionValue::Any(Any::String(block_id))];
            match index {
                Some(idx) => {
                    if index_had_dups {
                        self.dedup_children_in_tx(pid)?;
                    }
                    self.session
                        .array_insert(&children_target, idx, child_val)?;
                }
                None => {
                    self.session.array_push(&children_target, child_val)?;
                }
            }
        }
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Move an existing child block to a new index within `parent_id`'s `sys:children`.
    pub fn reorder_child(
        &mut self,
        parent_id: &str,
        child_id: &str,
        new_index: u64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let (unique, had_dups) = self.unique_children_with_dups(parent_id)?;
        let old_pos = unique
            .iter()
            .position(|s| s == child_id)
            .ok_or_else(|| DocError::BlockNotFound(child_id.to_string()))?;
        let clamped_index = new_index.min((unique.len().saturating_sub(1)) as u64);

        self.advance_time(now_ms);
        let children_target =
            TypeTarget::Path(TypePath::root("blocks").key(parent_id).key("sys:children"));

        self.session.begin_tx(SessionTxOrigin::Tracked)?;
        if had_dups {
            self.dedup_children_in_tx(parent_id)?;
        }
        self.session
            .array_remove(&children_target, old_pos as u64, 1)?;
        self.session.array_insert(
            &children_target,
            clamped_index,
            vec![SessionValue::Any(Any::String(child_id.to_string()))],
        )?;
        let commit = self.session.commit_tx()?;
        Ok(self.record_commit(commit))
    }

    /// Insert text into a block's `Y.Text` property (e.g. `"prop:text"` or `"prop:title"`).
    pub fn insert_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        text: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms);
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_insert(&target, index, text)?;
        Ok(self.record_commit(commit))
    }

    /// Remove a UTF-16 range from a block's `Y.Text` property.
    pub fn remove_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        self.advance_time(now_ms);
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_remove(&target, index, len)?;
        Ok(self.record_text_change(commit, block_id, prop_key, true, now_ms))
    }

    /// Apply formatting attributes to a range in a block's `Y.Text` property.
    pub fn format_text(
        &mut self,
        block_id: &str,
        prop_key: &str,
        index: u64,
        len: u64,
        attrs: TextAttributes,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms);
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_format(&target, index, len, attrs)?;
        Ok(self.record_commit(commit))
    }

    /// Apply a raw delta to a block's `Y.Text` property.
    pub fn apply_text_delta(
        &mut self,
        block_id: &str,
        prop_key: &str,
        delta: &[TextDeltaOp],
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms);
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id).key(prop_key));
        let commit = self.session.text_apply_delta(&target, delta)?;
        let deleted = delta
            .iter()
            .any(|op| matches!(op, TextDeltaOp::Delete { .. }));
        Ok(self.record_text_change(commit, block_id, prop_key, deleted, now_ms))
    }

    /// Splice a UTF-16 range on an existing `Y.Text` target via a single tracked
    /// `text_apply_delta` without calling `structural_edit`, preserving the 500 ms undo
    /// merge window and applying [`insertion_marks_at`] so typing never leaks into adjacent
    /// `"code"`, `"link"`, `"reference"`, `"latex"`, `"footnote"`, or `"mention"` runs.
    pub(crate) fn splice_live_text(
        &mut self,
        target: &TypeTarget,
        utf16_start: u64,
        utf16_delete_len: u64,
        insert: &str,
        now_ms: u64,
    ) -> DocResult<PageCommit> {
        let len = self.session.read_text_len(target)?;
        let start = utf16_start.min(len);
        let del = utf16_delete_len.min(len.saturating_sub(start));
        if del == 0 && insert.is_empty() {
            return Ok(None);
        }
        let mut ops = Vec::with_capacity(3);
        if start > 0 {
            ops.push(TextDeltaOp::Retain {
                retain: start,
                format: None,
            });
        }
        if del > 0 {
            ops.push(TextDeltaOp::Delete { delete: del });
        }
        if !insert.is_empty() {
            let existing_delta = self.session.read_text_delta(target)?;
            let marks = insertion_marks_at(&existing_delta, start);
            ops.push(TextDeltaOp::Insert {
                insert: TextInsert::Text(insert.to_string()),
                format: (!marks.is_empty()).then_some(marks),
            });
        }
        self.advance_time(now_ms);
        let commit = self.session.text_apply_delta(target, &ops)?;
        Ok(self.record_commit(commit))
    }

    /// Set a scalar or nested property on a block (`prop:*`).
    pub fn set_block_prop(
        &mut self,
        block_id: &str,
        prop_key: impl Into<String>,
        value: SessionValue,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        self.advance_time(now_ms);
        let target = TypeTarget::Path(TypePath::root("blocks").key(block_id));
        let commit = self.session.map_set(&target, prop_key.into(), value)?;
        Ok(self.record_commit(commit))
    }

    /// Resize an `affine:image` block (`prop:width` and `prop:height`) in one tracked undo step.
    pub fn set_image_size(
        &mut self,
        block_id: &str,
        width: f64,
        height: f64,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let w = width.round().max(1.0);
        let h = height.round().max(1.0);
        let id = block_id.to_string();
        self.structural_edit(now_ms, move |page| {
            let target = TypeTarget::Path(TypePath::root("blocks").key(&id));
            page.session.map_set(
                &target,
                "prop:width".to_string(),
                SessionValue::Any(Any::Float64(w.into())),
            )?;
            page.session.map_set(
                &target,
                "prop:height".to_string(),
                SessionValue::Any(Any::Float64(h.into())),
            )?;
            Ok(())
        })
    }

    /// Set `prop:caption` as an untrimmed `Any::String` (including `""` when cleared),
    /// coalescing within the 500 ms undo capture window.
    pub fn set_block_caption(
        &mut self,
        block_id: &str,
        caption: &str,
        now_ms: u64,
    ) -> DocResult<Option<SessionCommit<SelectionSnapshot>>> {
        let value = SessionValue::Any(Any::String(caption.to_string()));
        self.set_block_prop(block_id, "prop:caption", value, now_ms)
    }

    pub(super) fn unique_children_with_dups(
        &self,
        block_id: &str,
    ) -> DocResult<(Vec<String>, bool)> {
        let block = block_target(block_id);
        let children_val = self
            .session
            .get_map_value(&block, "sys:children")
            .map_err(|_| DocError::BlockNotFound(block_id.to_string()))?;
        let Some(SessionReadValue::Array(arr_id)) = children_val else {
            return Ok((Vec::new(), false));
        };
        let raw = self.session.read_array(&TypeTarget::Identity(arr_id))?;
        let mut seen = HashSet::with_capacity(raw.len());
        let mut out = Vec::with_capacity(raw.len());
        let mut had_dups = false;
        for item in raw {
            if let SessionReadValue::Any(Any::String(s)) = item {
                if seen.insert(s.clone()) {
                    out.push(s);
                } else {
                    had_dups = true;
                }
            }
        }
        Ok((out, had_dups))
    }

    pub(super) fn unique_children(&self, block_id: &str) -> DocResult<Vec<String>> {
        Ok(self.unique_children_with_dups(block_id)?.0)
    }

    pub(super) fn dedup_children_in_tx(&mut self, parent_id: &str) -> DocResult<()> {
        let target = children_target(parent_id);
        let items = self.session.read_array(&target)?;
        let mut seen: HashSet<String> = HashSet::with_capacity(items.len());
        let mut dup_slots: Vec<u64> = Vec::new();
        for (idx, item) in items.into_iter().enumerate() {
            if let SessionReadValue::Any(Any::String(s)) = item
                && !seen.insert(s)
            {
                dup_slots.push(idx as u64);
            }
        }
        for slot in dup_slots.into_iter().rev() {
            self.session.array_remove(&target, slot, 1)?;
        }
        Ok(())
    }

    pub(super) fn child_graph_with_dups(
        &self,
    ) -> DocResult<(ChildGraph, std::collections::BTreeSet<String>)> {
        let mut graph = ChildGraph::new();
        let mut dup_parents = std::collections::BTreeSet::new();
        for (id, _) in self.session.read_map(&self.blocks_target)? {
            let (children, had_dups) = self.unique_children_with_dups(&id)?;
            if had_dups {
                dup_parents.insert(id.clone());
            }
            graph.insert(id, children);
        }
        Ok((graph, dup_parents))
    }

    pub(super) fn child_graph(&self) -> DocResult<ChildGraph> {
        Ok(self.child_graph_with_dups()?.0)
    }
}
