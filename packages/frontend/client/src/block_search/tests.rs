use std::path::{Path, PathBuf};

use affine_store::workspace_db::{PendingDocUpdate, root_doc::PageIdSource};
use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

use super::*;

const WORKSPACE: &str = "ws";

fn fresh_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("affine-block-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A workspace database with its root document and the sessions that write its pages.
struct Fixture {
    db: PathBuf,
    storage: SqliteDocStorage,
    root: WorkspaceRootDoc,
    pages: BTreeMap<String, PageDocSession>,
    now_ms: i64,
}

impl Fixture {
    async fn new(dir: &Path) -> Self {
        let db = dir.join("ws.db");
        let storage = SqliteDocStorage::new(db.to_string_lossy());
        storage.connect().await.unwrap();
        let mut root = WorkspaceRootDoc::new(WORKSPACE, 2);
        root.initialize_meta().unwrap();
        let mut fixture = Self {
            db,
            storage,
            root,
            pages: BTreeMap::new(),
            now_ms: 1_000,
        };
        fixture.write_root().await;
        fixture
    }

    async fn write(&mut self, doc_id: &str, update: Vec<u8>) {
        self.now_ms += 10;
        let update = PendingDocUpdate {
            doc_id: doc_id.to_owned(),
            update,
        };
        self.storage
            .push_updates_batch(&[update], None, self.now_ms)
            .await
            .unwrap();
    }

    async fn write_root(&mut self) {
        let update = self.root.encode_update_v1().unwrap();
        self.write(WORKSPACE, update).await;
    }

    async fn write_page(&mut self, id: &str) {
        let update = self.pages[id].encode_update_v1().unwrap();
        self.write(id, update).await;
    }

    /// Add page `id` with one paragraph `p` of `text`.
    async fn add_page(&mut self, id: &str, text: &str) {
        self.root
            .create_page(PageIdSource::Explicit(id), id, self.now_ms)
            .unwrap();
        self.write_root().await;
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
        self.write_page(id).await;
    }

    /// Put `text` at the start of paragraph `p` of page `id`.
    async fn edit_page(&mut self, id: &str, text: &str) {
        self.pages
            .get_mut(id)
            .unwrap()
            .insert_text("p", "prop:text", 0, text, 4)
            .unwrap();
        self.write_page(id).await;
    }

    async fn set_trashed(&mut self, id: &str, trashed: bool) {
        if trashed {
            self.root.trash_page(id, self.now_ms).unwrap();
        } else {
            self.root.restore_page(id).unwrap();
        }
        self.write_root().await;
    }

    async fn reconcile(&self, index: &mut WorkspaceBlockIndex) -> Reconciled {
        index.reconcile(&self.storage, WORKSPACE).await.unwrap()
    }
}

fn docs(index: &WorkspaceBlockIndex, query: &str) -> Vec<String> {
    let mut docs: Vec<_> = index
        .search(query)
        .unwrap()
        .into_iter()
        .map(|hit| hit.doc_id)
        .collect();
    docs.sort();
    docs
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn copy_database(from: &Path, to: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let name = |path: &Path| PathBuf::from(format!("{}{suffix}", path.display()));
        let _ = std::fs::remove_file(name(to));
        if name(from).exists() {
            std::fs::copy(name(from), name(to)).unwrap();
        }
    }
}

#[tokio::test]
async fn the_index_follows_page_changes_and_decodes_only_changed_pages() {
    let dir = fresh_dir("follows");
    let mut fixture = Fixture::new(&dir).await;
    let mut index = WorkspaceBlockIndex::open(
        Some(sidecar_path(&fixture.db)),
        BlockIndexOptions::default(),
    )
    .unwrap();
    assert_eq!(fixture.reconcile(&mut index).await, Reconciled::default());

    fixture.add_page("a", "violet quasar").await;
    fixture.add_page("b", "quasar survey").await;
    // A page that the root lists and the database does not hold keeps a marker.
    fixture
        .root
        .create_page(PageIdSource::Explicit("remote"), "remote", 1)
        .unwrap();
    fixture.write_root().await;
    let report = |removed, indexed| Reconciled { removed, indexed };
    assert_eq!(fixture.reconcile(&mut index).await, report(0, 3));
    assert_eq!(docs(&index, "quasar"), ["a", "b"]);
    assert!(index.index().stamps().contains_key("remote"));
    // The root and system documents are not pages.
    assert!(!index.index().stamps().contains_key(WORKSPACE));

    // No change: no page is decoded.
    assert_eq!(fixture.reconcile(&mut index).await, report(0, 0));

    fixture.edit_page("a", "nebula ").await;
    assert_eq!(fixture.reconcile(&mut index).await, report(0, 1));
    assert_eq!(docs(&index, "nebula"), ["a"]);

    // A page in the trash leaves the index at once and uses no place in the hit limit.
    fixture.set_trashed("b", true).await;
    assert_eq!(fixture.reconcile(&mut index).await, report(1, 0));
    assert_eq!(docs(&index, "quasar"), ["a"]);
    assert!(!index.index().stamps().contains_key("b"));

    fixture.set_trashed("b", false).await;
    assert_eq!(fixture.reconcile(&mut index).await, report(0, 1));
    assert_eq!(docs(&index, "quasar"), ["a", "b"]);

    // A deleted document leaves the index, also while the root still lists its page.
    fixture.now_ms += 10;
    fixture
        .storage
        .apply_updates_and_deletes_atomic(&["a".to_owned()], &[], None, fixture.now_ms)
        .await
        .unwrap();
    assert_eq!(fixture.reconcile(&mut index).await, report(1, 0));
    assert_eq!(docs(&index, "quasar"), ["b"]);
    assert!(!index.index().stamps().contains_key("a"));
    assert_eq!(fixture.reconcile(&mut index).await, report(0, 0));

    // A later edit with the same root stamp updates only the edited page and keeps the
    // deleted page out of the index.
    fixture.edit_page("b", "pulsar ").await;
    assert_eq!(fixture.reconcile(&mut index).await, report(0, 1));
    assert_eq!(docs(&index, "pulsar"), ["b"]);
    assert!(!index.index().stamps().contains_key("a"));
}

#[tokio::test]
async fn a_restored_older_database_is_indexed_again() {
    let dir = fresh_dir("rollback");
    let mut fixture = Fixture::new(&dir).await;
    fixture.add_page("a", "violet quasar").await;
    fixture.storage.close().await;
    let backup = dir.join("backup.db");
    copy_database(&fixture.db, &backup);

    fixture.storage = SqliteDocStorage::new(fixture.db.to_string_lossy());
    fixture.storage.connect().await.unwrap();
    fixture.edit_page("a", "nebula ").await;
    let mut index = WorkspaceBlockIndex::open(
        Some(sidecar_path(&fixture.db)),
        BlockIndexOptions::default(),
    )
    .unwrap();
    fixture.reconcile(&mut index).await;
    assert_eq!(docs(&index, "nebula"), ["a"]);
    let newer = index.index().stamps()["a"];

    // The older database has an older clock for the page, and the page is read again.
    fixture.storage.close().await;
    copy_database(&backup, &fixture.db);
    fixture.storage = SqliteDocStorage::new(fixture.db.to_string_lossy());
    fixture.storage.connect().await.unwrap();
    assert_eq!(
        fixture.reconcile(&mut index).await,
        Reconciled {
            removed: 0,
            indexed: 1
        }
    );
    assert!(index.index().stamps()["a"] < newer);
    assert!(docs(&index, "nebula").is_empty());
    assert_eq!(docs(&index, "quasar"), ["a"]);
}

#[tokio::test]
async fn an_unreadable_root_keeps_the_indexed_pages() {
    let dir = fresh_dir("root");
    let mut fixture = Fixture::new(&dir).await;
    fixture.add_page("a", "violet quasar").await;
    let mut index = WorkspaceBlockIndex::open(
        Some(sidecar_path(&fixture.db)),
        BlockIndexOptions::default(),
    )
    .unwrap();
    fixture.reconcile(&mut index).await;

    // The index asks for the root of a workspace that the database does not hold.
    let report = index.reconcile(&fixture.storage, "other").await.unwrap();
    assert_eq!(report, Reconciled::default());
    assert_eq!(docs(&index, "quasar"), ["a"]);
}

#[tokio::test]
async fn the_index_file_is_private_reloads_and_rebuilds_when_it_does_not_load() {
    let dir = fresh_dir("sidecar");
    let mut fixture = Fixture::new(&dir).await;
    fixture.add_page("a", "violet quasar").await;
    let options = BlockIndexOptions::default();
    let sidecar = sidecar_path(&fixture.db);
    assert_eq!(sidecar, dir.join("ws.memidx"));

    let mut index = WorkspaceBlockIndex::open(Some(sidecar.clone()), options).unwrap();
    fixture.reconcile(&mut index).await;
    assert!(index.persist().unwrap());
    assert!(
        !index.persist().unwrap(),
        "an unchanged index is not written again"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&sidecar).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let good = std::fs::read(&sidecar).unwrap();

    // A loaded file needs no page read.
    let mut index = WorkspaceBlockIndex::open(Some(sidecar.clone()), options).unwrap();
    assert_eq!(docs(&index, "quasar"), ["a"]);
    assert_eq!(fixture.reconcile(&mut index).await, Reconciled::default());

    let mut other_options = BlockIndex::new(BlockIndexOptions {
        pinyin: false,
        ..options
    })
    .unwrap();
    other_options
        .replace_doc("a", 1, [("p".to_owned(), "stale text".to_owned())])
        .unwrap();
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("truncated", good[..good.len() / 2].to_vec()),
        ("damaged", {
            let mut bytes = good.clone();
            let last = bytes.len() - 1;
            bytes[last] ^= 0xff;
            bytes
        }),
        ("empty", Vec::new()),
        ("other schema", other_options.checkpoint().unwrap().1),
    ];
    for (name, bytes) in cases {
        std::fs::write(&sidecar, bytes).unwrap();
        // A write that did not finish left its temporary file.
        std::fs::write(dir.join("ws.memidx.tmp"), b"partial").unwrap();
        let mut index = WorkspaceBlockIndex::open(Some(sidecar.clone()), options).unwrap();
        assert!(!sidecar.exists(), "{name}: the bad file is deleted");
        assert!(!dir.join("ws.memidx.tmp").exists(), "{name}");
        assert!(docs(&index, "quasar").is_empty(), "{name}");
        assert!(docs(&index, "stale").is_empty(), "{name}");
        assert_eq!(fixture.reconcile(&mut index).await.indexed, 1, "{name}");
        assert_eq!(docs(&index, "quasar"), ["a"], "{name}");
        assert!(index.persist().unwrap(), "{name}");
        assert_eq!(std::fs::read(&sidecar).unwrap(), good, "{name}");
    }

    remove_sidecar(&sidecar).unwrap();
    remove_sidecar(&sidecar).unwrap();
    assert!(!sidecar.exists());
}

#[tokio::test]
async fn a_read_only_database_is_indexed_in_memory_without_a_file_write() {
    let dir = fresh_dir("readonly");
    let mut fixture = Fixture::new(&dir).await;
    fixture.add_page("a", "violet quasar").await;
    fixture.storage.close().await;
    let before = files(&dir);

    // The backup opens first: a read-only connection can leave the SQLite `-wal` and `-shm`
    // files, and a backup does not open beside them.
    let opens: [(&str, SqliteDocStorage); 2] = [
        (
            "backup",
            SqliteDocStorage::open_backup_immutable(fixture.db.to_string_lossy()).unwrap(),
        ),
        (
            "read-only",
            SqliteDocStorage::open_read_only(fixture.db.to_string_lossy()),
        ),
    ];
    for (name, storage) in opens {
        let mut index = WorkspaceBlockIndex::open(None, BlockIndexOptions::default()).unwrap();
        assert_eq!(
            index.reconcile(&storage, WORKSPACE).await.unwrap().indexed,
            1
        );
        assert_eq!(docs(&index, "quasar"), ["a"], "{name}");
        assert!(!index.persist().unwrap(), "{name}");
        storage.close().await;
        let index_files: Vec<_> = files(&dir)
            .into_iter()
            .filter(|file| !file.starts_with("ws.db"))
            .collect();
        assert!(index_files.is_empty(), "{name}: {index_files:?}");
        if name == "backup" {
            assert_eq!(files(&dir), before, "{name}");
        }
    }
}
