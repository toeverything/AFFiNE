use std::{
    collections::BTreeMap,
    path::Path,
    rc::{Rc, Weak},
};

use affine_client::{ClientError, SqliteWorkspaceStore, enable_cloud::SourceFuture};
use affine_desktop::cloud::WorkspaceProfileStore;
use affine_store::{
    AccountScope,
    sqlite::{SetBlob, resolve_workspace_db_path, scoped_peer_key},
};

use super::{host::CloudShared, replica::account_dir};
use crate::local_host::SqliteLocalStore;

fn allows_local(store: &SqliteLocalStore, workspace: &str) -> bool {
    store.allows(workspace) && !store.is_deleted(workspace) && !store.is_quarantined(workspace)
}

async fn read_profile_root(path: &Path, workspace: &str) -> Result<Option<Vec<u8>>, ClientError> {
    if !path.is_file() {
        return Ok(None);
    }
    let db = SqliteWorkspaceStore::open_existing_file(path).await?;
    let record = if db.space_id() == workspace {
        db.storage().get_doc_readonly(workspace).await
    } else {
        Ok(None)
    };
    db.close().await;
    Ok(record?.map(|doc| doc.bin))
}

/// Read the roots named by committed store changes once for all receiving windows.
pub(crate) fn read_committed_local_profile_roots(
    store: &SqliteLocalStore,
    ids: impl IntoIterator<Item = String>,
) -> BTreeMap<String, Vec<u8>> {
    ids.into_iter()
        .filter(|id| allows_local(store, id))
        .filter_map(|id| {
            let root = store.runtime_handle().block_on(async {
                let path = resolve_workspace_db_path(store.data_dir(), "workspace", "local", &id)?;
                read_profile_root(&path, &id).await
            });
            match root {
                Ok(Some(root)) => Some((id, root)),
                Ok(None) => None,
                Err(error) => {
                    eprintln!("AFFiNE could not read workspace root `{id}`: {error:#}");
                    None
                }
            }
        })
        .collect()
}

pub(super) struct NativeProfileStore {
    pub(super) cloud: Rc<CloudShared>,
    pub(super) local: Weak<SqliteLocalStore>,
}

impl NativeProfileStore {
    fn allows_local(&self, workspace: &str) -> bool {
        self.local
            .upgrade()
            .is_some_and(|store| allows_local(&store, workspace))
    }
}

impl WorkspaceProfileStore for NativeProfileStore {
    fn read_root<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
    ) -> SourceFuture<'a, Vec<Vec<u8>>> {
        let path = resolve_workspace_db_path(
            &self.cloud.data_dir,
            "workspace",
            &account_dir(scope),
            workspace,
        );
        let workspace = workspace.to_owned();
        let task = self.cloud.runtime.spawn(async move {
            let root = read_profile_root(&path?, &workspace).await?;
            Ok(root.into_iter().collect())
        });
        Box::pin(async move { task.await.map_err(store_error)? })
    }

    fn read_blob<'a>(
        &'a self,
        scope: Option<&'a AccountScope>,
        workspace: &'a str,
        key: &'a str,
    ) -> SourceFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            if scope.is_none() && !self.allows_local(workspace) {
                return Ok(None);
            }
            let peer = scope.map_or_else(|| "local".to_owned(), account_dir);
            let path =
                resolve_workspace_db_path(&self.cloud.data_dir, "workspace", &peer, workspace)?;
            let (id, key) = (workspace.to_owned(), key.to_owned());
            let result = self
                .cloud
                .runtime
                .spawn(async move {
                    if !path.is_file() {
                        return Ok(None);
                    }
                    let db = SqliteWorkspaceStore::open_existing_file(&path).await?;
                    let blob = if db.space_id() == id {
                        db.get_blob(&key).await
                    } else {
                        Ok(None)
                    };
                    db.close().await;
                    Ok(blob?.map(|blob| blob.data))
                })
                .await
                .map_err(store_error)?;
            if scope.is_none() && !self.allows_local(workspace) {
                return Ok(None);
            }
            result
        })
    }

    fn write_blob<'a>(
        &'a self,
        scope: &'a AccountScope,
        workspace: &'a str,
        key: &'a str,
        mime: &'a str,
        bytes: &'a [u8],
        downloaded: bool,
    ) -> SourceFuture<'a, ()> {
        Box::pin(async move {
            let replica = self
                .cloud
                .replicas
                .borrow()
                .get(&(scope.clone(), workspace.to_owned()))
                .map(|replica| (replica.store(), replica.session.clone()));
            let Some((db, session)) = replica else {
                if downloaded {
                    return Ok(());
                }
                return Err(ClientError::Store("The workspace is closed.".into()));
            };
            let blob = SetBlob {
                key: key.to_owned(),
                mime: mime.to_owned(),
                data: bytes.to_vec(),
            };
            let peer = scoped_peer_key(scope);
            let now = super::unix_ms();
            let uploaded = self
                .cloud
                .runtime
                .spawn(async move {
                    let key = blob.key.clone();
                    if downloaded {
                        db.storage().set_blob(blob).await?;
                        db.mark_blob_uploaded(&peer, &key, now).await?;
                        return Ok::<_, ClientError>(true);
                    }
                    db.storage().set_blob_for_peer(&peer, blob).await?;
                    Ok(db
                        .storage()
                        .get_blob_uploaded_at(&peer, &key)
                        .await?
                        .is_some())
                })
                .await
                .map_err(store_error)??;
            if !uploaded {
                session.lock().map_err(store_error)?.restore_pending_upload(
                    key,
                    mime,
                    bytes.to_vec(),
                    now,
                );
                self.cloud.wake.wake();
            }
            Ok(())
        })
    }
}

fn store_error(error: impl std::fmt::Display) -> ClientError {
    ClientError::Store(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use affine_desktop::{LocalDocStore, cloud::DesktopCloudHost};
    use affine_store::blob::compute_blob_key;
    use futures::executor::block_on;

    use super::*;
    use crate::cloud::{
        host::NativeCloudHost,
        tests::{Server, fresh_dir, resume, runtime, scope, shared},
    };

    #[test]
    fn local_profile_blob_reads_only_workspaces_on_the_live_allowlist() {
        let dir = fresh_dir("local-workspace-profile-blob");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let workspace = "local-portrait";
        let bytes = b"synthetic photo";
        let key = compute_blob_key(bytes);
        let path = resolve_workspace_db_path(&dir, "workspace", "local", workspace).unwrap();
        runtime.block_on(async {
            let db = SqliteWorkspaceStore::open(&dir, "workspace", "local", workspace)
                .await
                .unwrap();
            db.storage()
                .set_blob(SetBlob {
                    key: key.clone(),
                    mime: "image/png".into(),
                    data: bytes.to_vec(),
                })
                .await
                .unwrap();
            db.close().await;
        });
        let local = Rc::new(SqliteLocalStore::open(&dir, Rc::new(|| 10)).unwrap());
        let port = NativeProfileStore {
            cloud: shared(&dir, &runtime, &server),
            local: Rc::downgrade(&local),
        };
        for (allow, expected) in [(false, None), (true, Some(bytes.to_vec())), (false, None)] {
            if allow {
                local
                    .edit_index(|index| index.workspaces.push(workspace.into()))
                    .unwrap();
            } else if local.allows(workspace) {
                local.clear_workspace_blobs(workspace);
                assert!(local.is_deleted(workspace));
            }
            assert!(path.is_file());
            assert_eq!(
                block_on(port.read_blob(None, workspace, &key)).unwrap(),
                expected
            );
        }
        let isolated = "local-isolated";
        local.put_blob(isolated, &key, bytes).unwrap();
        local.quarantine(isolated, &anyhow::anyhow!("test quarantine"));
        assert!(local.allows(isolated));
        assert_eq!(
            block_on(port.read_blob(None, isolated, &key)).unwrap(),
            None
        );
        local.close().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_blob_returns_after_sqlite_stores_bytes_and_pending_upload_in_its_account() {
        let dir = fresh_dir("workspace-profile-blob");
        let runtime = runtime();
        let server = Arc::new(Server::default());
        let account = scope("lin");
        let other = scope("kai");
        let workspace = "ws-1";
        let bytes = b"synthetic photo";
        let key = compute_blob_key(bytes);

        let cloud = shared(&dir, &runtime, &server);
        let mut host = NativeCloudHost::new(cloud.clone());
        resume(&mut host, "lin", "unused-test-token");
        block_on(host.open_workspace(&account, workspace)).unwrap();
        let port = NativeProfileStore {
            cloud: cloud.clone(),
            local: Weak::new(),
        };
        block_on(port.write_blob(&account, workspace, &key, "image/png", bytes, false)).unwrap();
        let local = cloud.replicas.borrow()[&(account.clone(), workspace.into())].store();
        let pending = runtime
            .block_on(local.pending_blob_uploads(&scoped_peer_key(&account)))
            .unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].key, key);
        cloud.close_all().unwrap();
        assert_eq!(
            block_on(port.read_blob(Some(&account), workspace, &key)).unwrap(),
            Some(bytes.to_vec()),
        );
        assert_eq!(
            block_on(port.read_blob(Some(&other), workspace, &key)).unwrap(),
            None,
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
