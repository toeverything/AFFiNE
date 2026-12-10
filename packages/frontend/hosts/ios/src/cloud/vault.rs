//! `IosCredentialVault`: the `affine-client` credential vault on the iOS Keychain.
//!
//! A signed-in account has one generic-password item `v1|<origin>|<user ID>` in service
//! [`VAULT_SERVICE`] with the record and the session epochs that sign-outs retired. A sign-out
//! moves the retired epochs to `retired|<origin>|<user ID>` and deletes the record item, so
//! [`CredentialVault::accounts`] lists only signed-in accounts, also while a locked device
//! returns names without data. The Keychain answers through the host call queue. Only the cloud runtime thread uses the vault, so a read, a check, and a write
//! never interleave with another write of this process.
//!
//! A locked device answers `errSecInteractionNotAllowed`. The vault reports
//! [`VaultError::TemporarilyUnavailable`] for it and never treats it as a missing item.

use std::sync::Arc;

use affine_client::{
    auth::{
        AccountCredentials, CredentialVault, PendingRefreshRecord, StoredCredential, VaultError,
        VaultFuture, VaultResult,
    },
    remote::SessionInfo,
};
use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};

use super::host_calls::{HostCallKind, HostCalls, HostReply, KeychainOp};

/// The Keychain service of the vault items. The `0.27.5` service stays read-only.
pub const VAULT_SERVICE: &str = "app.affine.pro.credential-vault";

const ACCOUNT_PREFIX: &str = "v1|";
const RETIRED_PREFIX: &str = "retired|";
const LEGACY_MARKER_PREFIX: &str = "legacy-imported|";
const RETIRED_EPOCH_LIMIT: usize = 32;

pub(crate) const ERR_SEC_SUCCESS: i64 = 0;
pub(crate) const ERR_SEC_ITEM_NOT_FOUND: i64 = -25300;
pub(crate) const ERR_SEC_INTERACTION_NOT_ALLOWED: i64 = -25308;
pub(crate) const ERR_SEC_NOT_AVAILABLE: i64 = -25291;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VaultEntry {
    pub retired_epochs: Vec<u64>,
    pub record: Option<RecordWire>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordWire {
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
    pub(crate) fn into_record(self) -> VaultResult<AccountCredentials> {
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

/// The Keychain account of `scope`. An origin never holds `|`, so the first `|` after the
/// prefix ends it.
pub(crate) fn account_for(scope: &AccountScope) -> String {
    format!(
        "{ACCOUNT_PREFIX}{}|{}",
        scope.origin.as_str(),
        scope.user_id
    )
}

/// The Keychain account that keeps the retired epochs of a signed-out `scope`.
pub(crate) fn retired_for(scope: &AccountScope) -> String {
    format!(
        "{RETIRED_PREFIX}{}|{}",
        scope.origin.as_str(),
        scope.user_id
    )
}

/// Whether the vault items `accounts` already cover `origin`: an account, a sign-out
/// tombstone, or the marker of a finished legacy import. An origin never holds `|`.
pub(crate) fn origin_known(accounts: &[String], origin: &CanonicalOrigin) -> bool {
    let origin = origin.as_str();
    accounts.iter().any(|account| {
        [ACCOUNT_PREFIX, RETIRED_PREFIX, LEGACY_MARKER_PREFIX]
            .iter()
            .any(|prefix| {
                account.strip_prefix(prefix).is_some_and(|rest| {
                    rest == origin
                        || rest
                            .strip_prefix(origin)
                            .is_some_and(|user| user.starts_with('|'))
                })
            })
    })
}

pub(crate) fn scope_for(account: &str) -> Option<AccountScope> {
    let (text, user_id) = account.strip_prefix(ACCOUNT_PREFIX)?.split_once('|')?;
    let origin = CanonicalOrigin::parse(text).ok()?;
    (origin.as_str() == text && !user_id.is_empty()).then(|| AccountScope {
        origin,
        user_id: user_id.to_owned(),
    })
}

/// Apply one compare-and-swap (`next` is `Some`) or removal (`next` is `None`) to `entry`.
///
/// The write is refused when the stored generation differs from `expected`, when a write
/// would not raise the generation, when `next` carries an epoch that a sign-out retired, or
/// when `next` keeps a refresh attempt or an expired flag across a change of epoch. A removal
/// keeps the entry with the retired epoch, so a late write of the old session cannot return.
pub(crate) fn apply_write(
    entry: &mut VaultEntry,
    expected: Option<u64>,
    next: Option<&AccountCredentials>,
) -> VaultResult<()> {
    let current = entry.record.as_ref().map(|record| record.generation);
    let old_epoch = entry.record.as_ref().map(|record| record.session_epoch);
    let new_epoch = next.map(|record| record.session_epoch);
    // A retired epoch never returns, also when no record is stored.
    let stale_epoch = next.is_some_and(|next| {
        entry.retired_epochs.contains(&next.session_epoch)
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
            entry.retired_epochs.retain(|epoch| *epoch != old);
            let overflow = (entry.retired_epochs.len() + 1).saturating_sub(RETIRED_EPOCH_LIMIT);
            entry.retired_epochs.drain(..overflow);
            entry.retired_epochs.push(old);
        }
        _ => {}
    }
    entry.record = next.map(RecordWire::from);
    Ok(())
}

pub(crate) fn keychain_error(status: i64) -> VaultError {
    match status {
        ERR_SEC_INTERACTION_NOT_ALLOWED | ERR_SEC_NOT_AVAILABLE => {
            VaultError::TemporarilyUnavailable
        }
        status => VaultError::Storage(format!("Keychain status {status}")),
    }
}

pub struct IosCredentialVault {
    host: Arc<HostCalls>,
}

impl IosCredentialVault {
    pub fn new(host: Arc<HostCalls>) -> Self {
        Self { host }
    }

    async fn keychain(
        &self,
        op: KeychainOp,
        service: &str,
        account: &str,
        data: Vec<u8>,
    ) -> VaultResult<HostReply> {
        self.host
            .call(HostCallKind::Keychain {
                op,
                service: service.to_owned(),
                account: account.to_owned(),
                data,
            })
            .await
            .map_err(|_| VaultError::Storage("the host closed the Keychain bridge".into()))
    }

    /// Read a raw item. `Ok(None)` only for `errSecItemNotFound`.
    pub(crate) async fn read_item(
        &self,
        service: &str,
        account: &str,
    ) -> VaultResult<Option<Vec<u8>>> {
        let reply = self
            .keychain(KeychainOp::Read, service, account, Vec::new())
            .await?;
        match reply.status {
            ERR_SEC_SUCCESS => Ok(Some(reply.body)),
            ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            status => Err(keychain_error(status)),
        }
    }

    pub(crate) async fn list_items(&self, service: &str) -> VaultResult<Vec<String>> {
        let reply = self
            .keychain(KeychainOp::List, service, "", Vec::new())
            .await?;
        match reply.status {
            ERR_SEC_SUCCESS => Ok(String::from_utf8_lossy(&reply.body)
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()),
            ERR_SEC_ITEM_NOT_FOUND => Ok(Vec::new()),
            status => Err(keychain_error(status)),
        }
    }

    async fn read_json(&self, account: &str) -> VaultResult<Option<VaultEntry>> {
        let Some(bytes) = self.read_item(VAULT_SERVICE, account).await? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| VaultError::Storage("unreadable vault item".into()))
    }

    /// The entry of `scope`, and whether a tombstone item still exists beside it.
    ///
    /// A sign-out writes the tombstone before it deletes the record item. After a crash between
    /// the two writes, the record carries an epoch that the tombstone retired, and the
    /// tombstone wins.
    async fn read_entry(&self, scope: &AccountScope) -> VaultResult<(Option<VaultEntry>, bool)> {
        let active = self.read_json(&account_for(scope)).await?;
        let retired = self.read_json(&retired_for(scope)).await?;
        let has_tombstone = retired.is_some();
        let entry = match (active, retired) {
            (Some(active), Some(retired))
                if active
                    .record
                    .as_ref()
                    .is_some_and(|r| retired.retired_epochs.contains(&r.session_epoch)) =>
            {
                Some(retired)
            }
            (Some(active), _) => Some(active),
            (None, retired) => retired,
        };
        Ok((entry, has_tombstone))
    }

    async fn write_item(&self, account: &str, entry: &VaultEntry) -> VaultResult<()> {
        let bytes = serde_json::to_vec(entry)
            .map_err(|_| VaultError::Storage("unencodable vault item".into()))?;
        let reply = self
            .keychain(KeychainOp::Write, VAULT_SERVICE, account, bytes)
            .await?;
        match reply.status {
            ERR_SEC_SUCCESS => Ok(()),
            status => Err(keychain_error(status)),
        }
    }

    async fn delete_item(&self, account: &str) -> VaultResult<()> {
        let reply = self
            .keychain(KeychainOp::Delete, VAULT_SERVICE, account, Vec::new())
            .await?;
        match reply.status {
            ERR_SEC_SUCCESS | ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            status => Err(keychain_error(status)),
        }
    }

    /// Mark the legacy item of `origin` as imported, so later launches skip it.
    pub(crate) async fn mark_legacy_imported(&self, origin: &CanonicalOrigin) -> VaultResult<()> {
        let account = format!("{LEGACY_MARKER_PREFIX}{}", origin.as_str());
        let reply = self
            .keychain(KeychainOp::Write, VAULT_SERVICE, &account, b"1".to_vec())
            .await?;
        match reply.status {
            ERR_SEC_SUCCESS => Ok(()),
            status => Err(keychain_error(status)),
        }
    }

    /// Whether the vault has a record or a sign-out tombstone for `scope`.
    #[cfg(test)]
    pub async fn knows(&self, scope: &AccountScope) -> VaultResult<bool> {
        Ok(self.read_entry(scope).await?.0.is_some())
    }

    async fn mutate(
        &self,
        scope: &AccountScope,
        expected: Option<u64>,
        next: Option<&AccountCredentials>,
    ) -> VaultResult<()> {
        let (entry, has_tombstone) = self.read_entry(scope).await?;
        let mut entry = entry.unwrap_or_default();
        apply_write(&mut entry, expected, next)?;
        if entry.record.is_some() {
            self.write_item(&account_for(scope), &entry).await?;
            if has_tombstone {
                self.delete_item(&retired_for(scope)).await?;
            }
        } else {
            self.write_item(&retired_for(scope), &entry).await?;
            self.delete_item(&account_for(scope)).await?;
        }
        Ok(())
    }
}

impl CredentialVault for IosCredentialVault {
    fn accounts<'a>(&'a mut self) -> VaultFuture<'a, Vec<AccountScope>> {
        Box::pin(async move {
            Ok(self
                .list_items(VAULT_SERVICE)
                .await?
                .iter()
                .filter_map(|account| scope_for(account))
                .collect())
        })
    }

    fn load<'a>(&'a mut self, scope: &'a AccountScope) -> VaultFuture<'a, AccountCredentials> {
        Box::pin(async move {
            let record = self
                .read_entry(scope)
                .await?
                .0
                .and_then(|entry| entry.record)
                .ok_or(VaultError::NotFound)?
                .into_record()?;
            if record.scope != *scope {
                return Err(VaultError::Storage("vault item of another account".into()));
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
    use std::collections::BTreeMap;

    use super::*;

    /// A Keychain double that answers the queue. `locked` answers like a locked device: a
    /// listing of names still works, and every read or write returns
    /// `errSecInteractionNotAllowed`.
    #[derive(Default)]
    pub(crate) struct FakeKeychain {
        pub items: BTreeMap<(String, String), Vec<u8>>,
        pub locked: bool,
    }

    impl FakeKeychain {
        pub(crate) fn answer(&mut self, kind: &HostCallKind) -> Option<HostReply> {
            let HostCallKind::Keychain {
                op,
                service,
                account,
                data,
            } = kind
            else {
                return None;
            };
            let status = |status| HostReply {
                status,
                ..HostReply::default()
            };
            if self.locked && *op != KeychainOp::List {
                return Some(status(ERR_SEC_INTERACTION_NOT_ALLOWED));
            }
            let key = (service.clone(), account.clone());
            Some(match op {
                KeychainOp::Read => match self.items.get(&key) {
                    Some(body) => HostReply {
                        body: body.clone(),
                        ..HostReply::default()
                    },
                    None => status(ERR_SEC_ITEM_NOT_FOUND),
                },
                KeychainOp::Write => {
                    self.items.insert(key, data.clone());
                    status(ERR_SEC_SUCCESS)
                }
                KeychainOp::Delete => {
                    self.items.remove(&key);
                    status(ERR_SEC_SUCCESS)
                }
                KeychainOp::List => HostReply {
                    body: self
                        .items
                        .keys()
                        .filter(|(s, _)| s == service)
                        .map(|(_, a)| format!("{a}\n"))
                        .collect::<String>()
                        .into_bytes(),
                    ..HostReply::default()
                },
            })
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
                device_name: Some("iPhone".into()),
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
        let host = Arc::new(HostCalls::default());
        let mut keychain = FakeKeychain::default();
        let mut vault = IosCredentialVault::new(host.clone());
        let cloud = scope("https://app.affine.pro", "u1");
        let self_hosted = scope("https://notes.example.com:8443", "u1");
        let run = |future: VaultFuture<'_, ()>, keychain: &mut FakeKeychain| {
            drive(&host, future, |kind| keychain.answer(kind))
        };

        let mut pending = record(&cloud, 2, 7);
        pending.pending_refresh = Some(PendingRefreshRecord {
            expected_generation: 2,
            session_epoch: 7,
            refresh_attempt_id: "6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d".into(),
        });
        let cases: Vec<(
            &str,
            Option<u64>,
            Option<AccountCredentials>,
            Result<(), VaultError>,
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
                Err(VaultError::GenerationConflict { current: Some(1) }),
            ),
            (
                "generation must rise",
                Some(1),
                Some(record(&cloud, 1, 7)),
                Err(VaultError::GenerationConflict { current: Some(1) }),
            ),
            ("pending attempt", Some(1), Some(pending.clone()), Ok(())),
            (
                "attempt across epochs",
                Some(2),
                Some({
                    let mut r = pending.clone();
                    r.generation = 3;
                    r.session_epoch = 8;
                    r
                }),
                Err(VaultError::GenerationConflict { current: Some(2) }),
            ),
            ("sign-out", Some(2), None, Ok(())),
            (
                "remove twice",
                Some(2),
                None,
                Err(VaultError::GenerationConflict { current: None }),
            ),
            (
                "late refresh of the old session",
                Some(2),
                Some(record(&cloud, 3, 7)),
                Err(VaultError::GenerationConflict { current: None }),
            ),
            (
                "first write that reuses the retired epoch",
                None,
                Some(record(&cloud, 1, 7)),
                Err(VaultError::GenerationConflict { current: None }),
            ),
            ("new sign-in", None, Some(record(&cloud, 1, 11)), Ok(())),
            (
                "replay of the retired epoch",
                Some(1),
                Some(record(&cloud, 2, 7)),
                Err(VaultError::GenerationConflict { current: Some(1) }),
            ),
        ];
        for (name, expected, next, outcome) in cases {
            let result = match next {
                Some(next) => run(vault.compare_and_swap(expected, next), &mut keychain),
                None => run(vault.remove(&cloud, expected.unwrap_or(0)), &mut keychain),
            };
            assert_eq!(result, outcome, "{name}");
        }

        let mut accounts =
            drive(&host, vault.accounts(), |kind| keychain.answer(kind)).expect("accounts");
        accounts.sort();
        assert_eq!(accounts, vec![cloud.clone(), self_hosted.clone()]);
        let loaded = drive(&host, vault.load(&self_hosted), |kind| {
            keychain.answer(kind)
        })
        .expect("load");
        assert_eq!(loaded, record(&self_hosted, 1, 9));

        // A locked device keeps the account: the vault reports a temporary failure, never a
        // missing record, and leaves every item in place.
        keychain.locked = true;
        let before = keychain.items.clone();
        assert_eq!(
            drive(&host, vault.load(&cloud), |kind| keychain.answer(kind)),
            Err(VaultError::TemporarilyUnavailable)
        );
        assert_eq!(
            run(
                vault.compare_and_swap(Some(1), record(&cloud, 2, 11)),
                &mut keychain
            ),
            Err(VaultError::TemporarilyUnavailable)
        );
        assert_eq!(keychain.items, before);
    }

    #[test]
    fn signed_out_accounts_stay_gone_while_the_device_is_locked() {
        let host = Arc::new(HostCalls::default());
        let mut keychain = FakeKeychain::default();
        let mut vault = IosCredentialVault::new(host.clone());
        let gone = scope("https://app.affine.pro", "gone");
        let kept = scope("https://app.affine.pro", "kept");
        for (scope, epoch) in [(&gone, 5), (&kept, 6)] {
            drive(
                &host,
                vault.compare_and_swap(None, record(scope, 1, epoch)),
                |kind| keychain.answer(kind),
            )
            .expect("sign-in");
        }
        drive(&host, vault.remove(&gone, 1), |kind| keychain.answer(kind)).expect("sign-out");
        assert!(
            keychain
                .items
                .contains_key(&(VAULT_SERVICE.into(), retired_for(&gone)))
        );
        assert!(
            !keychain
                .items
                .contains_key(&(VAULT_SERVICE.into(), account_for(&gone)))
        );
        assert!(drive(&host, vault.knows(&gone), |kind| keychain.answer(kind)).expect("knows"));

        // A locked device lists item names without data. The signed-out account has no record
        // item, so it never returns as a locked account.
        keychain.locked = true;
        let mut auth = affine_client::auth::AuthCoordinator::new();
        let effects = drive(&host, auth.restore(&mut vault), |kind| {
            keychain.answer(kind)
        })
        .expect("restore");
        assert!(effects.is_empty());
        assert_eq!(auth.visible_accounts(), vec![kept.clone()]);
        assert_eq!(
            auth.access(&kept),
            affine_client::auth::AccountAccess::VaultLocked
        );
        assert_eq!(
            auth.access(&gone),
            affine_client::auth::AccountAccess::SignedOut
        );

        // A sign-in after the sign-out moves the retired epochs back and drops the tombstone. A
        // crash between the two writes of a sign-out leaves a record whose epoch the tombstone
        // retired; the tombstone wins.
        keychain.locked = false;
        drive(
            &host,
            vault.compare_and_swap(None, record(&gone, 1, 9)),
            |kind| keychain.answer(kind),
        )
        .expect("new sign-in");
        assert!(
            !keychain
                .items
                .contains_key(&(VAULT_SERVICE.into(), retired_for(&gone)))
        );
        let stale = serde_json::to_vec(&VaultEntry {
            retired_epochs: Vec::new(),
            record: Some(RecordWire::from(&record(&kept, 1, 6))),
        })
        .expect("json");
        let tombstone = serde_json::to_vec(&VaultEntry {
            retired_epochs: vec![6],
            record: None,
        })
        .expect("json");
        keychain
            .items
            .insert((VAULT_SERVICE.into(), account_for(&kept)), stale);
        keychain
            .items
            .insert((VAULT_SERVICE.into(), retired_for(&kept)), tombstone);
        assert_eq!(
            drive(&host, vault.load(&kept), |kind| keychain.answer(kind)),
            Err(VaultError::NotFound)
        );
    }

    #[test]
    fn retired_epochs_stay_bounded_and_accounts_round_trip() {
        let cloud = scope("https://app.affine.pro", "user|with|bars");
        assert_eq!(scope_for(&account_for(&cloud)), Some(cloud.clone()));
        for account in [
            "v1|",
            "v1|https://app.affine.pro",
            "v1|https://app.affine.pro|",
            "v2|https://app.affine.pro|u",
        ] {
            assert_eq!(scope_for(account), None, "{account}");
        }
        let mut entry = VaultEntry::default();
        for epoch in 1..=40_u64 {
            let generation = entry.record.as_ref().map(|r| r.generation);
            apply_write(&mut entry, generation, Some(&record(&cloud, epoch, epoch)))
                .expect("sign-in");
            apply_write(&mut entry, Some(epoch), None).expect("sign-out");
        }
        assert_eq!(entry.retired_epochs.len(), RETIRED_EPOCH_LIMIT);
        assert_eq!(entry.retired_epochs.first(), Some(&9));
        assert_eq!(entry.retired_epochs.last(), Some(&40));
    }
}
