//! Start-up of the native desktop app that does not depend on the windowing platform.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use affine_client::{WorkspaceSession, onboarding::ONBOARDING_ZIP_BYTES};
use affine_desktop::{
    DesktopAppState, DesktopRoute, DesktopShellView, DocViewMode, WebDesktopMountOptions,
    WorkspaceBootstrap,
    cloud::{WorkspaceLinkDestination, WorkspaceLinkRoute},
};
use affine_store::directory::DocMode;
use anyhow::Result;
use futures::{StreamExt as _, channel::mpsc};
use ui_tokens::ThemeMode;

use crate::{
    compat_electron_storage::prepare_all,
    deep_link::{DeepLink, LinkRoute, WorkspaceTarget},
    local_host::{HostClock, workspace_registry},
    session_pool::WorkspaceSessionPool,
};

/// What the command line asks for.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub data_dir: Option<PathBuf>,
    pub link: Option<DeepLink>,
}

impl LaunchArgs {
    /// Parse `--data-dir <path>` and the first `affine://` link.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Self {
        let args: Vec<String> = args.into_iter().collect();
        let data_dir = args
            .windows(2)
            .find(|pair| pair[0] == "--data-dir")
            .map(|pair| PathBuf::from(&pair[1]));
        Self {
            data_dir,
            link: DeepLink::from_args(args),
        }
    }
}

/// The data directory of the app: `~/Library/Application Support/AFFiNE Native` on macOS,
/// `$XDG_DATA_HOME/affine-native` or `~/.local/share/affine-native` elsewhere.
pub fn default_data_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|home| home.join("Library/Application Support/AFFiNE Native"));
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".local/share")))
        .map(|dir| dir.join("affine-native"))
}

/// The date of `now_ms` in the system time zone, as `YYYY-MM-DD`.
pub fn local_date(now_ms: i64) -> String {
    let offset_s = jiff::Timestamp::from_millisecond(now_ms).map_or(0, |time| {
        jiff::tz::TimeZone::system().to_offset(time).seconds()
    });
    civil_date((now_ms.div_euclid(1000) + i64::from(offset_s)).div_euclid(86_400))
}

/// The proleptic Gregorian date of `days` after 1970-01-01.
fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// A window of the started app before it has its shell.
pub struct Boot {
    pool: Rc<WorkspaceSessionPool>,
    options: WebDesktopMountOptions,
    pub state: DesktopAppState,
    sessions: Vec<(String, WorkspaceSession)>,
    link: Option<WorkspaceTarget>,
    now_ms: i64,
    mark_first_open: bool,
    embedded_onboarding: bool,
}

/// A window of the running app. The pool holds the data directory lock until it drops.
pub struct Running {
    pub pool: Rc<WorkspaceSessionPool>,
    pub window: u64,
}

/// Lock `data_dir` and read its local workspaces for the first window. The shell starts in
/// the workspace of `link`, else on the route that the app showed last.
pub fn boot(
    data_dir: &Path,
    link: Option<&WorkspaceTarget>,
    theme: ThemeMode,
    clock: HostClock,
) -> Result<Boot> {
    WorkspaceSessionPool::open(data_dir, &[], clock)?.boot(link, theme)
}

impl WorkspaceSessionPool {
    /// Save the open windows and read the local workspaces for a new window.
    pub fn boot(self: &Rc<Self>, link: Option<&WorkspaceTarget>, theme: ThemeMode) -> Result<Boot> {
        self.boot_with_bootstrap(
            link,
            theme,
            WorkspaceBootstrap::Onboarding(ONBOARDING_ZIP_BYTES),
        )
    }

    #[cfg(test)]
    pub(crate) fn boot_showcase(
        self: &Rc<Self>,
        link: Option<&WorkspaceTarget>,
        theme: ThemeMode,
    ) -> Result<Boot> {
        self.boot_with_bootstrap(link, theme, WorkspaceBootstrap::Showcase)
    }

    fn boot_with_bootstrap(
        self: &Rc<Self>,
        link: Option<&WorkspaceTarget>,
        theme: ThemeMode,
        bootstrap: WorkspaceBootstrap<'_>,
    ) -> Result<Boot> {
        self.save()?;
        let now_ms = (self.clock)();
        let mut stored = self.store.load_for_boot()?;
        let mut options = WebDesktopMountOptions {
            theme,
            today_date: local_date(now_ms),
            saved_tabs: self.store.saved_tabs(),
            ..Default::default()
        };
        let set_route = |options: &mut WebDesktopMountOptions,
                         stored: &affine_desktop::StoredWorkspaces| {
            if let Some(target) = link.filter(|target| stored.contains_key(&target.workspace_id)) {
                options.initial_workspace_id = Some(target.workspace_id.clone());
                options.initial_doc_id = None;
            } else {
                let (workspace, doc) = self.store.route().unzip();
                options.initial_workspace_id = workspace;
                options.initial_doc_id = doc.flatten();
            }
        };
        set_route(&mut options, &stored);
        let is_first_open = self.store.is_first_open();
        let (state, sessions) = match options.build_state_with_bootstrap(
            Some(&stored),
            now_ms,
            bootstrap,
            is_first_open,
        ) {
            Ok(ready) => ready,
            Err(error) => {
                // Find which workspace the shell could not decode. Keep the other workspaces.
                let mut isolated = false;
                for (id, docs) in &stored {
                    if id == affine_desktop::LOCAL_REGISTRY_WORKSPACE_ID {
                        continue;
                    }
                    let mut single = workspace_registry(id, "Local workspace")?;
                    single.insert(id.clone(), docs.clone());
                    if let Err(error) =
                        DesktopAppState::open_local(&single, theme, &options.today_date, now_ms)
                    {
                        self.store.quarantine(id, &error);
                        isolated = true;
                    }
                }
                if !isolated {
                    return Err(error);
                }
                stored = self.store.load_for_boot()?;
                set_route(&mut options, &stored);
                options.build_state_with_bootstrap(
                    Some(&stored),
                    now_ms,
                    bootstrap,
                    is_first_open,
                )?
            }
        };
        Ok(Boot {
            pool: self.clone(),
            options,
            state,
            sessions,
            link: link.cloned(),
            now_ms,
            mark_first_open: is_first_open,
            embedded_onboarding: matches!(bootstrap, WorkspaceBootstrap::Onboarding(_)),
        })
    }

    fn start_electron_import(self: &Rc<Self>, cx: &ui::Context<DesktopShellView>) {
        let dirs = self.electron_dirs.take();
        if dirs.is_empty() {
            return;
        }
        let pool = Rc::downgrade(self);
        cx.spawn(async move |_, cx| {
            let Some(owner) = pool.upgrade() else { return };
            let mut showed_error = !owner.store.quarantined_workspaces().is_empty();
            let (send, mut received) = mpsc::channel(0);
            owner.store.runtime_handle().spawn(prepare_all(
                owner.store.data_dir().to_owned(),
                dirs,
                owner.store.known_workspaces(),
                (owner.clock)(),
                send,
            ));
            drop(owner);
            while let Some(result) = received.next().await {
                let Some(owner) = pool.upgrade() else { return };
                let result =
                    result.and_then(|import| cx.update(|cx| owner.publish_import(import, cx)));
                if let Err(error) = result {
                    eprintln!("AFFiNE could not import an Electron workspace: {error:#}");
                    if !showed_error {
                        cx.update(|cx| owner.show_import_error(cx));
                        showed_error = true;
                    }
                }
            }
            if let Some(owner) = pool.upgrade() {
                owner.finish_electron_import_links();
            }
        })
        .detach();
    }
}

impl Boot {
    /// Build the shell, make the pool write its workspaces, and open the link.
    pub fn mount(mut self, cx: &mut ui::Context<DesktopShellView>) -> (DesktopShellView, Running) {
        self.state.store.start_local_workspace_ids();
        // Bind the app-wide history before any shell opens a picker.
        DesktopShellView::bind_recent_icon_file(
            cx,
            self.pool.store.data_dir().join("icon-recents"),
        );
        let mut shell = self.options.mount_shell(self.state, cx);
        if self.embedded_onboarding {
            shell.enable_embedded_onboarding();
        }
        shell.set_clock(self.pool.clock.clone(), cx);
        if self.pool.window_count() == 0 {
            affine_desktop::sidebar::import_workspace::set_import_workspace_port(
                cx,
                Rc::new(crate::backup_archive::file_import::NativeWorkspaceImport(
                    Rc::downgrade(&self.pool),
                )),
            );
        }
        let (window, store) = self.pool.window_store();
        let workspaces = shell.bind_local_workspaces(self.sessions, store.clone(), self.now_ms, cx);
        if self.mark_first_open {
            let _ = self.pool.store.mark_first_open_completed();
        }
        if let Some(cloud) = self.pool.cloud()
            && let Err(error) = cloud.attach(&mut shell, cx)
        {
            eprintln!("AFFiNE could not start its cloud accounts: {error:#}");
        }
        let pending_link = self.link.and_then(|target| {
            let may_import = !self.pool.electron_dirs.borrow().is_empty()
                && !shell.ensure_stored_workspace(&target.workspace_id);
            open_target(&mut shell, &target, cx);
            may_import.then(|| (target, shell.workspace_link_visit()))
        });
        self.pool
            .add_window(window, cx.weak_entity(), workspaces, pending_link, store);
        crate::search::attach(&self.pool, window, &mut shell, cx);
        self.pool.start_electron_import(cx);
        if !self.pool.store.quarantined_workspaces().is_empty() {
            shell.show_local_workspace_read_error(cx);
        }
        let running = Running {
            pool: self.pool,
            window,
        };
        (shell, running)
    }
}

impl Running {
    /// Write every change of every window and move it into the database files. The databases
    /// stay open, so the app can keep running and try again after a failure.
    pub fn save(&self) -> Result<()> {
        self.pool.save()
    }

    /// Write every change and close the databases.
    pub fn close(&self) -> Result<()> {
        self.pool.close()
    }
}

/// Show the route of `target` in the shell, at start and for a link that comes later.
/// Returns `true` when the route opened or the cloud can resolve it asynchronously.
pub fn open_target(
    shell: &mut DesktopShellView,
    target: &WorkspaceTarget,
    cx: &mut ui::Context<DesktopShellView>,
) -> bool {
    use WorkspaceLinkDestination as Link;

    let destination = match &target.route {
        LinkRoute::Workspace => Link::Workspace,
        LinkRoute::Collections => Link::Collections,
        LinkRoute::Tags => Link::Tags,
        LinkRoute::Settings => Link::Settings,
        LinkRoute::AllDocs => Link::Workbench(DesktopRoute::AllDocs),
        LinkRoute::Trash => Link::Workbench(DesktopRoute::Trash),
        LinkRoute::Journals => Link::Workbench(DesktopRoute::Journals),
        LinkRoute::Collection(id) => Link::Workbench(DesktopRoute::Collection(id.clone())),
        LinkRoute::Tag(id) => Link::Workbench(DesktopRoute::Tag(id.clone())),
        LinkRoute::Doc(id) => Link::Workbench(DesktopRoute::Doc(id.clone())),
    };
    let route = WorkspaceLinkRoute {
        destination,
        new_tab: target.new_tab,
        mode: target.mode.map(|mode| match mode {
            DocMode::Edgeless => DocViewMode::Edgeless,
            DocMode::Page => DocViewMode::Page,
        }),
        block_ids: target.block_ids.clone(),
        element_ids: target.element_ids.clone(),
    };
    shell.open_desktop_workspace_link(&target.workspace_id, target.origin.clone(), route, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blocksuite_playground_doc::read::BlockContent;
    use ui::{App, AppContext as _, Application, Entity, HeadlessPlatform};

    const NOW_MS: i64 = 1_764_400_000_000;
    const TITLE: &str = "Native desktop notes";
    const BODY: &str = "Written before the restart";

    fn fresh_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("affine-desktop-host-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn clock() -> HostClock {
        Rc::new(|| NOW_MS)
    }

    #[test]
    fn civil_dates_match_the_gregorian_calendar() {
        for (days, date) in [
            (0, "1970-01-01"),
            (-1, "1969-12-31"),
            (59, "1970-03-01"),
            (11_016, "2000-02-29"),
            (20_428, "2025-12-06"),
            (20_513, "2026-03-01"),
        ] {
            assert_eq!(civil_date(days), date, "{days}");
        }
    }

    #[test]
    fn parses_the_data_directory_and_the_deep_link_from_arguments() {
        let args = ["--data-dir", "/tmp/affine", "affine://h/workspace/ws/doc"];
        let parsed = LaunchArgs::parse(args.map(String::from));
        assert_eq!(parsed.data_dir, Some(PathBuf::from("/tmp/affine")));
        assert!(matches!(
            parsed.link,
            Some(DeepLink::Open(ref t)) if t.route == LinkRoute::Doc("doc".into())
        ));
        assert_eq!(
            LaunchArgs::parse(["--data-dir".to_owned()]),
            LaunchArgs::default()
        );
    }

    #[test]
    fn a_second_process_of_the_same_data_directory_does_not_start() {
        let dir = fresh_dir("lock");
        let first = boot(&dir, None, ThemeMode::Light, clock()).unwrap();
        let Err(error) = boot(&dir, None, ThemeMode::Light, clock()) else {
            panic!("a second boot took the lock");
        };
        assert!(
            format!("{error:#}").contains("another AFFiNE process"),
            "{error:#}"
        );
        drop(first);
        drop(boot(&dir, None, ThemeMode::Light, clock()).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn edit_new_page(shell: &mut DesktopShellView) -> (String, String) {
        let state = shell.state_mut();
        let id = state.create_new_doc(DocMode::Page);
        assert!(!id.is_empty());
        let now = state.logical_clock_ms;
        state.store.append_paragraph(&id, BODY, now).unwrap();
        assert!(state.store.rename_doc(&id, TITLE, now + 1));
        (state.store.active_workspace().id.clone(), id)
    }

    fn assert_page_reopens(dir: &Path, workspace: &str, doc_id: &str) {
        let reopened = boot(dir, None, ThemeMode::Light, clock()).unwrap();
        let store = &reopened.state.store;
        assert_eq!(store.active_workspace().id, workspace);
        let entry = store.get_doc(doc_id).expect("the page was not saved");
        assert_eq!(entry.meta.title, TITLE);
        let root = entry
            .snapshot()
            .root
            .as_ref()
            .expect("the page has no root block");
        assert!(matches!(&root.content, BlockContent::Page { title } if title.plain == TITLE));
        assert!(root.walk().any(|node| matches!(
            &node.content,
            BlockContent::Paragraph { text, .. } if text.plain == BODY
        )));
        let page = store.directory.db().root().get_page(doc_id).unwrap();
        assert_eq!(page.map(|page| page.title).as_deref(), Some(TITLE));
    }

    fn headless() -> ui::ApplicationHandle {
        Application::with_platform(HeadlessPlatform::new(900, 600, 1.0)).run_embedded(|_| {})
    }

    #[test]
    fn a_new_page_survives_a_cold_restart_with_its_title_body_and_root_metadata() {
        let dir = fresh_dir("restart");
        let booted = boot(&dir, None, ThemeMode::Light, clock()).unwrap();
        let app = headless();
        let ((workspace, doc_id), running) = app.update(|cx| {
            let mut running = None;
            let shell = cx.new(|cx| {
                let (shell, booted) = booted.mount(cx);
                running = Some(booted);
                shell
            });
            let page = shell.update(cx, |shell, _| edit_new_page(shell));
            (page, running.unwrap())
        });
        running.close().unwrap();
        drop(running);

        let db = dir.join(format!("workspaces/workspace/local/{workspace}.db"));
        assert!(db.is_file(), "{} is missing", db.display());
        assert_page_reopens(&dir, &workspace, &doc_id);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_save_keeps_the_edit_until_a_later_save_writes_it() {
        let dir = fresh_dir("failed-save");
        let booted = boot(&dir, None, ThemeMode::Light, clock()).unwrap();
        // A directory where the index goes fails the index write.
        let blocked = dir.join("local-workspaces.json.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let app = headless();
        let ((workspace, doc_id), running) = app.update(|cx| {
            let mut running = None;
            let shell = cx.new(|cx| {
                let (shell, booted) = booted.mount(cx);
                running = Some(booted);
                shell
            });
            let page = shell.update(cx, |shell, _| edit_new_page(shell));
            (page, running.unwrap())
        });
        assert!(running.save().is_err());
        std::fs::remove_dir(&blocked).unwrap();
        running.save().unwrap();
        running.close().unwrap();
        drop(running);
        assert_page_reopens(&dir, &workspace, &doc_id);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn paragraphs(shell: &DesktopShellView, doc_id: &str) -> Vec<String> {
        let entry = shell
            .state
            .store
            .get_doc(doc_id)
            .expect("the page is missing");
        let root = entry
            .snapshot()
            .root
            .as_ref()
            .expect("the page has no root block");
        root.walk()
            .filter_map(|node| match &node.content {
                BlockContent::Paragraph { text, .. } if !text.plain.is_empty() => {
                    Some(text.plain.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn update_rows(dir: &Path, workspace: &str) -> i64 {
        use sqlx::{Connection as _, Row as _};
        let url = format!(
            "sqlite://{}?mode=ro",
            dir.join(format!("workspaces/workspace/local/{workspace}.db"))
                .display()
        );
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let mut db = sqlx::SqliteConnection::connect(&url).await.unwrap();
            let rows = sqlx::query("SELECT count(*) FROM updates")
                .fetch_one(&mut db)
                .await
                .unwrap()
                .get(0);
            db.close().await.unwrap();
            rows
        })
    }

    fn mount(app: &ui::ApplicationHandle, boot: Boot) -> (Entity<DesktopShellView>, Running) {
        app.update(|cx| {
            let mut running = None;
            let shell = cx.new(|cx| {
                let (shell, mounted) = boot.mount(cx);
                running = Some(mounted);
                shell
            });
            (shell, running.unwrap())
        })
    }

    #[test]
    fn two_open_windows_receive_new_pages_and_merge_concurrent_edits_once() {
        let dir = fresh_dir("windows");
        let pool = WorkspaceSessionPool::open(&dir, &[], clock()).unwrap();
        let app = headless();
        let (a, first) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
        let (b, second) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
        assert_eq!(pool.window_count(), 2);
        app.update(|cx| pool.deliver(cx));
        let (workspace, doc_id) = app.update(|cx| a.update(cx, |shell, _| edit_new_page(shell)));
        app.update(|cx| assert!(b.read(cx).state.store.get_doc(&doc_id).is_none()));
        pool.save_window(first.window).unwrap();
        let created_rows = update_rows(&dir, &workspace);
        app.update(|cx| pool.deliver(cx));
        pool.save_window(second.window).unwrap();
        assert_eq!(update_rows(&dir, &workspace), created_rows);
        let shown = |cx: &App, shell: &Entity<DesktopShellView>| {
            let title = shell
                .read(cx)
                .state
                .store
                .get_doc(&doc_id)
                .unwrap()
                .meta
                .title
                .clone();
            (title, paragraphs(shell.read(cx), &doc_id))
        };
        app.update(|cx| assert_eq!(shown(cx, &b), (TITLE.into(), vec![BODY.to_owned()])));
        // The second window has an unsaved edit when the edit of the first one arrives.
        app.update(|cx| {
            b.update(cx, |shell, _| {
                let now = shell.state.logical_clock_ms + 10;
                assert!(shell.state.store.rename_doc(&doc_id, "Renamed in B", now));
            });
            a.update(cx, |shell, _| {
                let now = shell.state.logical_clock_ms + 10;
                let store = &mut shell.state.store;
                store.append_paragraph(&doc_id, "From A", now).unwrap();
            });
        });
        pool.save_window(first.window).unwrap();
        app.update(|cx| pool.deliver(cx));
        pool.save_window(second.window).unwrap();
        app.update(|cx| pool.deliver(cx));
        let merged = (
            "Renamed in B".to_owned(),
            vec![BODY.to_owned(), "From A".to_owned()],
        );
        app.update(|cx| {
            assert_eq!(shown(cx, &a), merged);
            assert_eq!(shown(cx, &b), merged);
        });
        // A merged update is not written again, so more saves write and send nothing.
        let rows = update_rows(&dir, &workspace);
        for _ in 0..2 {
            pool.save().unwrap();
            assert_eq!(pool.undelivered(), 0);
            app.update(|cx| pool.deliver(cx));
        }
        assert_eq!(update_rows(&dir, &workspace), rows);

        // Closing the first window keeps the databases open for the second one.
        pool.save_window(first.window).unwrap();
        pool.remove_window(first.window);
        drop(first);
        app.update(|cx| {
            b.update(cx, |shell, _| {
                let now = shell.state.logical_clock_ms + 20;
                assert!(shell.state.store.rename_doc(&doc_id, "After A closed", now));
            });
        });
        second.save().unwrap();
        second.close().unwrap();
        drop((second, pool));

        let final_rows = update_rows(&dir, &workspace);
        let reopened = boot(&dir, None, ThemeMode::Light, clock()).unwrap();
        let (c, third) = mount(&app, reopened);
        app.update(|cx| {
            let expected = ("After A closed".to_owned(), merged.1.clone());
            assert_eq!(shown(cx, &c), expected);
        });
        third.close().unwrap();
        assert_eq!(update_rows(&dir, &workspace), final_rows);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn permanent_deletes_close_active_documents_and_inactive_workspaces_catch_up_on_switch() {
        let dir = fresh_dir("inactive");
        let pool = WorkspaceSessionPool::open(&dir, &[], clock()).unwrap();
        let app = headless();
        let (a, first) = mount(&app, pool.boot_showcase(None, ThemeMode::Light).unwrap());
        let (b, second) = mount(&app, pool.boot_showcase(None, ThemeMode::Light).unwrap());
        let (workspace, old) = app.update(|cx| a.update(cx, |shell, _| edit_new_page(shell)));
        first.save().unwrap();
        app.update(|cx| {
            pool.deliver(cx);
            b.update(cx, |shell, _| shell.state.open_doc_in_active_pane(&old));
        });
        let delete = |shell: &mut DesktopShellView, id: &str| {
            let now = shell.state.logical_clock_ms + 10;
            assert!(shell.state.store.trash_doc(id, now));
            assert!(shell.state.store.permanently_delete_doc(id));
        };
        app.update(|cx| a.update(cx, |shell, _| delete(shell, &old)));
        first.save().unwrap();
        app.update(|cx| {
            pool.deliver(cx);
            let shell = b.read(cx);
            assert!(shell.state.store.get_doc(&old).is_none());
            assert_ne!(
                shell.state.split.active().active_route().doc_id(),
                Some(old.as_str())
            );
        });
        let (_, removed_while_away) =
            app.update(|cx| a.update(cx, |shell, _| edit_new_page(shell)));
        first.save().unwrap();
        app.update(|cx| {
            pool.deliver(cx);
            b.update(cx, |shell, _| {
                assert!(shell.state.store.get_doc(&removed_while_away).is_some());
                shell.state.switch_workspace(1);
                assert_ne!(shell.state.store.active_workspace().id, workspace);
            });
        });
        let (_, new) = app.update(|cx| {
            a.update(cx, |shell, _| {
                delete(shell, &removed_while_away);
                edit_new_page(shell)
            })
        });
        first.save().unwrap();
        app.update(|cx| {
            pool.deliver(cx);
            b.update(cx, |shell, cx| {
                assert!(shell.state.store.get_doc(&new).is_none());
                assert!(open_target(
                    shell,
                    &WorkspaceTarget {
                        workspace_id: workspace.clone(),
                        route: LinkRoute::Doc(new.clone()),
                        ..Default::default()
                    },
                    cx,
                ));
                assert!(shell.state.store.get_doc(&removed_while_away).is_none());
                assert_eq!(paragraphs(shell, &new), [BODY]);
                assert_eq!(
                    shell.state.split.active().active_route().doc_id(),
                    Some(new.as_str())
                );
            });
        });
        let rows = update_rows(&dir, &workspace);
        second.close().unwrap();
        assert_eq!(update_rows(&dir, &workspace), rows);
        drop((first, second, pool));
        assert_page_reopens(&dir, &workspace, &new);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_deep_link_opens_a_committed_page_before_the_next_delivery() {
        let dir = fresh_dir("committed-link");
        let pool = WorkspaceSessionPool::open(&dir, &[], clock()).unwrap();
        let app = headless();
        let (a, first) = mount(&app, pool.boot_showcase(None, ThemeMode::Light).unwrap());
        let (b, second) = mount(&app, pool.boot_showcase(None, ThemeMode::Light).unwrap());
        let (c, third) = mount(&app, pool.boot_showcase(None, ThemeMode::Light).unwrap());
        let workspace = app.update(|cx| {
            pool.deliver(cx);
            let workspace = a.read(cx).state.store.active_workspace().id.clone();
            b.update(cx, |shell, _| {
                shell.state.switch_workspace(1);
                assert_ne!(shell.state.store.active_workspace().id, workspace);
            });
            workspace
        });
        let (_, id) = app.update(|cx| a.update(cx, |shell, _| edit_new_page(shell)));
        pool.save_window(first.window).unwrap();
        assert!(pool.undelivered() > 0);
        let rows = update_rows(&dir, &workspace);
        let check_page = |shell: &DesktopShellView| {
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(id.as_str())
            );
            assert_eq!(paragraphs(shell, &id), [BODY]);
        };
        app.update(|cx| {
            let target = WorkspaceTarget {
                workspace_id: workspace.clone(),
                route: LinkRoute::Doc(id.clone()),
                ..Default::default()
            };
            b.update(cx, |shell, cx| {
                assert!(open_target(shell, &target, cx));
                check_page(shell);
                let missing_doc = WorkspaceTarget {
                    route: LinkRoute::Doc("missing-page".into()),
                    block_ids: vec!["missing-block".into()],
                    ..target.clone()
                };
                assert!(!open_target(shell, &missing_doc, cx));
                let missing_workspace = WorkspaceTarget {
                    workspace_id: "missing-workspace".into(),
                    ..target
                };
                assert!(!open_target(shell, &missing_workspace, cx));
                check_page(shell);
            });
            assert_eq!(pool.undelivered(), 0);
            assert!(c.read(cx).state.store.get_doc(&id).is_none());
            pool.deliver(cx);
            check_page(b.read(cx));
            assert_eq!(paragraphs(c.read(cx), &id), [BODY]);
        });
        third.close().unwrap();
        assert_eq!(update_rows(&dir, &workspace), rows);
        drop((first, second, third, pool));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_deep_link_opens_a_page_in_a_new_workspace_before_delivery() {
        use ui::{Bounds, WindowBounds, WindowOptions, point, px, size};

        let dir = fresh_dir("new-workspace-link");
        let pool = WorkspaceSessionPool::open(&dir, &[], clock()).unwrap();
        let platform = HeadlessPlatform::new(1200, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let boot = pool.boot(None, ThemeMode::Light).unwrap();
        let (a, first) = app.update(|cx| {
            affine_desktop::register_desktop_fonts(cx).unwrap();
            let mut running = None;
            let a = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1200.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let (shell, mounted) = boot.mount(cx);
                            running = Some(mounted);
                            shell
                        })
                    },
                )
                .unwrap();
            (a, running.unwrap())
        });
        let (b, second) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
        let (c, third) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
        app.update(|cx| pool.deliver(cx));

        let window = platform.windows().into_iter().next().unwrap();
        let click = |id: &str| {
            window.request_frame();
            platform.run_until_parked();
            let center = app.update(|cx| {
                a.update(cx, |_, window, _| {
                    let bounds = window.frame_snapshot().elements[id].bounds;
                    point(
                        px(bounds.x + bounds.width / 2.0),
                        px(bounds.y + bounds.height / 2.0),
                    )
                })
                .unwrap()
            });
            window.simulate_click(center);
            platform.run_until_parked();
        };
        click("desktop.sidebar.workspace_switcher");
        click("desktop.sidebar.create_workspace");
        // The dialog mounts its name input in one frame and focuses it for the next one.
        for _ in 0..2 {
            window.request_frame();
            platform.run_until_parked();
        }
        let mut input_window = window.clone();
        let mut input = ui::PlatformWindow::take_input_handler(&mut input_window).unwrap();
        input.replace_text_in_range(None, "Linked");
        ui::PlatformWindow::set_input_handler(&mut input_window, input);
        click("desktop.create_workspace_modal.create");
        let (workspace, id) =
            app.update(|cx| a.update(cx, |shell, _, _| edit_new_page(shell)).unwrap());
        pool.save_window(first.window).unwrap();
        let rows = update_rows(&dir, &workspace);
        let workspace_count = |shell: &DesktopShellView| {
            shell
                .state
                .store
                .workspaces
                .iter()
                .filter(|ws| ws.id == workspace)
                .count()
        };
        let check_route = |shell: &DesktopShellView| {
            assert_eq!(shell.state.store.active_workspace().id, workspace);
            assert_eq!(
                shell.state.split.active().active_route().doc_id(),
                Some(id.as_str())
            );
            assert_eq!(paragraphs(shell, &id), [BODY]);
            assert_eq!(workspace_count(shell), 1);
        };
        app.update(|cx| {
            assert_eq!(workspace_count(b.read(cx)), 0);
            assert_eq!(workspace_count(c.read(cx)), 0);
            b.update(cx, |shell, cx| {
                let target = WorkspaceTarget {
                    workspace_id: workspace.clone(),
                    route: LinkRoute::Doc(id.clone()),
                    ..Default::default()
                };
                assert!(open_target(shell, &target, cx));
                check_route(shell);
                for missing in [
                    WorkspaceTarget {
                        workspace_id: "missing-workspace".into(),
                        ..target.clone()
                    },
                    WorkspaceTarget {
                        route: LinkRoute::Doc("missing-page".into()),
                        ..target
                    },
                ] {
                    assert!(!open_target(shell, &missing, cx));
                }
                check_route(shell);
            });
            assert_eq!(workspace_count(c.read(cx)), 0);
            pool.deliver(cx);
            check_route(b.read(cx));
            c.update(cx, |shell, _| {
                assert_eq!(workspace_count(shell), 1);
                let index = shell
                    .state
                    .store
                    .workspaces
                    .iter()
                    .position(|ws| ws.id == workspace)
                    .unwrap();
                shell.state.switch_workspace(index);
                assert_eq!(paragraphs(shell, &id), [BODY]);
            });
        });
        third.close().unwrap();
        assert_eq!(update_rows(&dir, &workspace), rows);
        drop((first, second, third, pool));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_deep_link_opens_the_same_route_at_start_and_in_the_running_shell() {
        let dir = fresh_dir("link");
        let first = WorkspaceSessionPool::open(&dir, &[], clock())
            .unwrap()
            .boot_showcase(None, ThemeMode::Light)
            .unwrap();
        let workspace = first.state.store.active_workspace().id.clone();
        let doc = first.state.store.visible_docs()[1].id.clone();
        drop(first);
        let target = |route, mode| WorkspaceTarget {
            workspace_id: workspace.clone(),
            route,
            mode,
            block_ids: vec!["block-1".into()],
            ..Default::default()
        };
        let shown = |shell: &DesktopShellView| {
            let pane = shell.state().split.active();
            (
                pane.active_route().clone(),
                pane.active_mode(),
                shell.state().modal,
            )
        };
        let app = headless();
        for (target, route, modal) in [
            (
                target(LinkRoute::Doc(doc.clone()), Some(DocMode::Edgeless)),
                DesktopRoute::Doc(doc.clone()),
                None,
            ),
            (
                target(LinkRoute::Doc(doc.clone()), None),
                DesktopRoute::Doc(doc.clone()),
                None,
            ),
            (
                target(LinkRoute::AllDocs, None),
                DesktopRoute::AllDocs,
                None,
            ),
            (target(LinkRoute::Trash, None), DesktopRoute::Trash, None),
            (
                target(LinkRoute::Journals, None),
                DesktopRoute::Doc("doc-journal-today".into()),
                None,
            ),
            (
                target(LinkRoute::Collections, None),
                DesktopRoute::AllDocs,
                None,
            ),
            (target(LinkRoute::Tags, None), DesktopRoute::AllDocs, None),
            (
                target(LinkRoute::Settings, None),
                DesktopRoute::AllDocs,
                Some(affine_desktop::DesktopModal::Settings),
            ),
        ] {
            let cold = WorkspaceSessionPool::open(&dir, &[], clock())
                .unwrap()
                .boot_showcase(Some(&target), ThemeMode::Light)
                .unwrap();
            let (cold_shown, hot_shown) = app.update(|cx| {
                let mut running = None;
                let shell = cx.new(|cx| {
                    let (shell, booted) = cold.mount(cx);
                    running = Some(booted);
                    shell
                });
                let cold_shown = shell.update(cx, |shell, _| shown(shell));
                let hot_shown = shell.update(cx, |shell, cx| {
                    shell.state_mut().navigate_active_pane(DesktopRoute::Trash);
                    assert!(open_target(shell, &target, cx));
                    let unknown = WorkspaceTarget {
                        workspace_id: "missing".into(),
                        ..target.clone()
                    };
                    assert!(!open_target(shell, &unknown, cx));
                    shown(shell)
                });
                (cold_shown, hot_shown)
            });
            assert_eq!(cold_shown.0, route, "{target:?}");
            assert_eq!(cold_shown.0, hot_shown.0, "{target:?}");
            assert_eq!(cold_shown.2, modal, "{target:?}");
            assert_eq!(hot_shown.2, modal, "{target:?}");
            if matches!(target.route, LinkRoute::Doc(_)) {
                let mode = match target.mode {
                    Some(DocMode::Edgeless) => DocViewMode::Edgeless,
                    _ => DocViewMode::Page,
                };
                assert_eq!(cold_shown.1, mode, "{target:?}");
                assert_eq!(hot_shown.1, mode, "{target:?}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_deep_link_opens_an_edgeless_doc_in_a_new_tab_and_keeps_the_original_tab() {
        let dir = fresh_dir("link-tab");
        let app = headless();
        let (shell, running) = mount(&app, boot(&dir, None, ThemeMode::Light, clock()).unwrap());
        app.update(|cx| {
            shell.update(cx, |shell, cx| {
                let doc = shell.state.create_new_doc(DocMode::Edgeless);
                shell.state.navigate_active_pane(DesktopRoute::AllDocs);
                let pane = shell.state.split.active();
                let original = pane.active_tab().clone();
                let original_count = pane.tabs.len();
                let workspace = &shell.state.store.active_workspace().id;
                let raw =
                    format!("affine://h/workspace/{workspace}/{doc}?new-tab=1&elementIds=shape");
                let Some(DeepLink::Open(target)) = DeepLink::parse(&raw) else {
                    panic!("expected a workspace link");
                };
                assert!(open_target(shell, &target, cx));
                let pane = shell.state.split.active();
                assert_eq!(pane.tabs.len(), original_count + 1);
                assert!(pane.tabs.contains(&original));
                assert_eq!(pane.active_route(), &DesktopRoute::Doc(doc));
                assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
            });
        });
        running.close().unwrap();
        drop(running);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn blob_rows(dir: &Path, workspace: &str) -> i64 {
        use sqlx::{Connection as _, Row as _};
        let url = format!(
            "sqlite://{}?mode=ro",
            dir.join(format!("workspaces/workspace/local/{workspace}.db"))
                .display()
        );
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let mut db = sqlx::SqliteConnection::connect(&url).await.unwrap();
            let rows = sqlx::query("SELECT count(*) FROM blobs")
                .fetch_one(&mut db)
                .await
                .unwrap()
                .get(0);
            db.close().await.unwrap();
            rows
        })
    }

    #[test]
    fn first_open_boots_onboarding_zip_with_19_blobs_and_persists_first_open_completed() {
        let dir = fresh_dir("onboarding-first-open");
        let pool = WorkspaceSessionPool::open(&dir, &[], clock()).unwrap();
        assert!(pool.store.is_first_open());
        let app = headless();
        let (shell, running) = mount(&app, pool.boot(None, ThemeMode::Light).unwrap());
        assert!(!pool.store.is_first_open());
        let workspace = app.update(|cx| {
            let shell = shell.read(cx);
            let ws = shell.state.store.active_workspace();
            assert_eq!(ws.name, "Demo Workspace");
            assert_eq!(shell.state.store.visible_docs().len(), 2);
            assert!(
                shell
                    .state
                    .store
                    .folder_rows
                    .iter()
                    .any(|r| r.folder_type == "folder" && r.data == "First Folder"),
                "expected First Folder in {:?}",
                shell.state.store.folder_rows
            );
            ws.id.clone()
        });
        running.close().unwrap();
        drop(running);
        drop(pool);

        assert_eq!(blob_rows(&dir, &workspace), 19);

        let reopened_pool = WorkspaceSessionPool::open(&dir, &[], clock()).unwrap();
        assert!(!reopened_pool.store.is_first_open());
        let (reopened_shell, reopened_running) =
            mount(&app, reopened_pool.boot(None, ThemeMode::Light).unwrap());
        app.update(|cx| {
            let shell = reopened_shell.read(cx);
            assert_eq!(shell.state.store.active_workspace().id, workspace);
            assert_eq!(shell.state.store.visible_docs().len(), 2);
        });
        reopened_running.close().unwrap();
        drop(reopened_running);
        drop(reopened_pool);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
