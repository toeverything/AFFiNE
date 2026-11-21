//! Where each document and blob of a local workspace goes in its new cloud workspace.

use std::{future::Future, pin::Pin};

use affine_store::{
    AccountScope, DocAddress, DocRoute, LOCAL_USER_ID, WorkspaceResource, WorkspaceTableKind,
    workspace_db::{TableDocId, UserdataTableName},
};

use crate::ClientResult;

pub type SourceFuture<'a, T> = Pin<Box<dyn Future<Output = ClientResult<T>> + 'a>>;

/// The complete state of one local document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceDoc {
    pub update_v1: Vec<u8>,
    /// Grows with every local write to this document.
    pub version: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceBlob {
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Read access to the local workspace that moves to the cloud. The migration never writes to
/// it, so a failure or a cancel at any time before the switch leaves it as it was.
pub trait CloudCopySource {
    fn local_workspace_id(&self) -> &str;

    /// Every document key with its current version: the root, the pages, the `db$` tables, and
    /// the `userdata$__local__$*` tables.
    fn doc_versions<'a>(&'a mut self) -> SourceFuture<'a, Vec<(String, u64)>>;

    fn read_doc<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceDoc>>;

    fn blob_keys<'a>(&'a mut self) -> SourceFuture<'a, Vec<String>>;

    fn read_blob<'a>(&'a mut self, key: &'a str) -> SourceFuture<'a, Option<SourceBlob>>;

    /// Hold or release local writes from every editor, tab, and share inbox of the workspace.
    fn set_write_fence<'a>(&'a mut self, fenced: bool) -> SourceFuture<'a, ()>;
}

/// Rewrites references to the local workspace ID inside a copied document. It returns an
/// additional CRDT update on top of the copied state, or `None` when nothing refers to it.
pub trait ReferenceRewriter {
    fn rewrite(
        &mut self,
        key: &str,
        update_v1: &[u8],
        local_workspace_id: &str,
        remote_workspace_id: &str,
    ) -> ClientResult<Option<Vec<u8>>>;
}

/// A rewriter for workspaces that hold no workspace-level references.
pub struct NoReferences;

impl ReferenceRewriter for NoReferences {
    fn rewrite(&mut self, _: &str, _: &[u8], _: &str, _: &str) -> ClientResult<Option<Vec<u8>>> {
        Ok(None)
    }
}

/// The cloud address of a local document key. The root takes the remote workspace ID, pages and
/// `db$` tables keep their IDs, and the `userdata$__local__$*` tables become the tables of the
/// signed-in user. Returns `None` for a key that belongs to no migrated resource, such as the
/// user tables of another account.
pub fn target_address(
    key: &str,
    local_workspace_id: &str,
    scope: &AccountScope,
    remote_workspace_id: &str,
) -> Option<DocAddress> {
    let resource = if key == local_workspace_id {
        WorkspaceResource::Root
    } else {
        match TableDocId::parse(key, LOCAL_USER_ID) {
            Some(TableDocId::Db(table)) => {
                WorkspaceResource::Table(WorkspaceTableKind::Database(table))
            }
            Some(TableDocId::Userdata(UserdataTableName::Favorite)) => {
                WorkspaceResource::UserFavorite
            }
            Some(TableDocId::Userdata(UserdataTableName::Settings)) => {
                WorkspaceResource::Table(WorkspaceTableKind::UserSettings)
            }
            Some(TableDocId::Userdata(UserdataTableName::DocIntegrationRef)) => {
                WorkspaceResource::Table(WorkspaceTableKind::DocIntegrationRef)
            }
            None if key.is_empty()
                || key == remote_workspace_id
                || key.starts_with("db$")
                || key.starts_with("userdata$") =>
            {
                return None;
            }
            None => WorkspaceResource::Page(key.to_string()),
        }
    };
    Some(DocAddress {
        scope: scope.clone(),
        route: DocRoute::Workspace {
            id: remote_workspace_id.to_string(),
            resource,
        },
    })
}

#[cfg(test)]
mod tests {
    use affine_store::CanonicalOrigin;

    use super::*;

    #[test]
    fn local_keys_map_to_cloud_resources_of_the_signed_in_user() {
        let scope = AccountScope {
            origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
            user_id: "alice".into(),
        };
        let table = |kind| Some(WorkspaceResource::Table(kind));
        for (key, expected) in [
            ("local-ws", Some(WorkspaceResource::Root)),
            ("page-1", Some(WorkspaceResource::Page("page-1".into()))),
            (
                "db$folders",
                table(WorkspaceTableKind::Database(
                    affine_store::workspace_db::WorkspaceDbTableName::Folders,
                )),
            ),
            (
                "userdata$__local__$favorite",
                Some(WorkspaceResource::UserFavorite),
            ),
            (
                "userdata$__local__$settings",
                table(WorkspaceTableKind::UserSettings),
            ),
            (
                "userdata$__local__$docIntegrationRef",
                table(WorkspaceTableKind::DocIntegrationRef),
            ),
            ("userdata$bob$favorite", None),
            ("db$unknown", None),
            ("remote-ws", None),
            ("", None),
        ] {
            let actual = target_address(key, "local-ws", &scope, "remote-ws");
            let expected = expected.map(|resource| DocAddress {
                scope: scope.clone(),
                route: DocRoute::Workspace {
                    id: "remote-ws".into(),
                    resource,
                },
            });
            assert_eq!(actual, expected, "{key}");
        }
    }
}
