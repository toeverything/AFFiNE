//! Read-only backing of [`WorkspaceRootDoc`] and the reads that both backings share.

use std::sync::{Arc, OnceLock};

use blocksuite_playground_doc::crdt_v1::{TRUSTED_INTEGRATION_MAX_STEPS, new_doc_session};
use y_octo::{
    Any, CrdtReader, DocOptions, DocSession, RawDecoder, ReadDoc, ReadError, ReadLimits, ReadValue,
    SessionReadValue, TypePath, TypeTarget,
};

use super::root_doc::{ROOT_SESSION_CONFIG, WorkspaceRootDoc};
use super::{PageMetaEntry, rotate_doc_session_client_if_required};
use crate::error::{StoreError, StoreResult};

/// The wire limits of a trusted [`DocSession`] load: no count limit, but the default `Any` depth.
const ROOT_READ_LIMITS: ReadLimits = ReadLimits {
    max_input_bytes: usize::MAX,
    max_structs: usize::MAX,
    max_clients: usize::MAX,
    max_collection_entries: usize::MAX,
    max_any_depth: Any::DEFAULT_MAX_DEPTH,
    max_content_bytes: usize::MAX,
};

/// The document behind a [`WorkspaceRootDoc`].
pub(super) enum RootBacking {
    Session(DocSession<()>),
    Readonly(ReadonlyRoot),
}

impl RootBacking {
    /// The editable document. Fails before [`WorkspaceRootDoc::ensure_session`] opened it.
    pub(super) fn session(&self) -> StoreResult<&DocSession<()>> {
        match self {
            Self::Session(session) => Ok(session),
            Self::Readonly(_) => Err(session_not_open()),
        }
    }

    pub(super) fn session_mut(&mut self) -> StoreResult<&mut DocSession<()>> {
        match self {
            Self::Session(session) => Ok(session),
            Self::Readonly(_) => Err(session_not_open()),
        }
    }
}

fn session_not_open() -> StoreError {
    StoreError::YOcto("the root document has no editable session".into())
}

/// Run `$body` with `$root` bound to the [`RootRead`] of either backing.
/// The caller imports [`RootBacking`].
macro_rules! read_root {
    ($doc:expr, $root:ident => $body:expr) => {
        match &$doc.root {
            RootBacking::Session($root) => $body,
            RootBacking::Readonly(readonly) => {
                let $root = &readonly.doc();
                $body
            }
        }
    };
}
pub(super) use read_root;

/// An immutable root document that borrows its strings from the encoded update.
pub(super) struct ReadonlyRoot {
    raw: Arc<[u8]>,
    doc: ReadDoc,
    /// Whether `raw` has no gap, also not a trailing `Skip` range that `doc` does not report.
    full_snapshot: bool,
    client_id: u64,
    /// Positions in the page list, sorted by page ID.
    page_order: OnceLock<Vec<usize>>,
}

impl ReadonlyRoot {
    fn decode(raw: Arc<[u8]>, client_id: u64) -> StoreResult<Self> {
        let full = ReadDoc::from_full_update_v1_with_limits(Arc::clone(&raw), ROOT_READ_LIMITS);
        let full_snapshot = full.is_ok();
        let doc = match full {
            // A session also opens an update with a `Skip` range or a missing dependency.
            Err(ReadError::IncompleteSnapshot(_)) => {
                ReadDoc::from_update_v1_with_limits(Arc::clone(&raw), ROOT_READ_LIMITS)
            }
            full => full,
        }
        .map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
        Ok(Self {
            raw,
            doc,
            full_snapshot,
            client_id,
            page_order: OnceLock::new(),
        })
    }

    pub(super) fn doc(&self) -> &ReadDoc {
        &self.doc
    }

    /// Free the decoded document, but keep the bytes and with them each encoding.
    fn release_doc(&mut self) -> StoreResult<()> {
        self.doc = ReadDoc::from_update_v1([0, 0].as_slice())
            .map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
        self.page_order = OnceLock::new();
        Ok(())
    }

    fn open_session(&self, space_id: &str) -> StoreResult<DocSession<()>> {
        open_session(&self.raw, self.client_id, space_id)
    }

    /// Find `page_id` in `pages`, the page list of this document.
    pub(super) fn find_page<'a>(
        &self,
        pages: &'a [PageMetaEntry],
        page_id: &str,
    ) -> Option<&'a PageMetaEntry> {
        let order = self.page_order.get_or_init(|| {
            let mut order: Vec<_> = (0..pages.len()).collect();
            blocksuite_playground_doc::wasm_sort::sort_unstable_by(&mut order, |&a, &b| {
                pages[a].id.cmp(&pages[b].id)
            });
            order
        });
        let slot = order
            .binary_search_by(|&index| pages[index].id.as_str().cmp(page_id))
            .ok()?;
        pages.get(order[slot])
    }
}

fn open_session(raw: &[u8], client_id: u64, space_id: &str) -> StoreResult<DocSession<()>> {
    let options = DocOptions::from_identity(client_id, space_id.to_owned());
    if raw == [0, 0] {
        return Ok(new_doc_session(options, ROOT_SESSION_CONFIG));
    }
    let mut session = DocSession::from_update_v1_with_max_remote_integration_steps(
        raw,
        options,
        ROOT_SESSION_CONFIG,
        TRUSTED_INTEGRATION_MAX_STEPS,
    )
    .map_err(|err| StoreError::InvalidBinary(err.to_string()))?;
    rotate_doc_session_client_if_required(&mut session)?;
    Ok(session)
}

/// Whether `update` has an item with `ContentJSON`, the values of old Yjs versions. A
/// [`ReadDoc`] returns such a value as its JSON text, but a session parses it.
///
/// The scan steps over each struct and does not allocate. It returns `None` for malformed
/// structs, and the decoder then reports the error.
fn update_has_json_content(update: &[u8]) -> Option<bool> {
    let mut wire = WireSkipper(RawDecoder::new(update));
    for _ in 0..wire.uint()? {
        let structs = wire.uint()?;
        wire.id()?;
        for _ in 0..structs {
            let info = wire.byte()?;
            let tag = info & 0x1f;
            // A GC or a `Skip` struct has only a length.
            if matches!(tag, 0 | 10) {
                wire.uint()?;
                continue;
            }
            if tag == 2 {
                return Some(true);
            }
            wire.item_header(info)?;
            wire.content(tag)?;
        }
    }
    Some(false)
}

/// Steps over the fields of a v1 update.
struct WireSkipper<'a>(RawDecoder<'a>);

impl WireSkipper<'_> {
    fn byte(&mut self) -> Option<u8> {
        self.0.read_u8().ok()
    }

    fn uint(&mut self) -> Option<u64> {
        self.0.read_var_u64().ok()
    }

    fn id(&mut self) -> Option<()> {
        self.uint()?;
        self.uint()?;
        Some(())
    }

    fn bytes(&mut self, len: u64) -> Option<()> {
        let rest = self.0.clone().drain();
        self.0 = RawDecoder::new(rest.get(usize::try_from(len).ok()?..)?);
        Some(())
    }

    /// A string or a buffer.
    fn buffer(&mut self) -> Option<()> {
        let len = self.uint()?;
        self.bytes(len)
    }

    fn item_header(&mut self, info: u8) -> Option<()> {
        const LEFT_ORIGIN: u8 = 0x80;
        const RIGHT_ORIGIN: u8 = 0x40;
        const PARENT_KEY: u8 = 0x20;
        if info & LEFT_ORIGIN != 0 {
            self.id()?;
        }
        if info & RIGHT_ORIGIN != 0 {
            self.id()?;
        }
        if info & (LEFT_ORIGIN | RIGHT_ORIGIN) == 0 {
            if self.uint()? == 1 {
                self.buffer()?;
            } else {
                self.id()?;
            }
            if info & PARENT_KEY != 0 {
                self.buffer()?;
            }
        }
        Some(())
    }

    fn content(&mut self, tag: u8) -> Option<()> {
        match tag {
            // Deleted
            1 => self.uint().map(drop),
            // Binary, string, and embed
            3..=5 => self.buffer(),
            // Format
            6 => {
                self.buffer()?;
                self.buffer()
            }
            // Type. An XML element and an XML hook also have a name.
            7 => match self.uint()? {
                3 | 5 => self.buffer(),
                _ => Some(()),
            },
            // Any
            8 => {
                for _ in 0..self.uint()? {
                    self.any(0)?;
                }
                Some(())
            }
            // Subdocument
            9 => {
                self.buffer()?;
                self.any(0)
            }
            _ => None,
        }
    }

    fn any(&mut self, depth: usize) -> Option<()> {
        if depth > Any::DEFAULT_MAX_DEPTH {
            return None;
        }
        match self.byte()? {
            // Undefined, null, false, and true
            127 | 126 | 121 | 120 => Some(()),
            // Integer. Its first byte has the same continuation bit as an unsigned integer.
            125 => self.uint().map(drop),
            // Float32
            124 => self.bytes(4),
            // Float64 and BigInt64
            123 | 122 => self.bytes(8),
            // String and binary
            119 | 116 => self.buffer(),
            // Object
            118 => {
                for _ in 0..self.uint()? {
                    self.buffer()?;
                    self.any(depth + 1)?;
                }
                Some(())
            }
            // Array
            117 => {
                for _ in 0..self.uint()? {
                    self.any(depth + 1)?;
                }
                Some(())
            }
            _ => None,
        }
    }
}

impl WorkspaceRootDoc {
    /// Load an existing root document for read-only use with zero writeback.
    ///
    /// Reads borrow from `update` and build no [`DocSession`], so pass an owned buffer to avoid
    /// a copy that stays in memory. The first edit opens the session from the same bytes. A
    /// formatting cleanup of that load changes the document as in [`Self::from_update_v1`], but
    /// [`Self::has_local_writeback`] does not report it.
    ///
    /// An update with `ContentJSON` values opens the session at once.
    pub fn from_update_v1_readonly(
        space_id: impl Into<String>,
        client_id: u64,
        update: impl Into<Arc<[u8]>>,
    ) -> StoreResult<Self> {
        let mut raw = update.into();
        if raw.is_empty() {
            raw = Arc::from([0, 0]);
        }
        let space_id = space_id.into();
        let revision = u64::from(raw[..] != [0, 0]);
        if update_has_json_content(&raw) == Some(true) {
            let session = open_session(&raw, client_id, &space_id)?;
            let baseline_sv = encode_session_sv(&session)?;
            let root = RootBacking::Session(session);
            let mut doc = Self::with_backing(space_id, root, revision);
            doc.baseline_sv = baseline_sv;
            return Ok(doc);
        }
        let root = RootBacking::Readonly(ReadonlyRoot::decode(raw, client_id)?);
        Ok(Self::with_backing(space_id, root, revision))
    }

    /// Open the editable session of a read-only document. The revision and the cached page list
    /// stay valid, because the session holds the same state.
    pub(super) fn ensure_session(&mut self) -> StoreResult<&mut DocSession<()>> {
        self.ensure_session_with(ReadonlyRoot::open_session)
    }

    fn ensure_session_with(
        &mut self,
        open: impl FnOnce(&ReadonlyRoot, &str) -> StoreResult<DocSession<()>>,
    ) -> StoreResult<&mut DocSession<()>> {
        if let RootBacking::Readonly(readonly) = &mut self.root {
            // The session takes the memory of the decoded document, so the two never add up.
            readonly.release_doc()?;
            let opened = open(readonly, &self.space_id)
                .and_then(|session| Ok((encode_session_sv(&session)?, session)));
            match opened {
                Ok((baseline_sv, session)) => {
                    self.baseline_sv = baseline_sv;
                    self.root = RootBacking::Session(session);
                }
                Err(err) => {
                    let raw = Arc::clone(&readonly.raw);
                    *readonly = ReadonlyRoot::decode(raw, readonly.client_id)?;
                    return Err(err);
                }
            }
        }
        self.root.session_mut()
    }

    /// Encode the full v1 update for persistence.
    ///
    /// A read-only document returns the bytes that it was loaded from.
    pub fn encode_update_v1(&self) -> StoreResult<Vec<u8>> {
        match &self.root {
            RootBacking::Session(session) => session.encode_diff_v1(&[0]).map_err(y_error),
            RootBacking::Readonly(readonly) => Ok(readonly.raw.to_vec()),
        }
    }

    /// Encode the current state vector.
    pub fn encode_state_vector_v1(&self) -> StoreResult<Vec<u8>> {
        match &self.root {
            RootBacking::Session(session) => encode_session_sv(session),
            // The wire functions keep structs that wait for a missing dependency, and `Skip`
            // ranges. A session does not.
            RootBacking::Readonly(readonly) if !readonly.full_snapshot => {
                encode_session_sv(&readonly.open_session(&self.space_id)?)
            }
            RootBacking::Readonly(readonly) => {
                y_octo::encode_state_vector_from_update_v1(&readonly.raw).map_err(y_error)
            }
        }
    }

    /// Encode a v1 diff against `remote_sv`.
    pub fn encode_diff_v1(&self, remote_sv: &[u8]) -> StoreResult<Vec<u8>> {
        match &self.root {
            RootBacking::Session(session) => session.encode_diff_v1(remote_sv),
            RootBacking::Readonly(readonly) if !readonly.full_snapshot => readonly
                .open_session(&self.space_id)?
                .encode_diff_v1(remote_sv),
            RootBacking::Readonly(readonly) => y_octo::diff_update_v1(&readonly.raw, remote_sv),
        }
        .map_err(y_error)
    }
}

pub(super) fn encode_session_sv(session: &DocSession<()>) -> StoreResult<Vec<u8>> {
    session.encode_state_vector_v1().map_err(y_error)
}

fn y_error(error: impl std::fmt::Display) -> StoreError {
    StoreError::YOcto(error.to_string())
}

/// Reads of the root document that work on an editable session and on a [`ReadDoc`].
pub(super) trait RootRead {
    type Value: RootValue;

    /// The value of `key` in the top-level map `root`.
    fn root_field(&self, root: &str, key: &str) -> Option<Self::Value>;

    /// The value of `key` in a shared map or a plain object.
    fn field(&self, entry: &Self::Value, key: &str) -> Option<Self::Value>;

    /// Visit each entry of a shared map. Any other value has no entries.
    fn visit_map(
        &self,
        map: &Self::Value,
        visit: impl FnMut(&str, Self::Value) -> StoreResult<()>,
    ) -> StoreResult<()>;

    /// The elements of a shared or plain array, or `None` for any other value.
    fn array_items(
        &self,
        value: Self::Value,
    ) -> StoreResult<Option<impl Iterator<Item = Self::Value>>>;
}

/// A value that a [`RootRead`] returns.
pub(super) trait RootValue {
    fn is_shared_map(&self) -> bool;
    fn is_shared_array(&self) -> bool;
    fn is_plain_array(&self) -> bool;
    fn is_true(&self) -> bool;
    fn into_string(self) -> Option<String>;
    fn as_f64(&self) -> Option<f64>;

    /// The value as an integer. A float loses its fraction.
    fn as_i64(&self) -> Option<i64>;
}

impl RootRead for DocSession<()> {
    type Value = SessionReadValue;

    fn root_field(&self, root: &str, key: &str) -> Option<SessionReadValue> {
        self.get_map_value(&TypeTarget::Path(TypePath::root(root)), key)
            .ok()?
    }

    fn field(&self, entry: &SessionReadValue, key: &str) -> Option<SessionReadValue> {
        match entry {
            SessionReadValue::Map(id) => self
                .get_map_value(&TypeTarget::Identity(id.clone()), key)
                .ok()?,
            SessionReadValue::Any(Any::Object(values)) => {
                values.get(key).cloned().map(SessionReadValue::Any)
            }
            _ => None,
        }
    }

    fn visit_map(
        &self,
        map: &SessionReadValue,
        mut visit: impl FnMut(&str, SessionReadValue) -> StoreResult<()>,
    ) -> StoreResult<()> {
        let SessionReadValue::Map(id) = map else {
            return Ok(());
        };
        self.read_map(&TypeTarget::Identity(id.clone()))
            .map_err(y_error)?
            .into_iter()
            .try_for_each(|(key, value)| visit(&key, value))
    }

    fn array_items(
        &self,
        value: SessionReadValue,
    ) -> StoreResult<Option<impl Iterator<Item = SessionReadValue>>> {
        let items: Vec<_> = match value {
            SessionReadValue::Array(id) => self
                .read_array(&TypeTarget::Identity(id))
                .map_err(y_error)?,
            SessionReadValue::Any(Any::Array(values)) => {
                values.into_iter().map(SessionReadValue::Any).collect()
            }
            _ => return Ok(None),
        };
        Ok(Some(items.into_iter()))
    }
}

impl RootValue for SessionReadValue {
    fn is_shared_map(&self) -> bool {
        matches!(self, Self::Map(_))
    }

    fn is_shared_array(&self) -> bool {
        matches!(self, Self::Array(_))
    }

    fn is_plain_array(&self) -> bool {
        matches!(self, Self::Any(Any::Array(_)))
    }

    fn is_true(&self) -> bool {
        matches!(self, Self::Any(Any::True))
    }

    fn into_string(self) -> Option<String> {
        match self {
            Self::Any(Any::String(value)) => Some(value),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Any(Any::Integer(n)) => Some(f64::from(*n)),
            Self::Any(Any::BigInt64(n)) => Some(*n as f64),
            Self::Any(Any::Float64(n)) => Some(n.0),
            Self::Any(Any::Float32(n)) => Some(f64::from(n.0)),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Any(Any::Integer(n)) => Some(i64::from(*n)),
            Self::Any(Any::BigInt64(n)) => Some(*n),
            _ => self.as_f64().map(|n| n as i64),
        }
    }
}

impl<'a> RootRead for &'a ReadDoc {
    type Value = ReadValue<'a>;

    fn root_field(&self, root: &str, key: &str) -> Option<ReadValue<'a>> {
        self.map(root)?.get(key)
    }

    fn field(&self, entry: &ReadValue<'a>, key: &str) -> Option<ReadValue<'a>> {
        match entry {
            ReadValue::Map(map) => map.get(key),
            ReadValue::Any(value) => value.get(key).map(ReadValue::Any),
            _ => None,
        }
    }

    fn visit_map(
        &self,
        map: &ReadValue<'a>,
        mut visit: impl FnMut(&str, ReadValue<'a>) -> StoreResult<()>,
    ) -> StoreResult<()> {
        map.as_map()
            .into_iter()
            .flat_map(|map| map.iter())
            .try_for_each(|(key, value)| visit(key, value))
    }

    fn array_items(
        &self,
        value: ReadValue<'a>,
    ) -> StoreResult<Option<impl Iterator<Item = ReadValue<'a>>>> {
        let shared = value.as_array().map(|array| array.iter());
        let plain = value.as_any().and_then(|value| value.array());
        if shared.is_none() && plain.is_none() {
            return Ok(None);
        }
        let plain = plain.into_iter().flatten().map(ReadValue::Any);
        Ok(Some(shared.into_iter().flatten().chain(plain)))
    }
}

impl RootValue for ReadValue<'_> {
    fn is_shared_map(&self) -> bool {
        matches!(self, Self::Map(_))
    }

    fn is_shared_array(&self) -> bool {
        matches!(self, Self::Array(_))
    }

    fn is_plain_array(&self) -> bool {
        matches!(self, Self::Any(value) if value.array().is_some())
    }

    fn is_true(&self) -> bool {
        matches!(self, Self::Any(value) if value.as_bool() == Some(true))
    }

    fn into_string(self) -> Option<String> {
        self.as_any()?.as_str().map(str::to_owned)
    }

    fn as_f64(&self) -> Option<f64> {
        self.as_any()?.as_f64()
    }

    fn as_i64(&self) -> Option<i64> {
        let value = self.as_any()?;
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|value| value as i64))
    }
}

#[cfg(test)]
mod tests {
    use y_octo::{CrdtWrite, CrdtWriter, RawEncoder, SessionConfig, SessionValue, YTypeKind};

    use super::*;
    use crate::workspace_db::{
        CollectionFilter, NavigationEdit, PageIdSource, WorkspaceCollection,
    };

    const CLIENT: u64 = 99;

    fn write_pages(root: &mut WorkspaceRootDoc, slot: usize, pages: usize) {
        for i in 0..pages {
            let id = format!("p{slot}-{i}");
            let ts = 1_000 + i as i64;
            root.create_page(PageIdSource::Explicit(&id), &id, ts)
                .unwrap();
            if i % 5 == 1 {
                root.trash_page(&id, ts).unwrap();
            }
            if i % 7 == 2 {
                root.delete_page(&id).unwrap();
            }
        }
    }

    // The first client writes the meta and its pages in one session. Each other client
    // loads the meta with an ID of its own, so no load rotates a client ID.
    fn pages_with_tombstones(clients: &[u64], pages: usize) -> Vec<u8> {
        use y_octo::CrdtRead;
        let mut seed = WorkspaceRootDoc::new("ws-ro", clients[0]);
        seed.initialize_named_meta("Readonly").unwrap();
        let base = seed.encode_update_v1().unwrap();
        write_pages(&mut seed, 0, pages);
        let mut updates = vec![seed.encode_update_v1().unwrap()];
        for (slot, &client) in clients.iter().enumerate().skip(1) {
            let mut replica = WorkspaceRootDoc::from_update_v1("ws-ro", client, &base).unwrap();
            write_pages(&mut replica, slot, pages);
            updates.push(replica.encode_update_v1().unwrap());
        }
        let refs: Vec<&[u8]> = updates.iter().map(Vec::as_slice).collect();
        let merged = blocksuite_playground_doc::crdt_v1::merge_crdt_updates_v1(&refs).unwrap();
        let sv = y_octo::encode_state_vector_from_update_v1(&merged).unwrap();
        let sv = y_octo::StateVector::read(&mut y_octo::RawDecoder::new(&sv)).unwrap();
        assert_eq!(sv.len(), clients.len(), "{clients:?}");
        merged
    }

    fn concurrent_bold() -> Vec<u8> {
        let bold = || y_octo::TextAttributes::from([("bold".to_string(), Any::True)]);
        let config = SessionConfig::default();
        let mut a =
            DocSession::<()>::with_config(DocOptions::from_identity(1, "ws-ro".into()), config);
        let text: TypeTarget = a.ensure_root("t", YTypeKind::Text).unwrap().into();
        let base = a.text_insert(&text, 0, "hello").unwrap().unwrap().update;
        let mut b =
            DocSession::<()>::with_config(DocOptions::from_identity(2, "ws-ro".into()), config);
        b.apply_update_v1(&base).unwrap();
        let from_a = a.text_format(&text, 0, 5, bold()).unwrap().unwrap().update;
        let from_b = b.text_format(&text, 0, 5, bold()).unwrap().unwrap().update;
        y_octo::merge_updates_v1([base.as_slice(), from_a.as_slice(), from_b.as_slice()])
            .unwrap()
            .encode_v1()
            .unwrap()
    }

    fn text(value: &str) -> SessionValue {
        SessionValue::Any(Any::String(value.into()))
    }

    fn map<const N: usize>(entries: [(&str, SessionValue); N]) -> SessionValue {
        SessionValue::Map(entries.map(|(key, value)| (key.into(), value)).into())
    }

    fn object<const N: usize>(entries: [(&str, Any); N]) -> Any {
        Any::Object(Box::new(
            entries
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        ))
    }

    /// Pages with duplicate, empty, sparse, and mistyped fields, and collections and tags as
    /// shared lists or as plain values.
    fn irregular_root(shared: bool) -> Vec<u8> {
        let string = |value: &str| Any::String(value.into());
        let mut doc = WorkspaceRootDoc::new("ws-ro", 21);
        doc.initialize_named_meta("Irregular").unwrap();
        doc.create_page(PageIdSource::Explicit("page"), "Page", 5)
            .unwrap();
        let number = SessionValue::Any;
        let list = |items: Vec<Any>| {
            if shared {
                SessionValue::Array(items.into_iter().map(SessionValue::Any).collect())
            } else {
                SessionValue::Any(Any::Array(items))
            }
        };
        let pages = vec![
            text("not a page"),
            map([("id", text("")), ("title", text("Empty ID"))]),
            map([
                ("id", text("twice")),
                ("title", text("First")),
                ("createDate", number(Any::BigInt64(1 << 40))),
                ("updatedDate", number(Any::Float64(7.9.into()))),
                ("trash", number(Any::True)),
                ("trashDate", number(Any::Float32((-3.5).into()))),
                ("tags", list(["b", "a", "b"].map(string).into())),
            ]),
            map([("id", text("twice")), ("title", text("Second"))]),
            map([("id", text("sparse"))]),
            map([
                ("id", text("mistyped")),
                ("title", number(Any::Integer(1))),
                ("createDate", text("today")),
                ("updatedDate", number(Any::Float64(f64::NAN.into()))),
                ("trash", number(Any::False)),
                ("trashDate", number(Any::Null)),
                ("tags", list(vec![Any::Integer(1), string("c"), Any::Null])),
            ]),
            SessionValue::Any(object([("id", string("plain page"))])),
        ];
        let tags = vec![
            object([
                ("id", string("a")),
                ("value", string("Tag A")),
                ("color", string("red")),
                ("createDate", Any::Integer(3)),
                ("updateDate", Any::Float64(f64::INFINITY.into())),
            ]),
            object([("id", string("b"))]),
            object([
                ("id", string("c")),
                ("value", string("Tag C")),
                ("color", string("blue")),
                ("createDate", Any::Integer(3)),
                ("updateDate", Any::Float64(8.5.into())),
            ]),
            Any::Null,
        ];
        let collection = |name: &str, date: i64, members: &[&str]| {
            let filter = object([
                ("type", string("system")),
                ("key", string("tags")),
                ("method", string("include-all")),
                ("value", string("a")),
            ]);
            object([
                ("id", string("c1")),
                ("name", string(name)),
                ("updateDate", Any::BigInt64(date)),
                (
                    "allowList",
                    Any::Array(members.iter().map(|member| string(member)).collect()),
                ),
                ("rules", object([("filters", Any::Array(vec![filter]))])),
            ])
        };
        let collections = vec![
            collection("Old", 1, &["page", "twice"]),
            string("not a collection"),
            collection("New", 2, &["sparse", "page"]),
        ];
        doc.with_tx(|root| {
            let meta = TypeTarget::Path(TypePath::root("meta"));
            root.array_push(
                &TypeTarget::Path(TypePath::root("meta").key("pages")),
                pages,
            )
            .map_err(y_error)?;
            root.map_set(&meta, "avatar".into(), text("blob-key"))
                .map_err(y_error)?;
            let properties = if shared {
                map([("tags", map([("options", list(tags))]))])
            } else {
                SessionValue::Any(object([("tags", object([("options", Any::Array(tags))]))]))
            };
            root.map_set(&meta, "properties".into(), properties)
                .map_err(y_error)?;
            let setting = root
                .ensure_root("setting", YTypeKind::Map)
                .map_err(y_error)?;
            root.map_set(&setting.into(), "collections".into(), list(collections))
                .map_err(y_error)?;
            Ok(())
        })
        .unwrap();
        doc.encode_update_v1().unwrap()
    }

    /// An update whose second range of client 11 waits behind a `Skip`, and one whose client 12
    /// waits for a client that the update does not hold.
    fn incomplete_roots() -> [Vec<u8>; 2] {
        let merge = |updates: [&[u8]; 2]| {
            y_octo::merge_updates_v1(updates)
                .unwrap()
                .encode_v1()
                .unwrap()
        };
        let mut seed = WorkspaceRootDoc::new("ws-ro", 11);
        seed.initialize_named_meta("Incomplete").unwrap();
        write_pages(&mut seed, 0, 3);
        let base = seed.encode_update_v1().unwrap();
        let create = |doc: &mut WorkspaceRootDoc, id| {
            let page = doc.create_page(PageIdSource::Explicit(id), id, 1).unwrap();
            page.update.unwrap()
        };
        let mut replica = WorkspaceRootDoc::from_update_v1("ws-ro", 12, &base).unwrap();
        let missing = create(&mut seed, "missing");
        let late = create(&mut seed, "late");
        replica.apply_remote_update(&missing).unwrap();
        let dependent = replica.trash_page("missing", 9).unwrap().unwrap();
        [
            merge([base.as_slice(), late.as_slice()]),
            merge([base.as_slice(), dependent.as_slice()]),
        ]
    }

    /// A complete update of one client that ends in a `Skip` range.
    fn trailing_skip_root() -> Vec<u8> {
        let mut doc = WorkspaceRootDoc::new("ws-ro", 11);
        doc.initialize_named_meta("Trailing skip").unwrap();
        let mut bytes = doc.encode_update_v1().unwrap();
        // One client block with a one-byte struct count, and an empty delete set.
        assert_eq!((bytes[0], bytes.last()), (1, Some(&0)));
        assert!(bytes[1] < 0x7f);
        bytes[1] += 1;
        bytes.pop();
        bytes.extend([10, 5, 0]);
        bytes
    }

    /// How [`legacy_root`] writes each value of a page and the collection.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum LegacyValue {
        /// `ContentJSON` with JSON text.
        Json,
        /// `ContentAny` with the same JSON text as a plain string.
        AnyString,
    }

    /// One page and one collection list, written as old Yjs versions or as plain strings.
    fn legacy_root(kind: LegacyValue) -> Vec<u8> {
        const CLIENT: u64 = 7;
        const PARENT_KEY: u8 = 0x20;
        let mut wire = RawEncoder::default();
        let value = |wire: &mut RawEncoder, info: u8, parent: u64, key: &str, json: &str| {
            let tag = if kind == LegacyValue::Json { 2 } else { 8 };
            wire.write_u8(info | tag).unwrap();
            wire.write_var_u64(0).unwrap();
            wire.write_item_id(&y_octo::Id::new(CLIENT, parent))
                .unwrap();
            if info & PARENT_KEY != 0 {
                wire.write_var_string(key).unwrap();
            }
            wire.write_var_u64(1).unwrap();
            match kind {
                LegacyValue::Json => wire.write_var_string(json).unwrap(),
                LegacyValue::AnyString => Any::String(json.into()).write(wire).unwrap(),
            }
        };
        let list = |wire: &mut RawEncoder, root: &str, key: &str| {
            wire.write_u8(7 | PARENT_KEY).unwrap();
            wire.write_var_u64(1).unwrap();
            wire.write_var_string(root).unwrap();
            wire.write_var_string(key).unwrap();
            wire.write_var_u64(0).unwrap();
        };
        for number in [1, 8, CLIENT, 0] {
            wire.write_var_u64(number).unwrap();
        }
        // Clock 0: the page list. Clock 1: a page map in it. Clocks 2 to 5: the page fields.
        list(&mut wire, "meta", "pages");
        wire.write_u8(7).unwrap();
        wire.write_var_u64(0).unwrap();
        wire.write_item_id(&y_octo::Id::new(CLIENT, 0)).unwrap();
        wire.write_var_u64(1).unwrap();
        for (key, json) in [
            ("id", r#""p""#),
            ("title", r#""2026 Roadmap""#),
            ("trash", "true"),
            ("createDate", "123"),
        ] {
            value(&mut wire, PARENT_KEY, 1, key, json);
        }
        // Clock 6: the collection list. Clock 7: a collection in it.
        list(&mut wire, "setting", "collections");
        value(
            &mut wire,
            0,
            6,
            "",
            r#"{"id":"c1","name":"[WIP]","allowList":["p"]}"#,
        );
        wire.write_var_u64(0).unwrap();
        wire.into_inner()
    }

    fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
        let [skip, missing_client_range] = incomplete_roots();
        vec![
            ("empty", Vec::new()),
            ("empty update", vec![0, 0]),
            ("single client", pages_with_tombstones(&[11], 60)),
            ("multi client", pages_with_tombstones(&[11, 12, 13], 40)),
            ("concurrent bold", concurrent_bold()),
            ("irregular shared lists", irregular_root(true)),
            ("irregular plain lists", irregular_root(false)),
            ("skipped range", skip),
            ("missing dependency", missing_client_range),
            ("trailing skip", trailing_skip_root()),
        ]
    }

    fn open(client: u64, bytes: &[u8]) -> (WorkspaceRootDoc, WorkspaceRootDoc) {
        (
            WorkspaceRootDoc::from_update_v1_readonly("ws-ro", client, bytes).unwrap(),
            WorkspaceRootDoc::from_update_v1("ws-ro", client, bytes).unwrap(),
        )
    }

    fn is_readonly(doc: &WorkspaceRootDoc) -> bool {
        matches!(doc.root, RootBacking::Readonly(_))
    }

    fn assert_equal_reads(doc: &WorkspaceRootDoc, expected: &WorkspaceRootDoc, name: &str) {
        macro_rules! assert_equal {
            ($($read:expr),+ $(,)?) => {
                $({
                    let read: fn(&WorkspaceRootDoc) -> _ = $read;
                    assert_eq!(read(doc), read(expected), "{name}: {}", stringify!($read));
                })+
            };
        }
        assert_equal!(
            |doc| doc.list_pages().unwrap(),
            |doc| doc.list_pages_shared().unwrap(),
            |doc| {
                let mut ids = Vec::new();
                doc.for_each_page(|page| ids.push(page.id.clone())).unwrap();
                ids
            },
            |doc| doc.revision(),
            |doc| doc.space_id().to_owned(),
            |doc| doc.is_meta_initialized(),
            |doc| doc.name(),
            |doc| doc.meta_string("avatar"),
            |doc| doc.has_navigation_tags(),
            |doc| doc.has_navigation_collections(),
            |doc| doc.navigation_tags().unwrap(),
            |doc| doc.navigation_tags_with_sort_dates().unwrap(),
            |doc| doc.navigation_collections().unwrap(),
            |doc| doc.defined_tag_ids().unwrap(),
            |doc| doc.collection_allow_list("c1").unwrap(),
            |doc| doc.collection_allow_list("absent").unwrap(),
            |doc| doc.subdoc_guids().unwrap(),
            |doc| doc.encode_state_vector_v1().unwrap(),
        );
        let pages = expected.list_pages().unwrap();
        for id in pages
            .iter()
            .map(|page| page.id.as_str())
            .chain(["", "absent", "plain page"])
        {
            assert_eq!(
                doc.get_page(id).unwrap(),
                expected.get_page(id).unwrap(),
                "{name}: {id}"
            );
        }
    }

    /// Cross-apply two encodings of one state. The v1 encoder writes clients in hash order, so
    /// their bytes can differ.
    fn assert_same_state(a: &[u8], b: &[u8], name: &str) {
        for (target, other) in [(a, b), (b, a)] {
            let mut merged = WorkspaceRootDoc::from_update_v1("ws-ro", 5, target).unwrap();
            let state = |doc: &WorkspaceRootDoc| {
                (
                    doc.encode_state_vector_v1().unwrap(),
                    doc.list_pages().unwrap(),
                    doc.encode_update_v1().unwrap().len(),
                )
            };
            let before = state(&merged);
            merged.apply_remote_update(other).unwrap();
            assert_eq!(state(&merged), before, "{name}");
        }
    }

    #[test]
    fn readonly_reads_and_encodings_match_a_session_without_opening_one() {
        for (name, bytes) in fixtures() {
            // Clients 11 and 1 also write the fixtures.
            for client in [11, 1, CLIENT] {
                let (readonly, writable) = open(client, &bytes);
                assert_equal_reads(&readonly, &writable, name);
                assert!(!readonly.has_local_writeback().unwrap(), "{name}");
                assert!(Arc::ptr_eq(
                    &readonly.list_pages_shared().unwrap(),
                    &readonly.list_pages_shared().unwrap()
                ));

                let encoded = readonly.encode_update_v1().unwrap();
                let expected: &[u8] = if bytes.is_empty() { &[0, 0] } else { &bytes };
                assert_eq!(encoded, expected, "{name}");
                assert_same_state(&encoded, &writable.encode_update_v1().unwrap(), name);

                for sv in [vec![0], writable.encode_state_vector_v1().unwrap()] {
                    let [mut from_readonly, mut from_writable] =
                        [&readonly, &writable].map(|doc| {
                            let mut peer = WorkspaceRootDoc::new("ws-ro", 5);
                            if sv != [0] {
                                peer.apply_remote_update(&encoded).unwrap();
                            }
                            peer.apply_remote_update(&doc.encode_diff_v1(&sv).unwrap())
                                .unwrap();
                            peer
                        });
                    from_readonly.revision = 0;
                    from_writable.revision = 0;
                    from_readonly.clear_page_caches();
                    from_writable.clear_page_caches();
                    assert_equal_reads(&from_readonly, &from_writable, name);
                }
                assert!(is_readonly(&readonly), "{name}");
            }
        }
    }

    #[test]
    fn readonly_state_vector_and_diff_of_an_incomplete_update_match_a_session() {
        for bytes in incomplete_roots() {
            let (readonly, writable) = open(CLIENT, &bytes);
            let RootBacking::Readonly(root) = &readonly.root else {
                panic!("expected a read-only root");
            };
            assert!(root.doc().is_incomplete());
            let current = writable.encode_state_vector_v1().unwrap();
            assert_eq!(readonly.encode_state_vector_v1().unwrap(), current);
            // An empty peer, a peer that holds one clock of client 11, and a current peer.
            for sv in [vec![0], vec![1, 11, 1], current] {
                let [diff, expected] =
                    [&readonly, &writable].map(|doc| doc.encode_diff_v1(&sv).unwrap());
                assert_eq!(diff.len(), expected.len(), "{sv:?}");
                let [from_diff, from_expected] = [&diff, &expected].map(|diff| {
                    let mut peer = WorkspaceRootDoc::from_update_v1("ws-ro", 5, &bytes).unwrap();
                    peer.apply_remote_update(diff).unwrap();
                    peer
                });
                assert_equal_reads(&from_diff, &from_expected, "incomplete");
            }
            assert!(is_readonly(&readonly));
        }
    }

    #[test]
    fn readonly_encodings_drop_a_trailing_skip_as_a_session_does() {
        let bytes = trailing_skip_root();
        let (readonly, writable) = open(CLIENT, &bytes);
        let RootBacking::Readonly(root) = &readonly.root else {
            panic!("expected a read-only root");
        };
        assert!(!root.doc().is_incomplete());
        // One client, so the encodings have one order.
        let sv = writable.encode_state_vector_v1().unwrap();
        assert_eq!(readonly.encode_state_vector_v1().unwrap(), sv);
        for sv in [vec![0], vec![1, 11, 1], sv] {
            assert_eq!(
                readonly.encode_diff_v1(&sv).unwrap(),
                writable.encode_diff_v1(&sv).unwrap(),
                "{sv:?}"
            );
        }
        assert_ne!(
            readonly.encode_diff_v1(&[0]).unwrap(),
            y_octo::diff_update_v1(&bytes, &[0]).unwrap()
        );
        assert!(is_readonly(&readonly));
    }

    #[test]
    fn json_content_opens_a_session_and_equal_strings_do_not() {
        for kind in [LegacyValue::Json, LegacyValue::AnyString] {
            let bytes = legacy_root(kind);
            let json = kind == LegacyValue::Json;
            assert_eq!(update_has_json_content(&bytes), Some(json), "{kind:?}");
            let (mut doc, mut expected) = open(CLIENT, &bytes);
            assert_eq!(is_readonly(&doc), !json, "{kind:?}");
            assert_eq!(doc.revision(), 1);
            assert!(!doc.has_local_writeback().unwrap());

            let pages = doc.list_pages().unwrap();
            assert_eq!(pages.len(), 1, "{kind:?}");
            let page = (pages[0].id.as_str(), pages[0].title.as_str());
            let fields = (pages[0].trashed, pages[0].create_date_ms);
            if json {
                assert_eq!((page, fields), (("p", "2026 Roadmap"), (true, 123)));
                let collections = doc.navigation_collections().unwrap().unwrap();
                assert_eq!(collections.len(), 1);
                assert_eq!(collections[0].name, "[WIP]");
                assert_eq!(collections[0].allow_list, ["p"]);
            } else {
                let quoted = (r#""p""#, r#""2026 Roadmap""#);
                assert_eq!((page, fields), (quoted, (false, 0)));
                assert_eq!(doc.navigation_collections().unwrap(), Some(Vec::new()));
            }

            assert_equal_reads(&doc, &expected, "before the edit");
            for doc in [&mut doc, &mut expected] {
                doc.ensure_session().unwrap();
            }
            assert_equal_reads(&doc, &expected, "after the session opened");
            let id = pages[0].id.as_str();
            for doc in [&mut doc, &mut expected] {
                doc.rename_page(id, "Renamed").unwrap().unwrap();
            }
            assert_equal_reads(&doc, &expected, "after the edit");
        }
    }

    #[test]
    fn json_content_scan_steps_over_each_struct() {
        for (name, bytes) in fixtures() {
            let bytes: &[u8] = if bytes.is_empty() { &[0, 0] } else { &bytes };
            assert_eq!(update_has_json_content(bytes), Some(false), "{name}");
        }
        assert_eq!(update_has_json_content(&[]), None);

        // Each struct has the parent item (1, 0), unless it has an origin.
        let any = object([
            ("null", Any::Null),
            ("bool", Any::True),
            ("integer", Any::Integer(-70_000)),
            ("float", Any::Float32(0.5.into())),
            ("double", Any::Float64(0.1.into())),
            ("big", Any::BigInt64(1 << 40)),
            ("binary", Any::Binary(vec![2; 200])),
            (
                "list",
                Any::Array(vec![
                    Any::Undefined,
                    Any::False,
                    Any::String("\u{2}".into()),
                ]),
            ),
        ]);
        let mut any_bytes = RawEncoder::default();
        any.write(&mut any_bytes).unwrap();
        let any_bytes = any_bytes.into_inner();
        let structs: [(&str, Vec<u8>); 13] = [
            ("gc", vec![0, 0x82, 1]),
            ("skip", vec![10, 2]),
            ("deleted", vec![1, 0, 1, 0, 2]),
            ("binary", vec![3, 0, 1, 0, 2, 2, 2]),
            ("string with both origins", vec![0xc4, 1, 0, 1, 2, 1, b'x']),
            ("string with a left origin", vec![0xa4, 1, 0, 1, b'x']),
            ("string in a root", vec![0x24, 1, 1, b'r', 1, b'k', 1, b'x']),
            ("embed", vec![5, 0, 1, 0, 2, b'{', b'}']),
            ("format", vec![6, 0, 1, 0, 1, b'b', 1, b'2']),
            ("map", vec![7, 0, 1, 0, 1]),
            ("XML element", vec![7, 0, 1, 0, 3, 1, b'p']),
            ("any", [&[8, 0, 1, 0, 2][..], &any_bytes, &[126]].concat()),
            (
                "subdocument",
                [&[9, 0, 1, 0, 1, b'g'][..], &any_bytes].concat(),
            ),
        ];
        for (name, bytes) in &structs {
            let update = |tail: &[u8]| [&[1, 2, 1, 0], bytes.as_slice(), tail].concat();
            let plain = update(&[4, 0, 1, 0, 1, b'x', 0]);
            assert_eq!(update_has_json_content(&plain), Some(false), "{name}");
            let json = update(&[2, 0, 1, 0, 1, 1, b'1', 0]);
            assert_eq!(update_has_json_content(&json), Some(true), "{name}");
            // The delete set starts at the last byte.
            for end in 0..plain.len() - 1 {
                assert_eq!(
                    update_has_json_content(&plain[..end]),
                    None,
                    "{name}: {end}"
                );
            }
        }
        // An unknown content tag, an unknown `Any` tag, and a length past the end.
        for tail in [&[11, 0, 1, 0][..], &[8, 0, 1, 0, 1, 1], &[4, 0, 1, 0, 9, 0]] {
            let update = [&[1, 1, 1, 0], tail].concat();
            assert_eq!(update_has_json_content(&update), None, "{tail:?}");
        }
    }

    #[test]
    fn a_failed_open_leaves_a_readable_and_editable_root() {
        for (name, bytes) in fixtures() {
            let (mut readonly, mut writable) = open(CLIENT, &bytes);
            let mut decoded_is_free = false;
            let result = readonly.ensure_session_with(|root, _| {
                decoded_is_free = root.doc().root_names().next().is_none();
                Err(session_not_open())
            });
            assert!(matches!(result, Err(StoreError::YOcto(_))), "{name}");
            assert!(decoded_is_free, "{name}");
            assert!(is_readonly(&readonly), "{name}");
            assert!(!readonly.has_local_writeback().unwrap(), "{name}");
            assert_equal_reads(&readonly, &writable, name);
            for doc in [&mut readonly, &mut writable] {
                doc.ensure_session().unwrap();
            }
            assert_equal_reads(&readonly, &writable, name);
        }
    }

    #[test]
    fn readonly_empty_input_is_an_empty_document() {
        for bytes in [&[][..], &[0, 0]] {
            let mut doc = WorkspaceRootDoc::from_update_v1_readonly("ws-ro", 1, bytes).unwrap();
            assert_eq!(doc.revision(), 0);
            assert_eq!(doc.encode_update_v1().unwrap(), [0, 0]);
            assert_eq!(doc.encode_state_vector_v1().unwrap(), [0]);
            assert_eq!(doc.encode_diff_v1(&[0]).unwrap(), [0, 0]);
            assert_eq!(doc.list_pages().unwrap(), []);
            assert!(!doc.is_meta_initialized());
            assert!(is_readonly(&doc));
            assert!(doc.initialize_meta().unwrap().is_some());
            assert!(doc.is_meta_initialized());
        }
    }

    #[test]
    fn readonly_load_rejects_what_a_session_rejects() {
        // One map entry that nests plain arrays `depth` times.
        let nested = |depth: usize| {
            let mut bytes = vec![1, 1, 1, 0, 0x28, 1, 4];
            bytes.extend(b"meta");
            bytes.extend([1, b'x', 1]);
            bytes.extend([117, 1].repeat(depth));
            bytes.extend([126, 0]);
            bytes
        };
        for (bytes, valid) in [
            (nested(8), true),
            (nested(Any::DEFAULT_MAX_DEPTH + 2), false),
            (vec![0xff, 0xff, 0xff], false),
            (vec![1, 1, 11], false),
            (vec![0], false),
        ] {
            let results = [
                WorkspaceRootDoc::from_update_v1("ws-ro", 2, &bytes).err(),
                WorkspaceRootDoc::from_update_v1_readonly("ws-ro", 2, bytes.as_slice()).err(),
            ];
            for error in results {
                assert_eq!(error.is_none(), valid, "{bytes:?}");
                assert!(
                    matches!(error, None | Some(StoreError::InvalidBinary(_))),
                    "{bytes:?}"
                );
            }
        }
    }

    #[test]
    fn first_edit_of_a_readonly_root_matches_the_edit_of_a_session() {
        type Edit = fn(&mut WorkspaceRootDoc) -> Option<Vec<u8>>;
        fn collection() -> WorkspaceCollection {
            WorkspaceCollection {
                id: "c1".into(),
                name: "Changed".into(),
                allow_list: vec!["sparse".into()],
                filters: vec![CollectionFilter {
                    kind: "system".into(),
                    key: "tags".into(),
                    method: "include-all".into(),
                    value: None,
                }],
            }
        }
        fn navigate(doc: &mut WorkspaceRootDoc, edit: NavigationEdit) -> Option<Vec<u8>> {
            doc.edit_workspace_navigation(&edit, 50).unwrap()
        }
        let edits: [(&str, Edit); 14] = [
            ("create", |doc| {
                doc.create_page(PageIdSource::Explicit("new"), "New", 50)
                    .unwrap()
                    .update
            }),
            ("rename", |doc| doc.rename_page("page", "Renamed").unwrap()),
            ("trash", |doc| doc.trash_page("page", 50).unwrap()),
            ("restore", |doc| doc.restore_page("twice").unwrap()),
            ("delete", |doc| doc.delete_page("twice").unwrap()),
            ("page tags", |doc| {
                doc.set_page_tags("twice", &["a".into(), "c".into()])
                    .unwrap()
            }),
            ("define tag", |doc| {
                doc.define_tag("d", "Tag D", "green", 50).unwrap()
            }),
            ("delete tag", |doc| {
                navigate(doc, NavigationEdit::DeleteTag("a".into()))
            }),
            ("define collection", |doc| {
                doc.define_collection("c2", "Second").unwrap()
            }),
            ("update collection", |doc| {
                navigate(doc, NavigationEdit::UpdateCollection(collection()))
            }),
            ("add to collection", |doc| {
                navigate(
                    doc,
                    NavigationEdit::AddDocToCollection {
                        collection_id: "c1".into(),
                        doc_id: "new".into(),
                    },
                )
            }),
            ("share", |doc| {
                doc.apply_share_destinations("page", &["c".into()], Some("c1"), true)
                    .unwrap()
            }),
            ("migrate lists", |doc| {
                doc.migrate_navigation_lists().unwrap()
            }),
            ("remote update", |doc| {
                let mut peer =
                    WorkspaceRootDoc::from_update_v1("ws-ro", 77, &doc.encode_update_v1().unwrap())
                        .unwrap();
                let update = peer.rename_page("page", "Remote").unwrap();
                doc.apply_remote_update(update.as_ref().unwrap()).unwrap();
                update
            }),
        ];
        for shared in [true, false] {
            let bytes = irregular_root(shared);
            for (name, edit) in edits {
                // A read before the edit must not leave a stale page list behind.
                for read_first in [false, true] {
                    let (mut readonly, mut writable) = open(CLIENT, &bytes);
                    if read_first {
                        readonly.get_page("page").unwrap();
                        writable.get_page("page").unwrap();
                    }
                    let updates = [edit(&mut readonly), edit(&mut writable)];
                    assert_eq!(updates[0].is_some(), updates[1].is_some(), "{name}");
                    assert!(!is_readonly(&readonly), "{name}");
                    assert_equal_reads(&readonly, &writable, name);
                    let [encoded, expected] =
                        [&readonly, &writable].map(|doc| doc.encode_update_v1().unwrap());
                    assert_same_state(&encoded, &expected, name);
                    assert_eq!(
                        readonly.has_local_writeback().unwrap(),
                        writable.has_local_writeback().unwrap(),
                        "{name}"
                    );

                    // A peer that holds the loaded state takes the edit from its own update.
                    if let Some(update) = &updates[0] {
                        let (_, mut peer) = open(5, &bytes);
                        peer.apply_remote_update(update).unwrap();
                        assert_eq!(
                            peer.encode_state_vector_v1().unwrap(),
                            readonly.encode_state_vector_v1().unwrap(),
                            "{name}"
                        );
                        assert_eq!(
                            peer.list_pages().unwrap(),
                            readonly.list_pages().unwrap(),
                            "{name}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn opened_session_keeps_the_revision_and_rotates_a_used_client() {
        for (name, bytes) in fixtures() {
            for client in [11, 1, CLIENT] {
                let (mut readonly, writable) = open(client, &bytes);
                assert_eq!(readonly.drain_unclaimed_commits().unwrap().len(), 0);
                assert!(is_readonly(&readonly), "{name}");
                let pages = readonly.list_pages_shared().unwrap();
                readonly.ensure_session().unwrap();
                assert!(!is_readonly(&readonly), "{name}");
                assert_eq!(readonly.revision(), writable.revision(), "{name}");
                assert!(Arc::ptr_eq(&readonly.list_pages_shared().unwrap(), &pages));
                assert!(!readonly.has_local_writeback().unwrap(), "{name}");
                let [opened, expected] =
                    [&readonly, &writable].map(|doc| doc.root.session().unwrap());
                assert!(!opened.client_required(), "{name}");
                assert_eq!(
                    opened.client() == client,
                    expected.client() == client,
                    "{name}"
                );
                assert_equal_reads(&readonly, &writable, name);
            }
        }
    }
}
