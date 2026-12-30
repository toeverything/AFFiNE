//! Generation-checked desktop credential files backed by the system credential store.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::Arc,
};

use affine_client::auth::{
    AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
    VaultFuture, VaultResult,
};
use affine_client::remote::SessionInfo;
use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

const RETIRED_EPOCH_LIMIT: usize = 32;

/// Encrypt and authenticate bytes with an OS-protected key. Bind the ciphertext to `record_id`.
/// Report a locked key store as `VaultError::TemporarilyUnavailable`, and a record that can
/// never open (a lost key, a damaged record) as `VaultError::Storage`.
pub trait DesktopCredentialCipher: Send + Sync + 'static {
    fn seal(&self, record_id: &str, bytes: &[u8]) -> VaultResult<Vec<u8>>;
    fn open(&self, record_id: &str, ciphertext: &[u8]) -> VaultResult<Vec<u8>>;
}

/// The host keeps this lock open for the lifetime of its primary process.
pub struct DesktopInstanceLock {
    _file: File,
}

impl DesktopInstanceLock {
    /// Return `WouldBlock` if another instance holds the lock.
    pub fn try_acquire(path: &Path) -> io::Result<Self> {
        let file = private_options().open(path)?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(Self { _file: file })
    }
}

pub struct DesktopFileCredentialVault {
    dir: PathBuf,
    cipher: Arc<dyn DesktopCredentialCipher>,
    runtime: tokio::runtime::Handle,
    // A load pins the epoch as well as the generation. A sign-in after sign-out starts again
    // at generation 1. A second process holding generation 1 of the old record must fail CAS.
    loaded: BTreeMap<AccountScope, Stamp>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    epoch: u64,
    generation: u64,
}

#[derive(Serialize, Deserialize)]
struct Active {
    origin: String,
    user_id: String,
    stamp: Stamp,
    encrypted: Vec<u8>,
}

impl Active {
    fn scope(&self) -> VaultResult<AccountScope> {
        let origin = CanonicalOrigin::parse(&self.origin).map_err(storage)?;
        Ok(AccountScope {
            origin,
            user_id: self.user_id.clone(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Secret {
    stamp: Stamp,
    session_id: String,
    device_name: Option<String>,
    session_expires_at_ms: Option<i64>,
    tokens: Option<Tokens>,
    pending_refresh: Option<Pending>,
    session_expired: bool,
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    access: String,
    refresh: String,
    expires_at_ms: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    expected_generation: u64,
    session_epoch: u64,
    refresh_attempt_id: String,
}

impl Secret {
    fn from_record(record: AccountCredentials) -> Self {
        let tokens = match record.credential {
            StoredCredential::Cookie => None,
            StoredCredential::Tokens {
                access_token,
                refresh_token,
                access_expires_at_ms,
            } => Some(Tokens {
                access: access_token,
                refresh: refresh_token,
                expires_at_ms: access_expires_at_ms,
            }),
        };
        Self {
            stamp: Stamp {
                generation: record.generation,
                epoch: record.session_epoch,
            },
            session_id: record.session.id,
            device_name: record.session.device_name,
            session_expires_at_ms: record.session.expires_at_ms,
            tokens,
            pending_refresh: record.pending_refresh.map(|pending| Pending {
                expected_generation: pending.expected_generation,
                session_epoch: pending.session_epoch,
                refresh_attempt_id: pending.refresh_attempt_id,
            }),
            session_expired: record.session_expired,
        }
    }

    fn into_record(self, scope: AccountScope) -> AccountCredentials {
        AccountCredentials {
            scope,
            generation: self.stamp.generation,
            session_epoch: self.stamp.epoch,
            session: SessionInfo {
                id: self.session_id,
                device_name: self.device_name,
                platform: None,
                app_version: None,
                last_seen_at_ms: None,
                expires_at_ms: self.session_expires_at_ms,
                current: true,
            },
            credential: self.tokens.map_or(StoredCredential::Cookie, |tokens| {
                StoredCredential::Tokens {
                    access_token: tokens.access,
                    refresh_token: tokens.refresh,
                    access_expires_at_ms: tokens.expires_at_ms,
                }
            }),
            pending_refresh: self.pending_refresh.map(|pending| PendingRefreshRecord {
                expected_generation: pending.expected_generation,
                session_epoch: pending.session_epoch,
                refresh_attempt_id: pending.refresh_attempt_id,
            }),
            session_expired: self.session_expired,
        }
    }
}

impl DesktopFileCredentialVault {
    pub fn new(
        dir: PathBuf,
        cipher: Arc<dyn DesktopCredentialCipher>,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            dir,
            cipher,
            runtime,
            loaded: BTreeMap::new(),
        }
    }
}

impl CredentialVault for DesktopFileCredentialVault {
    fn accounts(&mut self) -> VaultFuture<'_, Vec<AccountScope>> {
        let dir = self.dir.clone();
        let runtime = self.runtime.clone();
        Box::pin(async move {
            blocking(runtime, dir, |files| {
                let mut scopes = Vec::new();
                for entry in fs::read_dir(files.dir.join("active")).map_err(storage)? {
                    let entry = entry.map_err(storage)?;
                    if entry.path().extension().and_then(|ext| ext.to_str()) != Some("json") {
                        continue;
                    }
                    let Some(envelope) = read::<Active>(&entry.path())? else {
                        continue;
                    };
                    let scope = envelope.scope()?;
                    if files.current(&record_key(&scope))?.is_some() {
                        scopes.push(scope);
                    }
                }
                affine_client::sort_slice(&mut scopes);
                Ok(scopes)
            })
            .await
        })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        let dir = self.dir.clone();
        let runtime = self.runtime.clone();
        let cipher = self.cipher.clone();
        let owned_scope = scope.clone();
        Box::pin(async move {
            let record = blocking(runtime, dir, move |files| {
                let key = record_key(&owned_scope);
                let active = files.current(&key)?.ok_or(VaultError::NotFound)?;
                if active.scope()? != owned_scope {
                    return Err(storage("credential scope changed"));
                }
                let bytes = match cipher.open(&key, &active.encrypted) {
                    Ok(bytes) => bytes,
                    // The record can never open. Retire it, so the account restores as signed
                    // out and a new sign-in replaces it.
                    Err(VaultError::Storage(_)) => {
                        files.retire(&key, active.stamp.epoch)?;
                        return Err(VaultError::NotFound);
                    }
                    Err(error) => return Err(error),
                };
                let secret: Secret = serde_json::from_slice(&bytes)
                    .map_err(|_| storage("invalid credential data"))?;
                if secret.stamp != active.stamp {
                    return Err(storage("credential generation changed"));
                }
                Ok(secret.into_record(owned_scope))
            })
            .await?;
            self.loaded.insert(
                scope.clone(),
                Stamp {
                    epoch: record.session_epoch,
                    generation: record.generation,
                },
            );
            Ok(record)
        })
    }

    fn compare_and_swap(
        &mut self,
        expected: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'_, ()> {
        let dir = self.dir.clone();
        let runtime = self.runtime.clone();
        let cipher = self.cipher.clone();
        let scope = next.scope.clone();
        let pinned = self.loaded.get(&scope).copied();
        Box::pin(async move {
            let stamp = blocking(runtime, dir, move |files| {
                let key = record_key(&next.scope);
                let current = files.current(&key)?;
                check(current.as_ref(), expected, pinned)?;
                if expected.map_or(Some(1), |generation| generation.checked_add(1))
                    != Some(next.generation)
                {
                    return Err(storage("invalid credential generation"));
                }
                if files.retired(&key)?.contains(&next.session_epoch) {
                    return Err(VaultError::Revoked);
                }
                let origin = next.scope.origin.to_string();
                let user_id = next.scope.user_id.clone();
                let secret = Secret::from_record(next);
                let bytes =
                    serde_json::to_vec(&secret).map_err(|_| storage("cannot encode credential"))?;
                let encrypted = cipher.seal(&key, &bytes)?;
                write(
                    &files.path("active", &key),
                    &Active {
                        origin,
                        user_id,
                        stamp: secret.stamp,
                        encrypted,
                    },
                )?;
                Ok(secret.stamp)
            })
            .await?;
            self.loaded.insert(scope, stamp);
            Ok(())
        })
    }

    fn remove<'a>(&'a mut self, scope: &'a AccountScope, expected: u64) -> VaultFuture<'a, ()> {
        let dir = self.dir.clone();
        let runtime = self.runtime.clone();
        let key = record_key(scope);
        let pinned = self.loaded.get(scope).copied();
        Box::pin(async move {
            blocking(runtime, dir, move |files| {
                let current = files.current(&key)?;
                check(current.as_ref(), Some(expected), pinned)?;
                let active = current.ok_or(VaultError::NotFound)?;
                files.retire(&key, active.stamp.epoch)
            })
            .await?;
            self.loaded.remove(scope);
            Ok(())
        })
    }
}

fn check(
    current: Option<&Active>,
    expected: Option<u64>,
    pinned: Option<Stamp>,
) -> VaultResult<()> {
    let stamp = current.map(|active| active.stamp);
    let generation = stamp.map(|stamp| stamp.generation);
    if generation != expected || (expected.is_some() && pinned != stamp) {
        return Err(VaultError::GenerationConflict {
            current: generation,
        });
    }
    Ok(())
}

struct Files {
    dir: PathBuf,
    _lock: File,
}

impl Files {
    fn lock(dir: PathBuf) -> VaultResult<Self> {
        for part in [&dir, &dir.join("active"), &dir.join("retired")] {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            builder.create(part).map_err(storage)?;
        }
        let lock = private_options()
            .open(dir.join("records.lock"))
            .map_err(storage)?;
        lock.lock().map_err(storage)?;
        Ok(Self { dir, _lock: lock })
    }

    fn path(&self, name: &str, key: &str) -> PathBuf {
        self.dir.join(name).join(format!("{key}.json"))
    }

    fn retired(&self, key: &str) -> VaultResult<Vec<u64>> {
        Ok(read(&self.path("retired", key))?.unwrap_or_default())
    }

    /// Sign the record of `key` out: retire its epoch and remove its active file.
    fn retire(&self, key: &str, epoch: u64) -> VaultResult<()> {
        let mut retired = self.retired(key)?;
        retired.push(epoch);
        let start = retired.len().saturating_sub(RETIRED_EPOCH_LIMIT);
        // Commit the tombstone before removing the active file. After a crash between these
        // steps, readers still treat the account as signed out.
        write(&self.path("retired", key), &retired[start..])?;
        fs::remove_file(self.path("active", key)).map_err(storage)?;
        sync_directory(&self.dir.join("active"))
    }

    fn current(&self, key: &str) -> VaultResult<Option<Active>> {
        let active = read::<Active>(&self.path("active", key))?;
        let retired = self.retired(key)?;
        Ok(active.filter(|entry| !retired.contains(&entry.stamp.epoch)))
    }
}

async fn blocking<T: Send + 'static>(
    runtime: tokio::runtime::Handle,
    dir: PathBuf,
    action: impl FnOnce(Files) -> VaultResult<T> + Send + 'static,
) -> VaultResult<T> {
    runtime
        .spawn_blocking(move || action(Files::lock(dir)?))
        .await
        .map_err(storage)?
}

fn record_key(scope: &AccountScope) -> String {
    let mut hash = Sha256::new();
    hash.update(scope.origin.as_str().as_bytes());
    hash.update([0]);
    hash.update(scope.user_id.as_bytes());
    format!("{:x}", hash.finalize())
}

fn read<T: DeserializeOwned>(path: &Path) -> VaultResult<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| storage("invalid vault metadata")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(storage(err)),
    }
}

fn write(path: &Path, data: &(impl Serialize + ?Sized)) -> VaultResult<()> {
    let temporary = path.with_extension("tmp");
    let mut file = private_options()
        .truncate(true)
        .open(&temporary)
        .map_err(storage)?;
    serde_json::to_writer(&mut file, data).map_err(|_| storage("cannot write vault metadata"))?;
    file.flush().map_err(storage)?;
    file.sync_all().map_err(storage)?;
    drop(file);
    fs::rename(temporary, path).map_err(storage)?;
    let parent = path.parent().ok_or_else(|| storage("invalid vault path"))?;
    sync_directory(parent)
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> VaultResult<()> {
    File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(storage)
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> VaultResult<()> {
    Ok(())
}

fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

fn storage(error: impl std::fmt::Display) -> VaultError {
    VaultError::Storage(error.to_string())
}
