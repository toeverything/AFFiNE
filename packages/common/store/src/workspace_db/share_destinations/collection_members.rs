//! Incremental edits to a collection's explicit document list.

use y_octo::{Any, DocSession, SessionReadValue, SessionValue, TypeTarget};

use super::{
    COLLECTIONS, WorkspaceRootDoc, array_values, edit_list, find_list, matching_items,
    merge_collection, records::ListEdit, y_error,
};
use crate::error::StoreResult;

impl WorkspaceRootDoc {
    pub(super) fn add_doc_to_collection_allow_list(
        &mut self,
        collection_id: &str,
        doc_id: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        self.ensure_session()?;
        let root = self.root.session()?;
        let Some(list) = find_list(root, "setting", COLLECTIONS) else {
            return Ok(None);
        };
        let Some(items) = array_values(root, list.clone())? else {
            return Ok(None);
        };
        let matches = matching_items(root, &items, collection_id);
        if let [(_, SessionReadValue::Map(id))] = matches.as_slice() {
            return self.append_to_shared_allow_list(TypeTarget::Identity(id.clone()), doc_id);
        }
        let Some(replacement) = collection_with_added_member(root, &matches, doc_id)? else {
            return Ok(None);
        };
        self.with_tx(|root| {
            edit_list(
                root,
                "setting",
                COLLECTIONS,
                Some(list),
                &matches,
                ListEdit::Replace(replacement),
            )
        })
    }

    fn append_to_shared_allow_list(
        &mut self,
        row: TypeTarget,
        doc_id: &str,
    ) -> StoreResult<Option<Vec<u8>>> {
        let member = SessionValue::Any(Any::String(doc_id.to_owned()));
        let root = self.root.session()?;
        let allow_list = root.get_map_value(&row, "allowList").map_err(y_error)?;
        if let Some(SessionReadValue::Array(id)) = allow_list {
            let array = TypeTarget::Identity(id);
            if root.read_array(&array).map_err(y_error)?.iter().any(
                |value| matches!(value, SessionReadValue::Any(Any::String(id)) if id == doc_id),
            ) {
                return Ok(None);
            }
            return self.with_tx(|root| {
                root.array_push(&array, vec![member])
                    .map(drop)
                    .map_err(y_error)
            });
        }

        let mut members = match allow_list {
            Some(SessionReadValue::Any(Any::Array(values))) => {
                if values
                    .iter()
                    .any(|value| matches!(value, Any::String(id) if id == doc_id))
                {
                    return Ok(None);
                }
                values.into_iter().map(SessionValue::Any).collect()
            }
            None => Vec::new(),
            _ => return Err(y_error("invalid collection allowList")),
        };
        members.push(member);
        self.with_tx(|root| {
            root.map_set(&row, "allowList".into(), SessionValue::Array(members))
                .map(drop)
                .map_err(y_error)
        })
    }
}

// The Web client stores ordinary collection objects as atomic values in the array.
pub(super) fn collection_with_added_member(
    root: &DocSession<()>,
    matches: &[(usize, &SessionReadValue)],
    doc_id: &str,
) -> StoreResult<Option<SessionValue>> {
    let Some(mut record) = merge_collection(root, matches.iter().map(|(_, item)| *item)) else {
        return Ok(None);
    };
    let missing_member = !record.allow_list.iter().any(|id| id == doc_id);
    if missing_member {
        record.allow_list.push(doc_id.to_owned());
    }
    if missing_member || matches.len() > 1 {
        return record.into_value(root, None).map(Some);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use y_octo::{TypePath, YTypeKind};

    use super::*;
    use crate::workspace_db::NavigationEdit;

    #[test]
    fn append_collection_member_merges_peer_append_and_name_change() -> StoreResult<()> {
        let mut root = WorkspaceRootDoc::new("workspace", 1);
        let string = |value: &str| SessionValue::Any(Any::String(value.to_owned()));
        let setting = TypeTarget::from(
            root.root
                .session_mut()
                .unwrap()
                .ensure_root("setting", YTypeKind::Map)
                .map_err(y_error)?,
        );
        root.with_tx(|root| {
            root.map_set(
                &setting,
                "collections".into(),
                SessionValue::Array(vec![SessionValue::Map(vec![
                    ("id".into(), string("collection")),
                    ("name".into(), string("Old name")),
                    ("allowList".into(), SessionValue::Array(vec![string("old")])),
                ])]),
            )
            .map(drop)
            .map_err(y_error)
        })?;
        let mut peer = WorkspaceRootDoc::from_update_v1("workspace", 2, &root.encode_update_v1()?)?;
        let edit = |collection: &str, doc: &str| NavigationEdit::AddDocToCollection {
            collection_id: collection.into(),
            doc_id: doc.into(),
        };
        assert!(
            root.edit_workspace_navigation(&edit("missing", "local"), 0)?
                .is_none()
        );
        let local = root
            .edit_workspace_navigation(&edit("collection", "local"), 0)?
            .expect("local update");
        assert!(
            root.edit_workspace_navigation(&edit("collection", "local"), 0)?
                .is_none()
        );
        let remote = peer
            .edit_workspace_navigation(&edit("collection", "peer"), 0)?
            .expect("peer update");
        let row = TypeTarget::Path(TypePath::root("setting").key("collections").index(0));
        let rename = peer
            .with_tx(|root| {
                root.map_set(&row, "name".into(), string("Peer name"))
                    .map(drop)
                    .map_err(y_error)
            })?
            .expect("rename update");
        root.apply_remote_update(&remote)?;
        root.apply_remote_update(&rename)?;
        peer.apply_remote_update(&local)?;
        let collections = root.navigation_collections()?.expect("collections");
        assert_eq!(
            collections,
            peer.navigation_collections()?.expect("peer collections")
        );
        assert_eq!(collections[0].name, "Peer name");
        assert_eq!(collections[0].allow_list[0], "old");
        assert_eq!(collections[0].allow_list.len(), 3);
        assert!(collections[0].allow_list.iter().any(|id| id == "local"));
        assert!(collections[0].allow_list.iter().any(|id| id == "peer"));
        Ok(())
    }
}
