//! Summaries of stored pages for the cards that show them while no editor opened the page.
//!
//! In `0.27.5` each shown card watches its summary in the document indexer and raises the index
//! priority of its page (`DocSummaryService::watchDocSummary`). Here each card that a frame shows
//! registers itself (`WorkspaceData::want_preview`). At the end of the frame the shown cards
//! replace the cards that wait for a summary, and after a sync tick the shown cards check their
//! page clocks again. One read at a time on the store runtime answers at most one batch of the
//! waiting cards, and the next batch starts when it ends, without a new frame. `state::doc_previews`
//! decides which summaries are current; this module only runs the reads.

use std::sync::{Arc, Mutex};

use affine_client::ClientError;
use ui::Context;

use affine_store::sqlite::ChangedDocRead;

use crate::{MobileShellView, state::StoredRead};

impl MobileShellView {
    /// End of a frame: the cards that it showed replace the cards that wait for a summary.
    pub(crate) fn show_preview_cards(&mut self, cx: &mut Context<Self>) {
        let ws = self.state.active_workspace_mut();
        let shown = ws.derived.take_preview_wants();
        if ws.store_backed {
            ws.previews.show(shown);
        }
        self.read_stored_previews(cx);
    }

    /// A sync tick wrote `doc_ids` to the store: their shown cards check their page clocks
    /// again. A tick that wrote no page reads nothing.
    pub(crate) fn recheck_preview_cards(
        &mut self,
        doc_ids: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        self.state
            .active_workspace_mut()
            .previews
            .pages_written(doc_ids);
        self.read_stored_previews(cx);
    }

    /// Start one read for the waiting cards that may read now, unless a read runs. When none may
    /// read yet, wake once at the nearest retry of a waiting card.
    fn read_stored_previews(&mut self, cx: &mut Context<Self>) {
        let ws = self.state.active_workspace();
        let Some(connection) = self.connection.as_mut() else {
            return;
        };
        if connection.preview_read_in_flight
            || !connection.is_workspace(ws)
            || !ws.previews.has_pending()
        {
            return;
        }
        let now_ms = if ws.previews.has_failed_pending() {
            (connection.now_ms)() as f64
        } else {
            0.0
        };
        let request = ws.previews.plan_read(now_ms);
        if request.pages.is_empty() {
            let Some(retry_at_ms) = ws.previews.next_retry_ms(now_ms) else {
                return;
            };
            if connection
                .preview_wake_at
                .is_some_and(|wake| wake > now_ms && wake <= retry_at_ms)
            {
                return;
            }
            connection.preview_wake_at = Some(retry_at_ms);
            let delay = std::time::Duration::from_millis((retry_at_ms - now_ms).ceil() as u64);
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(delay).await;
                let _ = view.update(cx, |shell, cx| {
                    if let Some(connection) = shell.connection.as_mut()
                        && connection.preview_wake_at == Some(retry_at_ms)
                    {
                        connection.preview_wake_at = None;
                        shell.read_stored_previews(cx);
                    }
                });
            })
            .detach();
            return;
        }
        connection.preview_read_in_flight = true;
        ws.derived.count_stored_preview_read();
        let host = connection.host.clone();
        let identity = Arc::downgrade(&connection.work);
        let (epoch, recheck) = (request.epoch, request.recheck);
        let requested: Vec<String> = request.pages.iter().map(|(id, _)| id.clone()).collect();
        cx.spawn(async move |view, cx| {
            // One read transaction takes the clocks first and the bytes of changed pages only.
            let answer = host
                .run_local(Arc::new(Mutex::new(())), move |_, runtime, store| {
                    let reads = runtime
                        .block_on(
                            store
                                .storage()
                                .read_docs_if_changed(&request.pages.into_iter().collect()),
                        )
                        .map_err(|e| ClientError::Store(e.to_string()))?;
                    Ok::<_, ClientError>(
                        reads
                            .into_iter()
                            .map(|(doc_id, read)| {
                                let read = match read {
                                    ChangedDocRead::Unchanged => (StoredRead::Unchanged, None),
                                    ChangedDocRead::Missing => (StoredRead::Missing, None),
                                    // A page that does not merge or decode fails alone.
                                    ChangedDocRead::Changed(Err(_)) => (StoredRead::Failed, None),
                                    ChangedDocRead::Changed(Ok(record)) => {
                                        match crate::doc_summary::decode_doc_preview(
                                            &doc_id,
                                            &record.bin,
                                        ) {
                                            Some(decoded) => (
                                                StoredRead::Page {
                                                    clock_ms:
                                                        affine_store::sqlite::naive_utc_to_millis(
                                                            record.timestamp,
                                                        ),
                                                    text: decoded.summary,
                                                },
                                                Some(decoded.outgoing_edges),
                                            ),
                                            None => (StoredRead::Failed, None),
                                        }
                                    }
                                };
                                (doc_id, read.0, read.1)
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .await;
            let _ = view.update(cx, |shell, cx| {
                let Some(connection) = shell.connection.as_mut() else {
                    return;
                };
                if identity
                    .upgrade()
                    .is_none_or(|work| !Arc::ptr_eq(&work, &connection.work))
                {
                    return;
                }
                connection.preview_read_in_flight = false;
                if connection.is_workspace(shell.state.active_workspace()) {
                    // A failed read keeps every card text and waits for a backoff.
                    let pages = answer.unwrap_or_else(|_| {
                        requested
                            .into_iter()
                            .map(|id| (id, StoredRead::Failed, None))
                            .collect()
                    });
                    let now_ms = if pages
                        .iter()
                        .any(|(_, read, _)| matches!(read, StoredRead::Failed))
                    {
                        (connection.now_ms)() as f64
                    } else {
                        0.0
                    };
                    let ws = shell.state.active_workspace_mut();
                    let epoch_matches = epoch == ws.previews.epoch();
                    let missing_cloud_docs: Vec<String> = if epoch_matches && ws.summary.is_cloud {
                        pages
                            .iter()
                            .filter(|(_, read, _)| matches!(read, StoredRead::Missing))
                            .map(|(id, _, _)| id.clone())
                            .collect()
                    } else {
                        Vec::new()
                    };
                    if epoch_matches {
                        let decodes = pages
                            .iter()
                            .filter(|(_, read, _)| matches!(read, StoredRead::Page { .. }))
                            .count();
                        ws.derived.count_stored_preview_decodes(decodes);
                    }
                    if ws.apply_stored_reads_with_edges(epoch, recheck, pages, now_ms) > 0 {
                        cx.notify();
                    }
                    if !missing_cloud_docs.is_empty() {
                        let expanded: std::collections::BTreeSet<String> =
                            crate::home_model::home_model(&mut shell.state)
                                .rows
                                .iter()
                                .filter_map(|row| match &row.action {
                                    crate::home_model::HomeRowAction::OpenDoc(
                                        id,
                                        _,
                                        _,
                                        Some(true),
                                    ) => Some(id.clone()),
                                    _ => None,
                                })
                                .collect();
                        let to_hydrate: Vec<String> = missing_cloud_docs
                            .into_iter()
                            .filter(|doc_id| expanded.contains(doc_id))
                            .collect();
                        if !to_hydrate.is_empty() {
                            let hydrate_now_ms = shell
                                .connection
                                .as_ref()
                                .map_or(now_ms as i64, |c| (c.now_ms)());
                            for doc_id in to_hydrate {
                                let _ = shell.hydrate_connected_doc(&doc_id, hydrate_now_ms);
                            }
                        }
                    }
                }
                // The cards that still wait read next, without a new frame.
                shell.read_stored_previews(cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{Arc, Mutex},
    };

    use affine_client::{
        EditorDocMode, HostKind, MemoryHostBridge, Scope, SqliteSyncHost, SqliteWorkspaceStore,
        WorkspaceSession,
        remote::{DocumentPeer, PeerInput, PeerTransportAction, PushUpdate, RemoteResult},
    };
    use affine_store::{
        DocAddress, LOCAL_USER_ID, PeerSyncEvent, PeerSyncState, workspace_db::PendingDocUpdate,
    };
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{Application, Context, HeadlessPlatform, WindowOptions, prelude::*};
    use ui_tokens::ThemeMode;

    use crate::{
        Locale, MobileShellView, MobileTab, MobileWorkspaceBridge, WorkspaceData, WorkspaceSummary,
        home_model::home_model, seed_showcase_state, state::StoredRead,
    };

    const WS: &str = "ws-cold-preview";
    const URL: &str = "https://app.affine.pro";

    /// Where a workspace lives. A cloud workspace launches offline and reads only its replica.
    #[derive(Clone, Copy)]
    struct Account {
        user: &'static str,
        server: &'static str,
        cloud: bool,
    }

    const LOCAL: Account = Account {
        user: LOCAL_USER_ID,
        server: "local",
        cloud: false,
    };
    const CLOUD: Account = Account {
        user: "user-1",
        server: "server-1",
        cloud: true,
    };

    /// Write pages to the store of `account` as another launch would, and close it.
    fn seed<T>(
        rt: &tokio::runtime::Runtime,
        dir: &Path,
        account: Account,
        actor: u64,
        now: i64,
        hydrate: &[String],
        edit: impl FnOnce(&mut WorkspaceSession) -> T,
    ) -> T {
        rt.block_on(async {
            let store = SqliteWorkspaceStore::open(dir, "workspace", account.server, WS)
                .await
                .unwrap();
            let mut session = store
                .load_workspace_session(
                    account.user,
                    actor,
                    HostKind::Native,
                    account.server,
                    URL,
                    now,
                )
                .await
                .unwrap();
            for id in hydrate {
                store
                    .open_or_hydrate_document(&mut session, id, now)
                    .await
                    .unwrap();
            }
            let out = edit(&mut session);
            store
                .flush_session_mutations(&mut session, None, now + 50)
                .await
                .unwrap();
            store.checkpoint().await.unwrap();
            store.close().await;
            out
        })
    }

    fn create_page(
        session: &mut WorkspaceSession,
        title: &str,
        spec: BlockSpec,
        now: i64,
    ) -> String {
        let (doc, updates) = session
            .create_document(title, EditorDocMode::Page, None, now)
            .unwrap();
        session.enqueue_pending_persist_updates(updates);
        let id = doc.id.as_str().to_owned();
        append_block(session, &id, "body-1", spec, now + 1);
        id
    }

    fn append_block(
        session: &mut WorkspaceSession,
        doc_id: &str,
        block_id: &str,
        spec: BlockSpec,
        now: i64,
    ) {
        let base = session
            .open_document(doc_id)
            .unwrap()
            .encode_update_v1()
            .unwrap();
        let mut page = PageDocSession::new(doc_id, 4000 + now as u64).unwrap();
        page.apply_remote_update_v1(&base).unwrap();
        let note = page
            .read_page_snapshot()
            .unwrap()
            .root
            .unwrap()
            .children
            .into_iter()
            .find(|block| matches!(block.content, BlockContent::Note { .. }))
            .unwrap()
            .id;
        let update = page
            .add_block(block_id, spec, Some(&note), None, now as u64)
            .unwrap()
            .unwrap()
            .update;
        if session
            .merge_local_doc_update(doc_id, &update, now)
            .is_err()
        {
            session.enqueue_pending_persist_updates(vec![PendingDocUpdate {
                doc_id: doc_id.to_owned(),
                update,
            }]);
        }
    }

    fn paragraph(text: &str) -> BlockSpec {
        BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: text.into(),
        }
    }

    /// The document peer of a cloud workspace that reaches no server.
    struct OfflinePeer;

    impl DocumentPeer for OfflinePeer {
        fn state(&self) -> PeerSyncState {
            PeerSyncState::Offline
        }
        fn pending_pushes(&self) -> usize {
            0
        }
        fn load(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn diff(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn push(&mut self, _: PushUpdate, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn subscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn unsubscribe(&mut self, _: &[DocAddress], _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn delete(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn discard(&mut self, _: &DocAddress) {}
        fn request_inventory(&mut self, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn request_awareness(&mut self, _: DocAddress, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn publish_awareness(&mut self, _: DocAddress, _: Vec<u8>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn drain_events(&mut self) -> Vec<PeerSyncEvent> {
            Vec::new()
        }
        fn on_input(&mut self, _: PeerInput<'_>, _: i64) -> RemoteResult<()> {
            Ok(())
        }
        fn next_transport_action(&mut self) -> Option<PeerTransportAction> {
            None
        }
    }

    /// The frames of a launched shell.
    struct Frames<'a> {
        rt: &'a tokio::runtime::Runtime,
        platform: &'a HeadlessPlatform,
        with_shell: &'a dyn Fn(&mut dyn FnMut(&mut MobileShellView)),
        with_cx: &'a dyn Fn(&mut dyn FnMut(&mut MobileShellView, &mut Context<MobileShellView>)),
    }

    impl Frames<'_> {
        fn frame(&self) {
            self.platform.windows()[0].request_frame();
            self.platform.run_until_parked();
        }

        fn reading(&self) -> bool {
            let mut reading = false;
            (self.with_shell)(&mut |shell: &mut MobileShellView| {
                reading = shell
                    .connection
                    .as_ref()
                    .is_some_and(|c| c.preview_read_in_flight);
            });
            reading
        }

        /// Draw until two frames in a row start no read. The runtime has one blocking thread,
        /// which runs queued work in order, so an empty blocking task returns after the read.
        fn settle(&self) {
            let mut idle = 0;
            for _ in 0..64 {
                self.frame();
                if !self.reading() {
                    idle += 1;
                    if idle == 2 {
                        return;
                    }
                    continue;
                }
                idle = 0;
                self.rt.block_on(self.rt.spawn_blocking(|| ())).unwrap();
            }
            panic!("the summary reads did not settle");
        }

        /// Let the reads run to their end without a frame: only the answers of the reads may
        /// start the next ones.
        fn drain(&self) {
            for _ in 0..64 {
                self.platform.run_until_parked();
                if !self.reading() {
                    return;
                }
                self.rt.block_on(self.rt.spawn_blocking(|| ())).unwrap();
            }
            panic!("the summary reads did not end");
        }

        /// Let the one-second sync timer run `ticks` times on the scheduler clock.
        fn tick(&self, ticks: usize) {
            for _ in 0..ticks {
                self.platform
                    .advance_clock(std::time::Duration::from_millis(1_100));
                for _ in 0..4 {
                    self.platform.run_until_parked();
                    self.rt.block_on(self.rt.spawn_blocking(|| ())).unwrap();
                }
            }
        }

        fn with(&self, mut f: impl FnMut(&mut MobileShellView)) {
            (self.with_shell)(&mut f);
        }

        fn with_cx(&self, mut f: impl FnMut(&mut MobileShellView, &mut Context<MobileShellView>)) {
            (self.with_cx)(&mut f);
        }
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap()
    }

    /// Launch the shell on the stored workspace of `account`. `prepare` sees the workspace
    /// before the new session projects it, as a previous session left it.
    fn launch<T>(
        rt: &tokio::runtime::Runtime,
        dir: &Path,
        account: Account,
        actor: u64,
        prepare: impl FnOnce(&mut WorkspaceData),
        run: impl FnOnce(&Frames<'_>) -> T,
    ) -> T {
        let (store, session) = rt.block_on(async {
            let store = SqliteWorkspaceStore::open(dir, "workspace", account.server, WS)
                .await
                .unwrap();
            let session = store
                .load_workspace_session(
                    account.user,
                    actor,
                    HostKind::Native,
                    account.server,
                    URL,
                    300,
                )
                .await
                .unwrap();
            (Arc::new(store), session)
        });
        let host = SqliteSyncHost::new(
            store.clone(),
            Arc::new(Mutex::new(MemoryHostBridge::new(
                HostKind::Native,
                "cold-preview",
            ))),
            URL.into(),
            rt.handle().clone(),
        );
        let mut session = session;
        if account.cloud {
            // An offline launch of a cloud workspace: the peer of the host reaches no server.
            session.bind_document_peer(Box::new(OfflinePeer)).unwrap();
        }
        let mut bridge = MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12");
        let scope = if account.cloud {
            Scope::new(account.user, URL, WS)
        } else {
            Scope::new(LOCAL_USER_ID, "", WS)
        };
        let mut ws = WorkspaceData::empty(
            scope,
            WorkspaceSummary {
                id: WS.into(),
                name: "Cold".into(),
                doc_count: 0,
                is_cloud: account.cloud,
            },
            Locale::En,
        );
        prepare(&mut ws);
        state.workspace_store = vec![ws];
        state.active_workspace_idx = 0;
        // A host projects the stored workspace before it connects it, as a launch does.
        bridge.sync_into_state(&mut state, 300);
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let shell = app.update(|cx| {
            crate::register_mobile_fonts(cx).unwrap();
            cx.open_window(WindowOptions::default(), |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell
                        .connect_workspace(bridge, host, 300, |_| {}, cx)
                        .unwrap();
                    shell
                })
            })
            .unwrap()
        });
        let with_shell = |f: &mut dyn FnMut(&mut MobileShellView)| {
            app.update(|cx| {
                shell
                    .update(cx, |view, _, cx| {
                        f(view);
                        cx.notify();
                    })
                    .unwrap()
            });
        };
        let with_cx = |f: &mut dyn FnMut(&mut MobileShellView, &mut Context<MobileShellView>)| {
            app.update(|cx| shell.update(cx, |view, _, cx| f(view, cx)).unwrap());
        };
        let frames = Frames {
            rt,
            platform: &platform,
            with_shell: &with_shell,
            with_cx: &with_cx,
        };
        frames.settle();
        let out = run(&frames);
        rt.block_on(store.close());
        out
    }

    fn home_previews(shell: &mut MobileShellView) -> Vec<(String, String)> {
        let mut rows: Vec<_> = home_model(&mut shell.state)
            .recent
            .iter()
            .map(|row| (row.id.clone(), row.body_preview.clone()))
            .collect();
        rows.sort();
        rows
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mobile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn cold_launch_cards_show_reader_summaries_and_a_relaunch_shows_a_stored_edit() {
        for account in [LOCAL, CLOUD] {
            let rt = runtime();
            let dir = temp_dir(&format!("cold-preview-{}", account.server));
            let ids = seed(&rt, &dir, account, 11, 100, &[], |session| {
                [
                    create_page(session, "Paragraph", paragraph("Friday"), 200),
                    create_page(
                        session,
                        "Code",
                        BlockSpec::Code {
                            text: "let x = 1;".into(),
                            language: Some("rust".into()),
                            caption: "Example".into(),
                        },
                        210,
                    ),
                    create_page(
                        session,
                        "Image",
                        BlockSpec::Image {
                            source_id: "blob-1".into(),
                            caption: "Caption only".into(),
                            width: 100.0,
                            height: 100.0,
                            xywh: None,
                        },
                        220,
                    ),
                ]
            });
            let expected = |paragraph: &str| {
                let mut rows = vec![
                    (ids[0].clone(), paragraph.to_owned()),
                    (ids[1].clone(), "let x = 1;".to_owned()),
                    (ids[2].clone(), "Empty".to_owned()),
                ];
                rows.sort();
                rows
            };
            let read = |actor| {
                launch(
                    &rt,
                    &dir,
                    account,
                    actor,
                    |_| {},
                    |frames| {
                        let mut out = (Vec::new(), 0);
                        frames.with(|shell| {
                            out = (
                                home_previews(shell),
                                shell.state.work_stats().stored_preview_decodes,
                            );
                        });
                        out
                    },
                )
            };
            assert_eq!(read(12), (expected("Friday"), 3), "{}", account.server);
            // An edit that another launch stored shows after the next cold launch.
            seed(&rt, &dir, account, 13, 400, &ids[..1], |session| {
                append_block(session, &ids[0], "body-2", paragraph(" and Saturday"), 401);
            });
            assert_eq!(
                read(14),
                (expected("Friday and Saturday"), 3),
                "{}",
                account.server
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Sync ticks that store no page of the peer read nothing for the cards.
    #[test]
    fn idle_sync_ticks_read_no_card_summary() {
        let rt = runtime();
        let dir = temp_dir("idle-ticks");
        seed(&rt, &dir, LOCAL, 51, 100, &[], |session| {
            create_page(session, "Notes", paragraph("Friday"), 200)
        });
        let (before, after) = launch(
            &rt,
            &dir,
            LOCAL,
            52,
            |_| {},
            |frames| {
                let reads = || {
                    let mut reads = 0;
                    frames.with(|shell| reads = shell.state.work_stats().stored_preview_reads);
                    reads
                };
                let before = reads();
                frames.tick(5);
                (before, reads())
            },
        );
        assert!(before > 0);
        assert_eq!(after, before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The last tick checks a shown page while an older read of it runs: after the read, with no
    /// other frame or tick, the card shows the newest page.
    #[test]
    fn the_last_tick_during_a_read_still_shows_the_newest_page() {
        let rt = runtime();
        let dir = temp_dir("tick-race");
        let id = seed(&rt, &dir, LOCAL, 41, 100, &[], |session| {
            create_page(session, "Notes", paragraph("Friday"), 200)
        });
        let shown = launch(
            &rt,
            &dir,
            LOCAL,
            42,
            |_| {},
            |frames| {
                let (release, gate) = std::sync::mpsc::channel::<()>();
                let held = frames.rt.spawn_blocking(move || {
                    let _ = gate.recv();
                });
                // A tick write notice reads the page before the next write; its answer waits.
                frames.with_cx(|shell, cx| shell.recheck_preview_cards([id.clone()], cx));
                release.send(()).unwrap();
                frames.rt.block_on(held).unwrap();
                frames.rt.block_on(frames.rt.spawn_blocking(|| ())).unwrap();
                // Another writer stores a newer page, and the last tick checks it.
                seed(
                    &rt,
                    &dir,
                    LOCAL,
                    43,
                    400,
                    std::slice::from_ref(&id),
                    |session| {
                        append_block(session, &id, "body-2", paragraph(" and Saturday"), 401);
                    },
                );
                frames.with_cx(|shell, cx| shell.recheck_preview_cards([id.clone()], cx));
                frames.drain();
                let mut rows = Vec::new();
                frames.with(|shell| rows = home_previews(shell));
                rows
            },
        );
        assert_eq!(shown, vec![(id, "Friday and Saturday".to_owned())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_session_checks_a_summary_that_the_last_session_projected() {
        let rt = runtime();
        let dir = temp_dir("session-preview");
        let id = seed(&rt, &dir, LOCAL, 31, 100, &[], |session| {
            create_page(session, "Notes", paragraph("Friday"), 200)
        });
        // Another device changed the page after the last session projected it.
        seed(
            &rt,
            &dir,
            LOCAL,
            32,
            400,
            std::slice::from_ref(&id),
            |session| {
                append_block(session, &id, "body-2", paragraph(" and Saturday"), 401);
            },
        );
        let previews = launch(
            &rt,
            &dir,
            LOCAL,
            33,
            |ws| ws.previews.mark_live(&id),
            |frames| {
                let mut rows = Vec::new();
                frames.with(|shell| rows = home_previews(shell));
                rows
            },
        );
        assert_eq!(previews, vec![(id, "Friday and Saturday".to_owned())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_read_of_an_old_epoch_or_a_removed_page_changes_no_card() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-12");
        let ws = state.active_workspace_mut();
        let id = ws.docs()[0].id.clone();
        let page = |text: &str| StoredRead::Page {
            clock_ms: 1,
            text: text.to_owned(),
        };
        let epoch = ws.previews.epoch();
        for (case, show_id, read_epoch, doc, shown) in [
            ("current epoch", true, epoch, id.as_str(), 1),
            ("old epoch", true, epoch.wrapping_sub(1), id.as_str(), 0),
            ("removed page", true, epoch, "doc-removed", 0),
            ("unshown page", false, epoch, id.as_str(), 0),
        ] {
            if show_id {
                ws.previews.show(std::iter::once(id.clone()).collect());
            }
            let before = ws.doc(&id).unwrap().body_preview.clone();
            let changed =
                ws.apply_stored_reads(read_epoch, 0, vec![(doc.to_owned(), page(case))], 0.0);
            assert_eq!(changed, shown, "{case}");
            let after = &ws.doc(&id).unwrap().body_preview;
            assert_eq!(after == case, shown == 1, "{case}: {before} -> {after}");
            ws.previews.forget(&id);
        }
    }

    #[test]
    fn thousand_doc_explorer_scroll_decodes_only_the_cards_that_it_shows() {
        const DOCS: usize = 1000;
        let rt = runtime();
        let dir = temp_dir("cold-scroll");
        seed(&rt, &dir, LOCAL, 21, 100, &[], |session| {
            for i in 0..DOCS {
                create_page(
                    session,
                    &format!("Doc {i}"),
                    paragraph(&format!("Body {i}")),
                    200 + 2 * i as i64,
                );
            }
        });
        launch(
            &rt,
            &dir,
            LOCAL,
            22,
            |_| {},
            |frames| {
                let stats = || {
                    let mut out = None;
                    frames.with(|shell| {
                        let ws = shell.state.active_workspace();
                        let shown = ws
                            .docs()
                            .iter()
                            .filter(|d| !d.body_preview.is_empty())
                            .count() as u64;
                        out = Some((shell.state.work_stats(), shown, ws.docs().len()));
                    });
                    out.unwrap()
                };
                let (home, home_shown, docs) = stats();
                assert_eq!(docs, DOCS);
                assert!((1..=5).contains(&home.stored_preview_decodes), "{home:?}");
                assert_eq!(home_shown, home.stored_preview_decodes);

                frames.with(|shell| shell.state.switch_tab(MobileTab::Explorer, 0.0));
                frames.settle();
                let (top, top_shown, _) = stats();
                let top_new = top.stored_preview_decodes - home.stored_preview_decodes;
                assert!(
                    top_new > 0 && top_new <= top.explorer_mounted_rows,
                    "{top:?}"
                );

                // Frames without a new card read nothing.
                frames.settle();
                let (idle, idle_shown, _) = stats();
                assert_eq!(idle.stored_preview_decodes, top.stored_preview_decodes);
                assert_eq!(idle_shown, top_shown);

                // A slow read: the only blocking thread waits while the list scrolls fast. The
                // cards of each frame replace the waiting ones; once the read ends, the answers
                // alone start the reads of the last shown cards, without another frame.
                let (release, gate) = std::sync::mpsc::channel::<()>();
                let held = frames.rt.spawn_blocking(move || {
                    let _ = gate.recv();
                });
                frames.with_cx(|shell, cx| {
                    let shown = shell.state.active_workspace().previews.shown().clone();
                    shell.recheck_preview_cards(shown, cx);
                });
                for scroll_y in [3000.0, 6000.0, 9000.0, 12000.0] {
                    frames.with(|shell| shell.state.explorer_scroll_y = scroll_y);
                    frames.frame();
                }
                release.send(()).unwrap();
                frames.rt.block_on(held).unwrap();
                frames.drain();
                let (scrolled, scrolled_shown, _) = stats();
                let scroll_new = scrolled.stored_preview_decodes - idle.stored_preview_decodes;
                assert!(
                    scroll_new > 0
                        && scroll_new
                            <= crate::state::MAX_PREVIEW_READ_BATCH as u64
                                + scrolled.explorer_mounted_rows,
                    "{scrolled:?}"
                );
                assert_eq!(scrolled_shown, scrolled.stored_preview_decodes);
                frames.with(|shell| {
                    let ws = shell.state.active_workspace();
                    for id in ws.previews.shown() {
                        assert!(!ws.doc(id).unwrap().body_preview.is_empty(), "{id}");
                    }
                });

                // More waiting cards than one batch: the reads go on until every card has its
                // summary, without another frame.
                let mut many = Vec::new();
                frames.with(|shell| {
                    let ws = shell.state.active_workspace();
                    many = ws
                        .docs()
                        .iter()
                        .filter(|d| d.body_preview.is_empty())
                        .take(crate::state::MAX_PREVIEW_READ_BATCH + 8)
                        .map(|d| d.id.clone())
                        .collect();
                    for id in &many {
                        ws.want_preview(id);
                    }
                });
                frames.with_cx(|shell, cx| shell.show_preview_cards(cx));
                frames.drain();
                frames.with(|shell| {
                    let ws = shell.state.active_workspace();
                    for id in &many {
                        assert!(!ws.doc(id).unwrap().body_preview.is_empty(), "{id}");
                    }
                });
                let (end, _, _) = stats();
                assert!(end.stored_preview_decodes < (DOCS / 5) as u64, "{end:?}");
            },
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
