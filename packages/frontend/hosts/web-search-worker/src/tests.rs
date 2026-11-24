use blocksuite_playground_doc::{
    schema::{BlockSpec, ParagraphType},
    session::{PageDocSession, WorkspaceSession},
};

use super::*;

const WORKSPACE: &str = "ws";
const KEY: &str = "local:workspace:ws";

/// A request frame of `opcode` for store `key` with the fields that `fields` writes.
fn request(opcode: u8, key: &str, fields: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut frame = Writer::default();
    frame.u8(opcode);
    frame.str(key);
    fields(&mut frame);
    frame.bytes
}

/// Runs one request through the exported ABI and returns the payload of a success frame.
fn call(opcode: u8, key: &str, fields: impl FnOnce(&mut Writer)) -> Result<Vec<u8>, String> {
    let frame = request(opcode, key, fields);
    let ptr = search_worker_prepare(frame.len() as u32);
    assert_ne!(ptr, 0);
    STATE.with(|cell| cell.borrow_mut().input.copy_from_slice(&frame));
    let len = search_worker_invoke() as usize;
    let output = STATE.with(|cell| cell.borrow().output.clone());
    assert_eq!(output.len(), len);
    match output.split_first() {
        Some((1, payload)) => Ok(payload.to_vec()),
        Some((0, error)) => Err(String::from_utf8(error.to_vec()).unwrap()),
        other => panic!("bad response frame {other:?}"),
    }
}

fn frames(out: &mut Writer, frames: &[Vec<u8>]) {
    out.len(frames.len());
    for frame in frames {
        out.bytes(frame);
    }
}

/// A workspace store: the root document, the pages, and the clock of each document.
struct Store {
    root: WorkspaceSession,
    pages: BTreeMap<String, PageDocSession>,
    clocks: BTreeMap<String, i64>,
    now_ms: i64,
}

impl Store {
    fn new() -> Self {
        let mut root = WorkspaceSession::new(WORKSPACE, 2).unwrap();
        root.initialize_meta().unwrap();
        let mut store = Self {
            root,
            pages: BTreeMap::new(),
            clocks: BTreeMap::new(),
            now_ms: 1_000,
        };
        store.touch(WORKSPACE);
        store
    }

    fn touch(&mut self, doc_id: &str) {
        self.now_ms += 10;
        self.clocks.insert(doc_id.to_owned(), self.now_ms);
    }

    fn add_page(&mut self, id: &str, text: &str) {
        self.root.create_page(id, id, self.now_ms).unwrap();
        self.touch(WORKSPACE);
        let mut page = PageDocSession::new(id, 3).unwrap();
        page.add_block("page", BlockSpec::Page { title: id.into() }, None, None, 1)
            .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("page"),
            None,
            2,
        )
        .unwrap();
        page.add_block(
            "p",
            BlockSpec::Paragraph {
                paragraph_type: ParagraphType::Text,
                text: text.into(),
            },
            Some("note"),
            None,
            3,
        )
        .unwrap();
        self.pages.insert(id.to_owned(), page);
        self.touch(id);
    }

    fn edit_page(&mut self, id: &str, text: &str) {
        let page = self.pages.get_mut(id).unwrap();
        page.insert_text("p", "prop:text", 0, text, 4).unwrap();
        self.touch(id);
    }

    /// Replace the root document with one that lists only the pages that remain.
    fn drop_page(&mut self, id: &str) {
        self.pages.remove(id);
        let mut root = WorkspaceSession::new(WORKSPACE, 5).unwrap();
        root.initialize_meta().unwrap();
        for page in self.pages.keys() {
            root.create_page(page.as_str(), page.as_str(), self.now_ms)
                .unwrap();
        }
        self.root = root;
        self.touch(WORKSPACE);
    }

    fn frames_of(&self, doc_id: &str) -> Vec<Vec<u8>> {
        if doc_id == WORKSPACE {
            return vec![self.root.root().encode_update_v1().unwrap()];
        }
        self.pages
            .get(doc_id)
            .map(|page| vec![page.encode_update_v1().unwrap()])
            .unwrap_or_default()
    }

    /// What `search-worker.js` does before a search: plan, read the root document when the
    /// plan asks for it, plan again, and index the changed pages. Returns the removed pages
    /// and the indexed pages.
    fn reconcile(&self, key: &str) -> (u32, Vec<String>) {
        let plan = || {
            call(OPCODE_PLAN, key, |out| {
                out.len(self.clocks.len());
                for (doc_id, stamp) in &self.clocks {
                    out.str(doc_id);
                    out.i64(*stamp);
                }
            })
            .unwrap()
        };
        let mut payload = plan();
        if payload[0] == 0 {
            let stamp = Reader::new(&payload[1..]).i64().unwrap();
            call(OPCODE_ROOT, key, |out| {
                out.i64(stamp);
                frames(out, &self.frames_of(WORKSPACE));
            })
            .unwrap();
            payload = plan();
            assert_eq!(payload[0], 1, "a second plan asks for the root again");
        }
        let mut plan = Reader::new(&payload[1..]);
        let removed = plan.u32().unwrap();
        let changed: Vec<(String, i64)> = (0..plan.u32().unwrap())
            .map(|_| (plan.str().unwrap().to_owned(), plan.i64().unwrap()))
            .collect();
        for (doc_id, stamp) in &changed {
            call(OPCODE_INDEX, key, |out| {
                out.str(doc_id);
                out.i64(*stamp);
                frames(out, &self.frames_of(doc_id));
            })
            .unwrap();
        }
        (
            removed,
            changed.into_iter().map(|(doc_id, _)| doc_id).collect(),
        )
    }
}

fn open(key: &str, checkpoint: &[u8]) -> bool {
    let payload = call(OPCODE_OPEN, key, |out| {
        out.str(WORKSPACE);
        out.bytes(checkpoint);
    })
    .unwrap();
    payload == [1]
}

/// The `(doc ID, block ID, matched text)` of each hit of `query`.
fn search(key: &str, query: &str) -> Vec<(String, String, String)> {
    let payload = call(OPCODE_SEARCH, key, |out| out.str(query)).unwrap();
    let mut hits = Reader::new(&payload);
    (0..hits.u32().unwrap())
        .map(|_| {
            let doc_id = hits.str().unwrap().to_owned();
            let block_id = hits.str().unwrap().to_owned();
            let mut matched = String::new();
            for _ in 0..hits.u32().unwrap() {
                let is_match = hits.u8().unwrap() == 1;
                let text = hits.str().unwrap();
                if is_match {
                    matched.push_str(text);
                }
            }
            (doc_id, block_id, matched)
        })
        .collect()
}

fn checkpoint(key: &str) -> Option<(u64, Vec<u8>)> {
    let payload = call(OPCODE_CHECKPOINT, key, |_| {}).unwrap();
    let mut reader = Reader::new(&payload);
    (reader.u8().unwrap() == 1).then(|| (reader.u64().unwrap(), reader.bytes().unwrap().to_vec()))
}

fn hit(doc_id: &str, matched: &str) -> (String, String, String) {
    (doc_id.into(), "p".into(), matched.into())
}

#[test]
fn reconcile_indexes_changed_pages_and_reopens_from_the_checkpoint() {
    let mut store = Store::new();
    store.add_page("a", "alpha observatory");
    store.add_page("b", "beta harbor");

    assert!(!open(KEY, &[]));
    assert_eq!(store.reconcile(KEY), (0, vec!["a".into(), "b".into()]));
    assert_eq!(search(KEY, "observatory"), [hit("a", "observatory")]);
    // Nothing changed, so nothing is read again.
    assert_eq!(store.reconcile(KEY), (0, Vec::new()));

    let (sequence, bytes) = checkpoint(KEY).expect("an index with changes");
    call(OPCODE_PERSISTED, KEY, |out| out.u64(sequence)).unwrap();
    assert_eq!(checkpoint(KEY), None);

    // A new worker starts from the cached checkpoint and reads only the changed page.
    let reopened = "affine-cloud@scope:workspace:ws";
    assert!(open(reopened, &bytes));
    store.edit_page("b", "lantern ");
    assert_eq!(store.reconcile(reopened), (0, vec!["b".into()]));
    assert_eq!(search(reopened, "lantern"), [hit("b", "lantern")]);
    assert_eq!(search(reopened, "observatory"), [hit("a", "observatory")]);

    // A page that leaves the root document leaves the index.
    store.drop_page("a");
    assert_eq!(store.reconcile(reopened), (1, Vec::new()));
    assert!(search(reopened, "observatory").is_empty());

    for key in [KEY, reopened] {
        call(OPCODE_CLOSE, key, |_| {}).unwrap();
        assert_eq!(
            call(OPCODE_SEARCH, key, |out| out.str("alpha")),
            Err(format!("no open index for {key}"))
        );
    }
}

#[test]
fn pages_without_content_or_a_readable_root_keep_a_marker_and_follow_their_clocks() {
    let key = "local:workspace:markers";
    let mut store = Store::new();
    store.add_page("a", "alpha");
    assert!(!open(key, b"not an index"));
    assert_eq!(store.reconcile(key), (0, vec!["a".into()]));

    // A page in the root document without a clock or frames keeps an empty marker.
    store.root.create_page("empty", "empty", 0).unwrap();
    store.touch(WORKSPACE);
    assert_eq!(store.reconcile(key), (0, vec!["empty".into()]));
    assert_eq!(store.reconcile(key), (0, Vec::new()));

    // A root document that does not decode removes no page, and pages follow their clocks.
    let stamp = store.now_ms + 10;
    store.clocks.insert(WORKSPACE.into(), stamp);
    call(OPCODE_ROOT, key, |out| {
        out.i64(stamp);
        frames(out, &[vec![0xff, 0xff, 0xff]]);
    })
    .unwrap();
    store.edit_page("a", "gamma ");
    assert_eq!(store.reconcile(key), (0, vec!["a".into()]));
    assert_eq!(search(key, "gamma"), [hit("a", "gamma")]);

    // A root document without frames removes no page either.
    let stamp = stamp + 10;
    store.clocks.insert(WORKSPACE.into(), stamp);
    call(OPCODE_ROOT, key, |out| {
        out.i64(stamp);
        frames(out, &[]);
    })
    .unwrap();
    assert_eq!(store.reconcile(key), (0, Vec::new()));
    assert_eq!(search(key, "gamma"), [hit("a", "gamma")]);

    // A page whose clock left the store is indexed again with no block.
    store.clocks.remove("a");
    store.pages.remove("a");
    assert_eq!(store.reconcile(key), (0, vec!["a".into()]));
    assert!(search(key, "gamma").is_empty());
}

#[test]
fn bad_requests_answer_with_an_error_frame() {
    assert_eq!(search_worker_prepare(MAX_REQUEST_BYTES + 1), 0);
    open("local:workspace:errors", &[]);
    for (frame, error) in [
        (
            request(42, "local:workspace:errors", |_| {}),
            "unknown worker opcode 42",
        ),
        (vec![OPCODE_SEARCH, 9, 0], "the request frame ends early"),
        (
            request(OPCODE_SEARCH, "local:workspace:errors", |out| {
                out.bytes(&[0xff])
            }),
            "a string is not UTF-8",
        ),
        (Vec::new(), "empty request frame"),
    ] {
        search_worker_prepare(frame.len() as u32);
        STATE.with(|cell| cell.borrow_mut().input.copy_from_slice(&frame));
        search_worker_invoke();
        let output = STATE.with(|cell| cell.borrow().output.clone());
        assert_eq!(output[0], 0);
        assert_eq!(std::str::from_utf8(&output[1..]).unwrap(), error);
    }
}
