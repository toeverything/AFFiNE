//! Document template creation, application, and workspace root profile helpers for
//! [`DesktopDocStore`].

mod clone;
#[cfg(test)]
mod connected_tests;
mod properties;
mod root_profile;
#[cfg(test)]
mod tests;

use affine_store::directory::{CreateDocId, CreateDocRequest, DocId};
#[cfg(test)]
use affine_store::workspace_db::WorkspaceRootDoc;
use blocksuite_playground_doc::{
    read::PageSnapshot, session::PageDocSession, try_random_client_id,
};
use serde_json::Value as JsonValue;

pub(super) use clone::{clone_template_body, clone_template_body_checked};
use properties::{DOC_PROPERTIES, copied_template_properties};
pub(super) use root_profile::write_root_workspace_field;
pub(crate) use root_profile::{
    read_root_workspace_name, read_root_workspace_profile, write_root_workspace_name,
};

use root_profile::write_root_page_updated_date;

use super::{
    DesktopDocMeta, DesktopDocStore, DocHydrationState, DocMode, LiveDocEntry, PageWidth,
    build_basic_doc_session,
    mutations::{encode_directory_mirrors, local_directory_state_vectors},
    populate_note_and_surface_ids,
    properties::encode_property_mirror_update,
};
#[cfg(test)]
use super::{PendingUpdates, SessionWriter, TemplateDocSettings, mutations::sync_entry_links};

const TEMPLATE_FALLBACK_SUMMARY: &str = "Document created from template.";

impl DesktopDocStore {
    /// Resolve the default template ID for a new document or journal, aligning with `0.27.5`
    /// `journal.ts:62` (dedicated `journalTemplateId`, falling back to `pageTemplateId` when
    /// `enablePageTemplate` is enabled).
    pub(super) fn resolve_default_template_id(&self, is_journal: bool) -> Option<String> {
        let tpl_settings = self.template_settings();
        let is_live = |tpl_id: &String| self.docs.get(tpl_id).is_some_and(|e| !e.meta.trashed);
        if is_journal {
            match tpl_settings.journal_template_id.filter(|id| !id.is_empty()) {
                Some(journal_id) => Some(journal_id).filter(is_live),
                None if tpl_settings.enable_page_template => tpl_settings
                    .page_template_id
                    .filter(|id| !id.is_empty())
                    .filter(is_live),
                None => None,
            }
        } else if tpl_settings.enable_page_template {
            tpl_settings
                .page_template_id
                .filter(|id| !id.is_empty())
                .filter(is_live)
        } else {
            None
        }
    }

    /// Create a fresh ordinary document by deep-cloning the body blocks and transferable
    /// `db$docProperties` of `template_id`.
    ///
    /// Performs body cloning and snapshot encoding in a single in-memory pass BEFORE mutating
    /// `WorkspaceSession` / `WorkspaceDirectory`, so a clone failure never leaves a half-baked
    /// document behind and a successful clone never duplicates work. The new document gets a fresh
    /// document ID and fresh block IDs, and never inherits `isTemplate` or `journal`.
    pub fn create_doc_from_template(&mut self, template_id: &str, now_ms: i64) -> Option<String> {
        let now_ms = self.doc_time_ms(now_ms);
        if self.is_readonly_sqlite()
            || !self
                .get_doc(template_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self.ensure_doc_hydrated(template_id).ok()?
        {
            return None;
        }
        let (title, mode) = {
            let source = self.get_doc(template_id)?;
            let title = if source.meta.title.trim().is_empty() {
                "Untitled".to_owned()
            } else {
                source.meta.title.clone()
            };
            (title, source.meta.default_mode)
        };
        let client_id = try_random_client_id().ok()?;
        let id = loop {
            self.next_seq += 1;
            let candidate = format!("doc-tpl-{:x}-{}", client_id & 0xffff_ffff, self.next_seq);
            if candidate != template_id && !self.docs.contains_key(&candidate) {
                break candidate;
            }
        };
        let typed_id = DocId::new(id.clone()).ok()?;

        // Single-pass in-memory preparation: build the new page session, clone template body
        // blocks once, and encode the full CRDT update before touching WorkspaceSession/Directory.
        let (mut session, note_id, surface_id) =
            build_basic_doc_session(&id, &title, now_ms.max(0) as u64, client_id)?;
        let cloned_summary = {
            let tpl_entry = self.docs.get(template_id)?;
            match clone_template_body_checked(
                tpl_entry,
                &mut session,
                &mut self.next_seq,
                now_ms.max(0) as u64,
            ) {
                Ok(Some((_, summary))) => summary,
                Ok(None) => None,
                Err(_) => return None,
            }
        };
        let full_update = session.encode_update_v1().ok()?;
        let snapshot = session.read_page_snapshot_arc().ok()?;

        let (local_root_sv, local_props_sv) = local_directory_state_vectors(self.directory.db());
        let connected = match self.with_session(now_ms, |ws_session| {
            let store_err =
                |err: &dyn std::fmt::Display| affine_client::ClientError::Store(err.to_string());
            let empty = PageDocSession::new(&id, client_id).map_err(|e| store_err(&e))?;
            ws_session.register_shell_page(typed_id.clone(), &title, mode, now_ms)?;
            ws_session.register_loaded_doc(id.clone(), empty);
            if !ws_session.merge_local_doc_update(&id, &full_update, now_ms)? {
                return Err(affine_client::ClientError::Store(
                    "failed to persist cloned template document".into(),
                ));
            }
            let (copied_page_width, diff, pending, mirrors) = {
                let mut dir = ws_session.directory().lock_directory();
                let (mut copied_props, copied_page_width, _) =
                    copied_template_properties(dir.db(), template_id);
                let (diff, pending) = if copied_props.is_empty() {
                    (Vec::new(), Vec::new())
                } else {
                    copied_props.insert("id".to_owned(), JsonValue::String(id.clone()));
                    let row_val = JsonValue::Object(copied_props);
                    let diff = dir.db_mut().upsert_db_row(DOC_PROPERTIES, &row_val)?;
                    let pending = dir.db_mut().drain_pending_updates();
                    (diff, pending)
                };
                let mirrors = encode_directory_mirrors(
                    dir.db(),
                    local_root_sv.as_deref(),
                    local_props_sv.as_deref(),
                );
                (copied_page_width, diff, pending, mirrors)
            };
            if !diff.is_empty() && diff != [0, 0] {
                let table_doc_id = DOC_PROPERTIES.local_doc_id();
                let _ = ws_session.queue_doc_update(&table_doc_id, diff, now_ms);
            }
            if !pending.is_empty() {
                ws_session.enqueue_pending_persist_updates(pending);
            }
            Ok((copied_page_width, mirrors))
        }) {
            Some(Ok(result)) => {
                self.mark_writer_started(&id);
                Some(result)
            }
            Some(Err(_)) => return None,
            None => None,
        };
        let copied_page_width = match connected {
            Some((page_width, mirrors)) => {
                if !self.apply_directory_mirrors_for_created_page(&id, mirrors, now_ms)
                    && self
                        .directory
                        .create_live_doc(CreateDocRequest {
                            id: CreateDocId::explicit(typed_id),
                            title: title.clone(),
                            mode,
                            now_ms,
                        })
                        .is_err()
                {
                    return None;
                }
                page_width
            }
            None => {
                if self
                    .directory
                    .create_live_doc(CreateDocRequest {
                        id: CreateDocId::explicit(typed_id),
                        title: title.clone(),
                        mode,
                        now_ms,
                    })
                    .is_err()
                {
                    return None;
                }
                let (mut copied_props, page_width, _) =
                    copied_template_properties(self.directory.db(), template_id);
                if !copied_props.is_empty() {
                    copied_props.insert("id".to_owned(), JsonValue::String(id.clone()));
                    let _ = self
                        .directory
                        .db_mut()
                        .upsert_db_row(DOC_PROPERTIES, &JsonValue::Object(copied_props));
                }
                page_width
            }
        };
        let revision = session.revision();
        let updated_date_ms = self
            .directory
            .db()
            .root()
            .get_page(&id)
            .ok()
            .flatten()
            .and_then(|page| page.updated_date_ms);
        let mut entry = LiveDocEntry::loaded(
            DesktopDocMeta {
                id: id.clone(),
                title,
                summary: cloned_summary.unwrap_or_else(|| TEMPLATE_FALLBACK_SUMMARY.into()),
                default_mode: mode,
                page_width: copied_page_width,
                tags: Vec::new(),
                is_favorite: false,
                trashed: false,
                journal_date: None,
                updated_date_ms,
                updated_at_ms: now_ms,
                outgoing_refs: Vec::new(),
            },
            session,
            snapshot,
            DocHydrationState::Hydrated,
        );
        entry.note_id = note_id;
        entry.surface_id = surface_id;
        entry.revision = revision;
        let snap = entry.snapshot().clone();
        populate_note_and_surface_ids(&mut entry, &snap);
        let _ = super::mutations::sync_entry_links(&mut entry);
        self.docs.insert(id.clone(), entry);
        self.index_doc_links(&id);
        self.touch_meta();
        Some(id)
    }

    /// Returns `true` when `snapshot` has no authored body content (matching BlockSuite `doc.isEmpty`).
    pub fn is_snapshot_empty(snapshot: &PageSnapshot) -> bool {
        clone::is_snapshot_empty(snapshot)
    }

    /// Returns `true` when `doc_id` exists and its authoritative snapshot has no authored content.
    pub fn is_doc_empty(&self, doc_id: &str) -> bool {
        let Some(entry) = self.get_doc(doc_id) else {
            return false;
        };
        let snapshot = entry
            .try_session()
            .and_then(|session| session.read_page_snapshot_arc().ok())
            .unwrap_or_else(|| entry.snapshot().clone());
        Self::is_snapshot_empty(&snapshot)
    }

    /// Apply `template_id` in place onto an existing empty document `target_id` without creating
    /// a new document ID (matching `0.27.5` `duplicateFromTemplate(templateId, doc.id)`).
    pub fn apply_template_to_empty_doc(
        &mut self,
        template_id: &str,
        target_id: &str,
        now_ms: i64,
    ) -> bool {
        let now_ms = self.doc_time_ms(now_ms);
        if self.is_readonly_sqlite()
            || template_id == target_id
            || !self
                .get_doc(template_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self
                .get_doc(target_id)
                .is_some_and(|entry| !entry.meta.trashed)
            || !self.ensure_doc_hydrated(template_id).unwrap_or(false)
            || !self.ensure_doc_hydrated(target_id).unwrap_or(false)
        {
            return false;
        }
        let Some(snapshot) = self
            .get_doc(target_id)
            .and_then(|entry| entry.try_session())
            .and_then(|session| session.read_page_snapshot().ok())
        else {
            return false;
        };
        if !Self::is_snapshot_empty(&snapshot) {
            return false;
        }
        let tpl_title = self
            .get_doc(template_id)
            .map(|e| e.meta.title.clone())
            .unwrap_or_default();
        let mut target_entry = match self.docs.remove(target_id) {
            Some(entry) => entry,
            None => return false,
        };
        let cloned = {
            let Some(tpl_entry) = self.docs.get(template_id) else {
                self.docs.insert(target_id.to_owned(), target_entry);
                return false;
            };
            let Ok(target_session) = target_entry.ensure_session() else {
                self.docs.insert(target_id.to_owned(), target_entry);
                return false;
            };
            clone_template_body_checked(
                tpl_entry,
                target_session,
                &mut self.next_seq,
                now_ms.max(0) as u64,
            )
        };
        let Ok(cloned_opt) = cloned else {
            self.docs.insert(target_id.to_owned(), target_entry);
            return false;
        };
        let mut diff_bytes = Vec::new();
        if let Some((diff, summary)) = cloned_opt {
            diff_bytes = diff;
            if let Some(summary) = summary {
                target_entry.meta.summary = summary;
            }
        }
        let body_changed = !diff_bytes.is_empty();
        if let Some(session) = target_entry.try_session()
            && let Ok(snapshot) = session.read_page_snapshot_arc()
        {
            target_entry.set_snapshot(snapshot);
        }
        let _ = super::mutations::sync_entry_links(&mut target_entry);
        let current_title_empty = target_entry.meta.title.trim().is_empty()
            || target_entry
                .meta
                .title
                .trim()
                .eq_ignore_ascii_case("Untitled");
        let will_rename = current_title_empty
            && !tpl_title.trim().is_empty()
            && target_entry.meta.title.trim() != tpl_title.trim();
        target_entry.revision += 1;
        self.docs.insert(target_id.to_owned(), target_entry);
        self.index_doc_links(target_id);

        let local_root_sv = self.directory.db().root().encode_state_vector_v1().ok();
        let body_root_result = if body_changed {
            self.with_session(now_ms, |ws_session| {
                let _ = ws_session.merge_local_doc_update(target_id, &diff_bytes, now_ms)?;
                let dir = ws_session.directory().lock_directory();
                let root = dir.db().root();
                let page_dates = root
                    .get_page(target_id)
                    .ok()
                    .flatten()
                    .map(|p| (p.updated_date_ms, p.create_date_ms));
                let mirror = local_root_sv
                    .as_deref()
                    .and_then(|sv| root.encode_diff_v1(sv).ok())
                    .or_else(|| root.encode_update_v1().ok())
                    .filter(|bytes| !bytes.is_empty() && bytes != &[0, 0]);
                Ok((mirror, page_dates))
            })
        } else {
            None
        };
        let props_changed = self.apply_copied_template_properties(template_id, target_id, now_ms);
        let renamed = will_rename && self.rename_doc(target_id, &tpl_title, now_ms);
        if (body_changed || props_changed) && !renamed {
            let root_result = if !body_changed {
                self.with_session(now_ms, |ws_session| {
                    let mirror = ws_session.edit_workspace_root(now_ms, |root| {
                        write_root_page_updated_date(root, target_id, now_ms)
                    })?;
                    let dir = ws_session.directory().lock_directory();
                    let page_dates = dir
                        .db()
                        .root()
                        .get_page(target_id)
                        .ok()
                        .flatten()
                        .map(|p| (p.updated_date_ms, p.create_date_ms));
                    Ok((mirror, page_dates))
                })
            } else {
                body_root_result
            };
            match root_result {
                Some(Ok((mirror, page_dates))) => {
                    if let Some(bytes) = mirror {
                        let _ = self.directory.db_mut().apply_remote_root_update(&bytes);
                    }
                    if let Some((updated_date_ms, create_date_ms)) = page_dates
                        && let Some(entry) = self.docs.get_mut(target_id)
                    {
                        entry.meta.updated_date_ms = updated_date_ms;
                        entry.meta.updated_at_ms = updated_date_ms.unwrap_or(create_date_ms);
                    }
                }
                Some(Err(_)) => {}
                None => {
                    if let Some(entry) = self.docs.get_mut(target_id) {
                        entry.meta.updated_date_ms = Some(now_ms);
                        entry.meta.updated_at_ms = now_ms;
                    }
                    if self.directory.db().root().is_meta_initialized() {
                        let _ =
                            self.directory
                                .db_mut()
                                .edit_page_meta(target_id, None, Some(now_ms));
                    }
                }
            }
        }
        self.touch_meta();
        true
    }
}
