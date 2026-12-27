//! Scripted offscreen screenshots for `affine-mobile` (`mobile-harness shot`).

use std::{cell::RefCell, collections::BTreeMap, path::Path, rc::Rc};

use affine_client::{
    DirectKind, Origin, Scope, SqliteWorkspaceStore, space_sync::snapshot_blob_keys,
};
use affine_mobile::{
    Locale, MobileAppState, MobileSheet, MobileShellView, MobileTab, MobileWorkspaceBridge,
    WorkspaceData, WorkspaceSummary, seed_showcase_state, state::DocMode,
};
use affine_store::{directory::DocId, sqlite::BlobRecord};
use anyhow::{Context as _, Result, bail, ensure};
use blocksuite_playground_doc::read::BlockContent;
use serde::Deserialize;
use ui::{AnyWindowHandle, Edges, WindowInsets, px};
use ui_harness::{DumpFields, ShotConfig, ShotHost, ShotTarget, run_shot_cli};
use ui_tokens::ThemeMode;

use super::{MobileSession, start_session_with_view};

const DEFAULT_MOBILE_WIDTH: u32 = 390;
const DEFAULT_MOBILE_HEIGHT: u32 = 844;
const DEFAULT_MOBILE_SCALE: f32 = 2.0;
const DEFAULT_SHOWCASE_DATE: &str = "2026-11-25";
const SQLITE_CLIENT_ID: u64 = 1;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MobileHostConfig {
    theme: Option<String>,
    rtl: bool,
    locale: Option<String>,
    fixture: Option<String>,
    route: Option<String>,
    doc_id: Option<String>,
    /// Top and bottom safe area of the phone, for example `[47, 34]`.
    safe_area: Option<[f32; 2]>,
    /// Height of a docked software keyboard over the bottom edge, for example `334`.
    ime_bottom: Option<f32>,
    /// Turns on the `Enable Edgeless Editing` experimental setting.
    edgeless_editing: bool,
    /// Optional role override (`"reader"`) for the active document in harness shots.
    doc_role: Option<String>,
}

impl ShotHost for MobileSession {
    fn shot_target(&self) -> ShotTarget<'_> {
        ShotTarget {
            platform: self.platform.as_ref(),
            app: &self.app,
            window: AnyWindowHandle::from(self.window_handle),
            headless_win: &self.headless_win,
        }
    }

    fn with_dump_capture<T>(run: impl FnOnce() -> T) -> T {
        playground::with_database_snapshots(run)
    }

    fn annotate_snapshot(&self, snapshot: &mut ui::FrameSnapshot) {
        ui_kit::apply_snapshot_meta(snapshot);
    }

    fn dump_fields(&self, frame: &ui::FrameSnapshot) -> Result<DumpFields> {
        self.app.update(|cx| {
            self.window_handle.read_with(cx, |view, cx| {
                let mut fields = DumpFields::new();
                if let Some(editor) = view.page_editor() {
                    editor.read(cx).extend_dump_fields(
                        ui_harness::script::dump_element_bounds(frame),
                        &mut fields,
                    );
                }
                fields
            })
        })
    }
}

/// Runs `mobile-harness shot --script <batch.json> [--out-dir <dir>]`.
pub(crate) fn run_shot(args: &[String]) -> Result<()> {
    let failure = Rc::new(RefCell::new(None));
    let result = run_shot_cli(args, |config| open_mobile_session(config, failure.clone()));
    let error = failure.borrow_mut().take();
    error.map_or(result, Err)
}

fn resolve_viewport(config: &ShotConfig) -> (u32, u32, f32) {
    let def = ShotConfig::default();
    if config.width == def.width
        && config.height == def.height
        && (config.scale - def.scale).abs() < f32::EPSILON
    {
        (
            DEFAULT_MOBILE_WIDTH,
            DEFAULT_MOBILE_HEIGHT,
            DEFAULT_MOBILE_SCALE,
        )
    } else {
        (config.width, config.height, config.scale)
    }
}

fn parse_theme(theme: Option<&str>) -> Result<ThemeMode> {
    match theme.unwrap_or("light").to_ascii_lowercase().as_str() {
        "light" => Ok(ThemeMode::Light),
        "dark" => Ok(ThemeMode::Dark),
        other => bail!("unknown theme `{other}`; expected `light` or `dark`"),
    }
}

fn parse_locale(locale: Option<&str>, rtl: bool) -> Result<Locale> {
    match locale.unwrap_or("en") {
        "rtl" => Ok(Locale::Fa),
        raw => match Locale::parse_exact(raw) {
            Some(Locale::En) if rtl => Ok(Locale::Fa),
            Some(locale) => Ok(locale),
            None => bail!(
                "unknown locale `{raw}`; expected a language tag such as `en`, `zh-Hans`, `ar`, or `fa`"
            ),
        },
    }
}

fn parse_sheet(name: &str) -> Result<(MobileSheet, bool)> {
    let key: String = name
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect();
    let sheet = match key.as_str() {
        "workspaceselector" => (MobileSheet::WorkspaceSelector, false),
        "docactions" => (MobileSheet::DocActions, true),
        "explorerdocactions" => (MobileSheet::ExplorerDocActions, false),
        "explorermenu" => (MobileSheet::ExplorerMenu, false),
        "locationandtrail" => (MobileSheet::LocationAndTrail, true),
        "confirmdeletedoc" => (MobileSheet::ConfirmDeleteDoc, true),
        "confirmtrashdoc" => (MobileSheet::ConfirmTrashDoc, true),
        "toc" => (MobileSheet::Toc, true),
        "journalconflicts" => (MobileSheet::JournalConflicts, false),
        "journalconflictops" => (MobileSheet::JournalConflictOps, false),
        "appearancepicker" => (MobileSheet::AppearancePicker, false),
        "fontstylepicker" => (MobileSheet::FontStylePicker, false),
        "languagepicker" => (MobileSheet::LanguagePicker, false),
        "experimental" => (MobileSheet::Experimental, false),
        "docinfo" => (MobileSheet::DocInfo, true),
        "signin" => (MobileSheet::SignIn, false),
        "addserver" => (MobileSheet::AddServer, false),
        "account" => (MobileSheet::Account, false),
        "confirmsignout" => (MobileSheet::ConfirmSignOut, false),
        "enablecloud" => (MobileSheet::EnableCloud, false),
        "members" => (MobileSheet::Members, false),
        "inviteaccept" => (MobileSheet::InviteAccept, false),
        "share" => (MobileSheet::Share, true),
        "history" => (MobileSheet::History, true),
        "export" => (MobileSheet::Export, true),
        "comments" => (MobileSheet::Comments, true),
        "notifications" => (MobileSheet::Notifications, false),
        "journalactivity" => (MobileSheet::JournalActivity, false),
        _ => bail!("unknown sheet `{name}`"),
    };
    Ok(sheet)
}

fn default_doc_id(state: &MobileAppState, requested: Option<&str>) -> Result<String> {
    if let Some(id) = requested {
        return Ok(id.to_string());
    }
    let ws = state.active_workspace();
    if let Some(doc) = ws.docs().iter().find(|d| !d.trashed) {
        return Ok(doc.id.clone());
    }
    ws.docs()
        .first()
        .map(|d| d.id.clone())
        .context("active workspace has no documents")
}

fn apply_route(state: &mut MobileAppState, route: &str, doc_id: Option<&str>) -> Result<()> {
    match route {
        "home" => state.switch_tab(MobileTab::Home, 0.0),
        "explorer" | "all" | "all_docs" => state.switch_tab(MobileTab::Explorer, 0.0),
        "journals" => state.switch_tab(MobileTab::Journals, 0.0),
        "search" => state.switch_tab(MobileTab::Search, 0.0),
        "settings" => state.open_settings(),
        "page" => {
            let id = default_doc_id(state, doc_id)?;
            state.open_doc(&id, Origin::Direct(DirectKind::Home));
            state.set_page_view_mode(&id, DocMode::Page, 0.0);
        }
        "edgeless" => {
            let id = default_doc_id(state, doc_id)?;
            state.open_doc(&id, Origin::Direct(DirectKind::Home));
            state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
        }
        other if other.starts_with("sheet:") => {
            let name = &other["sheet:".len()..];
            let (sheet, needs_doc) = parse_sheet(name)?;
            if needs_doc {
                let id = default_doc_id(state, doc_id)?;
                state.open_doc(&id, Origin::Direct(DirectKind::Home));
            }
            state.open_sheet(sheet, 0.0);
            state.settle_animations(1_000.0);
        }
        other => bail!(
            "unknown mobile route `{other}`; expected `home`, `explorer`, `journals`, `search`, `page`, `edgeless`, `settings`, or `sheet:<name>`"
        ),
    }
    Ok(())
}

struct ReadOnlyFixture {
    runtime: tokio::runtime::Runtime,
    store: SqliteWorkspaceStore,
}

impl ReadOnlyFixture {
    fn open(path: &Path) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let store = runtime.block_on(SqliteWorkspaceStore::open_existing_file(path))?;
        Ok(Self { runtime, store })
    }

    fn mount(
        &self,
        state: &mut MobileAppState,
        route: &str,
        requested: Option<&str>,
    ) -> Result<MobileWorkspaceBridge> {
        let space_id = self.store.space_id();
        let session = self.runtime.block_on(self.store.load_workspace_session(
            affine_store::LOCAL_USER_ID,
            SQLITE_CLIENT_ID,
            affine_client::HostKind::Native,
            "local",
            affine_client::official_cloud_base_url(
                affine_client::PlatformKind::Ios,
                affine_client::BuildChannel::Stable,
            ),
            0,
        ))?;
        state.workspace_store = vec![WorkspaceData::empty(
            Scope::new(affine_store::LOCAL_USER_ID, "local", space_id),
            WorkspaceSummary {
                id: space_id.to_owned(),
                name: space_id.to_owned(),
                doc_count: 0,
                is_cloud: false,
            },
            state.locale(),
        )];
        state.cloud.local_write_fenced_ws_id = Some(space_id.to_owned());

        let mut bridge = MobileWorkspaceBridge::new(session);
        bridge.sync_into_state(state, 0);
        apply_route(state, route, requested)?;
        let shown = state.page_doc_id().map(str::to_owned);
        if let Some(id) = requested.or(shown.as_deref()) {
            let blobs = self.hydrate(&mut bridge, id)?;
            if shown.is_none() {
                let update = bridge
                    .session()
                    .doc_update_v1(id)
                    .with_context(|| format!("Cannot cache document `{id}`."))?;
                state.active_workspace_mut().set_doc_crdt_update(id, update);
            }
            for (key, blob) in blobs {
                state
                    .active_workspace_mut()
                    .put_local_blob(&key, &blob.mime, blob.data);
            }
        }
        if let Some(id) = shown {
            bridge.sync_into_state(state, 0);
            check_cached(state, &id)?;
        }
        Ok(bridge)
    }

    fn hydrate(
        &self,
        bridge: &mut MobileWorkspaceBridge,
        doc_id: &str,
    ) -> Result<BTreeMap<String, BlobRecord>> {
        let space_id = self.store.space_id();
        let id = DocId::new(doc_id)?;
        ensure!(
            bridge
                .session()
                .directory()
                .lock_directory()
                .get_doc(&id)?
                .is_some_and(|entry| !entry.trashed),
            "Document `{doc_id}` is not visible in workspace `{space_id}`."
        );
        self.runtime
            .block_on(async {
                let page = self
                    .store
                    .open_or_hydrate_document(bridge.session_mut(), doc_id, 0)
                    .await?;
                let snapshot = page.read_page_snapshot()?;
                ensure!(
                    snapshot
                        .root
                        .as_ref()
                        .is_some_and(|root| matches!(root.content, BlockContent::Page { .. })),
                    "Document `{doc_id}` has no page root."
                );
                let keys: Vec<_> = snapshot_blob_keys(&snapshot).into_iter().collect();
                Ok(self.store.storage().get_blobs_batch(&keys).await?)
            })
            .with_context(|| {
                format!("Cannot load document `{doc_id}` from workspace `{space_id}`.")
            })
    }

    fn hydrate_shown(&self, view: &mut MobileShellView, id: &str) -> Result<bool> {
        let state = view.state_mut();
        ensure!(
            state.active_workspace_id() == self.store.space_id(),
            "The shown workspace does not match the SQLite file."
        );
        if state.active_workspace().doc_crdt_updates().contains_key(id) {
            view.workspace_bridge_mut()
                .context("The workspace is closed.")?
                .session_mut()
                .open_document(id)?;
            return Ok(false);
        }
        let mut bridge = view
            .take_workspace_bridge(0)
            .context("The workspace is closed.")??;
        let blobs = self.hydrate(&mut bridge, id)?;
        view.attach_workspace_bridge(bridge, 0)?;
        let state = view.state_mut();
        check_cached(state, id)?;
        for (key, blob) in blobs {
            state
                .active_workspace_mut()
                .put_local_blob(&key, &blob.mime, blob.data);
        }
        Ok(true)
    }
}

impl Drop for ReadOnlyFixture {
    fn drop(&mut self) {
        self.runtime.block_on(self.store.storage().close());
    }
}

fn check_cached(state: &MobileAppState, doc_id: &str) -> Result<()> {
    ensure!(
        state
            .active_workspace()
            .doc_crdt_updates()
            .contains_key(doc_id),
        "Cannot cache document `{doc_id}`."
    );
    Ok(())
}

fn load_fixture(
    host: &MobileHostConfig,
) -> Result<(
    MobileAppState,
    Option<(ReadOnlyFixture, MobileWorkspaceBridge)>,
)> {
    let theme = parse_theme(host.theme.as_deref())?;
    let locale = parse_locale(host.locale.as_deref(), host.rtl)?;
    let mut state = seed_showcase_state(locale, theme, DEFAULT_SHOWCASE_DATE);
    state.settings.enable_mobile_edgeless_editing = host.edgeless_editing;
    let route = host.route.as_deref().unwrap_or("home");
    let requested = host.doc_id.as_deref();
    let bridge = match host.fixture.as_deref().unwrap_or("showcase") {
        "showcase" => {
            apply_route(&mut state, route, requested)?;
            None
        }
        other if other.starts_with("sqlite:") => {
            let path = Path::new(&other["sqlite:".len()..]);
            let reader = ReadOnlyFixture::open(path)?;
            let bridge = reader.mount(&mut state, route, requested)?;
            Some((reader, bridge))
        }
        other => bail!("unknown fixture `{other}`; expected `showcase` or `sqlite:<path>`"),
    };
    Ok((state, bridge))
}

fn open_mobile_session(
    config: &ShotConfig,
    failure: Rc<RefCell<Option<anyhow::Error>>>,
) -> Result<MobileSession> {
    let host_value = serde_json::Value::Object(config.host.clone());
    let host: MobileHostConfig =
        serde_json::from_value(host_value).context("parsing mobile shot config.host")?;
    let (mut state, fixture) = load_fixture(&host)?;
    if host.doc_role.as_deref() == Some("reader")
        && let Some(id) = state.page_doc_id().map(str::to_owned)
    {
        state
            .active_workspace_mut()
            .set_doc_role(&id, affine_mobile::state::DocRole::Reader);
    }
    let (reader, bridge) = match fixture {
        Some((reader, bridge)) => (Some(reader), Some(bridge)),
        None => (None, None),
    };
    let mut shown_doc = state.page_doc_id().map(str::to_owned);
    let (width, height, scale) = resolve_viewport(config);
    let session = start_session_with_view(width, height, scale, move |cx| match bridge {
        Some(bridge) => MobileShellView::with_workspace_bridge(state, bridge, cx),
        None => MobileShellView::new(state, cx),
    })?;
    if let Some(reader) = reader {
        session.app.update(|cx| {
            session.window_handle.update(cx, |_, window, cx| {
                // Read the page after input changes the route and before the next frame.
                window
                    .observe(&cx.entity(), cx, move |entity, window, cx| {
                        let loaded = entity.update(cx, |view, cx| {
                            let next = view.state_mut().page_doc_id();
                            if next == shown_doc.as_deref() {
                                return Ok(());
                            }
                            shown_doc = next.map(str::to_owned);
                            if let Some(id) = &shown_doc
                                && reader.hydrate_shown(view, id)?
                            {
                                cx.notify();
                            }
                            Ok::<_, anyhow::Error>(())
                        });
                        if let Err(error) = loaded {
                            failure.replace(Some(error));
                            window.remove_window();
                        }
                    })
                    .detach();
            })
        })?;
    }
    if host.safe_area.is_some() || host.ime_bottom.is_some() {
        let [top, bottom] = host.safe_area.unwrap_or_default();
        session.update_view(|view, _| {
            view.set_insets_override(Some(WindowInsets {
                safe_area: Edges {
                    top: px(top),
                    bottom: px(bottom),
                    ..Edges::default()
                },
                ime: Edges {
                    bottom: px(host.ime_bottom.unwrap_or_default()),
                    ..Edges::default()
                },
                ..WindowInsets::default()
            }));
        })?;
    }
    session.platform.run_until_parked();
    session.frame()?;
    session.platform.run_until_parked();
    session.frame()?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_defaults_to_mobile_390x844_at_2x() {
        assert_eq!(resolve_viewport(&ShotConfig::default()), (390, 844, 2.0));
        let custom = ShotConfig {
            width: 430,
            height: 932,
            scale: 3.0,
            host: serde_json::Map::new(),
        };
        assert_eq!(resolve_viewport(&custom), (430, 932, 3.0));
    }

    #[test]
    fn routes_and_sheets_validate_and_reject_unknown_values() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, DEFAULT_SHOWCASE_DATE);
        for route in [
            "home",
            "explorer",
            "journals",
            "search",
            "page",
            "edgeless",
            "settings",
            "sheet:doc_info",
            "sheet:workspace-selector",
        ] {
            apply_route(&mut state, route, None).unwrap_or_else(|e| panic!("{route}: {e}"));
        }
        assert!(apply_route(&mut state, "unknown-route", None).is_err());
        assert!(apply_route(&mut state, "sheet:nonexistent", None).is_err());
        assert!(parse_theme(Some("sepia")).is_err());
        assert!(parse_locale(Some("xx"), false).is_err());
        assert!(
            load_fixture(&MobileHostConfig {
                fixture: Some("memory:bad".into()),
                ..MobileHostConfig::default()
            })
            .is_err()
        );
    }
}

#[cfg(test)]
mod sqlite_fixture {
    use std::path::Path;

    use affine_store::{
        LOCAL_USER_ID,
        blob::compute_blob_key,
        sqlite::{DocRecord, SetBlob, SqliteDocStorage, millis_to_naive_utc},
        workspace_db::{PageIdSource, WorkspaceDb},
    };
    use anyhow::Result;
    use blocksuite_playground_doc::{
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };

    pub(super) const SPACE: &str = "fixture-workspace";
    pub(super) const FIRST: &str = "fixture-first";
    pub(super) const TARGET: &str = "fixture-second";
    pub(super) const TITLE: &str = "Field notes";
    pub(super) const BODY: &str = "A paragraph from the stored update.";
    pub(super) const ATTACHMENT: &str = "field-notes.txt";
    pub(super) const BYTES: &[u8] = b"Synthetic attachment for the SQLite fixture.\n";

    #[derive(Clone, Copy)]
    pub(super) enum Target {
        Page,
        Missing,
        Rootless,
    }

    pub(super) async fn seed(path: &Path, target: Target) -> Result<SqliteDocStorage> {
        let storage = SqliteDocStorage::new(path.to_string_lossy().into_owned());
        storage.connect().await?;
        storage.set_space_id(SPACE).await?;

        let mut workspace = WorkspaceDb::new(SPACE, LOCAL_USER_ID, 41);
        workspace.initialize_meta()?;
        let now = 1_700_000_000_000;
        for (id, title) in [(FIRST, "First page"), (TARGET, TITLE)] {
            workspace.create_page(PageIdSource::Explicit(id), title, now)?;
        }
        storage
            .push_updates_batch(&workspace.drain_pending_updates(), None, now)
            .await?;

        for (id, title) in [(FIRST, "First page"), (TARGET, TITLE)] {
            if id == TARGET && matches!(target, Target::Missing) {
                continue;
            }
            let mut page = PageDocSession::new(id, 42)?;
            if id != TARGET || matches!(target, Target::Page) {
                page.add_block(
                    "page-root",
                    BlockSpec::Page {
                        title: title.into(),
                    },
                    None,
                    None,
                    1,
                )?;
                page.add_block(
                    "page-note",
                    BlockSpec::Note { xywh: None },
                    Some("page-root"),
                    None,
                    1,
                )?;
            }
            storage
                .set_doc_snapshot(&DocRecord {
                    doc_id: id.into(),
                    bin: page.encode_update_v1()?,
                    timestamp: millis_to_naive_utc(now),
                })
                .await?;

            if id == TARGET && matches!(target, Target::Page) {
                let key = compute_blob_key(BYTES);
                let baseline = page.encode_state_vector_v1()?;
                page.add_block(
                    "stored-paragraph",
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: BODY.into(),
                    },
                    Some("page-note"),
                    None,
                    2,
                )?;
                page.add_block(
                    "stored-attachment",
                    BlockSpec::Attachment {
                        name: ATTACHMENT.into(),
                        size: BYTES.len() as i64,
                        mime_type: "text/plain".into(),
                        source_id: key.clone(),
                        caption: String::new(),
                        embed: false,
                    },
                    Some("page-note"),
                    None,
                    2,
                )?;
                storage
                    .push_update(id, page.encode_diff_v1(&baseline)?, now + 1)
                    .await?;
                storage
                    .set_blob(SetBlob {
                        key,
                        data: BYTES.to_vec(),
                        mime: "text/plain".into(),
                    })
                    .await?;
            }
        }
        Ok(storage)
    }
}

#[cfg(test)]
mod sqlite_tests {
    use std::{
        cell::RefCell,
        fs,
        path::PathBuf,
        rc::Rc,
        sync::atomic::{AtomicU32, Ordering},
    };

    use affine_client::{DirectKind, Origin};
    use affine_mobile::MobileRoute;
    use affine_store::blob::compute_blob_key;
    use blocksuite_playground_doc::session::PageDocSession;
    use serde_json::json;
    use ui_harness::{ShotStep, run_steps};

    use super::{
        BlockContent, MobileHostConfig, MobileSession, MobileSheet, ShotConfig, ShotHost as _,
        load_fixture, open_mobile_session, run_shot,
        sqlite_fixture::{ATTACHMENT, BODY, BYTES, FIRST, SPACE, TARGET, TITLE, Target, seed},
    };

    struct FixtureDir(PathBuf);

    impl FixtureDir {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("mobile-shot-{}-{id}", std::process::id()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.join("copy.affine")
        }
    }

    impl Drop for FixtureDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn click(session: &MobileSession, dir: &FixtureDir, id: &str) {
        let step: ShotStep = serde_json::from_value(json!({"op": "click_id", "id": id})).unwrap();
        run_steps(
            &session.shot_target(),
            &[step, ShotStep::AdvanceMs { ms: 500, fps: 60 }],
            &dir.0,
        )
        .unwrap();
    }

    fn assert_target(session: &MobileSession) {
        session.update_state(|state| {
            assert_eq!(state.active_workspace_id(), SPACE);
            assert_eq!(state.page_doc_id(), Some(TARGET));
            assert!(state.page_readonly(TARGET));
            assert_eq!(state.doc_by_id(TARGET).unwrap().title, TITLE);
            let ws = state.active_workspace();
            let mut page = PageDocSession::new(TARGET, 43).unwrap();
            page.apply_remote_update_v1(&ws.doc_crdt_updates()[TARGET]).unwrap();
            let snapshot = page.read_page_snapshot().unwrap();
            assert_eq!(snapshot.title(), TITLE);
            let paragraph = snapshot.block("stored-paragraph").unwrap();
            assert!(matches!(&paragraph.content, BlockContent::Paragraph { text, .. } if text.plain == BODY));
            let key = compute_blob_key(BYTES);
            let attachment = snapshot.block("stored-attachment").unwrap();
            let BlockContent::Attachment { name, source_id, .. } = &attachment.content else {
                panic!("The stored block is not an attachment.");
            };
            assert_eq!(name, ATTACHMENT);
            assert_eq!(source_id, &key);
            assert_eq!(ws.local_blobs()[&key].bytes.as_slice(), BYTES);
        }).unwrap();
        let frame = session.frame().unwrap();
        assert!(frame.elements.contains_key("page.block.stored-paragraph"));
        assert!(frame.elements.contains_key("page.block.stored-attachment"));
    }

    #[test]
    fn sqlite_shot_displays_the_second_page_from_wal_and_opens_and_closes_its_menu() {
        let dir = FixtureDir::new();
        let path = dir.path();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let writer = runtime.block_on(seed(&path, Target::Page)).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
        let wal = path.with_file_name("copy.affine-wal");
        let db_before = fs::read(&path).unwrap();
        let wal_before = fs::read(&wal).unwrap();
        assert!(!wal_before.is_empty());
        let fixture = format!("sqlite:{}", path.display());
        for (route, doc_id) in [
            ("page", Some(TARGET)),
            ("page", Some(FIRST)),
            ("explorer", None),
        ] {
            let mut config = ShotConfig::default();
            config.host.insert("fixture".into(), json!(fixture));
            config.host.insert("route".into(), json!(route));
            if let Some(doc_id) = doc_id {
                config.host.insert("doc_id".into(), json!(doc_id));
            }
            let failure = Rc::new(RefCell::new(None));
            let session = open_mobile_session(&config, failure.clone()).unwrap();
            if doc_id == Some(FIRST) {
                session
                    .update_state(|state| {
                        assert_eq!(state.page_doc_id(), Some(FIRST));
                        assert!(
                            !state
                                .active_workspace()
                                .doc_crdt_updates()
                                .contains_key(TARGET)
                        );
                        assert!(state.active_workspace().local_blobs().is_empty());
                    })
                    .unwrap();
                click(&session, &dir, "mobile.page.back_btn");
                session
                    .update_state(|state| assert_eq!(state.route, MobileRoute::Home))
                    .unwrap();
                click(&session, &dir, "mobile.home.doc.fixture-second");
                session
                    .update_state(|state| {
                        let entry = state.active_workspace().history.current().unwrap();
                        assert_eq!(entry.origin, Origin::Direct(DirectKind::Home));
                    })
                    .unwrap();
            }
            if route == "explorer" {
                let row = format!("mobile.explorer.doc.{}:{SPACE}{TARGET}", SPACE.len());
                click(&session, &dir, &row);
            }
            assert!(failure.borrow().is_none());
            assert_target(&session);

            let attachment = "page.block.stored-attachment.attachment_card";
            assert!(!session.frame().unwrap().elements[attachment].focused);
            click(&session, &dir, attachment);
            let picked = session.frame().unwrap();
            assert!(picked.elements[attachment].focused);
            assert!(
                !picked
                    .elements
                    .contains_key("overlay.attachment_toolbar.download")
            );

            let menu_action = "mobile.sheet.doc_action.mode.page";
            assert!(!session.frame().unwrap().elements.contains_key(menu_action));
            click(&session, &dir, "mobile.page.more_btn");
            let open = session.frame().unwrap();
            assert!(open.elements[menu_action].interactive);
            assert!(open.elements["mobile.sheet.doc_action.view_info"].interactive);
            assert!(open.elements.contains_key("mobile.sheet.doc_action.trash"));
            assert!(!open.elements["mobile.sheet.doc_action.trash"].interactive);
            click(&session, &dir, "mobile.sheet.doc_action.trash");
            session
                .update_state(|state| {
                    assert_eq!(state.active_sheet, MobileSheet::DocActions);
                    assert!(!state.doc_by_id(TARGET).unwrap().trashed);
                })
                .unwrap();
            click(&session, &dir, menu_action);
            session
                .update_state(|state| assert_eq!(state.active_sheet, MobileSheet::None))
                .unwrap();
            assert!(!session.frame().unwrap().elements.contains_key(menu_action));
        }
        assert_eq!(fs::read(&path).unwrap(), db_before);
        assert_eq!(fs::read(wal).unwrap(), wal_before);
        for (route, sheet) in [
            ("page", MobileSheet::None),
            ("sheet:doc-actions", MobileSheet::DocActions),
        ] {
            let (state, _) = load_fixture(&MobileHostConfig {
                fixture: Some(fixture.clone()),
                route: Some(route.into()),
                ..Default::default()
            })
            .unwrap();
            assert_eq!(state.page_doc_id(), Some(FIRST));
            assert_eq!(state.active_sheet, sheet);
            assert!(
                state
                    .active_workspace()
                    .doc_crdt_updates()
                    .contains_key(FIRST)
            );
        }
        runtime.block_on(writer.close());
    }

    #[test]
    fn sqlite_shot_rejects_pages_outside_the_directory_and_pages_without_a_root() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (target, doc_id, error) in [
            (Target::Page, "doc-arch", "is not visible in workspace"),
            (Target::Missing, TARGET, "Cannot load document"),
            (Target::Rootless, TARGET, "Cannot load document"),
        ] {
            let dir = FixtureDir::new();
            let path = dir.path();
            let writer = runtime.block_on(seed(&path, target)).unwrap();
            let result = load_fixture(&MobileHostConfig {
                fixture: Some(format!("sqlite:{}", path.display())),
                route: Some("page".into()),
                doc_id: Some(doc_id.into()),
                ..Default::default()
            });
            let err = format!("{:#}", result.err().unwrap());
            assert!(err.contains(error), "{err}");
            if matches!(target, Target::Missing | Target::Rootless) {
                let script = dir.0.join("navigation.json");
                let batch = json!({
                    "config": {"host": {"fixture": format!("sqlite:{}", path.display()), "route": "home"}},
                    "steps": [
                        {"op": "click_id", "id": "mobile.home.doc.fixture-first"},
                        {"op": "dump_ids", "out": "first.json"},
                        {"op": "click_id", "id": "mobile.page.back_btn"},
                        {"op": "click_id", "id": "mobile.home.doc.fixture-second"},
                        {"op": "shot", "out": "invalid.png"}
                    ]
                });
                fs::write(&script, batch.to_string()).unwrap();
                let error = run_shot(&["--script".into(), script.to_string_lossy().into_owned()])
                    .unwrap_err();
                assert!(format!("{error:#}").contains("Cannot load document `fixture-second`"));
                assert!(dir.0.join("first.json").is_file());
                assert!(!dir.0.join("invalid.png").exists());
            }
            runtime.block_on(writer.close());
        }
    }
}
