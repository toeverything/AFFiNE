//! Workspace loading from stored CRDT state for [`DesktopDocStore`].

use std::collections::{BTreeMap, HashSet};

use affine_store::{
    directory::{DocMode, WorkspaceDirectory},
    workspace_db::{
        DocPropertiesRow, FavoriteKind, FavoriteRef, FolderRow, WorkspaceDb, WorkspaceDbTableName,
    },
};
use anyhow::{Context as _, Result};
use blocksuite_playground_doc::session::PageDocSession;

use super::{DesktopDocMeta, DocHydrationState, LiveDocEntry, PageWidth};

/// Directory, document entries, and folder rows of a stored workspace.
pub(crate) struct LoadedWorkspace {
    pub directory: WorkspaceDirectory,
    pub docs: BTreeMap<String, LiveDocEntry>,
    pub folder_rows: Vec<FolderRow>,
}

fn table_rows<T: serde::de::DeserializeOwned>(
    db: &WorkspaceDb,
    table: WorkspaceDbTableName,
) -> Result<Vec<T>> {
    match db.db_table(table) {
        Some(rows) => rows.list_rows::<T>().with_context(|| {
            format!(
                "failed to read rows from workspace table `{}`",
                table.local_doc_id()
            )
        }),
        None => Ok(Vec::new()),
    }
}

/// List the pages of `db` as unhydrated entries with the folder rows and document properties
/// that `db` stores. Each page gets an empty replica under `client_id`.
pub(crate) fn load_workspace(db: WorkspaceDb, client_id: u64) -> Result<LoadedWorkspace> {
    let folder_rows = table_rows::<FolderRow>(&db, WorkspaceDbTableName::Folders)?;
    let props_by_id: BTreeMap<String, DocPropertiesRow> =
        table_rows::<DocPropertiesRow>(&db, WorkspaceDbTableName::DocProperties)?
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
    let favorites: HashSet<FavoriteRef> = db.favorites().into_iter().map(|r| r.target).collect();
    let root_pages = db.root().list_pages().with_context(|| {
        format!(
            "failed to list pages from workspace root `{}`",
            db.space_id()
        )
    })?;

    let mut docs = BTreeMap::new();
    for page in root_pages {
        let props = props_by_id.get(&page.id);
        let meta = DesktopDocMeta {
            id: page.id.clone(),
            title: if page.title.trim().is_empty() {
                "Untitled".to_string()
            } else {
                page.title.clone()
            },
            summary: String::new(),
            default_mode: DocMode::from_wire(props.and_then(|p| p.primary_mode.as_deref())),
            page_width: PageWidth::from_wire(props.and_then(|p| p.page_width.as_deref())),
            tags: page.tags.clone(),
            is_favorite: favorites.contains(&FavoriteRef::new(FavoriteKind::Doc, &page.id)),
            trashed: page.trashed,
            journal_date: props
                .and_then(|p| p.journal.clone())
                .filter(|s| !s.is_empty()),
            updated_at_ms: page.updated_date_ms.unwrap_or(page.create_date_ms),
            outgoing_refs: Vec::new(),
        };
        let session = PageDocSession::new(&page.id, client_id)?;
        let snapshot = session.read_page_snapshot()?;
        docs.insert(
            page.id,
            LiveDocEntry {
                meta,
                session,
                note_id: String::new(),
                surface_id: String::new(),
                snapshot,
                revision: 0,
                hydration: DocHydrationState::Unchecked,
            },
        );
    }
    Ok(LoadedWorkspace {
        directory: WorkspaceDirectory::new(db),
        docs,
        folder_rows,
    })
}
