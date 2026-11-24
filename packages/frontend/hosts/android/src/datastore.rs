//! Jetpack Preferences DataStore wire codec and `0.27.5` `auth-sessions`
//! contract (`auth-token:` keys, `v1:<iv>:<ct>` AES-GCM envelopes, Keystore
//! aliases, and `auth-installation-id` reuse). `crate::cloud` keeps the
//! credential vault in the same file.
//!
//! Aligns byte-for-byte with:
//! - `packages/frontend/apps/android/App/app/src/main/java/app/affine/pro/utils/DataStore.kt`
//! - `packages/frontend/apps/android/App/app/src/main/java/app/affine/pro/plugin/AuthPlugin.kt`

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use affine_compat_v027::auth::{canonical_endpoint, legacy_storage_endpoint_key};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use sha2::{Digest, Sha256};

/// Jetpack Preferences DataStore name for Android auth credentials.
pub const AUTH_DATASTORE_NAME: &str = "auth-sessions";

/// On-disk filename inside `<filesDir>/datastore/`.
pub const AUTH_DATASTORE_FILE: &str = "auth-sessions.preferences_pb";

/// Plaintext preference key holding the persistent installation UUID.
pub const AUTH_INSTALLATION_ID_KEY: &str = "auth-installation-id";

/// Prefix for per-endpoint encrypted session keys (`auth-token:<canonical>`).
pub const AUTH_TOKEN_KEY_PREFIX: &str = "auth-token:";

/// Prefix for Android Keystore AES-GCM key aliases.
pub const KEYSTORE_ALIAS_PREFIX: &str = "affine-auth-session-";

/// Ciphertext envelope version prefix (`v1:<base64_iv>:<base64_ct_and_tag>`).
pub const AUTH_CIPHERTEXT_PREFIX: &str = "v1";

/// AES-GCM IV size in bytes (96-bit nonce).
pub const AUTH_GCM_IV_LEN: usize = 12;

/// AES-GCM authentication tag size in bytes (128-bit tag).
pub const AUTH_GCM_TAG_LEN: usize = 16;

/// Errors returned by the DataStore protobuf codec and the envelope parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataStoreError {
    MalformedProtobuf(String),
    InvalidCiphertext(String),
    Io(String),
}

impl std::fmt::Display for DataStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MalformedProtobuf(msg) => write!(f, "malformed datastore protobuf: {msg}"),
            Self::InvalidCiphertext(msg) => write!(f, "invalid v1 ciphertext: {msg}"),
            Self::Io(msg) => write!(f, "datastore I/O error: {msg}"),
        }
    }
}

impl std::error::Error for DataStoreError {}

/// Returns `<filesDir>/datastore/auth-sessions.preferences_pb`.
pub fn auth_datastore_path(files_dir: &Path) -> PathBuf {
    files_dir.join("datastore").join(AUTH_DATASTORE_FILE)
}

/// Returns the DataStore preference key `auth-token:<legacy_storage_endpoint_key>`.
pub fn auth_token_key(endpoint: &str) -> String {
    format!(
        "{AUTH_TOKEN_KEY_PREFIX}{}",
        legacy_storage_endpoint_key(endpoint)
    )
}

/// Computes the Android Keystore alias identically to `TokenCipher.alias` in `AuthPlugin.kt`.
///
/// Format: `affine-auth-session-<first 24 chars of URL-safe base64(SHA-256(legacy_storage_endpoint_key))>`.
pub fn keystore_alias(endpoint: &str) -> String {
    let storage_key = legacy_storage_endpoint_key(endpoint);
    let digest = Sha256::digest(storage_key.as_bytes());
    let encoded = URL_SAFE.encode(digest);
    format!("{KEYSTORE_ALIAS_PREFIX}{}", &encoded[..24])
}

/// Parsed `v1:<base64_iv>:<base64_ciphertext_and_tag>` AES-GCM ciphertext envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V1EncryptedEnvelope {
    pub iv: [u8; AUTH_GCM_IV_LEN],
    pub ciphertext_and_tag: Vec<u8>,
}

impl V1EncryptedEnvelope {
    /// Parses and validates a `v1:<iv>:<ct>` string produced by `TokenCipher.encrypt`.
    pub fn parse(encoded: &str) -> Result<Self, DataStoreError> {
        let mut parts = encoded.split(':');
        let version = parts
            .next()
            .ok_or_else(|| DataStoreError::InvalidCiphertext("missing version".into()))?;
        let iv_b64 = parts
            .next()
            .ok_or_else(|| DataStoreError::InvalidCiphertext("missing iv".into()))?;
        let ct_b64 = parts
            .next()
            .ok_or_else(|| DataStoreError::InvalidCiphertext("missing ciphertext".into()))?;
        if parts.next().is_some() {
            return Err(DataStoreError::InvalidCiphertext(
                "unexpected extra ':' segments".into(),
            ));
        }
        if version != AUTH_CIPHERTEXT_PREFIX {
            return Err(DataStoreError::InvalidCiphertext(format!(
                "unsupported version prefix {version:?}"
            )));
        }

        let iv_bytes = STANDARD
            .decode(iv_b64)
            .map_err(|e| DataStoreError::InvalidCiphertext(format!("invalid iv base64: {e}")))?;
        let iv: [u8; AUTH_GCM_IV_LEN] = iv_bytes.try_into().map_err(|v: Vec<u8>| {
            DataStoreError::InvalidCiphertext(format!(
                "expected {AUTH_GCM_IV_LEN}-byte GCM IV, got {}",
                v.len()
            ))
        })?;

        let ciphertext_and_tag = STANDARD.decode(ct_b64).map_err(|e| {
            DataStoreError::InvalidCiphertext(format!("invalid ciphertext base64: {e}"))
        })?;
        if ciphertext_and_tag.len() < AUTH_GCM_TAG_LEN {
            return Err(DataStoreError::InvalidCiphertext(format!(
                "ciphertext shorter than {AUTH_GCM_TAG_LEN}-byte GCM tag"
            )));
        }

        Ok(Self {
            iv,
            ciphertext_and_tag,
        })
    }

    /// Formats the envelope as `v1:<base64_iv>:<base64_ciphertext_and_tag>` (`NO_WRAP`).
    pub fn format(&self) -> String {
        format!(
            "{AUTH_CIPHERTEXT_PREFIX}:{}:{}",
            STANDARD.encode(self.iv),
            STANDARD.encode(&self.ciphertext_and_tag),
        )
    }
}

/// Value stored inside Jetpack Preferences DataStore `PreferenceMap`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreferenceValue {
    String(String),
    /// Preserves non-string preference `Value` wire bytes verbatim on round-trip.
    RawValueBytes(Vec<u8>),
}

/// Lightweight hand-written protobuf codec for Jetpack `PreferencesProto.PreferenceMap`.
///
/// Wire schema (`androidx.datastore.preferences.PreferencesProto`):
/// - `PreferenceMap`: field 1 (`map<string, Value> preferences`), length-delimited entries
/// - Map entry: field 1 (`string key`), field 2 (`Value value`)
/// - `Value`: field 5 (`string string`), wire type 2 (tag `0x2A`)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreferencesDataStore {
    entries: BTreeMap<String, PreferenceValue>,
}

impl PreferencesDataStore {
    /// Creates an empty preferences map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads a string preference by key.
    pub fn get_string(&self, key: &str) -> Option<&str> {
        match self.entries.get(key) {
            Some(PreferenceValue::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Iterates over every preference key in order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Sets a string preference by key.
    pub fn set_string(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.entries
            .insert(key.into(), PreferenceValue::String(value.into()));
    }

    /// Removes a preference key, returning `true` if it existed.
    pub fn remove(&mut self, key: &str) -> bool {
        self.entries.remove(key).is_some()
    }

    /// Returns the number of stored preference entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the preferences map has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Decodes a Jetpack Preferences DataStore `.preferences_pb` binary payload.
    pub fn decode(bytes: &[u8]) -> Result<Self, DataStoreError> {
        let mut store = Self::new();
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            let tag = read_varint(bytes, &mut cursor)?;
            let field_number = tag >> 3;
            let wire_type = (tag & 0x07) as u8;
            match (field_number, wire_type) {
                (1, 2) => {
                    let entry_bytes = read_length_delimited(bytes, &mut cursor)?;
                    let (key, val) = decode_map_entry(entry_bytes)?;
                    store.entries.insert(key, val);
                }
                _ => skip_unknown_field(bytes, &mut cursor, wire_type)?,
            }
        }
        Ok(store)
    }

    /// Encodes the preferences map into Jetpack Preferences DataStore `.preferences_pb` format.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (key, value) in &self.entries {
            let val_bytes = match value {
                PreferenceValue::String(s) => encode_string_value(s),
                PreferenceValue::RawValueBytes(raw) => raw.clone(),
            };
            let mut entry = Vec::with_capacity(key.len() + val_bytes.len() + 8);
            write_tag(&mut entry, 1, 2);
            write_length_delimited(&mut entry, key.as_bytes());
            write_tag(&mut entry, 2, 2);
            write_length_delimited(&mut entry, &val_bytes);

            write_tag(&mut out, 1, 2);
            write_length_delimited(&mut out, &entry);
        }
        out
    }

    /// Loads a `.preferences_pb` file from disk, returning an empty store ONLY if missing.
    ///
    /// Existing files that fail I/O or protobuf decoding return an error so callers
    /// never silently overwrite or wipe intact entries on disk.
    pub fn load_from_file(path: &Path) -> Result<Self, DataStoreError> {
        match std::fs::read(path) {
            Ok(bytes) => Self::decode(&bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::new()),
            Err(err) => Err(DataStoreError::Io(err.to_string())),
        }
    }

    /// Atomically writes the `.preferences_pb` file to disk using a unique
    /// same-directory temporary file, `sync_all()`, and `fs::rename`.
    pub fn save_to_file(&self, path: &Path) -> Result<(), DataStoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| DataStoreError::Io(e.to_string()))?;
        }
        static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let encoded = self.encode();
        let tmp_name = format!(
            "{}.{}.{seq}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(AUTH_DATASTORE_FILE),
            std::process::id(),
        );
        let tmp_path = path.with_file_name(tmp_name);
        let write_result = (|| -> std::io::Result<()> {
            let mut file = std::fs::File::create(&tmp_path)?;
            file.write_all(&encoded)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, path)?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(DataStoreError::Io(err.to_string()));
        }
        Ok(())
    }
}

static DATASTORE_FILE_LOCKS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// Returns the lock key of `path`: each existing directory in its canonical
/// form, then the missing directories and the file name as written.
///
/// The key does not change when `save_to_file` creates the missing
/// directories, and two paths that go through a directory symlink get the same
/// key. A `..` component removes the last directory of the key, so it agrees
/// with the physical parent of an existing directory.
fn canonical_lock_key(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return path;
    };
    let mut key = PathBuf::new();
    for component in parent.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                key.pop();
            }
            other => {
                key.push(other);
                if let Ok(canonical) = std::fs::canonicalize(&key) {
                    key = canonical;
                }
            }
        }
    }
    key.join(name)
}

/// Runs `f` while holding a process-wide mutex keyed by the canonical file path,
/// serializing `load -> mutate -> atomic save` across concurrent threads/keys.
pub fn with_datastore_file_lock<R>(path: &Path, f: impl FnOnce() -> R) -> R {
    let key = canonical_lock_key(path);
    let file_lock = {
        let registry = DATASTORE_FILE_LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut map = registry.lock().unwrap_or_else(|poison| poison.into_inner());
        map.entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    };
    let _guard = file_lock
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    f()
}

/// Reads a string preference under the per-file lock.
pub fn read_file_string(path: &Path, key: &str) -> Result<Option<String>, DataStoreError> {
    with_datastore_file_lock(path, || {
        let store = PreferencesDataStore::load_from_file(path)?;
        Ok(store.get_string(key).map(str::to_string))
    })
}

/// Atomically updates a string preference under the per-file lock.
///
/// Fails without modifying disk if the existing file is unreadable or corrupt.
pub fn update_file_string(path: &Path, key: &str, value: &str) -> Result<(), DataStoreError> {
    with_datastore_file_lock(path, || {
        let mut store = PreferencesDataStore::load_from_file(path)?;
        store.set_string(key, value);
        store.save_to_file(path)
    })
}

/// Atomically reads a non-empty string preference or persists `candidate_value`
/// inside a single per-file lock critical section.
///
/// Fails without modifying disk if the existing file is unreadable or corrupt.
pub fn get_or_create_file_string(
    path: &Path,
    key: &str,
    candidate_value: &str,
) -> Result<String, DataStoreError> {
    with_datastore_file_lock(path, || {
        let mut store = PreferencesDataStore::load_from_file(path)?;
        if let Some(existing) = store.get_string(key)
            && !existing.is_empty()
        {
            return Ok(existing.to_string());
        }
        store.set_string(key, candidate_value);
        store.save_to_file(path)?;
        Ok(candidate_value.to_string())
    })
}

fn encode_string_value(value: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(value.len() + 4);
    write_tag(&mut buf, 5, 2);
    write_length_delimited(&mut buf, value.as_bytes());
    buf
}

fn decode_map_entry(entry: &[u8]) -> Result<(String, PreferenceValue), DataStoreError> {
    let mut cursor = 0usize;
    let mut key: Option<String> = None;
    let mut value_bytes: Option<&[u8]> = None;

    while cursor < entry.len() {
        let tag = read_varint(entry, &mut cursor)?;
        let field_number = tag >> 3;
        let wire_type = (tag & 0x07) as u8;
        match (field_number, wire_type) {
            (1, 2) => {
                let raw = read_length_delimited(entry, &mut cursor)?;
                let k = std::str::from_utf8(raw).map_err(|e| {
                    DataStoreError::MalformedProtobuf(format!("invalid key utf8: {e}"))
                })?;
                key = Some(k.to_string());
            }
            (2, 2) => {
                value_bytes = Some(read_length_delimited(entry, &mut cursor)?);
            }
            _ => skip_unknown_field(entry, &mut cursor, wire_type)?,
        }
    }

    let key = key.unwrap_or_default();
    let val_raw = value_bytes.unwrap_or(&[]);
    let parsed_val = decode_preference_value(val_raw)?;
    Ok((key, parsed_val))
}

fn decode_preference_value(raw: &[u8]) -> Result<PreferenceValue, DataStoreError> {
    let mut cursor = 0usize;
    while cursor < raw.len() {
        let tag = read_varint(raw, &mut cursor)?;
        let field_number = tag >> 3;
        let wire_type = (tag & 0x07) as u8;
        if field_number == 5 && wire_type == 2 {
            let bytes = read_length_delimited(raw, &mut cursor)?;
            let text = std::str::from_utf8(bytes).map_err(|e| {
                DataStoreError::MalformedProtobuf(format!("invalid string value utf8: {e}"))
            })?;
            return Ok(PreferenceValue::String(text.to_string()));
        }
        skip_unknown_field(raw, &mut cursor, wire_type)?;
    }
    Ok(PreferenceValue::RawValueBytes(raw.to_vec()))
}

fn write_tag(out: &mut Vec<u8>, field_number: u64, wire_type: u8) {
    write_varint(out, (field_number << 3) | u64::from(wire_type));
}

fn write_length_delimited(out: &mut Vec<u8>, bytes: &[u8]) {
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn read_varint(buf: &[u8], cursor: &mut usize) -> Result<u64, DataStoreError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *cursor >= buf.len() {
            return Err(DataStoreError::MalformedProtobuf("truncated varint".into()));
        }
        let byte = buf[*cursor];
        *cursor += 1;
        if shift >= 64 {
            return Err(DataStoreError::MalformedProtobuf("varint overflow".into()));
        }
        result |= u64::from(byte & 0x7F) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn read_length_delimited<'a>(
    buf: &'a [u8],
    cursor: &mut usize,
) -> Result<&'a [u8], DataStoreError> {
    let len = read_varint(buf, cursor)? as usize;
    let end = cursor
        .checked_add(len)
        .ok_or_else(|| DataStoreError::MalformedProtobuf("length overflow".into()))?;
    if end > buf.len() {
        return Err(DataStoreError::MalformedProtobuf(
            "truncated length-delimited field".into(),
        ));
    }
    let slice = &buf[*cursor..end];
    *cursor = end;
    Ok(slice)
}

fn skip_unknown_field(buf: &[u8], cursor: &mut usize, wire_type: u8) -> Result<(), DataStoreError> {
    match wire_type {
        0 => {
            let _ = read_varint(buf, cursor)?;
            Ok(())
        }
        1 => {
            if cursor.checked_add(8).is_none_or(|end| end > buf.len()) {
                return Err(DataStoreError::MalformedProtobuf(
                    "truncated 64-bit field".into(),
                ));
            }
            *cursor += 8;
            Ok(())
        }
        2 => {
            let _ = read_length_delimited(buf, cursor)?;
            Ok(())
        }
        5 => {
            if cursor.checked_add(4).is_none_or(|end| end > buf.len()) {
                return Err(DataStoreError::MalformedProtobuf(
                    "truncated 32-bit field".into(),
                ));
            }
            *cursor += 4;
            Ok(())
        }
        _ => Err(DataStoreError::MalformedProtobuf(format!(
            "unsupported wire type {wire_type}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_endpoint_and_keystore_alias_match_auth_plugin_kt() {
        let cases = [
            (
                "https://app.affine.pro:443/graphql",
                "https://app.affine.pro",
            ),
            (
                "HTTPS://APP.AFFINE.PRO:443/Docs?a=1",
                "https://app.affine.pro",
            ),
            ("https://app.affine.pro/", "https://app.affine.pro"),
            ("https://[::1]:443/graphql", "https://[::1]"),
            ("https://[::1]:8443/graphql", "https://[::1]:8443"),
            ("http://localhost:80/api", "http://localhost"),
            ("http://localhost:3010/api/auth", "http://localhost:3010"),
            ("not-a-url", "not-a-url"),
        ];
        for (raw, expected) in cases {
            assert_eq!(canonical_endpoint(raw), expected, "endpoint={raw}");
        }

        assert_eq!(
            auth_token_key("https://app.affine.pro:443/docs"),
            "auth-token:https://app.affine.pro"
        );
        assert_eq!(
            auth_token_key("https://[::1]:443/graphql"),
            "auth-token:https://::1"
        );
        assert_eq!(
            auth_token_key("https://[::1]:8443/graphql"),
            "auth-token:https://::1:8443"
        );
        let alias = keystore_alias("https://app.affine.pro:443");
        assert!(alias.starts_with(KEYSTORE_ALIAS_PREFIX));
        assert_eq!(alias.len(), KEYSTORE_ALIAS_PREFIX.len() + 24);
        assert_eq!(alias, keystore_alias("https://app.affine.pro"));
    }

    #[test]
    fn preferences_protobuf_roundtrip_preserves_strings_and_non_string_values() {
        let mut store = PreferencesDataStore::new();
        store.set_string(AUTH_INSTALLATION_ID_KEY, "inst-uuid-0275");
        store.set_string(
            auth_token_key("https://app.affine.pro"),
            "v1:AAAAAAAAAAAAAAAA:BBBBBBBBBBBBBBBBBBBBBB==",
        );

        let mut encoded = store.encode();
        // Append a raw boolean preference entry (field 1 in Value, varint 1) to ensure preservation.
        let bool_value = vec![0x08, 0x01];
        let mut extra_entry = Vec::new();
        write_tag(&mut extra_entry, 1, 2);
        write_length_delimited(&mut extra_entry, b"legacy-flag");
        write_tag(&mut extra_entry, 2, 2);
        write_length_delimited(&mut extra_entry, &bool_value);
        write_tag(&mut encoded, 1, 2);
        write_length_delimited(&mut encoded, &extra_entry);

        let decoded = PreferencesDataStore::decode(&encoded).unwrap();
        assert_eq!(
            decoded.get_string(AUTH_INSTALLATION_ID_KEY),
            Some("inst-uuid-0275")
        );
        assert_eq!(
            decoded.get_string(&auth_token_key("https://app.affine.pro")),
            Some("v1:AAAAAAAAAAAAAAAA:BBBBBBBBBBBBBBBBBBBBBB==")
        );
        assert_eq!(decoded.len(), 3);

        // Re-encode and decode again: non-string entry remains intact.
        let reencoded = decoded.encode();
        let decoded2 = PreferencesDataStore::decode(&reencoded).unwrap();
        assert_eq!(decoded2, decoded);
    }

    #[test]
    fn v1_ciphertext_envelope_validation() {
        let envelope = V1EncryptedEnvelope {
            iv: [7u8; AUTH_GCM_IV_LEN],
            ciphertext_and_tag: vec![0xAA; 32],
        };
        let encoded = envelope.format();
        assert!(encoded.starts_with("v1:"));
        assert_eq!(V1EncryptedEnvelope::parse(&encoded).unwrap(), envelope);

        // Reject wrong prefix, wrong IV length, and truncated tag.
        assert!(
            V1EncryptedEnvelope::parse("v2:AAAAAAAAAAAAAAAA:AAAAAAAAAAAAAAAAAAAAAA==").is_err()
        );
        assert!(V1EncryptedEnvelope::parse("v1:AAAA:AAAAAAAAAAAAAAAAAAAAAA==").is_err());
        assert!(V1EncryptedEnvelope::parse("v1:AAAAAAAAAAAAAAAA:AAAA").is_err());
    }

    #[test]
    fn datastore_concurrent_writes_preserve_all_keys_and_corrupt_file_is_never_wiped() {
        let dir = std::env::temp_dir().join(format!(
            "affine-android-datastore-conc-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let path = auth_datastore_path(&dir);

        // 4 writer threads x 50 rounds + 1 concurrent reader thread on the same .preferences_pb file.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_path = path.clone();
        let reader_done = done.clone();
        let reader = std::thread::spawn(move || {
            let mut reads = 0usize;
            while !reader_done.load(std::sync::atomic::Ordering::Acquire) {
                let _ = read_file_string(&reader_path, AUTH_INSTALLATION_ID_KEY).unwrap();
                reads += 1;
            }
            reads
        });

        let mut handles = Vec::new();
        for idx in 0..4usize {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                let key = format!("auth-token:https://server-{idx}.example");
                for round in 0..50usize {
                    let val = format!("v1:AAAAAAAAAAAAAAAA:val-{idx}-{round}");
                    update_file_string(&p, &key, &val).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Release);
        let _ = reader.join().unwrap();
        update_file_string(&path, AUTH_INSTALLATION_ID_KEY, "inst-concurrent").unwrap();

        assert_eq!(
            read_file_string(&path, AUTH_INSTALLATION_ID_KEY)
                .unwrap()
                .as_deref(),
            Some("inst-concurrent")
        );
        for idx in 0..4usize {
            let key = format!("auth-token:https://server-{idx}.example");
            assert_eq!(
                read_file_string(&path, &key).unwrap().as_deref(),
                Some(format!("v1:AAAAAAAAAAAAAAAA:val-{idx}-49").as_str())
            );
        }

        // Corrupt file must fail reads/writes WITHOUT overwriting original bytes on disk.
        let corrupt_bytes = vec![
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ];
        std::fs::write(&path, &corrupt_bytes).unwrap();
        assert!(read_file_string(&path, AUTH_INSTALLATION_ID_KEY).is_err());
        assert!(get_or_create_file_string(&path, AUTH_INSTALLATION_ID_KEY, "new-uuid").is_err());
        assert!(update_file_string(&path, "new-key", "new-val").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), corrupt_bytes);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Makes `<tmp>/<label>-<pid>/real` and the directory symlink `link` beside it.
    #[cfg(unix)]
    fn symlinked_root(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "affine-android-datastore-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let real = root.join("real");
        let link = root.join("link");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        (root, real, link)
    }

    #[cfg(unix)]
    #[test]
    fn canonical_lock_key_is_stable_across_missing_directories_and_symlinks() {
        let (root, real, link) = symlinked_root("lock-key");
        let expected = std::fs::canonicalize(&real)
            .unwrap()
            .join("a/b/datastore/auth.pb");
        let cases = [
            real.join("a/b/datastore/auth.pb"),
            link.join("a/b/datastore/auth.pb"),
            link.join("./a//b/datastore/auth.pb"),
            link.join("a/x/../b/datastore/auth.pb"),
            link.join("../link/a/b/datastore/auth.pb"),
        ];
        for created in ["", "a", "a/b", "a/b/datastore", "a/x"] {
            std::fs::create_dir_all(real.join(created)).unwrap();
            for path in &cases {
                assert_eq!(
                    canonical_lock_key(path),
                    expected,
                    "path={} created={created:?}",
                    path.display()
                );
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn get_or_create_file_string_is_atomic_across_symlinked_paths_under_cold_start_race() {
        const THREADS: usize = 4;
        let (root, real, link) = symlinked_root("race");
        for round in 0..200usize {
            let suffix = format!("round-{round}/files");
            let paths = [
                auth_datastore_path(&real.join(&suffix)),
                auth_datastore_path(&link.join(&suffix)),
            ];
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
            let handles: Vec<_> = (0..THREADS)
                .map(|idx| {
                    let path = paths[idx % paths.len()].clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        barrier.wait();
                        get_or_create_file_string(
                            &path,
                            AUTH_INSTALLATION_ID_KEY,
                            &format!("uuid-{idx}"),
                        )
                        .unwrap()
                    })
                })
                .collect();
            let values: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            assert!(
                values.iter().all(|value| value == &values[0]),
                "round={round} values={values:?}"
            );
            for path in &paths {
                assert_eq!(
                    read_file_string(path, AUTH_INSTALLATION_ID_KEY)
                        .unwrap()
                        .as_deref(),
                    Some(values[0].as_str()),
                    "round={round}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn idna_endpoint_keys_match_0275_punycode() {
        // IDNA endpoint key must match 0.27.5 punycode canonical form.
        assert_eq!(
            auth_token_key("https://bücher.example"),
            "auth-token:https://xn--bcher-kva.example"
        );
        assert_eq!(
            auth_token_key("https://bücher.example:443/api"),
            auth_token_key("https://xn--bcher-kva.example")
        );
    }
}
