//! Document history: the timeline, a preview of one version that stays in memory, its changes
//! against the live page, and a restore that archives the live state first.

use affine_client::{HistoryDiff, HistoryRevertError, prepare_revert, remote::DocHistorySnapshot};
use affine_i18n::Key;
use blocksuite_playground_doc::session::PageDocSession;
use ui::Context;
use ui_i18n::Locale;

use super::{CollabAuthTarget, CollabReply, CollabResult, HostHistoryPort, history_port};
use crate::{
    MobileShellView,
    state::{CollabMessage, HISTORY_PAGE_SIZE, HistoryTab, MobileSheet, RestoreStep},
    views::HistoryRevertContext,
};

impl MobileShellView {
    pub(crate) fn refresh_history_revert_context(&mut self) {
        let context = self.state.collab.history.as_ref().and_then(|panel| {
            (self.state.active_sheet == MobileSheet::History).then(|| HistoryRevertContext {
                workspace: self.state.active_workspace().scope.clone(),
                account: self.state.cloud.active_account.clone(),
                generation: self.state.cloud.auth.generation(&panel.scope),
                doc_id: panel.doc_id.clone(),
            })
        });
        if self.history_revert_context != context {
            self.history_revert.clear();
            self.history_revert_context = context;
        }
    }

    pub(crate) fn clear_history_revert(&mut self) {
        self.history_revert.clear();
        self.history_revert_context = None;
    }

    /// Open `History` for `doc_id` and read the newest versions.
    pub(crate) fn open_history_action(&mut self, doc_id: &str, cx: &mut Context<Self>) {
        let now_ms = self.now_ms(cx);
        if self
            .state
            .open_history_sheet(doc_id, Some("mobile.page.more_btn"), now_ms)
        {
            self.load_history_action(false, cx);
        }
    }

    /// Read the newest versions, or with `more`, the versions before the last listed one.
    pub(crate) fn load_history_action(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(panel) = &self.state.collab.history else {
            return;
        };
        // The cursor is the opaque token of the last listed version.
        let before = more
            .then(|| panel.entries.last().map(|e| e.opaque_version_token.clone()))
            .flatten();
        let (scope, ws, doc) = (
            panel.scope.clone(),
            panel.workspace_id.clone(),
            panel.doc_id.clone(),
        );
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = history_port(host)?;
                    Ok(CollabReply::History(
                        port.list_doc_histories(
                            &scope,
                            &ws,
                            &doc,
                            before.as_deref(),
                            HISTORY_PAGE_SIZE,
                        )
                        .await?,
                    ))
                })
            }),
            Box::new(move |shell, result, _| {
                let error = result.as_ref().err().map(|e| shell.collab_error_message(e));
                let Some(panel) = &mut shell.state.collab.history else {
                    return;
                };
                match result {
                    Ok(CollabReply::History(page)) => {
                        if !more {
                            panel.entries.clear();
                        }
                        panel.entries.extend(page.entries);
                        panel.has_more = page.has_more;
                        panel.loaded = true;
                    }
                    Ok(_) => {}
                    Err(_) => panel.message = error,
                }
            }),
            cx,
        );
    }

    /// Select version `idx` and drop the previous preview. The last selection loads: while
    /// another request is in flight, the selection waits and loads when that request ends.
    pub(crate) fn select_history_action(&mut self, idx: usize, cx: &mut Context<Self>) {
        let busy = self.state.collab.is_busy();
        let Some(panel) = &mut self.state.collab.history else {
            return;
        };
        if panel.entries.get(idx).is_none()
            || panel.selected == Some(idx)
            || panel.restore != RestoreStep::Idle
        {
            return;
        }
        panel.clear_preview();
        panel.selected = Some(idx);
        panel.message = None;
        panel.queued = busy;
        if !busy {
            self.load_history_snapshot(cx);
        }
    }

    /// Read the snapshot of the selected version.
    fn load_history_snapshot(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.state.collab.history else {
            return;
        };
        panel.queued = false;
        let Some((idx, entry)) = panel
            .selected
            .and_then(|idx| panel.entries.get(idx).map(|entry| (idx, entry.clone())))
        else {
            return;
        };
        let (scope, ws, doc) = (
            panel.scope.clone(),
            panel.workspace_id.clone(),
            panel.doc_id.clone(),
        );
        let auth_target = CollabAuthTarget::workspace(scope.clone(), ws.clone());
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let port = history_port(host)?;
                    Ok(CollabReply::Snapshot(
                        port.fetch_history_snapshot(&scope, &ws, &doc, &entry)
                            .await?,
                    ))
                })
            }),
            Box::new(move |shell, result, _| match result {
                Ok(CollabReply::Snapshot(snapshot)) => shell.open_history_preview(idx, snapshot),
                Ok(_) => {}
                Err(error) => {
                    let message = shell.collab_error_message(&error);
                    if let Some(panel) = &mut shell.state.collab.history
                        && panel.selected == Some(idx)
                    {
                        panel.selected = None;
                        panel.message = Some(message);
                    }
                }
            }),
            cx,
        );
    }

    /// Start the selection that waited for a request to end.
    pub(crate) fn resume_queued_history(&mut self, cx: &mut Context<Self>) {
        if !self.state.collab.is_busy()
            && self.state.collab.history.as_ref().is_some_and(|p| p.queued)
        {
            self.load_history_snapshot(cx);
        }
    }

    /// Parse `snapshot` into the one preview of the sheet and compare it to the live page.
    pub(crate) fn open_history_preview(&mut self, idx: usize, snapshot: DocHistorySnapshot) {
        let failed = Key::MobileCollabRequestFailed.t(self.state.locale());
        let diff = {
            let Some(panel) = &mut self.state.collab.history else {
                return;
            };
            if panel.selected != Some(idx) {
                return;
            }
            if panel.preview.open(&panel.doc_id, &snapshot).is_err() {
                panel.selected = None;
                panel.message = Some(CollabMessage::error(failed));
                return;
            }
            panel.snapshot = Some(snapshot);
            let doc_id = panel.doc_id.clone();
            self.history_diff(&doc_id)
        };
        if let Some(panel) = &mut self.state.collab.history {
            panel.diff = diff;
        }
    }

    /// Changes from the live page of `doc_id` to the previewed version. The live page is the
    /// connected session's page, or the page that the shell keeps.
    fn history_diff(&self, doc_id: &str) -> Option<HistoryDiff> {
        let panel = self.state.collab.history.as_ref()?;
        if let Some(bridge) = &self.workspace_bridge {
            let mut bridge = bridge.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(live) = bridge.session_mut().open_document(doc_id) {
                return panel.preview.diff(live).ok().flatten();
            }
        }
        let bytes = self
            .state
            .active_workspace()
            .doc_crdt_updates()
            .get(doc_id)?;
        let mut live = PageDocSession::new(doc_id, 1).ok()?;
        live.apply_remote_update_v1(bytes).ok()?;
        panel.preview.diff(&live).ok().flatten()
    }

    pub(crate) fn set_history_tab_action(&mut self, tab: HistoryTab) {
        if let Some(panel) = &mut self.state.collab.history {
            panel.tab = tab;
        }
    }

    /// `Restore this version`, then its confirmation.
    pub(crate) fn restore_history_action(&mut self, cx: &mut Context<Self>) {
        self.refresh_history_revert_context();
        let locale = self.state.locale();
        let now_ms = self.now_ms(cx) as i64;
        if self.state.collab.is_busy() {
            return;
        }
        let Some((ws, doc)) = self
            .state
            .collab
            .history
            .as_ref()
            .map(|p| (p.workspace_id.clone(), p.doc_id.clone()))
        else {
            return;
        };
        let write_fenced = self.state.is_workspace_write_fenced(&ws);
        let can_restore = self.state.can_restore_history_doc(&ws, &doc);
        let Some(panel) = &mut self.state.collab.history else {
            return;
        };
        let (Some(entry), Some(snapshot)) = (
            panel
                .selected
                .and_then(|idx| panel.entries.get(idx))
                .cloned(),
            panel.snapshot.clone(),
        ) else {
            return;
        };
        match panel.restore {
            RestoreStep::Idle => {
                if !can_restore {
                    return;
                }
                panel.restore = RestoreStep::Confirm;
                return;
            }
            RestoreStep::Restoring => return,
            RestoreStep::Confirm => {
                if !can_restore {
                    panel.restore = RestoreStep::Idle;
                    panel.message = Some(CollabMessage::error(if write_fenced {
                        Key::MobileCollabHistoryUnsynced.t(locale)
                    } else {
                        Key::SettingsCloudErrPermission.t(locale)
                    }));
                    return;
                }
            }
        }
        let scope = panel.scope.clone();
        let Some(generation) = self.state.cloud.auth.generation(&scope) else {
            panel.restore = RestoreStep::Idle;
            panel.message = Some(CollabMessage::error(
                Key::MobileCollabHistoryAuthChanged.t(locale),
            ));
            return;
        };
        // Fail closed before the archive request: the server archives only what it has, so a
        // page with local changes that have not reached it waits for sync.
        let prepared = match &self.workspace_bridge {
            Some(bridge) => {
                let mut bridge = bridge.lock().unwrap_or_else(|e| e.into_inner());
                let session = bridge.session_mut();
                if session.space_id() != ws {
                    Err(Key::MobileCollabNotConnected.t(locale))
                } else if session.has_pending_push(&doc) {
                    Err(Key::MobileCollabHistoryUnsynced.t(locale))
                } else {
                    match session.open_document(&doc) {
                        Ok(live) => prepare_revert(
                            &self.history_revert,
                            live,
                            &scope,
                            generation,
                            &ws,
                            &entry,
                            snapshot,
                        )
                        .map_err(|e| revert_message(&e, false, locale)),
                        Err(_) => Err(Key::MobileCollabHistoryOpenPage.t(locale)),
                    }
                }
            }
            None => Err(Key::MobileCollabNotConnected.t(locale)),
        };
        let prepared = match prepared {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                panel.clear_preview();
                panel.selected = None;
                panel.message = Some(CollabMessage::info(Key::MobileCollabHistorySame.t(locale)));
                return;
            }
            Err(text) => {
                panel.restore = RestoreStep::Idle;
                panel.message = Some(CollabMessage::error(text));
                return;
            }
        };
        panel.restore = RestoreStep::Restoring;
        let auth_target = CollabAuthTarget::workspace(scope, ws);
        self.spawn_collab(
            auth_target,
            Box::new(move |host| {
                Box::pin(async move {
                    let mut port = HostHistoryPort(history_port(host)?);
                    Ok(CollabReply::Archived(
                        prepared.archive_before_recover(&mut port).await?,
                    ))
                })
            }),
            Box::new(move |shell, result, _| shell.commit_history_restore(result, now_ms)),
            cx,
        );
    }

    /// Commit an archived restore under one write borrow of the connected session.
    fn commit_history_restore(&mut self, result: CollabResult, now_ms: i64) {
        self.refresh_history_revert_context();
        let locale = self.state.locale();
        let archived = match result {
            Ok(CollabReply::Archived(archived)) => archived,
            Ok(_) => return,
            Err(error) => {
                let message = self.collab_error_message(&error);
                if let Some(panel) = &mut self.state.collab.history {
                    panel.restore = RestoreStep::Idle;
                    panel.message = Some(message);
                }
                return;
            }
        };
        let Some((scope, ws_id, doc_id)) = self
            .state
            .collab
            .history
            .as_ref()
            .map(|p| (p.scope.clone(), p.workspace_id.clone(), p.doc_id.clone()))
        else {
            return;
        };
        let generation = self.state.cloud.auth.generation(&scope);
        if !self.state.can_restore_history_doc(&ws_id, &doc_id) {
            if let Some(panel) = &mut self.state.collab.history {
                panel.restore = RestoreStep::Idle;
            }
            return;
        }
        let outcome = match (&self.workspace_bridge, generation) {
            (Some(bridge), Some(generation)) => {
                let mut bridge = bridge.lock().unwrap_or_else(|e| e.into_inner());
                let result =
                    archived.apply_and_commit(bridge.session_mut(), &scope, generation, now_ms);
                let deleted = bridge.session().is_permanently_deleted(&doc_id);
                if matches!(
                    result,
                    Ok(true) | Err(HistoryRevertError::QueuedRecovery(_))
                ) {
                    bridge.sync_into_state(&mut self.state, now_ms);
                }
                match result {
                    Ok(true) => Ok(Key::MobileCollabHistoryRestored.t(locale)),
                    Ok(false) => Ok(Key::MobileCollabHistorySame.t(locale)),
                    Err(error) => Err(revert_message(&error, deleted, locale)),
                }
            }
            (None, _) => Err(Key::MobileCollabNotConnected.t(locale)),
            (Some(_), None) => Err(Key::MobileCollabHistoryAuthChanged.t(locale)),
        };
        if let Some(panel) = &mut self.state.collab.history {
            panel.restore = RestoreStep::Idle;
            match outcome {
                Ok(text) => {
                    panel.clear_preview();
                    panel.selected = None;
                    panel.message = Some(CollabMessage::info(text));
                }
                Err(text) => panel.message = Some(CollabMessage::error(text)),
            }
        }
    }

    pub(crate) fn perform_history_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        match node_id {
            "mobile.sheet.history.load_more" => self.load_history_action(true, cx),
            "mobile.sheet.history.tab.preview" => self.set_history_tab_action(HistoryTab::Preview),
            "mobile.sheet.history.tab.changes" => self.set_history_tab_action(HistoryTab::Changes),
            "mobile.sheet.history.restore_btn" | "mobile.sheet.history.restore_confirm" => {
                self.restore_history_action(cx)
            }
            "mobile.sheet.history.restore_cancel" => {
                if let Some(panel) = &mut self.state.collab.history {
                    panel.restore = RestoreStep::Idle;
                }
            }
            id => {
                let Some(idx) = id
                    .strip_prefix("mobile.sheet.history.entry.")
                    .and_then(|i| i.parse().ok())
                else {
                    return false;
                };
                self.select_history_action(idx, cx);
            }
        }
        true
    }
}

/// The message of a restore that stopped with `error`.
fn revert_message(error: &HistoryRevertError, deleted: bool, locale: Locale) -> &'static str {
    match error {
        HistoryRevertError::ConcurrentModification if deleted => {
            Key::MobileCollabHistoryDeleted.t(locale)
        }
        HistoryRevertError::ConcurrentModification => Key::MobileCollabHistoryConflict.t(locale),
        HistoryRevertError::AuthChanged => Key::MobileCollabHistoryAuthChanged.t(locale),
        HistoryRevertError::QueuedRecovery(_) => Key::MobileCollabHistoryQueued.t(locale),
        _ => Key::MobileCollabRequestFailed.t(locale),
    }
}

#[cfg(test)]
mod tests {
    use affine_client::ClientError;

    use super::*;

    #[test]
    fn restore_errors_map_to_their_messages() {
        let locale = crate::Locale::En;
        let queued = || HistoryRevertError::QueuedRecovery(ClientError::DocNotFound("d".into()));
        for (error, deleted, text) in [
            (
                HistoryRevertError::ConcurrentModification,
                false,
                Key::MobileCollabHistoryConflict.t(locale),
            ),
            (
                HistoryRevertError::ConcurrentModification,
                true,
                Key::MobileCollabHistoryDeleted.t(locale),
            ),
            (
                HistoryRevertError::AuthChanged,
                false,
                Key::MobileCollabHistoryAuthChanged.t(locale),
            ),
            (queued(), false, Key::MobileCollabHistoryQueued.t(locale)),
            (
                HistoryRevertError::VersionMismatch,
                false,
                Key::MobileCollabRequestFailed.t(locale),
            ),
        ] {
            assert_eq!(revert_message(&error, deleted, locale), text, "{error:?}");
        }
    }

    #[test]
    fn readonly_viewer_and_unselected_history_disable_restore_across_a11y_and_action() {
        use affine_client::{
            HistoryPreviewSession,
            remote::{DocHistoryEntry, DocHistorySnapshot},
        };
        use affine_store::{AccountScope, CanonicalOrigin};
        use ui::{Application, HeadlessPlatform, WindowOptions, prelude::*};
        use ui_tokens::ThemeMode;

        use crate::{
            Locale, build_accessibility_tree, register_mobile_fonts, seed_showcase_state,
            state::{DocRole, HistoryPanel},
        };

        let make_state = |role: Option<DocRole>, catalog_ro: bool, fenced: bool, selected: bool| {
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-02");
            let ws_id = state.active_workspace_id().to_owned();
            if let Some(role) = role {
                state.active_workspace_mut().set_doc_role("doc-arch", role);
            }
            state.active_workspace_mut().catalog_read_only = catalog_ro;
            if fenced {
                state.cloud.local_write_fenced_ws_id = Some(ws_id.clone());
            }
            let mut page = PageDocSession::new("doc-arch", 7).unwrap();
            page.add_block(
                "b-root",
                blocksuite_playground_doc::schema::BlockSpec::Page {
                    title: "Historical".into(),
                },
                None,
                None,
                1_765_000_000_000,
            )
            .unwrap();
            let snapshot = DocHistorySnapshot {
                timestamp_ms: 1_765_000_000_000,
                update_v1: page.encode_update_v1().unwrap(),
            };
            let mut preview = HistoryPreviewSession::default();
            if selected {
                preview.open("doc-arch", &snapshot).unwrap();
            }
            state.collab.history = Some(HistoryPanel {
                workspace_id: ws_id,
                doc_id: "doc-arch".into(),
                scope: AccountScope {
                    origin: CanonicalOrigin::parse("https://app.affine.pro").unwrap(),
                    user_id: "u1".into(),
                },
                entries: vec![DocHistoryEntry {
                    timestamp_ms: 1_765_000_000_000,
                    opaque_version_token: "v1".into(),
                    editor_name: Some("Lin".into()),
                    editor_avatar_url: None,
                }],
                has_more: false,
                loaded: true,
                selected: selected.then_some(0),
                preview,
                snapshot: selected.then_some(snapshot),
                diff: None,
                tab: HistoryTab::Preview,
                restore: RestoreStep::Idle,
                message: None,
                queued: false,
            });
            state.open_sheet_from(MobileSheet::History, Some("mobile.page.more_btn"), 0.0);
            state.settle_animations(500.0);
            state
        };

        for (label, role, catalog_ro, fenced, selected, expect_enabled) in [
            (
                "writable editor",
                Some(DocRole::Editor),
                false,
                false,
                true,
                true,
            ),
            (
                "readonly viewer",
                Some(DocRole::Reader),
                false,
                false,
                true,
                false,
            ),
            (
                "unknown role",
                Some(DocRole::Unknown),
                false,
                false,
                true,
                false,
            ),
            ("readonly workspace", None, true, false, true, false),
            ("write fenced", None, false, true, true, false),
            (
                "unselected version",
                Some(DocRole::Editor),
                false,
                false,
                false,
                false,
            ),
        ] {
            let mut state = make_state(role, catalog_ro, fenced, selected);
            assert_eq!(state.can_restore_history(), expect_enabled, "{label}");
            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            if selected {
                let node = &tree.nodes["mobile.sheet.history.restore_btn"];
                assert_eq!(node.state.disabled, !expect_enabled, "{label}");
            }

            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        view.perform_history_a11y_action("mobile.sheet.history.restore_btn", cx);
                        let panel = view.state.collab.history.as_ref().unwrap();
                        let expected_step = if expect_enabled {
                            RestoreStep::Confirm
                        } else {
                            RestoreStep::Idle
                        };
                        assert_eq!(panel.restore, expected_step, "{label}");
                        assert!(panel.message.is_none(), "{label}: {:?}", panel.message);
                    })
                    .unwrap();
            });
        }

        // If permissions drop or the doc is trashed while Confirm is open, readonly/trashed reports
        // permission error (not Unsynced) while a write fence still reports Unsynced.
        for (label, role, fenced, trashed, expected_key) in [
            (
                "mid-confirm reader",
                Some(DocRole::Reader),
                false,
                false,
                Key::SettingsCloudErrPermission,
            ),
            (
                "mid-confirm trashed",
                Some(DocRole::Editor),
                false,
                true,
                Key::SettingsCloudErrPermission,
            ),
            (
                "mid-confirm write fence",
                Some(DocRole::Editor),
                true,
                false,
                Key::MobileCollabHistoryUnsynced,
            ),
        ] {
            let mut state = make_state(role, false, fenced, true);
            if trashed {
                state
                    .active_workspace_mut()
                    .doc_mut("doc-arch")
                    .unwrap()
                    .trashed = true;
            }
            assert!(!state.can_restore_history(), "{label}");
            state.collab.history.as_mut().unwrap().restore = RestoreStep::Confirm;
            let tree = build_accessibility_tree(&mut state, 390.0, 844.0);
            assert!(
                tree.nodes["mobile.sheet.history.restore_confirm"]
                    .state
                    .disabled,
                "{label}"
            );
            let platform = HeadlessPlatform::new(390, 844, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let shell = app.update(|cx| {
                register_mobile_fonts(cx).unwrap();
                cx.open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap()
            });
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        view.perform_history_a11y_action(
                            "mobile.sheet.history.restore_confirm",
                            cx,
                        );
                        let panel = view.state.collab.history.as_ref().unwrap();
                        assert_eq!(panel.restore, RestoreStep::Idle, "{label}");
                        let msg = panel.message.as_ref().expect("expected error message");
                        assert!(msg.error, "{label}");
                        assert_eq!(msg.text, expected_key.t(Locale::En), "{label}");
                    })
                    .unwrap();
            });
        }

        // Trashing a document before Idle->Confirm blocks entering Confirm, and trashing it
        // mid-archive stops `commit_history_restore` from applying the archived snapshot.
        let mut trashed_state = make_state(Some(DocRole::Editor), false, false, true);
        trashed_state
            .active_workspace_mut()
            .doc_mut("doc-arch")
            .unwrap()
            .trashed = true;
        assert!(!trashed_state.can_restore_history());
        let trashed_tree = build_accessibility_tree(&mut trashed_state, 390.0, 844.0);
        assert!(
            trashed_tree.nodes["mobile.sheet.history.restore_btn"]
                .state
                .disabled
        );
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| MobileShellView::new(trashed_state, cx))
            })
            .unwrap()
        });
        app.update(|cx| {
            shell
                .update(cx, |view, _, cx| {
                    view.perform_history_a11y_action("mobile.sheet.history.restore_btn", cx);
                    assert_eq!(
                        view.state.collab.history.as_ref().unwrap().restore,
                        RestoreStep::Idle
                    );

                    // Simulate doc trashed while archive request is in flight.
                    let panel = view.state.collab.history.as_mut().unwrap();
                    let scope = panel.scope.clone();
                    let ws_id = panel.workspace_id.clone();
                    let entry = panel.entries[0].clone();
                    let snapshot = panel.snapshot.clone().unwrap();
                    panel.restore = RestoreStep::Restoring;
                    let mut live = PageDocSession::new("doc-arch", 9).unwrap();
                    live.apply_remote_update_v1(&snapshot.update_v1).unwrap();
                    live.add_block(
                        "b-note",
                        blocksuite_playground_doc::schema::BlockSpec::Note { xywh: None },
                        Some("b-root"),
                        None,
                        1_765_000_000_500,
                    )
                    .unwrap();
                    let prepared = prepare_revert(
                        &view.history_revert,
                        &live,
                        &scope,
                        1,
                        &ws_id,
                        &entry,
                        snapshot,
                    )
                    .unwrap()
                    .unwrap();
                    struct DummyHistoryPort;
                    impl affine_client::remote::DocHistoryPort for DummyHistoryPort {
                        fn list_doc_histories<'a>(
                            &'a mut self,
                            _: &'a AccountScope,
                            _: &'a str,
                            _: &'a str,
                            _: Option<&'a str>,
                            _: u32,
                        ) -> affine_client::remote::RemoteFuture<
                            'a,
                            affine_client::remote::DocHistoryPage,
                        > {
                            unreachable!()
                        }
                        fn fetch_history_snapshot<'a>(
                            &'a mut self,
                            _: &'a AccountScope,
                            _: &'a str,
                            _: &'a str,
                            _: &'a DocHistoryEntry,
                        ) -> affine_client::remote::RemoteFuture<'a, DocHistorySnapshot>
                        {
                            unreachable!()
                        }
                        fn archive_before_recover<'a>(
                            &'a mut self,
                            _: &'a AccountScope,
                            _: &'a str,
                            _: &'a str,
                            _: &'a DocHistoryEntry,
                        ) -> affine_client::remote::RemoteFuture<'a, ()> {
                            Box::pin(std::future::ready(Ok(())))
                        }
                    }
                    let mut port = DummyHistoryPort;
                    let mut fut = std::pin::pin!(prepared.archive_before_recover(&mut port));
                    let mut task_cx = std::task::Context::from_waker(std::task::Waker::noop());
                    let std::task::Poll::Ready(Ok(archived)) =
                        std::future::Future::poll(fut.as_mut(), &mut task_cx)
                    else {
                        panic!("expected ready archived revert");
                    };
                    view.commit_history_restore(
                        Ok(CollabReply::Archived(archived)),
                        1_765_000_001_000,
                    );
                    let panel = view.state.collab.history.as_ref().unwrap();
                    assert_eq!(panel.restore, RestoreStep::Idle);
                    assert!(panel.message.is_none());
                })
                .unwrap();
        });
    }
}
