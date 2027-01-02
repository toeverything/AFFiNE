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
        // re-emits) back into itself. Defer advancing `last_seen_view_rev`/`last_seen_view_sv`
        // for non-empty updates until step 2 confirms the store accepted the update.
        let mut dirty_updates: Vec<(Option<PaneId>, String, Vec<u8>, u64, u64, Option<Vec<u8>>)> =
            Vec::new();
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
                if bytes.is_empty() || bytes.as_slice() == [0, 0] {
                    mounted.last_seen_view_rev = view_rev;
                    if let Some(sv) = next_sv {
                        mounted.last_seen_view_sv = sv;
                    }
                    mounted.has_unapplied_local_edits = false;
                } else {
                    dirty_updates.push((
                        slot,
                        mounted.doc_id.clone(),
                        bytes,
                        mounted.last_synced_store_rev,
                        view_rev,
                        next_sv,
                    ));
                }
            } else if view_rev > mounted.last_seen_view_rev {
                mounted.has_unapplied_local_edits = true;
            }
        }

        // 2. Apply view-originated incremental edits into `DesktopDocStore`, starting with any
        // deferred local edits stashed before a failed slot switched documents or closed.
        if !self.deferred_local_updates.is_empty() {
            let ws_readonly = store.is_readonly_sqlite()
                || self
                    .readonly_workspaces
                    .contains(directory.workspace_id.as_str());
            let mut remaining_deferred = Vec::new();
            for (ws_id, doc_id, bytes) in std::mem::take(&mut self.deferred_local_updates) {
                if ws_id != directory.workspace_id || ws_readonly {
                    remaining_deferred.push((ws_id, doc_id, bytes));
                } else if store.apply_remote_doc_update(&doc_id, &bytes) {
                    result.changed = true;
                    result.shell_changed = true;
                } else {
                    remaining_deferred.push((ws_id, doc_id, bytes));
                }
            }
            self.deferred_local_updates = remaining_deferred;
        }
        // Keep each touched doc's pre-apply revision, post-apply revision, and sole writer
        // (`None` once more than one mounted editor writes to the same doc).
        let mut applied_sources: HashMap<String, (u64, u64, Option<Option<PaneId>>)> =
            HashMap::new();
        let single_writer = dirty_updates.len() == 1;
        let meta_revision = store.derived.meta_rev;
        for (slot, doc_id, bytes, synced_rev, view_rev, next_sv) in dirty_updates {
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
            let mounted = match slot {
                Some(pane_id) => self.pane_editors.get_mut(&pane_id),
                None => self.peek_editor.as_mut(),
            };
            if let Some(impact) = impact {
                if let Some(mounted) = mounted
                    && mounted.workspace_id == directory.workspace_id
                    && mounted.doc_id == doc_id
                {
                    mounted.last_seen_view_rev = view_rev;
                    if let Some(sv) = next_sv {
                        mounted.last_seen_view_sv = sv;
                    }
                    mounted.has_unapplied_local_edits = false;
                }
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
            } else if let Some(mounted) = mounted
                && mounted.workspace_id == directory.workspace_id
                && mounted.doc_id == doc_id
            {
                mounted.has_unapplied_local_edits = true;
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
                entry_session
                    .encode_diff_v1(base_sv)
                    .ok()
                    .or_else(|| entry_session.encode_update_v1().ok())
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
                    // Loading linked documents can bring in an update after collection, and a
                    // prior failed local apply must keep its cursor until the store accepts it.
                    if (collect_editor_changes || created) && !mounted.has_unapplied_local_edits {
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

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, editor_host::tests::open_test_shell};

    #[test]
    fn failed_store_apply_keeps_view_cursor_and_retries_on_next_sync() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane_id = shell.state.split.active().id;
                    let doc_id = shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .expect("active doc")
                        .to_owned();
                    let note_id = shell.state.store.get_doc(&doc_id).unwrap().note_id.clone();
                    let editor = shell
                        .editor_host
                        .pane_entity(pane_id)
                        .expect("mounted editor");
                    let prev_view_rev = shell.editor_host.pane_editors[&pane_id].last_seen_view_rev;

                    editor.update(cx, |view, cx| {
                        view.edit_page(cx, |page| {
                            page.add_block(
                                "retry-para",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Retried after transient apply failure".into(),
                                },
                                Some(&note_id),
                                None,
                                9_999,
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    });

                    // Simulate transient store apply failure by temporarily removing the doc entry.
                    let stashed = shell.state.store.docs.remove(&doc_id).expect("doc entry");
                    let failed = shell
                        .editor_host
                        .sync_documents(&mut shell.state.store, true, cx);
                    assert!(!failed.changed);
                    assert_eq!(
                        shell.editor_host.pane_editors[&pane_id].last_seen_view_rev, prev_view_rev,
                        "view cursor must not advance when store apply fails"
                    );

                    // Restore the doc entry and verify the next sync retries and applies the edit.
                    shell.state.store.docs.insert(doc_id.clone(), stashed);
                    let retried =
                        shell
                            .editor_host
                            .sync_documents(&mut shell.state.store, true, cx);
                    assert!(retried.changed);
                    assert!(
                        shell.editor_host.pane_editors[&pane_id].last_seen_view_rev > prev_view_rev
                    );
                    let snap = shell
                        .state
                        .store
                        .get_doc(&doc_id)
                        .unwrap()
                        .try_session()
                        .unwrap()
                        .read_page_snapshot()
                        .unwrap();
                    let has_text = snap.root.as_ref().is_some_and(|root| {
                        root.walk().any(|node| match &node.content {
                            blocksuite_playground_doc::read::BlockContent::Paragraph {
                                text,
                                ..
                            } => text.plain == "Retried after transient apply failure",
                            _ => false,
                        })
                    });
                    assert!(has_text, "retried edit must be present in store");
                })
                .unwrap();
        });
    }

    #[test]
    fn failed_step2_apply_survives_step3_fanout_and_retries_on_next_sync() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane_id = shell.state.split.active().id;
                    let doc_id = shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .expect("active doc")
                        .to_owned();
                    let note_id = shell.state.store.get_doc(&doc_id).unwrap().note_id.clone();
                    let editor = shell
                        .editor_host
                        .pane_entity(pane_id)
                        .expect("mounted editor");
                    let prev_view_rev = shell.editor_host.pane_editors[&pane_id].last_seen_view_rev;

                    editor.update(cx, |view, cx| {
                        view.edit_page(cx, |page| {
                            page.add_block(
                                "local-unapplied",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Local edit kept across fanout".into(),
                                },
                                Some(&note_id),
                                None,
                                10_001,
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    });

                    // Round 1: Corrupt `last_seen_view_sv` so Step 1 diff encoding fails while
                    // the store concurrently advances, and run with `collect_editor_changes = true`.
                    // Step 3 fans out the store update into the mounted view; without the
                    // `!mounted.has_unapplied_local_edits` guard, Step 3 would overwrite
                    // `last_seen_view_rev` and permanently lose the unapplied local edit.
                    assert!(
                        shell
                            .state
                            .store
                            .append_paragraph(&doc_id, "Store side concurrent edit", 10_002)
                            .is_some()
                    );
                    let saved_sv = shell.editor_host.pane_editors[&pane_id]
                        .last_seen_view_sv
                        .clone();
                    shell
                        .editor_host
                        .pane_editors
                        .get_mut(&pane_id)
                        .unwrap()
                        .last_seen_view_sv = vec![0xff];
                    let fanout =
                        shell
                            .editor_host
                            .sync_documents(&mut shell.state.store, true, cx);
                    assert!(fanout.changed);
                    assert!(shell.editor_host.pane_editors[&pane_id].has_unapplied_local_edits);
                    assert_eq!(
                        shell.editor_host.pane_editors[&pane_id].last_seen_view_rev,
                        prev_view_rev,
                        "Step 3 fanout under collect=true must not advance cursor while local edits are unapplied"
                    );

                    // Round 2: Restore valid state vector and retry collecting sync — both edits survive.
                    shell
                        .editor_host
                        .pane_editors
                        .get_mut(&pane_id)
                        .unwrap()
                        .last_seen_view_sv = saved_sv;
                    let retried =
                        shell
                            .editor_host
                            .sync_documents(&mut shell.state.store, true, cx);
                    assert!(retried.changed);
                    assert!(!shell.editor_host.pane_editors[&pane_id].has_unapplied_local_edits);
                    let snap = shell
                        .state
                        .store
                        .get_doc(&doc_id)
                        .unwrap()
                        .try_session()
                        .unwrap()
                        .read_page_snapshot()
                        .unwrap();
                    let texts: Vec<String> = snap
                        .root
                        .as_ref()
                        .into_iter()
                        .flat_map(|root| root.walk())
                        .filter_map(|node| match &node.content {
                            blocksuite_playground_doc::read::BlockContent::Paragraph {
                                text,
                                ..
                            } => Some(text.plain.clone()),
                            _ => None,
                        })
                        .collect();
                    assert!(
                        texts.iter().any(|t| t == "Local edit kept across fanout"),
                        "local edit must survive Step 3 fanout: {texts:?}"
                    );
                    assert!(
                        texts.iter().any(|t| t == "Store side concurrent edit"),
                        "store edit must also remain: {texts:?}"
                    );
                })
                .unwrap();
        });
    }

    #[test]
    fn switching_doc_after_failed_step2_preserves_unapplied_local_edits_via_deferred_queue() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane_id = shell.state.split.active().id;
                    let doc_a = shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .expect("active doc")
                        .to_owned();
                    let doc_b = shell
                        .state
                        .store
                        .docs
                        .keys()
                        .find(|id| *id != &doc_a)
                        .expect("second doc")
                        .clone();
                    let note_a = shell.state.store.get_doc(&doc_a).unwrap().note_id.clone();
                    let editor = shell
                        .editor_host
                        .pane_entity(pane_id)
                        .expect("mounted editor");

                    editor.update(cx, |view, cx| {
                        view.edit_page(cx, |page| {
                            page.add_block(
                                "switch-preserve",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Survives page switch after failed apply".into(),
                                },
                                Some(&note_a),
                                None,
                                11_001,
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    });

                    // Fail Step 2 on doc A by stashing it.
                    let stashed_a = shell.state.store.docs.remove(&doc_a).expect("doc A");
                    let failed = shell
                        .editor_host
                        .sync_documents(&mut shell.state.store, true, cx);
                    assert!(!failed.changed);
                    assert!(shell.editor_host.pane_editors[&pane_id].has_unapplied_local_edits);

                    // Switch the pane to doc B while doc A is still unapplied.
                    let _ = shell.editor_host.ensure_pane_editor(
                        pane_id,
                        &doc_b,
                        crate::split_view::DocViewMode::Page,
                        shell.state.theme,
                        false,
                        800.0,
                        600.0,
                        800.0,
                        600.0,
                        &mut shell.state.store,
                        cx,
                    );
                    assert_eq!(shell.editor_host.pane_editors[&pane_id].doc_id, doc_b);
                    assert!(!shell.editor_host.pane_editors[&pane_id].has_unapplied_local_edits);
                    assert!(
                        !shell.editor_host.deferred_local_updates.is_empty(),
                        "unapplied edit from doc A must be stashed before switching to doc B"
                    );

                    // Restore doc A and sync: deferred edit must apply into doc A.
                    shell.state.store.docs.insert(doc_a.clone(), stashed_a);
                    let recovered =
                        shell
                            .editor_host
                            .sync_documents(&mut shell.state.store, true, cx);
                    assert!(recovered.changed);
                    assert!(shell.editor_host.deferred_local_updates.is_empty());
                    let snap = shell
                        .state
                        .store
                        .get_doc(&doc_a)
                        .unwrap()
                        .try_session()
                        .unwrap()
                        .read_page_snapshot()
                        .unwrap();
                    let has_text = snap.root.as_ref().is_some_and(|root| {
                        root.walk().any(|node| match &node.content {
                            blocksuite_playground_doc::read::BlockContent::Paragraph {
                                text,
                                ..
                            } => text.plain == "Survives page switch after failed apply",
                            _ => false,
                        })
                    });
                    assert!(has_text, "deferred edit must land in doc A after recovery");
                })
                .unwrap();
        });
    }

    #[test]
    fn deferred_local_updates_wait_while_workspace_frozen_apply_once_on_unfreeze_and_drop_on_delete()
     {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        window.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let pane_id = shell.state.split.active().id;
                    let ws_id = shell.state.store.active_workspace().id.clone();
                    let doc_a = shell
                        .state
                        .split
                        .active()
                        .active_route()
                        .doc_id()
                        .expect("active doc")
                        .to_owned();
                    let doc_b = shell
                        .state
                        .store
                        .docs
                        .keys()
                        .find(|id| *id != &doc_a)
                        .expect("second doc")
                        .clone();
                    let note_a = shell.state.store.get_doc(&doc_a).unwrap().note_id.clone();
                    let editor = shell
                        .editor_host
                        .pane_entity(pane_id)
                        .expect("mounted editor");

                    // Produce an unapplied local edit on doc A and stash it via page switch.
                    editor.update(cx, |view, cx| {
                        view.edit_page(cx, |page| {
                            page.add_block(
                                "frozen-defer",
                                BlockSpec::Paragraph {
                                    paragraph_type: ParagraphType::Text,
                                    text: "Applied only after unfreeze".into(),
                                },
                                Some(&note_a),
                                None,
                                12_001,
                            )?;
                            Ok(())
                        })
                        .unwrap();
                    });
                    let stashed_a = shell.state.store.docs.remove(&doc_a).expect("doc A");
                    let _ = shell
                        .editor_host
                        .sync_documents(&mut shell.state.store, true, cx);
                    let _ = shell.editor_host.ensure_pane_editor(
                        pane_id,
                        &doc_b,
                        crate::split_view::DocViewMode::Page,
                        shell.state.theme,
                        false,
                        800.0,
                        600.0,
                        800.0,
                        600.0,
                        &mut shell.state.store,
                        cx,
                    );
                    assert_eq!(shell.editor_host.deferred_local_updates.len(), 1);
                    shell.state.store.docs.insert(doc_a.clone(), stashed_a);

                    // 1. Freeze the active workspace: sync must NOT apply the deferred update.
                    shell.state.store.set_workspace_frozen(Some(ws_id.clone()));
                    let rev_before = shell.state.store.get_doc(&doc_a).unwrap().revision;
                    let during_freeze =
                        shell
                            .editor_host
                            .sync_documents(&mut shell.state.store, true, cx);
                    assert!(!during_freeze.changed);
                    assert_eq!(shell.editor_host.deferred_local_updates.len(), 1);
                    assert_eq!(
                        shell.state.store.get_doc(&doc_a).unwrap().revision,
                        rev_before,
                        "frozen workspace must block deferred local update replay"
                    );

                    // 2. Unfreeze: sync applies the deferred update exactly once and drains queue.
                    shell.state.store.set_workspace_frozen(None);
                    let after_unfreeze =
                        shell
                            .editor_host
                            .sync_documents(&mut shell.state.store, true, cx);
                    assert!(after_unfreeze.changed);
                    assert!(shell.editor_host.deferred_local_updates.is_empty());
                    let rev_after = shell.state.store.get_doc(&doc_a).unwrap().revision;
                    assert!(rev_after > rev_before);

                    // 3. Reconciling after doc deletion purges any deferred edits for that doc.
                    shell.editor_host.deferred_local_updates.push((
                        ws_id,
                        doc_b.clone(),
                        vec![0, 0],
                    ));
                    shell.state.store.docs.remove(&doc_b);
                    shell.editor_host.retain_openable_editors(&shell.state, cx);
                    assert!(
                        shell.editor_host.deferred_local_updates.is_empty(),
                        "deleted doc must not retain deferred local updates"
                    );
                })
                .unwrap();
        });
    }
}
