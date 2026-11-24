//! Publish the first local database and its allowlist in one directory rename.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::ErrorKind,
    path::Path,
};

use affine_mobile::host_sync_bridge::seed_first_workspace;
use affine_store::{AccountScope, sqlite::SqliteDocStorage};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    AndroidHostState, AndroidWorkspaceCatalog, LOCAL_WORKSPACE_LOCAL_STORAGE_KEY,
    datastore::{
        AUTH_INSTALLATION_ID_KEY, PreferencesDataStore, auth_datastore_path,
        with_datastore_file_lock,
    },
    shell_workspace::TokioStoreRuntime,
    storage::{SpaceType, resolve_android_db_path},
};

const LOCAL_CATALOG: &str = "local.preferences_pb";

fn absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(true),
        Err(err) => Err(err.into()),
    }
}

fn registered_id(workspaces: &Path) -> Result<String> {
    ensure!(workspaces.symlink_metadata()?.is_dir());
    let file = workspaces.join(LOCAL_CATALOG);
    ensure!(file.symlink_metadata()?.is_file());
    let catalog = PreferencesDataStore::load_from_file(&file)?;
    let raw = catalog
        .get_string(LOCAL_WORKSPACE_LOCAL_STORAGE_KEY)
        .context("The local workspace list is missing.")?;
    let [id] = serde_json::from_str::<[String; 1]>(raw)?;
    ensure!(Uuid::parse_str(&id)?.to_string() == id);
    Ok(id)
}

// POSIX rename can replace an empty directory that a cloud mount just created.
// Android API 24 does not export renameat2 in libc. Use the kernel operation.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
#[allow(unsafe_code)]
fn publish_directory(from: &Path, to: &Path) -> Result<()> {
    use std::ffi::CString;

    let from = CString::new(from.as_os_str().as_encoded_bytes())?;
    let to = CString::new(to.as_os_str().as_encoded_bytes())?;
    // SAFETY: Both NUL-terminated paths live across the synchronous rename.
    #[cfg(any(target_os = "android", target_os = "linux"))]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if result != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
fn publish_directory(_from: &Path, _to: &Path) -> Result<()> {
    anyhow::bail!("This platform does not support exclusive directory renames.")
}

pub(crate) struct ShareIdentity {
    installation: String,
    fingerprint: String,
    pub accounts: BTreeSet<AccountScope>,
}

fn local_installation(files: &Path, existing: bool) -> Result<Option<ShareIdentity>> {
    let cloud = files.join("android-cloud-preferences.json");
    if !absent(&cloud)? {
        ensure!(existing && cloud.symlink_metadata()?.is_file());
        let prefs: BTreeMap<String, String> = serde_json::from_slice(&fs::read(cloud)?)?;
        for (key, value) in prefs {
            match key.as_str() {
                "ext.cloud.servers" => {
                    serde_json::from_str::<Vec<affine_client::ServerEntry>>(&value)?;
                }
                // The selected cloud account does not own the local workspace.
                "ext.cloud.account" => {}
                _ => anyhow::bail!("Unknown cloud preference."),
            }
        }
    }
    let auth = auth_datastore_path(files);
    if absent(&auth)? {
        return Ok(None);
    }
    ensure!(auth.symlink_metadata()?.is_file());
    let prefs = PreferencesDataStore::load_from_file(&auth)?;
    let id = prefs
        .get_string(AUTH_INSTALLATION_ID_KEY)
        .filter(|id| !id.is_empty())
        .context("Missing installation ID.")?;
    ensure!(existing || prefs.keys().all(|key| key == AUTH_INSTALLATION_ID_KEY));
    let sessions = crate::cloud::share_sessions(&prefs).context("Unresolved account state.")?;
    let mut accounts = BTreeSet::new();
    let mut epochs = Vec::new();
    for session in &sessions {
        let account = &session.account;
        if session.epoch.is_some() {
            accounts.insert(account.clone());
        }
        epochs.push((
            account.origin.as_str(),
            &account.user_id,
            session.epoch,
            &session.retired,
        ));
    }
    let digest = Sha256::digest(serde_json::to_vec(&(id, epochs))?);
    Ok(Some(ShareIdentity {
        installation: id.to_owned(),
        fingerprint: format!("{digest:x}"),
        accounts,
    }))
}

// An incoming share precedes the probe only on a device without a workspace directory.
// A failed lookup in an existing directory is never a request for the first workspace.
pub(crate) fn incoming_share_scope(files: &Path) -> Option<String> {
    let workspace = if absent(&files.join("workspaces")).ok()? {
        None
    } else {
        let key = affine_mobile::host_sync_bridge::WorkspaceKey::last_mount(files)?;
        if key.account.is_some() || key.space_id.is_empty() {
            return None;
        }
        Some(key.space_id)
    };
    let installation = local_installation(files, workspace.is_some()).ok()??;
    serde_json::to_string(&(installation.fingerprint, workspace)).ok()
}

pub(crate) fn share_identity(files: &Path, scope: &str, mounted: &str) -> Result<ShareIdentity> {
    let (fingerprint, workspace): (String, Option<String>) = serde_json::from_str(scope)?;
    let identity =
        local_installation(files, workspace.is_some())?.context("Missing installation.")?;
    ensure!(identity.fingerprint == fingerprint);
    if let Some(id) = workspace {
        ensure!(id == mounted);
    } else {
        let dir = files.join("workspaces");
        let catalog = PreferencesDataStore::load_from_file(&dir.join(LOCAL_CATALOG))?;
        ensure!(
            catalog.get_string(AUTH_INSTALLATION_ID_KEY) == Some(identity.installation.as_str())
        );
        ensure!(registered_id(&dir)? == mounted);
    }
    Ok(identity)
}

fn publish(files: &Path, now_ms: i64) -> Result<String> {
    let workspaces = files.join("workspaces");
    if !absent(&workspaces)? {
        return registered_id(&workspaces);
    }
    let auth = auth_datastore_path(files);
    with_datastore_file_lock(&auth, || {
        if !absent(&workspaces)? {
            return registered_id(&workspaces);
        }
        let installation = local_installation(files, false)?;
        let id = Uuid::new_v4().to_string();
        let staging = files.join(format!(".first-{id}"));
        fs::create_dir(&staging)?;
        let result = (|| -> Result<()> {
            let path = resolve_android_db_path(&staging, SpaceType::Workspace, "local", &id)?;
            let local = path.parent().context("Missing local directory.")?;
            fs::create_dir_all(local)?;
            TokioStoreRuntime::new()?.block_on(async {
                let storage = SqliteDocStorage::open_single_file(&path).await?;
                let result = async {
                    storage.set_space_id(&id).await?;
                    seed_first_workspace(&storage, &id, now_ms).await?;
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                storage.close().await;
                result
            })?;
            let mut catalog = PreferencesDataStore::new();
            if let Some(installation) = installation {
                catalog.set_string(AUTH_INSTALLATION_ID_KEY, installation.installation);
            }
            catalog.set_string(
                LOCAL_WORKSPACE_LOCAL_STORAGE_KEY,
                serde_json::to_string(&[&id])?,
            );
            let staged = staging.join("workspaces");
            catalog.save_to_file(&staged.join(LOCAL_CATALOG))?;
            for dir in [local, &staged.join("workspace"), &staged] {
                File::open(dir)?.sync_all()?;
            }
            ensure!(absent(&files.join("android-cloud-preferences.json"))?);
            publish_directory(&staged, &workspaces)?;
            Ok(())
        })();
        // Only this call owns the temporary directory. A published database has left it.
        let _ = fs::remove_dir_all(staging);
        match result {
            Ok(()) => {
                File::open(files)?.sync_all()?;
                Ok(id)
            }
            Err(err) if !absent(&workspaces)? => registered_id(&workspaces).map_err(|_| err),
            Err(err) => Err(err),
        }
    })
}

impl AndroidHostState {
    /// Only the full WebView probe can authorize the first local workspace.
    pub(crate) fn prepare_shell_catalog(
        &mut self,
        files: &Path,
        payload: &str,
        can_initialize: bool,
        now_ms: i64,
    ) -> Result<()> {
        ensure!(self.is_local_workspace_import_ready());
        if self.upgrade_import.can_create_default_workspace() {
            let probe = crate::parse_legacy_local_storage_probe(payload, &[])
                .map_err(|_| anyhow::anyhow!("Invalid workspace probe."))?;
            let raw: serde_json::Value = serde_json::from_str(payload)?;
            ensure!(raw["idbBlocked"] == true && raw["idbTouchCount"] == 0);
            ensure!(probe.entries.is_empty() && probe.removed_keys.is_empty());
            ensure!(raw["entries"].is_object() && raw.get("verified").is_none());
            ensure!(self.workspace_catalog.ids().is_empty());
            ensure!(self.failed_local_workspace_mounts.is_empty());
            let id = if can_initialize && probe.keys.is_empty() {
                publish(files, now_ms)?
            } else {
                registered_id(&files.join("workspaces"))?
            };
            self.workspace_catalog = AndroidWorkspaceCatalog::from_ids([id]);
        }
        self.workspace_catalog.require_existing(files);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const FRESH: &str = r#"{"origin":"https://localhost","length":0,"keys":[],"entries":{},"idbBlocked":true,"idbTouchCount":0}"#;

    pub(crate) struct PrivateFiles(pub(crate) std::path::PathBuf);

    impl PrivateFiles {
        pub(crate) fn new() -> Self {
            let files = std::env::temp_dir().join(Uuid::new_v4().to_string());
            fs::create_dir(&files).unwrap();
            Self(files)
        }
    }

    impl Drop for PrivateFiles {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn bootstrap(files: &Path, payload: &str, can_initialize: bool) -> Result<String> {
        let mut host = AndroidHostState::new();
        host.import_legacy_local_storage_probe(payload, &[])
            .map_err(|_| anyhow::anyhow!("probe"))?;
        host.prepare_shell_catalog(files, payload, can_initialize, 100)?;
        let id = host
            .workspace_catalog
            .ids()
            .first()
            .context("No allowed workspace.")?
            .clone();
        ensure!(
            host.workspace_catalog
                .permits_mount(files, std::slice::from_ref(&id))
        );
        ensure!(
            !host
                .workspace_catalog
                .permits_mount(files, &["unlisted".to_string()])
        );
        let key = host.sqlite.connect_allowlisted_workspace(
            files,
            "local",
            &id,
            &host.workspace_catalog,
        )?;
        ensure!(host.sqlite.close(&key));
        Ok(id)
    }

    #[test]
    fn first_workspace_checks_the_listed_0275_root_before_writing_a_missing_id() {
        use affine_store::sqlite::{DocRecord, millis_to_naive_utc};
        use affine_store::workspace_db::{PageIdSource, WorkspaceRootDoc};

        use crate::storage::check_local_database;

        const LIST: &str = r#"{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"old\"]"},"idbBlocked":true,"idbTouchCount":0}"#;
        let runtime = TokioStoreRuntime::new().unwrap();
        let mut root = WorkspaceRootDoc::new("old", 7);
        let empty = root.initialize_meta().unwrap().unwrap();
        let page = root
            .create_page(PageIdSource::Explicit("page"), "Saved", 10)
            .unwrap()
            .update
            .unwrap();
        let doc = y_octo::DocOptions::from_identity(9, "old".into()).build();
        doc.get_or_create_text("body")
            .unwrap()
            .insert(0, "Body")
            .unwrap();
        let body = doc.encode_update_v1().unwrap();

        for (case, stored, snapshot, update, accepted) in [
            ("zero pages", None, &empty[..], None, true),
            ("page in WAL", None, &empty, Some(&page[..]), true),
            ("empty ID", Some(""), &empty, None, false),
            ("wrong ID", Some("other"), &empty, None, false),
            ("no root", None, &[], None, false),
            ("empty root", None, &[0, 0], None, false),
            ("bad root", None, &[255], None, false),
            ("bad update", None, &empty, Some(&[255]), false),
            ("page as root", None, &body, None, false),
        ] {
            let files = PrivateFiles::new();
            let base = &files.0;
            let db = resolve_android_db_path(base, SpaceType::Workspace, "local", "old").unwrap();
            fs::create_dir_all(db.parent().unwrap()).unwrap();
            let writer = runtime.block_on(async {
                let writer = SqliteDocStorage::new(db.to_string_lossy());
                writer.connect().await.unwrap();
                if let Some(id) = stored {
                    writer.set_space_id(id).await.unwrap();
                }
                if !snapshot.is_empty() {
                    writer
                        .set_doc_snapshot(&DocRecord {
                            doc_id: "old".into(),
                            timestamp: millis_to_naive_utc(1),
                            bin: snapshot.to_vec(),
                        })
                        .await
                        .unwrap();
                }
                writer.checkpoint().await.unwrap();
                writer.push_update("page", &body, 2).await.unwrap();
                if let Some(delta) = update {
                    writer.push_update("old", delta, 3).await.unwrap();
                }
                writer
            });
            let bytes = || {
                (
                    fs::read(&db).unwrap(),
                    fs::read(db.with_extension("db-wal")).unwrap(),
                )
            };
            let before = bytes();
            assert!(!before.1.is_empty());
            assert!(
                runtime
                    .block_on(check_local_database(base, "old", false))
                    .is_err()
            );
            assert_eq!(
                runtime
                    .block_on(check_local_database(base, "old", true))
                    .is_ok(),
                accepted,
                "{case}"
            );
            assert!(before == bytes(), "preflight changed {case}");
            let result = bootstrap(base, LIST, true);
            if !accepted {
                assert!(result.is_err(), "{case}");
                assert!(before == bytes(), "bootstrap changed {case}");
            }
            runtime.block_on(writer.close());
            if accepted {
                assert_eq!(result.unwrap(), "old");
                assert_eq!(bootstrap(base, LIST, false).unwrap(), "old");
                runtime.block_on(async {
                    let db = affine_client::SqliteWorkspaceStore::open_existing_file(&db)
                        .await
                        .unwrap();
                    assert_eq!(db.space_id(), "old");
                    let read = db.storage();
                    let record = read.get_doc_readonly("old").await.unwrap().unwrap();
                    let root = WorkspaceRootDoc::from_update_v1("old", 1, &record.bin).unwrap();
                    assert!(root.is_meta_initialized());
                    assert_eq!(
                        root.list_pages().unwrap().len(),
                        usize::from(update.is_some())
                    );
                    assert_eq!(
                        read.get_doc_readonly("page").await.unwrap().unwrap().bin,
                        body
                    );
                    db.close().await;
                });
            }
        }
    }

    #[test]
    fn first_workspace_requires_a_complete_empty_probe_and_no_recovery_target() {
        for payload in [
            "null",
            "{}",
            r#"{"origin":"https://localhost","length":0,"keys":[],"entries":{}}"#,
            r#"{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[]"}}"#,
            r#"{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"bad"}}"#,
            r#"{"origin":"https://localhost","length":1,"keys":["affine-local-workspace"],"entries":{"affine-local-workspace":"[\"missing\"]"}}"#,
            r#"{"origin":"https://localhost","length":1,"keys":["other"],"entries":{},"idbBlocked":true,"idbTouchCount":0}"#,
        ] {
            let files = PrivateFiles::new();
            assert!(bootstrap(&files.0, payload, true).is_err(), "{payload}");
            assert!(!files.0.join("workspaces").exists());
        }
        assert!(
            crate::filter_legacy_local_storage_probe_json(r#"{"keys":[],"length":0}"#).is_none()
        );
        for relative in [
            "android-cloud-preferences.json",
            "datastore/auth-sessions.preferences_pb",
            "workspaces/shell-active-workspace.json",
            "workspaces/local.preferences_pb",
            "workspaces/workspace/local/old.db",
        ] {
            let files = PrivateFiles::new();
            let path = files.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"unreadable").unwrap();
            assert!(bootstrap(&files.0, FRESH, true).is_err(), "{relative}");
            assert_eq!(fs::read(&path).unwrap(), b"unreadable");
            if !relative.starts_with("workspaces/") {
                assert!(!files.0.join("workspaces").exists());
            }
        }
        let files = PrivateFiles::new();
        assert!(bootstrap(&files.0, FRESH, false).is_err());
        let existing = files.0.join("workspaces");
        fs::create_dir(&existing).unwrap();
        assert!(bootstrap(&files.0, FRESH, true).is_err());
        let staged = files.0.join("staged");
        fs::create_dir(&staged).unwrap();
        assert!(publish_directory(&staged, &existing).is_err());
        assert!(staged.is_dir());
    }

    #[test]
    fn first_workspace_shares_after_a_probe_or_sign_out_require_the_same_local_identity() {
        use std::sync::Arc;

        use affine_client::auth::CredentialVault;

        use crate::cloud::{
            AndroidCredentialVault, HostCallKind, HostCalls, share_sessions,
            vault_tests::{drive, record, scope},
        };
        use crate::{editor_runtime::AndroidEditorRuntime, shell_workspace::ShellLaunch};

        let files = PrivateFiles::new();
        let base = &files.0;
        let auth_path = auth_datastore_path(base);
        let mut auth = PreferencesDataStore::new();
        auth.set_string(AUTH_INSTALLATION_ID_KEY, "installation");
        auth.save_to_file(&auth_path).unwrap();
        let cloud = base.join("android-cloud-preferences.json");
        let registry = affine_client::ServerRegistry::new(
            affine_client::PlatformKind::Android,
            "https://example.com",
        );
        let servers = serde_json::json!({
            "ext.cloud.servers": serde_json::to_string(registry.list()).unwrap()
        });
        fs::write(&cloud, servers.to_string()).unwrap();
        assert!(incoming_share_scope(base).is_none());
        assert!(bootstrap(base, FRESH, true).is_err());
        assert!(!base.join("workspaces").exists());
        fs::remove_file(&cloud).unwrap();
        let id = bootstrap(base, FRESH, true).unwrap();
        let launch = ShellLaunch::new("en", 1_764_000_000_000, 0, false);
        let mut shell = AndroidEditorRuntime::new_shell(
            412.0,
            915.0,
            2.625,
            playground::FormFactor::Phone,
            &launch,
        )
        .unwrap();
        assert!(shell.mount_shell_workspaces(base, std::slice::from_ref(&id), 100));
        let before = incoming_share_scope(base).unwrap();
        let key = format!("workspace:local:{id}");
        for invalid in [
            "broken",
            r#"{"ext.cloud.servers":"bad"}"#,
            r#"{"unknown":"value"}"#,
        ] {
            fs::write(&cloud, invalid).unwrap();
            assert!(incoming_share_scope(base).is_none());
            assert!(shell.share_destination(base, &before).is_none());
        }
        for preference in [
            r#"{"ext.cloud.account":"[\"https://example.com\",\"u\"]"}"#,
            r#"{"ext.cloud.account":"stale"}"#,
        ] {
            fs::write(&cloud, preference).unwrap();
            assert_eq!(incoming_share_scope(base).as_ref(), Some(&before));
            assert_eq!(shell.share_destination(base, &before).as_ref(), Some(&key));
        }
        fs::write(&cloud, servers.to_string()).unwrap();
        let after = incoming_share_scope(base).unwrap();
        assert_eq!(before, after);
        assert_eq!(shell.share_destination(base, &after), Some(key.clone()));

        let host = Arc::new(HostCalls::default());
        let mut vault = AndroidCredentialVault::new(host.clone(), base);
        let mut previous = after;
        for (user, epoch) in [("u", 7), ("u", 5), ("other", 8)] {
            let account = scope("https://example.com", user);
            let login = vault.compare_and_swap(None, record(&account, 1, epoch));
            let seal = |kind: &HostCallKind| {
                assert!(matches!(kind, HostCallKind::Seal { .. }));
                let envelope = crate::datastore::V1EncryptedEnvelope {
                    iv: [0; 12],
                    ciphertext_and_tag: vec![0; 16],
                };
                Some(crate::cloud::HostReply {
                    status: 0,
                    headers: vec![],
                    body: envelope.format().into_bytes(),
                })
            };
            drive(&host, login, seal).unwrap();
            let pending = incoming_share_scope(base).unwrap();
            assert!(!pending.contains("example.com") && !pending.contains("installation"));
            assert!(shell.share_destination(base, &previous).is_none());
            assert!(shell.share_destination(base, &pending).is_none());
            let refresh = vault.compare_and_swap(Some(1), record(&account, 2, epoch));
            drive(&host, refresh, seal).unwrap();
            assert_eq!(incoming_share_scope(base).as_ref(), Some(&pending));
            drive(&host, vault.remove(&account, 2), |_| {
                panic!("unexpected host call")
            })
            .unwrap();
            assert!(shell.share_destination(base, &previous).is_none());
            previous = incoming_share_scope(base).unwrap();
            assert!(!previous.contains("example.com"));
            assert_eq!(
                shell.share_destination(base, &previous).as_ref(),
                Some(&key)
            );
        }

        let mut saved = PreferencesDataStore::load_from_file(&auth_path).unwrap();
        assert_eq!(
            share_sessions(&saved)
                .unwrap()
                .into_iter()
                .map(|session| session.retired)
                .collect::<Vec<_>>(),
            [vec![8], vec![7, 5]]
        );
        let account = "auth-vault:v1:https://example.com|u";
        for raw in [
            r#"{ "sealed":null, "retiredEpochs":[7,5], "generation": null, "sessionEpoch": null }"#,
            r#"{"retiredEpochs":[7,5]}"#,
        ] {
            saved.set_string(account, raw);
            saved.save_to_file(&auth_path).unwrap();
            assert_eq!(incoming_share_scope(base).as_ref(), Some(&previous));
        }
        for raw in [
            "broken",
            r#"{"retiredEpochs":[]}"#,
            r#"{"retiredEpochs":[7,5],"unknown":true}"#,
            r#"{"retiredEpochs":[7,5],"retiredEpochs":[7,5]}"#,
            r#"{"retiredEpochs":[7,5],"generation":1}"#,
            r#"{"retiredEpochs":[7,5],"sessionEpoch":9}"#,
            r#"{"retiredEpochs":[7,5],"sealed":"data"}"#,
            r#"{"retiredEpochs":[7,5],"generation":1,"sessionEpoch":9,"sealed":"data"}"#,
        ] {
            saved.set_string(account, raw);
            saved.save_to_file(&auth_path).unwrap();
            assert!(incoming_share_scope(base).is_none());
            assert!(shell.share_destination(base, &previous).is_none());
        }
    }

    #[test]
    fn first_workspace_shares_require_a_completed_legacy_import() {
        use crate::datastore::{V1EncryptedEnvelope, auth_token_key};

        let files = PrivateFiles::new();
        let base = &files.0;
        let path = auth_datastore_path(base);
        let origin = "https://example.com";
        let marker = format!("{}{origin}", crate::cloud::LEGACY_MARKER_PREFIX);
        let token = auth_token_key(origin);
        let mut prefs = PreferencesDataStore::new();
        prefs.set_string(AUTH_INSTALLATION_ID_KEY, "installation");
        let envelope = V1EncryptedEnvelope {
            iv: [0; 12],
            ciphertext_and_tag: vec![0; 16],
        }
        .format();
        prefs.set_string(&token, &envelope);
        prefs.save_to_file(&path).unwrap();
        assert!(local_installation(base, true).is_err());
        prefs.set_string(&marker, "1");
        prefs.set_string(
            format!("{}{origin}", crate::cloud::LEGACY_REFRESH_ATTEMPT_PREFIX),
            format!("{}|6f1c2c1e-0b7e-4d36-9d6a-2a1f3e4b5c6d", "0".repeat(64)),
        );
        prefs.save_to_file(&path).unwrap();
        assert!(local_installation(base, false).is_err());
        assert_eq!(
            local_installation(base, true)
                .unwrap()
                .unwrap()
                .installation,
            "installation"
        );
        for (key, value) in [(&marker, "0"), (&token, "broken")] {
            let mut damaged = prefs.clone();
            damaged.set_string(key, value);
            damaged.save_to_file(&path).unwrap();
            assert!(local_installation(base, true).is_err());
        }
    }

    #[test]
    fn first_workspace_concurrent_launches_share_a_catalog_and_never_repair_a_bad_database() {
        let files = PrivateFiles::new();
        let mut auth = PreferencesDataStore::new();
        auth.set_string(AUTH_INSTALLATION_ID_KEY, "installation");
        auth.save_to_file(&auth_datastore_path(&files.0)).unwrap();
        let id = std::thread::scope(|s| {
            let a = s.spawn(|| publish(&files.0, 10).unwrap());
            let b = s.spawn(|| publish(&files.0, 20).unwrap());
            let id = a.join().unwrap();
            assert_eq!(id, b.join().unwrap());
            id
        });
        assert_eq!(bootstrap(&files.0, FRESH, false).unwrap(), id);
        let db = resolve_android_db_path(&files.0, SpaceType::Workspace, "local", &id).unwrap();
        let saved = fs::read(&db).unwrap();
        let permissions = db.metadata().unwrap().permissions();
        let mut locked = permissions.clone();
        locked.set_readonly(true);
        fs::set_permissions(&db, locked).unwrap();
        assert!(bootstrap(&files.0, FRESH, true).is_err());
        fs::set_permissions(&db, permissions).unwrap();
        assert_eq!(fs::read(&db).unwrap(), saved);
        fs::write(&db, b"bad database").unwrap();
        assert!(bootstrap(&files.0, FRESH, true).is_err());
        assert_eq!(fs::read(&db).unwrap(), b"bad database");
        fs::remove_file(&db).unwrap();
        assert!(bootstrap(&files.0, FRESH, true).is_err());
        assert!(!db.exists());
        assert_eq!(registered_id(&files.0.join("workspaces")).unwrap(), id);
    }
}
