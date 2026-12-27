//! Storage backend implementations (`Memory`, `Disk`, `LocalDraftBackend`) and
//! namespace isolation validators for [`super::ComposerDraftStore`].

use std::collections::BTreeMap;

use super::{
    ContentHash, DraftStorageBackend, DraftStoreDelta, DraftStoreError, DraftStoreResult,
    DraftStoreSnapshot,
};

/// Deterministic in-memory backend (used on `wasm32` and in tests).
#[derive(Clone, Debug)]
pub struct MemoryDraftBackend {
    namespace: String,
    snapshot: Option<DraftStoreSnapshot>,
    blobs: BTreeMap<ContentHash, Vec<u8>>,
}

impl MemoryDraftBackend {
    pub fn new(namespace: impl Into<String>) -> DraftStoreResult<Self> {
        let namespace = namespace.into();
        validate_isolated_namespace(&namespace)?;
        Ok(Self {
            namespace,
            snapshot: None,
            blobs: BTreeMap::new(),
        })
    }

    /// Construct the default isolated in-memory draft backend (`local://affine-desktop-composer-drafts`).
    pub fn isolated_desktop_default() -> Self {
        Self {
            namespace: "local://affine-desktop-composer-drafts".to_string(),
            snapshot: None,
            blobs: BTreeMap::new(),
        }
    }

    pub fn blob_count(&self) -> usize {
        self.blobs.len()
    }
}

impl DraftStorageBackend for MemoryDraftBackend {
    fn namespace(&self) -> &str {
        &self.namespace
    }

    fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        Ok(self.snapshot.clone())
    }

    fn commit(&mut self, delta: &DraftStoreDelta) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        let snapshot = self.snapshot.get_or_insert_with(|| DraftStoreSnapshot {
            namespace: self.namespace.clone(),
            ..DraftStoreSnapshot::default()
        });
        delta.apply_to(snapshot);
        Ok(None)
    }

    fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
        if ContentHash::of_bytes(bytes) != *hash {
            return Err(DraftStoreError::InvalidContentHash(
                hash.as_str().to_string(),
            ));
        }
        self.blobs.insert(hash.clone(), bytes.to_vec());
        Ok(())
    }

    fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
        Ok(self
            .blobs
            .get(hash)
            .filter(|bytes| ContentHash::of_bytes(bytes) == *hash)
            .cloned())
    }

    fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
        Ok(self.blobs.remove(hash).is_some())
    }
}

#[cfg(not(target_family = "wasm"))]
fn unique_tmp_filename(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}.{}.{seq}.tmp", std::process::id())
}

/// Writes `tmp` through `write`, syncs it, and renames it over `dest`.
#[cfg(not(target_family = "wasm"))]
fn write_synced_atomic(
    tmp: &std::path::Path,
    dest: &std::path::Path,
    write: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
) -> DraftStoreResult<()> {
    let write_res: std::io::Result<()> = (|| {
        let f = std::fs::File::create(tmp)?;
        write(&f)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(tmp, dest)?;
        #[cfg(unix)]
        if let Some(parent) = dest.parent()
            && let Ok(dir) = std::fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(tmp);
        return Err(DraftStoreError::Backend(err.to_string()));
    }
    Ok(())
}

/// Smallest commit log that the disk backend folds into `composer-drafts.json`.
#[cfg(not(target_family = "wasm"))]
const COMPACT_MIN_LOG_BYTES: u64 = 256 * 1024;

#[cfg(not(target_family = "wasm"))]
fn backend_err(err: impl std::fmt::Display) -> DraftStoreError {
    DraftStoreError::Backend(err.to_string())
}

/// Native filesystem backend storing drafts in an isolated directory.
///
/// `composer-drafts.json` holds a full [`DraftStoreSnapshot`] and `composer-drafts.log` holds
/// one JSON [`DraftStoreDelta`] per line, committed after it. A commit appends one line and
/// syncs it, so it writes the touched records only. When the log grows past the snapshot (and
/// past [`COMPACT_MIN_LOG_BYTES`]), the backend writes a new snapshot and empties the log, so
/// the full rewrite occurs once per snapshot-sized volume of commits. A directory without a log
/// (the single-file layout) loads as the snapshot alone.
#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Debug)]
pub struct DiskDraftBackend {
    root_dir: std::path::PathBuf,
    namespace: String,
}

#[cfg(not(target_family = "wasm"))]
impl DiskDraftBackend {
    pub fn open(root_dir: impl Into<std::path::PathBuf>) -> DraftStoreResult<Self> {
        let root_dir = root_dir.into();
        let namespace = root_dir.to_string_lossy().into_owned();
        validate_isolated_namespace(&namespace)?;
        std::fs::create_dir_all(root_dir.join("blobs")).map_err(backend_err)?;
        Ok(Self {
            root_dir,
            namespace,
        })
    }

    pub fn root_dir(&self) -> &std::path::Path {
        &self.root_dir
    }

    fn snapshot_path(&self) -> std::path::PathBuf {
        self.root_dir.join("composer-drafts.json")
    }

    fn log_path(&self) -> std::path::PathBuf {
        self.root_dir.join("composer-drafts.log")
    }

    fn blob_path(&self, hash: &ContentHash) -> DraftStoreResult<std::path::PathBuf> {
        let raw = hash.as_str();
        if !ContentHash::is_valid_hex(raw)
            || raw.contains('/')
            || raw.contains('\\')
            || raw.contains("..")
        {
            return Err(DraftStoreError::InvalidContentHash(raw.to_string()));
        }
        Ok(self.root_dir.join("blobs").join(raw))
    }

    /// Writes `next` as the new snapshot and then empties the log.
    ///
    /// A crash between the two steps leaves log lines that the snapshot already contains, and
    /// their replay does not change it.
    fn compact(&self, next: &DraftStoreSnapshot, log: &std::fs::File) -> DraftStoreResult<()> {
        let tmp = self
            .root_dir
            .join(unique_tmp_filename("composer-drafts.json"));
        write_synced_atomic(&tmp, &self.snapshot_path(), |file| {
            use std::io::Write as _;
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, next)?;
            writer.flush()
        })?;
        log.set_len(0)
            .and_then(|()| log.sync_data())
            .map_err(backend_err)
    }

    /// Reads the snapshot and replays all valid log lines while the caller holds the log lock.
    fn read_snapshot(
        &self,
        log: Option<&std::fs::File>,
    ) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        use std::io::{Read as _, Seek as _, SeekFrom};

        let base = match std::fs::read(self.snapshot_path()) {
            Ok(raw) => Some(serde_json::from_slice(&raw).map_err(backend_err)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(backend_err(err)),
        };
        let mut bytes = Vec::new();
        if let Some(mut log) = log {
            log.seek(SeekFrom::Start(0)).map_err(backend_err)?;
            log.read_to_end(&mut bytes).map_err(backend_err)?;
        }
        if base.is_none() && bytes.is_empty() {
            return Ok(None);
        }
        let mut snapshot = base.unwrap_or_else(|| DraftStoreSnapshot {
            namespace: self.namespace.clone(),
            ..DraftStoreSnapshot::default()
        });
        for line in bytes.split(|&b| b == b'\n') {
            if let Ok(delta) = serde_json::from_slice::<DraftStoreDelta>(line) {
                delta.apply_to(&mut snapshot);
            }
        }
        Ok(Some(snapshot))
    }
}

#[cfg(not(target_family = "wasm"))]
impl DraftStorageBackend for DiskDraftBackend {
    fn namespace(&self) -> &str {
        &self.namespace
    }

    fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        match std::fs::File::open(self.log_path()) {
            Ok(log) => {
                log.lock_shared().map_err(backend_err)?;
                self.read_snapshot(Some(&log))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => self.read_snapshot(None),
            Err(err) => Err(backend_err(err)),
        }
    }

    /// Appends one synced line. The exclusive lock protects the append and any compaction.
    fn commit(&mut self, delta: &DraftStoreDelta) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        use std::io::{Seek as _, SeekFrom, Write as _};

        let mut line = vec![b'\n'];
        serde_json::to_writer(&mut line, delta).map_err(backend_err)?;
        line.push(b'\n');
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(self.log_path())
            .map_err(backend_err)?;
        log.lock().map_err(backend_err)?;
        let prior_len = log.seek(SeekFrom::End(0)).map_err(backend_err)?;
        if let Err(err) = log.write_all(&line).and_then(|()| log.sync_data()) {
            let _ = log.set_len(prior_len);
            return Err(backend_err(err));
        }
        #[cfg(unix)]
        if prior_len == 0
            && let Ok(dir) = std::fs::File::open(&self.root_dir)
        {
            let _ = dir.sync_all();
        }
        let log_len = prior_len + line.len() as u64;
        let snapshot_len = std::fs::metadata(self.snapshot_path()).map_or(0, |m| m.len());
        if log_len > snapshot_len.max(COMPACT_MIN_LOG_BYTES)
            && let Ok(Some(snapshot)) = self.read_snapshot(Some(&log))
        {
            // The synced line is already in the replay. Keep it durable if compaction fails.
            let _ = self.compact(&snapshot, &log);
            return Ok(Some(snapshot));
        }
        Ok(None)
    }

    fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
        if ContentHash::of_bytes(bytes) != *hash {
            return Err(DraftStoreError::InvalidContentHash(
                hash.as_str().to_string(),
            ));
        }
        let path = self.blob_path(hash)?;
        if path.exists()
            && let Ok(existing) = std::fs::read(&path)
            && ContentHash::of_bytes(&existing) == *hash
        {
            return Ok(());
        }
        let tmp = self
            .root_dir
            .join("blobs")
            .join(unique_tmp_filename(hash.as_str()));
        write_synced_atomic(&tmp, &path, |mut file| {
            use std::io::Write as _;
            file.write_all(bytes)
        })
    }

    fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
        let path = self.blob_path(hash)?;
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).map_err(backend_err)?;
        if ContentHash::of_bytes(&bytes) != *hash {
            let _ = std::fs::remove_file(&path);
            return Ok(None);
        }
        Ok(Some(bytes))
    }

    fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
        let path = self.blob_path(hash)?;
        if !path.exists() {
            return Ok(false);
        }
        std::fs::remove_file(&path).map_err(backend_err)?;
        Ok(true)
    }
}

/// Unified draft backend supporting in-memory (`wasm32` / tests), native disk persistence,
/// and explicit fail-closed `Unavailable` state when disk initialization fails.
#[derive(Clone, Debug)]
pub enum LocalDraftBackend {
    Memory(MemoryDraftBackend),
    #[cfg(not(target_family = "wasm"))]
    Disk(DiskDraftBackend),
    /// Fail-closed backend mounted when disk draft directory initialization fails so writes
    /// truthfully return `Err` instead of silently falling back to ephemeral in-memory storage.
    Unavailable {
        namespace: String,
        reason: String,
    },
}

/// Alias preserved for desktop workbench callers.
pub type DesktopDraftBackend = LocalDraftBackend;

impl DraftStorageBackend for LocalDraftBackend {
    fn namespace(&self) -> &str {
        match self {
            Self::Memory(b) => b.namespace(),
            #[cfg(not(target_family = "wasm"))]
            Self::Disk(b) => b.namespace(),
            Self::Unavailable { namespace, .. } => namespace,
        }
    }

    fn load_snapshot(&self) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        match self {
            Self::Memory(b) => b.load_snapshot(),
            #[cfg(not(target_family = "wasm"))]
            Self::Disk(b) => b.load_snapshot(),
            Self::Unavailable { .. } => Ok(None),
        }
    }

    fn commit(&mut self, delta: &DraftStoreDelta) -> DraftStoreResult<Option<DraftStoreSnapshot>> {
        match self {
            Self::Memory(b) => b.commit(delta),
            #[cfg(not(target_family = "wasm"))]
            Self::Disk(b) => b.commit(delta),
            Self::Unavailable { reason, .. } => Err(DraftStoreError::Backend(reason.clone())),
        }
    }

    fn put_blob(&mut self, hash: &ContentHash, bytes: &[u8]) -> DraftStoreResult<()> {
        match self {
            Self::Memory(b) => b.put_blob(hash, bytes),
            #[cfg(not(target_family = "wasm"))]
            Self::Disk(b) => b.put_blob(hash, bytes),
            Self::Unavailable { reason, .. } => Err(DraftStoreError::Backend(reason.clone())),
        }
    }

    fn get_blob(&self, hash: &ContentHash) -> DraftStoreResult<Option<Vec<u8>>> {
        match self {
            Self::Memory(b) => b.get_blob(hash),
            #[cfg(not(target_family = "wasm"))]
            Self::Disk(b) => b.get_blob(hash),
            Self::Unavailable { reason, .. } => Err(DraftStoreError::Backend(reason.clone())),
        }
    }

    fn delete_blob(&mut self, hash: &ContentHash) -> DraftStoreResult<bool> {
        match self {
            Self::Memory(b) => b.delete_blob(hash),
            #[cfg(not(target_family = "wasm"))]
            Self::Disk(b) => b.delete_blob(hash),
            Self::Unavailable { reason, .. } => Err(DraftStoreError::Backend(reason.clone())),
        }
    }
}

/// Validates a single workspace directory segment (e.g. `space_id` from SQLite metadata)
/// before joining it under an isolated draft directory to prevent path traversal or DB collision.
pub fn validate_workspace_segment(segment: &str) -> DraftStoreResult<()> {
    let trimmed = segment.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('\0')
    {
        return Err(DraftStoreError::Backend(format!(
            "invalid workspace draft directory segment `{segment}`"
        )));
    }
    validate_isolated_namespace(trimmed)
}

/// Rejects any namespace or file path that targets or resides inside a collaborative workspace DB.
pub fn validate_isolated_namespace(namespace: &str) -> DraftStoreResult<()> {
    let trimmed = namespace.trim();
    if trimmed.is_empty() {
        return Err(DraftStoreError::WorkspaceDbCollision(
            "<empty namespace>".to_string(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    const FORBIDDEN_SUFFIXES: [&str; 6] = [
        ".db", ".affine", ".sqlite", ".sqlite3", ".db-wal", ".db-shm",
    ];
    let collides = FORBIDDEN_SUFFIXES.iter().any(|ext| {
        lower.ends_with(ext)
            || lower.contains(&format!("{ext}/"))
            || lower.contains(&format!("{ext}\\"))
    });
    if collides {
        return Err(DraftStoreError::WorkspaceDbCollision(trimmed.to_string()));
    }
    Ok(())
}
