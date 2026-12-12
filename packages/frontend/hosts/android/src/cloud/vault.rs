//! `AndroidCredentialVault`: the `affine-client` credential vault in the auth DataStore.
//!
//! Each account has one entry `auth-vault:v1:<origin>|<user ID>` in
//! `<filesDir>/datastore/auth-sessions.preferences_pb`. The entry keeps its generation, its
//! session epoch, and the epochs that sign-outs retired in plain text, and the record itself in
//! a `v1:<base64_iv>:<base64_ct_tag>` Android Keystore AES-GCM envelope. The Kotlin host seals
//! and opens envelopes through the host call queue. Rust checks the generation again under
//! the DataStore file lock before each write, so a write that raced another one fails with
//! [`VaultError::GenerationConflict`].
//!
//! A Keystore key that cannot be used now (Direct Boot, or a locked device) reports
//! [`VaultError::TemporarilyUnavailable`]. The vault never deletes an entry that it cannot
//! open.

use std::{path::PathBuf, sync::Arc};

use affine_client::{
    auth::{
        AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
        VaultFuture, VaultResult,
    },
    remote::SessionInfo,
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};

use super::host_calls::{HostCallKind, HostCalls};
use crate::datastore::{
    PreferencesDataStore, auth_datastore_path, update_file_string, with_datastore_file_lock,
};

pub const VAULT_KEY_PREFIX: &str = "auth-vault:v1:";
pub(crate) const LEGACY_MARKER_PREFIX: &str = "auth-vault:legacy-imported:";
const RETIRED_EPOCH_LIMIT: usize = 32;

/// Keystore statuses of the Kotlin host.
pub(crate) const KEYSTORE_OK: i64 = 0;
pub(crate) const KEYSTORE_CORRUPT: i64 = 1;
pub(crate) const KEYSTORE_UNAVAILABLE: i64 = 2;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EntryMeta {
    pub generation: Option<u64>,
    pub session_epoch: Option<u64>,
    pub retired_epochs: Vec<u64>,
    pub sealed: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordWire {
    origin: String,
    user_id: String,
    generation: u64,
    session_epoch: u64,
    session_id: String,
    device_name: Option<String>,
    expires_at_ms: Option<i64>,
    credential: CredentialWire,
    pending_refresh: Option<PendingWire>,
    session_expired: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum CredentialWire {
    Cookie,
    #[serde(rename_all = "camelCase")]
    Tokens {
        access_token: String,
        refresh_token: String,
        access_expires_at_ms: Option<i64>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingWire {
    expected_generation: u64,
    session_epoch: u64,
    refresh_attempt_id: String,
}

impl From<&AccountCredentials> for RecordWire {
    fn from(record: &AccountCredentials) -> Self {
        Self {
            origin: record.scope.origin.as_str().to_owned(),
            user_id: record.scope.user_id.clone(),
            generation: record.generation,
            session_epoch: record.session_epoch,
            session_id: record.session.id.clone(),
            device_name: record.session.device_name.clone(),
            expires_at_ms: record.session.expires_at_ms,
            credential: match &record.credential {
                StoredCredential::Cookie => CredentialWire::Cookie,
                StoredCredential::Tokens {
                    access_token,
                    refresh_token,
                    access_expires_at_ms,
                } => CredentialWire::Tokens {
                    access_token: access_token.clone(),
                    refresh_token: refresh_token.clone(),
                    access_expires_at_ms: *access_expires_at_ms,
                },
            },
            pending_refresh: record.pending_refresh.as_ref().map(|p| PendingWire {
                expected_generation: p.expected_generation,
                session_epoch: p.session_epoch,
                refresh_attempt_id: p.refresh_attempt_id.clone(),
            }),
            session_expired: record.session_expired,
        }
    }
}

impl RecordWire {
    fn into_record(self) -> VaultResult<AccountCredentials> {
        let origin = CanonicalOrigin::parse(&self.origin)
            .map_err(|_| VaultError::Storage("invalid stored origin".into()))?;
        Ok(AccountCredentials {
            scope: AccountScope {
                origin,
                user_id: self.user_id,
            },
            generation: self.generation,
            session_epoch: self.session_epoch,
            session: SessionInfo {
                id: self.session_id,
                device_name: self.device_name,
                platform: None,
                app_version: None,
                last_seen_at_ms: None,
                expires_at_ms: self.expires_at_ms,
                current: true,
            },
            credential: match self.credential {
                CredentialWire::Cookie => StoredCredential::Cookie,
                CredentialWire::Tokens {
                    access_token,
                    refresh_token,
                    access_expires_at_ms,
                } => StoredCredential::Tokens {
                    access_token,
                    refresh_token,
                    access_expires_at_ms,
                },
            },
            pending_refresh: self.pending_refresh.map(|p| PendingRefreshRecord {
                expected_generation: p.expected_generation,
                session_epoch: p.session_epoch,
                refresh_attempt_id: p.refresh_attempt_id,
            }),
            session_expired: self.session_expired,
        })
    }
}

pub(crate) fn key_for(scope: &AccountScope) -> String {
    format!(
        "{VAULT_KEY_PREFIX}{}|{}",
        scope.origin.as_str(),
        scope.user_id
    )
}

/// Whether the DataStore already covers `origin`: a vault entry (an account or a sign-out
/// tombstone) or the marker of a finished legacy import. An origin never holds `|`.
pub(crate) fn origin_known(store: &PreferencesDataStore, origin: &CanonicalOrigin) -> bool {
    let origin = origin.as_str();
    store.keys().any(|key| {
        key.strip_prefix(LEGACY_MARKER_PREFIX) == Some(origin)
            || key
                .strip_prefix(VAULT_KEY_PREFIX)
                .and_then(|rest| rest.strip_prefix(origin))
                .is_some_and(|user| user.starts_with('|'))
    })
}

pub(crate) fn scope_for(key: &str) -> Option<AccountScope> {
    let (text, user_id) = key.strip_prefix(VAULT_KEY_PREFIX)?.split_once('|')?;
    let origin = CanonicalOrigin::parse(text).ok()?;
    (origin.as_str() == text && !user_id.is_empty()).then(|| AccountScope {
        origin,
        user_id: user_id.to_owned(),
    })
}

/// Check one compare-and-swap (`next` is `Some`) or removal (`next` is `None`) against the
/// stored generation and epoch, and update the retired epochs.
///
/// The write is refused when the stored generation differs from `expected`, when a write
/// would not raise the generation, when `next` carries an epoch that a sign-out retired, or
/// when `next` keeps a refresh attempt or an expired flag across a change of epoch.
pub(crate) fn check_write(
    meta: &mut EntryMeta,
    expected: Option<u64>,
    next: Option<&AccountCredentials>,
) -> VaultResult<()> {
    let current = meta.sealed.as_ref().and(meta.generation);
    let old_epoch = meta.sealed.as_ref().and(meta.session_epoch);
    let new_epoch = next.map(|record| record.session_epoch);
    // A retired epoch never returns, also when no record is stored.
    let stale_epoch = next.is_some_and(|next| {
        meta.retired_epochs.contains(&next.session_epoch)
            || old_epoch.is_some_and(|old| {
                old != next.session_epoch
                    && (next.pending_refresh.is_some() || next.session_expired)
            })
    });
    let order_broken = match next {
        Some(next) => current.is_some_and(|current| next.generation <= current),
        None => current.is_none(),
    };
    if current != expected || stale_epoch || order_broken {
        return Err(VaultError::GenerationConflict { current });
    }
    match (old_epoch, new_epoch) {
        (Some(old), new) if new != Some(old) => {
            meta.retired_epochs.retain(|epoch| *epoch != old);
            let overflow = (meta.retired_epochs.len() + 1).saturating_sub(RETIRED_EPOCH_LIMIT);
            meta.retired_epochs.drain(..overflow);
            meta.retired_epochs.push(old);
        }
        _ => {}
    }
    meta.generation = next.map(|record| record.generation);
    meta.session_epoch = new_epoch;
    Ok(())
}

pub(crate) fn keystore_error(status: i64) -> VaultError {
    match status {
        KEYSTORE_UNAVAILABLE => VaultError::TemporarilyUnavailable,
        KEYSTORE_CORRUPT => VaultError::Storage("the Keystore cannot open the entry".into()),
        status => VaultError::Storage(format!("Keystore status {status}")),
    }
}

fn storage(err: impl std::fmt::Display) -> VaultError {
    VaultError::Storage(err.to_string())
}

pub struct AndroidCredentialVault {
    host: Arc<HostCalls>,
    path: PathBuf,
}

impl AndroidCredentialVault {
    /// `files_dir` is `Context.filesDir`.
    pub fn new(host: Arc<HostCalls>, files_dir: &std::path::Path) -> Self {
        Self {
            host,
            path: auth_datastore_path(files_dir),
        }
    }

    pub(crate) fn datastore(&self) -> VaultResult<PreferencesDataStore> {
        with_datastore_file_lock(&self.path, || {
            PreferencesDataStore::load_from_file(&self.path)
        })
        .map_err(storage)
    }

    fn meta(store: &PreferencesDataStore, scope: &AccountScope) -> VaultResult<Option<EntryMeta>> {
        store
            .get_string(&key_for(scope))
            .map(|text| serde_json::from_str(text).map_err(|_| storage("unreadable vault entry")))
            .transpose()
    }

    async fn host_call(&self, kind: HostCallKind) -> VaultResult<Vec<u8>> {
        let reply = self
            .host
            .call(kind)
            .await
            .map_err(|_| storage("the host closed the Keystore bridge"))?;
        match reply.status {
            KEYSTORE_OK => Ok(reply.body),
            status => Err(keystore_error(status)),
        }
    }

    /// Decrypt an envelope with the Keystore key of `endpoint`.
    pub(crate) async fn open(&self, endpoint: &str, envelope: &str) -> VaultResult<String> {
        let plaintext = self
            .host_call(HostCallKind::Open {
                endpoint: endpoint.to_owned(),
                envelope: envelope.to_owned(),
            })
            .await?;
        String::from_utf8(plaintext).map_err(|_| storage("the Keystore returned invalid UTF-8"))
    }

    /// The accounts whose entry does not parse. [`CredentialVault::accounts`] skips them, so
    /// one damaged entry never hides the other accounts. The entries stay in place.
    pub(crate) fn unreadable_accounts(&self) -> VaultResult<Vec<AccountScope>> {
        let store = self.datastore()?;
        Ok(store
            .keys()
            .filter_map(scope_for)
            .filter(|scope| Self::meta(&store, scope).is_err())
            .collect())
    }

    /// Mark the legacy entry of `origin` as imported, so later launches skip it.
    pub(crate) fn mark_legacy_imported(&self, origin: &CanonicalOrigin) -> VaultResult<()> {
        let key = format!("{LEGACY_MARKER_PREFIX}{}", origin.as_str());
        update_file_string(&self.path, &key, "1").map_err(storage)
    }

    async fn mutate(
        &self,
        scope: &AccountScope,
        expected: Option<u64>,
        next: Option<&AccountCredentials>,
    ) -> VaultResult<()> {
        // Refuse a stale write before the Keystore work, then check again under the lock.
        let mut early = Self::meta(&self.datastore()?, scope)?.unwrap_or_default();
        check_write(&mut early, expected, next)?;
        let sealed = match next {
            Some(record) => {
                let plaintext = serde_json::to_vec(&RecordWire::from(record))
                    .map_err(|_| storage("unencodable vault record"))?;
                let envelope = self
                    .host_call(HostCallKind::Seal {
                        endpoint: scope.origin.as_str().to_owned(),
                        plaintext,
                    })
                    .await?;
                Some(String::from_utf8(envelope).map_err(|_| storage("invalid envelope"))?)
            }
            None => None,
        };
        let key = key_for(scope);
        with_datastore_file_lock(&self.path, || {
            let mut store = PreferencesDataStore::load_from_file(&self.path).map_err(storage)?;
            let mut meta = Self::meta(&store, scope)?.unwrap_or_default();
            check_write(&mut meta, expected, next)?;
            meta.sealed = sealed;
            let text = serde_json::to_string(&meta).map_err(|_| storage("unencodable entry"))?;
            store.set_string(key, text);
            store.save_to_file(&self.path).map_err(storage)
        })
    }
}

impl CredentialVault for AndroidCredentialVault {
    fn accounts<'a>(&'a mut self) -> VaultFuture<'a, Vec<AccountScope>> {
        Box::pin(async move {
            let store = self.datastore()?;
            Ok(store
                .keys()
                .filter_map(scope_for)
                .filter(|scope| {
                    Self::meta(&store, scope)
                        .ok()
                        .flatten()
                        .is_some_and(|meta| meta.sealed.is_some())
                })
                .collect())
        })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            let meta = Self::meta(&self.datastore()?, scope)?.unwrap_or_default();
            let Some(envelope) = meta.sealed else {
                return Err(VaultError::NotFound);
            };
            let plaintext = self.open(scope.origin.as_str(), &envelope).await?;
            let record = serde_json::from_str::<RecordWire>(&plaintext)
                .map_err(|_| storage("unreadable vault record"))?
                .into_record()?;
            if record.scope != *scope
                || Some(record.generation) != meta.generation
                || Some(record.session_epoch) != meta.session_epoch
            {
                return Err(storage("the vault record does not match its entry"));
            }
            Ok(record)
        })
    }

    fn compare_and_swap<'a>(
        &'a mut self,
        expected_generation: Option<u64>,
        next: AccountCredentials,
    ) -> VaultFuture<'a, ()> {
        Box::pin(async move {
            let scope = next.scope.clone();
            self.mutate(&scope, expected_generation, Some(&next)).await
        })
    }

    fn remove<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_generation: u64,
    ) -> VaultFuture<'a, ()> {
        Box::pin(async move { self.mutate(scope, Some(expected_generation), None).await })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cloud::host_calls::HostReply;

    /// A Keystore double: the envelope is `v1:<endpoint>:<plaintext>` in hex. `locked`
    /// answers like a key that Direct Boot keeps out of reach.
    #[derive(Default)]
    pub(crate) struct FakeKeystore {
        pub locked: bool,
    }

    impl FakeKeystore {
        pub(crate) fn seal(endpoint: &str, plaintext: &[u8]) -> String {
            let hex: String = plaintext.iter().map(|b| format!("{b:02x}")).collect();
            format!("v1:{}:{hex}", endpoint.replace(':', "_"))
        }

        pub(crate) fn answer(&self, kind: &HostCallKind) -> Option<HostReply> {
            let reply = |status, body: Vec<u8>| HostReply {
                status,
                headers: Vec::new(),
                body,
            };
            match kind {
                _ if self.locked
                    && matches!(kind, HostCallKind::Seal { .. } | HostCallKind::Open { .. }) =>
                {
                    Some(reply(KEYSTORE_UNAVAILABLE, Vec::new()))
                }
                HostCallKind::Seal {
                    endpoint,
                    plaintext,
                } => Some(reply(
                    KEYSTORE_OK,
                    Self::seal(endpoint, plaintext).into_bytes(),
                )),
                HostCallKind::Open { endpoint, envelope } => {
                    let prefix = format!("v1:{}:", endpoint.replace(':', "_"));
                    let Some(hex) = envelope.strip_prefix(&prefix) else {
                        return Some(reply(KEYSTORE_CORRUPT, Vec::new()));
                    };
                    let bytes = (0..hex.len())
                        .step_by(2)
                        .filter_map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
                        .collect();
                    Some(reply(KEYSTORE_OK, bytes))
                }
                _ => None,
            }
        }
    }

    /// Run `future` on this thread and answer each host call with `answer`.
    pub(crate) fn drive<T>(
        host: &HostCalls,
        future: impl std::future::Future<Output = T>,
        mut answer: impl FnMut(&HostCallKind) -> Option<HostReply>,
    ) -> T {
        let mut pool = futures::executor::LocalPool::new();
        let mut future = Box::pin(future);
        loop {
            if let std::task::Poll::Ready(value) =
                pool.run_until(async { futures::poll!(future.as_mut()) })
            {
                return value;
            }
            let (id, kind) = host
                .try_next()
                .expect("a pending future waits for a host call");
            if let Some(reply) = answer(&kind) {
                host.complete(id, reply);
            }
        }
    }

    pub(crate) fn temp_files_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "affine-android-vault-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    pub(crate) fn scope(origin: &str, user: &str) -> AccountScope {
        AccountScope {
            origin: CanonicalOrigin::parse(origin).expect("origin"),
            user_id: user.into(),
        }
    }

    pub(crate) fn record(scope: &AccountScope, generation: u64, epoch: u64) -> AccountCredentials {
        AccountCredentials {
            scope: scope.clone(),
            generation,
            session_epoch: epoch,
            session: SessionInfo {
                id: "session".into(),
                device_name: Some("Pixel".into()),
                platform: None,
                app_version: None,
                last_seen_at_ms: None,
                expires_at_ms: Some(1_800_000_000_000),
                current: true,
            },
            credential: StoredCredential::Tokens {
                access_token: format!("access-{generation}"),
                refresh_token: format!("refresh-{generation}"),
                access_expires_at_ms: Some(1_790_000_000_000),
            },
            pending_refresh: None,
            session_expired: false,
        }
    }

    pub(crate) fn record_without_access_expiry(
        scope: &AccountScope,
        generation: u64,
        epoch: u64,
    ) -> AccountCredentials {
        let mut record = record(scope, generation, epoch);
        if let StoredCredential::Tokens {
            access_expires_at_ms,
            ..
        } = &mut record.credential
        {
            *access_expires_at_ms = None;
        }
        record
    }

    #[test]
    fn vault_checks_generations_retires_epochs_and_isolates_servers() {
        let files = temp_files_dir("cas");
        let host = Arc::new(HostCalls::default());
        let mut keystore = FakeKeystore::default();
        let mut vault = AndroidCredentialVault::new(host.clone(), &files);
        let cloud = scope("https://app.affine.pro", "u1");
        let self_hosted = scope("http://192.168.1.5:3010", "u1");
        let run = |future: VaultFuture<'_, ()>, keystore: &FakeKeystore| {
            drive(&host, future, |kind| keystore.answer(kind))
        };

        let mut pending = record(&cloud, 2, 7);
        pending.pending_refresh = Some(PendingRefreshRecord {
            expected_generation: 2,
            session_epoch: 7,
            refresh_attempt_id: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d".into(),
        });
        let mut moved = pending.clone();
        moved.generation = 3;
        moved.session_epoch = 8;
        let conflict = |current| Err(VaultError::GenerationConflict { current });
        let cases: Vec<(
            &str,
            Option<u64>,
            Option<AccountCredentials>,
            VaultResult<()>,
        )> = vec![
            ("first sign-in", None, Some(record(&cloud, 1, 7)), Ok(())),
            (
                "same email on another server",
                None,
                Some(record(&self_hosted, 1, 9)),
                Ok(()),
            ),
            (
                "stale writer",
                None,
                Some(record(&cloud, 1, 7)),
                conflict(Some(1)),
            ),
            (
                "generation must rise",
                Some(1),
                Some(record(&cloud, 1, 7)),
                conflict(Some(1)),
            ),
            ("pending attempt", Some(1), Some(pending.clone()), Ok(())),
            (
                "attempt across epochs",
                Some(2),
                Some(moved),
                conflict(Some(2)),
            ),
            ("sign-out", Some(2), None, Ok(())),
            ("remove twice", Some(2), None, conflict(None)),
            (
                "late refresh of the old session",
                Some(2),
                Some(record(&cloud, 3, 7)),
                conflict(None),
            ),
            (
                "first write that reuses the retired epoch",
                None,
                Some(record(&cloud, 1, 7)),
                conflict(None),
            ),
            ("new sign-in", None, Some(record(&cloud, 1, 11)), Ok(())),
            (
                "replay of the retired epoch",
                Some(1),
                Some(record(&cloud, 2, 7)),
                conflict(Some(1)),
            ),
        ];
        for (name, expected, next, outcome) in cases {
            let result = match next {
                Some(next) => run(vault.compare_and_swap(expected, next), &keystore),
                None => run(vault.remove(&cloud, expected.unwrap_or(0)), &keystore),
            };
            assert_eq!(result, outcome, "{name}");
        }

        let mut accounts =
            drive(&host, vault.accounts(), |kind| keystore.answer(kind)).expect("accounts");
        accounts.sort();
        assert_eq!(accounts, vec![self_hosted.clone(), cloud.clone()]);
        let loaded = drive(&host, vault.load(&self_hosted), |kind| {
            keystore.answer(kind)
        })
        .expect("load");
        assert_eq!(loaded, record(&self_hosted, 1, 9));

        // The entry keeps secrets only inside the envelope.
        let raw = std::fs::read(auth_datastore_path(&files)).expect("datastore");
        assert!(!String::from_utf8_lossy(&raw).contains("access-1"));

        // A key out of reach keeps the account and every entry.
        keystore.locked = true;
        assert_eq!(
            drive(&host, vault.load(&cloud), |kind| keystore.answer(kind)),
            Err(VaultError::TemporarilyUnavailable)
        );
        assert_eq!(
            run(
                vault.compare_and_swap(Some(1), record(&cloud, 2, 11)),
                &keystore
            ),
            Err(VaultError::TemporarilyUnavailable)
        );
        assert_eq!(
            std::fs::read(auth_datastore_path(&files)).expect("datastore"),
            raw
        );
        let _ = std::fs::remove_dir_all(&files);
    }

    #[test]
    fn retired_epochs_stay_bounded_and_keys_round_trip() {
        let cloud = scope("https://app.affine.pro", "user|with|bars");
        assert_eq!(scope_for(&key_for(&cloud)), Some(cloud.clone()));
        for key in [
            "auth-vault:v1:",
            "auth-vault:v1:https://app.affine.pro|",
            "auth-token:https://app.affine.pro",
        ] {
            assert_eq!(scope_for(key), None, "{key}");
        }
        let mut meta = EntryMeta::default();
        for epoch in 1..=40_u64 {
            let current = meta.sealed.as_ref().and(meta.generation);
            check_write(&mut meta, current, Some(&record(&cloud, epoch, epoch))).expect("sign-in");
            meta.sealed = Some("sealed".into());
            check_write(&mut meta, Some(epoch), None).expect("sign-out");
            meta.sealed = None;
        }
        assert_eq!(meta.retired_epochs.len(), RETIRED_EPOCH_LIMIT);
        assert_eq!(meta.retired_epochs.first(), Some(&9));
        assert_eq!(meta.retired_epochs.last(), Some(&40));
    }

    #[test]
    fn damaged_entry_is_kept_reported_and_skipped_by_accounts() {
        let files = temp_files_dir("damaged");
        let host = Arc::new(HostCalls::default());
        let keystore = FakeKeystore::default();
        let mut vault = AndroidCredentialVault::new(host.clone(), &files);
        let healthy = scope("https://app.affine.pro", "healthy");
        drive(
            &host,
            vault.compare_and_swap(None, record(&healthy, 1, 7)),
            |kind| keystore.answer(kind),
        )
        .expect("seed");
        let damaged = scope("https://app.affine.pro", "damaged");
        update_file_string(
            &auth_datastore_path(&files),
            &key_for(&damaged),
            "{not json",
        )
        .expect("seed damaged");
        let accounts = drive(&host, vault.accounts(), |kind| keystore.answer(kind));
        assert_eq!(accounts, Ok(vec![healthy]));
        assert_eq!(vault.unreadable_accounts(), Ok(vec![damaged.clone()]));
        let store = vault.datastore().expect("datastore");
        assert_eq!(store.get_string(&key_for(&damaged)), Some("{not json"));
        let _ = std::fs::remove_dir_all(&files);
    }
}
