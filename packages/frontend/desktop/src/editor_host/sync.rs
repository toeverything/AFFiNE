use std::collections::HashMap;

use playground::PlaygroundView;
use ui::Context;

use super::{DesktopEditorHost, DocumentSync, MountedEditor, directory};
use crate::{
    doc_store::{DesktopDocStore, DocEditImpact},
    split_view::PaneId,
    workbench::DesktopShellView,
};

fn playground_page_title_differs(view: &PlaygroundView, doc_id: &str, title: &str) -> bool {
    view.document()
        .workspace
        .list_pages_shared()
        .ok()
        .is_some_and(|pages| {
            pages
                .iter()
                .find(|p| p.id == doc_id)
                .is_some_and(|p| p.title != title)
        })
}

pub(super) fn apply_update_to_playground(
    view: &mut PlaygroundView,
    doc_id: &str,
    title: &str,
    update: &[u8],
    cx: &mut Context<PlaygroundView>,
) -> (u64, Vec<u8>) {
    let has_update = !update.is_empty() && update != [0, 0];
    let title_changed = playground_page_title_differs(view, doc_id, title);
    if !has_update && !title_changed {
        return view
            .document()
            .workspace
            .page(doc_id)
            .map_or((0, Vec::new()), |page| {
                (
                    page.revision(),
                    page.encode_state_vector_v1().unwrap_or_default(),
                )
            });
    }
    view.edit_document(cx, |doc_state| {
        if has_update && let Ok(page) = doc_state.workspace.ensure_page(doc_id) {
            let _ = page.apply_remote_update_v1(update);
            let _ = page.rotate_client_id_if_required();
        }
        if title_changed {
            let _ = doc_state.workspace.set_page_title(doc_id, title);
        }
    });
    view.document()
        .workspace
        .page(doc_id)
        .map_or((0, Vec::new()), |page| {
            (
                page.revision(),
                page.encode_state_vector_v1().unwrap_or_default(),
            )
        })
}

impl DesktopEditorHost {
    /// Synchronize any local edits made in any mounted `Entity<PlaygroundView>` back into
    /// `DesktopDocStore` and broadcast incremental diffs (`encode_diff_v1`) to all other mounted
    /// views sharing the same `doc_id`.
    ///
    /// Returns `true` if any document update was applied or fanned out. Guarded against
    /// re-entrant observer notifications.
    pub fn sync_all(
        &mut self,
        store: &mut DesktopDocStore,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        let media_changed = self.sync_blobs(store, true, cx);
        self.sync_documents(store, true, cx).changed | media_changed
    }

    pub(crate) fn sync_documents(
        &mut self,
        store: &mut DesktopDocStore,
        collect_editor_changes: bool,
        cx: &mut Context<DesktopShellView>,
    ) -> DocumentSync {
        if self.syncing {
            return DocumentSync::default();
        }
        self.syncing = true;

        let directory = directory::resolve_workspace_directory(
            &mut self.directories,
            &self.readonly_workspaces,
            &mut self.today,
            &mut self.last_store_today,
            store,
        );
        let created = directory.commit_creates(store);
        let mut result = DocumentSync {
            changed: created,
            shell_changed: created,
            excerpt_changed: false,
        };
        if directory.has_pending_creates() {
            self.syncing = false;
            return result;
        }
        let workspace_id = &store.active_workspace().id;

        // 1. Collect incremental view-originated edits (`O(delta)` via `encode_diff_v1`).
        // Track the originating slot (`Some(pane_id)` for panes, `None` for peek) so step 3
        // can skip echoing a sole writer's own edit (including DeleteSets that `encode_diff_v1`
        // re-emits) back into itself.
        let mut dirty_updates: Vec<(Option<PaneId>, String, Vec<u8>, u64)> = Vec::new();
        for (slot, mounted) in self
            .pane_editors
            .iter_mut()
            .map(|(&pane_id, mounted)| (Some(pane_id), mounted))
            .chain(self.peek_editor.iter_mut().map(|mounted| (None, mounted)))
        {
            if !(collect_editor_changes || created) || &mounted.workspace_id != workspace_id {
                continue;
            }
            let doc = mounted.entity.read(cx).document();
            let prev_sv = &mounted.last_seen_view_sv;
            let (view_rev, next_sv, maybe_update) = doc.workspace.page(&mounted.doc_id).map_or(
                (mounted.last_seen_view_rev, None, None),
                |page| {
                    let rev = page.revision();
                    if rev > mounted.last_seen_view_rev {
                        let diff = if prev_sv.is_empty() {
                            page.encode_update_v1().ok()
                        } else {
                            page.encode_diff_v1(prev_sv).ok()
                        };
                        let sv = page.encode_state_vector_v1().ok();
                        (rev, sv, diff)
                    } else {
                        (rev, None, None)
                    }
                },
            );
            if let Some(bytes) = maybe_update {
                mounted.last_seen_view_rev = view_rev;
                if let Some(sv) = next_sv {
                    mounted.last_seen_view_sv = sv;
                }
                if !bytes.is_empty() && bytes.as_slice() != [0, 0] {
                    dirty_updates.push((
                        slot,
                        mounted.doc_id.clone(),
                        bytes,
                        mounted.last_synced_store_rev,
                    ));
                }
            }
        }

        // 2. Apply view-originated incremental edits into `DesktopDocStore`.
        // Keep each touched doc's pre-apply revision, post-apply revision, and sole writer
        // (`None` once more than one mounted editor writes to the same doc).
        let mut applied_sources: HashMap<String, (u64, u64, Option<Option<PaneId>>)> =
            HashMap::new();
        let single_writer = dirty_updates.len() == 1;
        let meta_revision = store.derived.meta_rev;
        for (slot, doc_id, bytes, synced_rev) in dirty_updates {
            let pre_rev = store.get_doc(&doc_id).map_or(0, |entry| entry.revision);
            let impact = if single_writer && synced_rev == pre_rev {
                store.apply_mounted_doc_update(&doc_id, &bytes, &|instance, revision| {
                    directory.release_text_snapshot(&doc_id, instance, revision);
                })
            } else {
                store
                    .apply_remote_doc_update(&doc_id, &bytes)
                    .then_some(DocEditImpact::Shell)
            };
            if let Some(impact) = impact {
                result.changed = true;
                result.shell_changed |= impact == DocEditImpact::Shell;
                result.excerpt_changed |= impact == DocEditImpact::Excerpt;
                let post_rev = store.get_doc(&doc_id).map_or(0, |entry| entry.revision);
                applied_sources
                    .entry(doc_id)
                    .and_modify(|(_, recorded_post, sole)| {
                        *recorded_post = post_rev;
                        if *sole != Some(slot) {
                            *sole = None;
                        }
                    })
                    .or_insert((pre_rev, post_rev, Some(slot)));
            }
        }

        let active = directory.workspace_id.as_str();
        let shown = self
            .pane_editors
            .values()
            .chain(self.peek_editor.iter())
            .filter(|mounted| mounted.workspace_id == active)
            .map(MountedEditor::projection_root);
        let loaded = directory.load_shown_docs(store, shown, cx);
        result.changed |= loaded;
        result.shell_changed |= loaded || store.derived.meta_rev != meta_revision;
        let (content_changed, display_changed) = directory.refresh_changes(store);

        // 3. Fan out the store changes to the mounted editors.
        let workspace_id = &store.active_workspace().id;
        for (slot, mounted) in self
            .pane_editors
            .iter_mut()
            .map(|(&pane_id, mounted)| (Some(pane_id), mounted))
            .chain(self.peek_editor.iter_mut().map(|mounted| (None, mounted)))
            .filter(|(_, mounted)| &mounted.workspace_id == workspace_id)
        {
            let preview_changed = directory.shows_any_with_display(
                store,
                &mounted.doc_id,
                &content_changed,
                &display_changed,
            );
            if preview_changed {
                // A card or link of this document shows content or metadata that changed in another document.
                mounted.entity.update(cx, |view, cx| {
                    view.edit_document(cx, |_| ());
                    #[cfg(not(target_family = "wasm"))]
                    mounted
                        .sqlite_media
                        .load(view, store.sqlite_backing.as_ref(), cx);
                });
            }
            #[cfg(not(target_family = "wasm"))]
            if !preview_changed {
                mounted.sqlite_media.sync(
                    &mounted.entity,
                    store.sqlite_backing.as_ref(),
                    collect_editor_changes,
                    cx,
                );
            }
            let Some(entry) = store
                .get_doc(&mounted.doc_id)
                .filter(|entry| entry.revision > mounted.last_synced_store_rev)
            else {
                continue;
            };
            // Skip echoing a sole writer's own edit back into itself so incremental text edits
            // keep `dirty_text` and run `relayout_in_place`.
            let sole_self_edit =
                applied_sources
                    .get(&mounted.doc_id)
                    .is_some_and(|&(pre_rev, post_rev, sole)| {
                        sole == Some(slot)
                            && pre_rev <= mounted.last_synced_store_rev
                            && entry.revision == post_rev
                    });
            let Some(entry_session) = entry.try_session() else {
                continue;
            };
            if sole_self_edit {
                mounted.last_synced_store_rev = entry.revision;
                mounted.last_synced_store_sv =
                    entry_session.encode_state_vector_v1().unwrap_or_default();
                if let Some(blobs) = self.workspace_blobs.get(workspace_id)
                    && !blobs.failed.is_empty()
                {
                    mounted.entity.update(cx, |view, cx| {
                        view.reconcile_host_failed_image_blobs(&blobs.failed, cx);
                    });
                }
                continue;
            }
            let base_sv = if !mounted.last_seen_view_sv.is_empty() {
                &mounted.last_seen_view_sv
            } else {
                &mounted.last_synced_store_sv
            };
            let update = if base_sv.is_empty() {
                entry_session.encode_update_v1().ok()
            } else {
                entry_session.encode_diff_v1(base_sv).ok()
            };
            if let Some(update) = update {
                let has_update = !update.is_empty() && update.as_slice() != [0, 0];
                let title_changed = playground_page_title_differs(
                    mounted.entity.read(cx),
                    &mounted.doc_id,
                    &entry.meta.title,
                );
                if has_update || title_changed {
                    let failed = self.workspace_blobs.get(workspace_id).map(|b| &b.failed);
                    let (new_view_rev, new_view_sv) = mounted.entity.update(cx, |view, cx| {
                        let res = apply_update_to_playground(
                            view,
                            &mounted.doc_id,
                            &entry.meta.title,
                            &update,
                            cx,
                        );
                        if let Some(failed) = failed {
                            view.reconcile_host_failed_image_blobs(failed, cx);
                        }
                        res
                    });
                    // Loading linked documents can bring in an update after collection.
                    // Keep the last collected version until the observer reads the merged view.
                    if collect_editor_changes || created {
                        mounted.last_seen_view_rev = new_view_rev;
                        mounted.last_seen_view_sv = new_view_sv;
                    }
                    result.changed = true;
                    result.shell_changed |= !applied_sources.contains_key(&mounted.doc_id);
                }
                mounted.last_synced_store_rev = entry.revision;
                mounted.last_synced_store_sv =
                    entry_session.encode_state_vector_v1().unwrap_or_default();
            }
        }

        self.syncing = false;
        result
    }
}
