use std::path::PathBuf;

use affine_store::directory::DocMode;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, FrameSnapshot, HeadlessPlatform,
    HeadlessWindow, WindowBounds, WindowHandle, WindowOptions, point, size,
};
use ui_tokens::ThemeMode;

use super::*;
use crate::{register_desktop_fonts, sqlite_loader::SqliteLazyBacking};

const TODAY: &str = "2026-12-02";
const YESTERDAY: &str = "2026-12-01";

pub(super) struct TestShell {
    pub(super) app: ApplicationHandle,
    platform: std::rc::Rc<HeadlessPlatform>,
    pub(super) window: HeadlessWindow,
    pub(super) handle: WindowHandle<DesktopShellView>,
}

impl TestShell {
    pub(super) fn open(mut state: DesktopAppState, width: u32) -> Self {
        state.web_chrome = true;
        let platform = HeadlessPlatform::new(width, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
            )
            .unwrap()
        });
        let window = platform.windows().pop().unwrap();
        Self {
            app,
            platform,
            window,
            handle,
        }
    }

    fn resize(&self, width: u32, height: u32) {
        let mut window = self.window.clone();
        ui::PlatformWindow::resize(&mut window, size(px(width as f32), px(height as f32)));
    }

    fn split_journal(&self) {
        self.click("desktop.topbar.more");
        self.click("desktop.header.menu.split");
        self.state(|state| assert_eq!(state.split.panes.len(), 2));
    }

    pub(super) fn frame(&self) -> FrameSnapshot {
        self.platform.run_until_parked();
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.refresh())
                .unwrap()
        });
        self.window.request_frame();
        self.app.update(|cx| {
            self.handle
                .update(cx, |_, window, _| window.frame_snapshot().clone())
                .unwrap()
        })
    }

    #[track_caller]
    pub(super) fn click(&self, id: &str) {
        let snapshot = self.frame();
        let button = snapshot.elements.get(id).unwrap_or_else(|| {
            panic!(
                "missing {id}, available elements: {:?}",
                snapshot.elements.keys()
            )
        });
        assert!(button.interactive, "{id} must accept clicks");
        let bounds = button.bounds;
        self.window.simulate_click(point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        ));
        self.frame();
    }

    pub(super) fn state<R>(&self, action: impl FnOnce(&mut DesktopAppState) -> R) -> R {
        self.app.update(|cx| {
            self.handle
                .update(cx, |shell, _, cx| {
                    let result = action(&mut shell.state);
                    cx.notify();
                    result
                })
                .unwrap()
        })
    }
}

fn seeded(readonly: bool) -> DesktopAppState {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, TODAY);
    if readonly {
        mark_readonly(&mut state);
    }
    state
}

fn mark_readonly(state: &mut DesktopAppState) {
    state.store.sqlite_backing = Some(SqliteLazyBacking::new(
        PathBuf::from("readonly.affine"),
        "ws-ro",
        0,
    ));
}

fn assert_doc(shell: &TestShell, id: &str) {
    shell.state(|state| assert_eq!(state.split.active().active_route().doc_id(), Some(id)));
}

#[test]
fn calendar_crosses_leap_days_and_years() {
    for (date, week, next) in [
        ("2024-02-29", "2024-02-25", "2024-03-01"),
        ("2027-01-01", "2026-12-27", "2027-02-01"),
    ] {
        let day = parse_day(date).unwrap();
        assert_eq!(iso_date(week_start(day)), week);
        assert_eq!(iso_date(next_month(day)), next);
    }
    assert!(parse_day("2026-02-29").is_none());
}

#[test]
fn journal_entry_points_open_the_same_existing_document_in_writable_and_readonly_workspaces() {
    for readonly in [false, true] {
        let mut state = seeded(false);
        let yesterday =
            state
                .store
                .create_doc("Yesterday", DocMode::Page, Some(YESTERDAY.into()), 1_000);
        let first = state
            .store
            .create_doc("Today", DocMode::Page, Some(TODAY.into()), 1_001);
        assert!(first.as_str() < "doc-journal-today");
        if readonly {
            mark_readonly(&mut state);
        }
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let shell = TestShell::open(state, 1280);

        shell.click("desktop.sidebar.journals");
        assert_doc(&shell, &first);
        shell.state(|state| {
            assert!(state.split.active_mut().go_back());
            assert_eq!(state.split.active().active_route(), &DesktopRoute::AllDocs);
            state.navigate_active_pane(DesktopRoute::Doc(yesterday.clone()));
        });
        shell.click("desktop.topbar.day.2026-12-02");
        assert_doc(&shell, &first);

        shell.state(|state| state.navigate_active_pane(DesktopRoute::Doc(yesterday.clone())));
        shell.click("desktop.topbar.today");
        assert_doc(&shell, &first);

        shell.state(|state| state.navigate_active_pane(DesktopRoute::AllDocs));
        shell.click("desktop.topbar.inspector_toggle");
        shell.click("desktop.inspector.tab.journal");
        shell.click("desktop.inspector.journal.day.2026-12-02");
        assert_doc(&shell, &first);
    }
}

#[test]
fn empty_journal_waits_for_create_and_never_writes_on_readonly() {
    for readonly in [false, true] {
        let mut state = seeded(readonly);
        state.store.docs.remove("doc-journal-today");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        let count = state.store.docs.len();
        let clock = state.logical_clock_ms;
        let shell = TestShell::open(state, 1280);
        shell.click("desktop.sidebar.journals");
        assert_week_picker_centered(&shell.frame(), "desktop.topbar");
        shell.state(|state| {
            assert_eq!(state.split.active().active_route(), &DesktopRoute::Journals);
            assert_eq!(state.store.docs.len(), count);
            assert_eq!(state.logical_clock_ms, clock);
        });

        shell.click("desktop.topbar.inspector_toggle");
        shell.click("desktop.inspector.tab.journal");
        shell.click("desktop.inspector.journal.next");
        assert!(
            shell
                .frame()
                .elements
                .contains_key("desktop.inspector.journal.day.2027-01-01")
        );
        shell.click("desktop.inspector.journal.previous");
        shell.click("desktop.inspector.journal.day.2026-12-03");
        shell.state(|state| {
            assert_eq!(state.journal_date(state.split.active()), "2026-12-03");
            assert!(state.split.active_mut().go_back());
            assert_eq!(state.journal_date(state.split.active()), TODAY);
        });

        shell.click("desktop.topbar.journal_previous");
        assert!(
            shell
                .frame()
                .elements
                .contains_key("desktop.topbar.day.2026-11-25")
        );
        shell.click("desktop.topbar.journal_next");
        shell.click("desktop.topbar.day.2026-12-01");
        assert_eq!(
            shell.state(|state| state.journal_date(state.split.active()).to_owned()),
            YESTERDAY
        );
        assert!(shell.frame().elements["desktop.topbar.today"].interactive);
        shell.click("desktop.topbar.today");
        shell.state(|state| {
            let pane = state.split.active();
            assert_eq!(pane.active_route(), &DesktopRoute::Journals);
            assert_eq!(state.journal_date(pane), TODAY);
            assert_eq!(state.store.docs.len(), count);
        });
        assert_eq!(
            shell.frame().elements["desktop.journals.create"].interactive,
            !readonly
        );
        if readonly {
            shell.state(|state| {
                assert!(state.open_today_journal().is_empty());
                assert_eq!(state.store.docs.len(), count);
            });
        } else {
            shell.click("desktop.journals.create");
            shell.state(|state| {
                assert_eq!(state.store.docs.len(), count + 1);
                assert_eq!(
                    state.split.active().active_route().doc_id(),
                    state.journal_doc_id(TODAY),
                );
                assert!(state.journal_doc_id(TODAY).is_some());
                assert!(state.split.active_mut().go_back());
                assert_eq!(state.journal_date(state.split.active()), YESTERDAY);
            });
        }
    }
}

#[test]
fn document_header_today_replaces_history_and_respects_readonly() {
    for (readonly, today_exists) in [(false, false), (true, false), (true, true)] {
        let mut state = seeded(false);
        if !today_exists {
            state.store.docs.remove("doc-journal-today");
        }
        let yesterday =
            state
                .store
                .create_doc("Yesterday", DocMode::Page, Some(YESTERDAY.into()), 1_000);
        if readonly {
            mark_readonly(&mut state);
        }
        state.navigate_active_pane(DesktopRoute::AllDocs);
        state.navigate_active_pane(DesktopRoute::Doc(yesterday.clone()));
        let count = state.store.docs.len();
        let shell = TestShell::open(state, 1280);
        let enabled = !readonly || today_exists;
        assert_eq!(
            shell.frame().elements["desktop.topbar.today"].interactive,
            enabled
        );
        if enabled {
            shell.click("desktop.topbar.today");
            shell.state(|state| {
                let today = state.journal_doc_id(TODAY).unwrap();
                assert_eq!(state.split.active().active_route().doc_id(), Some(today));
                assert_eq!(state.store.docs.len(), count + usize::from(!today_exists));
                assert!(state.split.active_mut().go_back());
                assert_eq!(state.split.active().active_route(), &DesktopRoute::AllDocs);
            });
        } else {
            assert_doc(&shell, &yesterday);
        }
    }
}

#[test]
fn readonly_journal_split_indicator_focuses_the_right_pane_without_navigation() {
    let mut state = seeded(false);
    let yesterday =
        state
            .store
            .create_doc("Yesterday", DocMode::Page, Some(YESTERDAY.into()), 1_000);
    mark_readonly(&mut state);
    state.navigate_active_pane(DesktopRoute::Doc(yesterday.clone()));
    let shell = TestShell::open(state, 1280);
    shell.state(|state| state.web_chrome = false);
    shell.split_journal();
    shell.resize(768, 800);
    let frame = shell.frame();
    let pane = frame.elements["desktop.pane.1"].bounds;
    let dot = frame.elements["desktop.pane.1.topbar.split_indicator"].bounds;
    assert_eq!((pane.x, pane.width), (508.0, 260.0));
    let x = dot.x + dot.width / 2.0;
    assert_eq!((x, dot.y, dot.width, dot.height), (638.0, 40.0, 60.0, 15.0));
    for start in [0, 1] {
        for y in [dot.y + 4.0, 46.0] {
            let history = shell.state(|state| {
                state.split.focus_pane(start);
                state.split.panes[1].history.clone()
            });
            shell.frame();
            shell.window.simulate_click(point(px(x), px(y)));
            shell.frame();
            shell.state(|state| {
                assert_eq!(state.split.active_pane, 1, "start={start}, y={y}");
                assert_eq!(
                    state.split.active().active_route().doc_id(),
                    Some(yesterday.as_str())
                );
                assert_eq!(state.split.panes[1].history, history);
            });
        }
    }
}

#[test]
fn journal_header_controls_fit_the_pane_and_keep_actions_available() {
    for readonly in [false, true] {
        for split_open in [false, true] {
            let mut state = seeded(false);
            let default_sidebar_width = state.sidebar.width;
            state.sidebar.open = false;
            let yesterday =
                state
                    .store
                    .create_doc("Yesterday", DocMode::Page, Some(YESTERDAY.into()), 1_000);
            if readonly {
                mark_readonly(&mut state);
            }
            state.navigate_active_pane(DesktopRoute::Doc(yesterday.clone()));
            let shell = TestShell::open(state, 1280);
            if split_open {
                shell.split_journal();
            }
            let active = shell.state(|state| state.split.active_pane);
            let pane_count = 1 + usize::from(split_open);
            let widths = [
                299, 300, 310, 320, 340, 359, 360, 390, 399, 400, 459, 460, 499, 500, 504, 524,
                639, 640, 768, 1280,
            ];
            let sidebars = [(768, 240), (768, 248), (1280, 248)];
            for (width, sidebar_width) in widths.into_iter().map(|width| (width, 0)).chain(sidebars)
            {
                let case = format!(
                    "window {width}px, sidebar {sidebar_width}px, readonly {readonly}, split {split_open}"
                );
                shell.app.update(|cx| {
                    shell
                        .handle
                        .update(cx, |view, window, cx| {
                            view.close_header_overlay(window, cx);
                        })
                        .unwrap();
                });
                shell.state(|state| {
                    state.sidebar.open = sidebar_width > 0;
                    state.sidebar.width = if sidebar_width > 0 {
                        sidebar_width as f32
                    } else {
                        default_sidebar_width
                    };
                    assert_eq!(state.split.panes.len(), pane_count, "{case}");
                    state.split.focus_pane(active);
                    state.open_doc_in_active_pane(&yesterday);
                });
                shell.resize(width, 800);
                assert_doc(&shell, &yesterday);
                let frame = shell.frame();
                assert!(
                    !frame.elements.contains_key("desktop.header.menu"),
                    "{case}"
                );
                assert_eq!(
                    frame.elements.contains_key("desktop.topbar.sidebar_toggle"),
                    sidebar_width == 0,
                    "{case}"
                );
                let visible: Vec<_> = (0..pane_count)
                    .filter(|index| {
                        frame
                            .elements
                            .contains_key(&format!("desktop.pane.{index}"))
                    })
                    .collect();
                let folded = width < 640;
                assert_eq!(
                    visible.len(),
                    1 + usize::from(split_open && !folded),
                    "{case}"
                );

                for (position, &index) in visible.iter().enumerate() {
                    let prefix = if index == 0 {
                        "desktop.topbar".into()
                    } else {
                        format!("desktop.pane.{index}.topbar")
                    };
                    let pane = frame.elements[&format!("desktop.pane.{index}")].bounds;
                    let pane_width = (width - sidebar_width) as f32 / visible.len() as f32;
                    assert_eq!(
                        pane.x,
                        sidebar_width as f32 + position as f32 * pane_width,
                        "{case}"
                    );
                    assert_eq!(pane.width, pane_width, "{case}");
                    assert_journal_header(
                        &frame,
                        &prefix,
                        pane,
                        [
                            ("today", pane.width >= 300.0),
                            ("more", true),
                            ("inspector_toggle", position + 1 == visible.len()),
                            ("close_split", false),
                            ("share", !split_open && pane.width >= 500.0),
                        ],
                        position == 0 && sidebar_width == 0,
                        readonly,
                        &case,
                    );
                    if split_open {
                        let trigger = frame.elements[&format!("{prefix}.split_indicator")].bounds;
                        assert_eq!((trigger.width, trigger.height), (60.0, 15.0), "{case}");
                        let scope = format!("{prefix}.");
                        for (id, element) in &frame.elements {
                            let Some(name) =
                                ui::harness::local_id_of(id).strip_prefix(scope.as_str())
                            else {
                                continue;
                            };
                            if name.starts_with("day.")
                                || matches!(
                                    name,
                                    "journal_week" | "journal_previous" | "journal_next" | "today"
                                )
                            {
                                let bounds = element.bounds;
                                assert!(
                                    bounds.center_y() >= trigger.bottom(),
                                    "{id} center lies inside the split indicator strip: {case}"
                                );
                            }
                        }
                    }
                }

                let prefix = if active == 0 {
                    "desktop.topbar".into()
                } else {
                    format!("desktop.pane.{active}.topbar")
                };
                if frame.elements.contains_key(&format!("{prefix}.today")) {
                    shell.click(&format!("{prefix}.today"));
                    assert!(
                        !shell.frame().elements.contains_key("desktop.header.menu"),
                        "Today opened More: {case}"
                    );
                    shell.state(|state| {
                        assert_eq!(state.split.active_pane, active, "{case}");
                        assert_eq!(
                            state.split.active().active_route().doc_id(),
                            Some("doc-journal-today"),
                            "{case}"
                        );
                    });
                }
                shell.click(&format!("{prefix}.more"));
                let menu = shell.frame();
                assert!(
                    menu.elements.contains_key("desktop.header.menu.favorite"),
                    "{case}"
                );
                assert!(
                    menu.elements.contains_key("desktop.header.menu.doc_info"),
                    "{case}"
                );
            }
        }
    }
}

fn assert_journal_header(
    frame: &FrameSnapshot,
    prefix: &str,
    pane: ui::SnapshotRect,
    actions: [(&str, bool); 5],
    sidebar_toggle: bool,
    readonly: bool,
    case: &str,
) {
    let elements = &frame.elements;
    for (name, visible) in actions.into_iter().chain([
        ("journal_previous", true),
        ("journal_next", true),
        ("mode.page", true),
        ("mode.edgeless", true),
    ]) {
        let id = format!("{prefix}.{name}");
        assert_eq!(
            elements.get(&id).map(|el| el.interactive),
            visible.then_some(true),
            "{id}: {case}"
        );
    }
    let sidebar = "desktop.topbar.sidebar_toggle";
    if sidebar_toggle {
        assert!(elements[sidebar].interactive, "{case}");
    }
    assert_eq!(
        elements.contains_key(&format!("{prefix}.readonly_sqlite_badge")),
        readonly,
        "{case}"
    );
    for name in ["favorite", "doc_info"] {
        assert!(
            !elements.contains_key(&format!("{prefix}.{name}")),
            "{name}: {case}"
        );
    }

    let fits = |outer: ui::SnapshotRect, inner: ui::SnapshotRect| {
        inner.x >= outer.x - 0.5
            && inner.right() <= outer.right() + 0.5
            && inner.y >= outer.y - 0.5
            && inner.bottom() <= outer.bottom() + 0.5
    };
    assert_week_picker_centered(frame, prefix);
    let week = elements[&format!("{prefix}.journal_week")].bounds;
    let mode = elements[&format!("{prefix}.mode_switch")].bounds;
    let mut controls = Vec::new();
    let mut days = 0;
    for el in elements.values() {
        let name = if el.local_id() == sidebar {
            if !sidebar_toggle {
                continue;
            }
            "sidebar_toggle"
        } else if let Some(name) = el
            .local_id()
            .strip_prefix(prefix)
            .and_then(|id| id.strip_prefix('.'))
        {
            name
        } else {
            continue;
        };
        assert!(
            fits(pane, el.bounds),
            "{} {:?} outside {pane:?}: {case}",
            el.id,
            el.bounds
        );
        assert!(
            fits(el.content_mask, el.bounds),
            "{} {:?} clipped by {:?}: {case}",
            el.id,
            el.bounds,
            el.content_mask
        );
        if name.starts_with("day.") {
            days += 1;
            assert!(el.interactive && fits(week, el.bounds), "{}: {case}", el.id);
        }
        if name.starts_with("mode.") {
            assert!(fits(mode, el.bounds), "{}: {case}", el.id);
        }
        if !matches!(name, "mode_switch" | "journal_week" | "split_indicator") {
            controls.push(el);
        }
    }
    assert!((1..=7).contains(&days), "{case}");
    controls.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x));
    for pair in controls.windows(2) {
        assert!(
            pair[0].bounds.right() <= pair[1].bounds.x + 0.5,
            "{} overlaps {}: {case}",
            pair[0].id,
            pair[1].id,
        );
    }
}

fn assert_week_picker_centered(frame: &FrameSnapshot, prefix: &str) {
    let elements = &frame.elements;
    let header_id = if prefix == "desktop.topbar" {
        "desktop.workbench.topbar"
    } else {
        prefix
    };
    let header = elements[header_id].bounds;
    let week = elements[&format!("{prefix}.journal_week")].bounds;
    let top = week.y - header.y;
    let bottom = header.bottom() - week.bottom();
    assert!(top >= 4.0 && bottom >= 4.0, "{header:?}, {week:?}");
    assert!((top - bottom).abs() <= 1.0, "{header:?}, {week:?}");
    let day_prefix = format!("{prefix}.day.");
    for day in elements
        .values()
        .filter(|element| ui::harness::local_id_of(&element.id).starts_with(&day_prefix))
    {
        assert_eq!(day.bounds.y, week.y);
        assert_eq!(day.bounds.height, week.height);
    }
}

#[test]
fn today_opens_the_first_journal_from_another_document_on_the_same_date() {
    for readonly in [false, true] {
        let mut state = seeded(false);
        let other =
            state
                .store
                .create_doc("Another journal", DocMode::Page, Some(TODAY.into()), 1_000);
        let mut ids = ["doc-journal-today", &other];
        ids.sort_unstable();
        assert_eq!(state.journal_doc_id(TODAY), Some(ids[0]));
        if readonly {
            mark_readonly(&mut state);
        }
        state.navigate_active_pane(DesktopRoute::AllDocs);
        state.navigate_active_pane(DesktopRoute::Doc(ids[1].into()));
        let shell = TestShell::open(state, 500);
        shell.click("desktop.topbar.today");
        assert_doc(&shell, ids[0]);
        shell.click("desktop.topbar.today");
        assert_doc(&shell, ids[0]);
        shell.state(|state| {
            assert!(state.split.active_mut().go_back());
            assert_eq!(state.split.active().active_route(), &DesktopRoute::AllDocs);
        });
    }
}

#[test]
fn picking_an_existing_journal_preserves_the_empty_date_in_single_and_split_history() {
    for split in [false, true] {
        let mut state = seeded(false);
        state.store.docs.remove("doc-journal-today");
        let yesterday =
            state
                .store
                .create_doc("Yesterday", DocMode::Page, Some(YESTERDAY.into()), 1_000);
        if split {
            state.open_split_edgeless_for_active_doc();
            assert_eq!(state.split.active_pane, 1);
        }
        state.navigate_active_pane(DesktopRoute::AllDocs);
        state.select_journal_date(TODAY);
        let shell = TestShell::open(state, 1280);
        let topbar = if split {
            "desktop.pane.1.topbar"
        } else {
            "desktop.topbar"
        };

        shell.click(&format!("{topbar}.inspector_toggle"));
        shell.click("desktop.inspector.tab.journal");
        shell.click("desktop.inspector.journal.day.2026-12-01");
        assert_doc(&shell, &yesterday);
        shell.state(|state| {
            assert_eq!(state.split.active_pane, usize::from(split));
            assert!(state.split.active_mut().go_back());
            let pane = state.split.active();
            assert_eq!(pane.active_route(), &DesktopRoute::Journals);
            assert_eq!(state.journal_date(pane), TODAY);
        });
    }
}

#[test]
fn a_new_journal_replaces_the_placeholder_for_the_same_date() {
    for reconcile in [false, true] {
        let mut state = seeded(false);
        state.store.docs.remove("doc-journal-today");
        state.navigate_active_pane(DesktopRoute::AllDocs);
        state.select_journal_date(TODAY);
        let id = state
            .store
            .create_doc("Synced journal", DocMode::Page, Some(TODAY.into()), 1_000);
        if reconcile {
            state.reconcile_doc_routes();
        } else {
            state.select_journal_date(TODAY);
        }
        assert_eq!(
            state.split.active().active_route().doc_id(),
            Some(id.as_str())
        );
        assert!(state.split.active_mut().go_back());
        assert_eq!(state.split.active().active_route(), &DesktopRoute::AllDocs);
    }
}

#[test]
fn sqlite_readonly_badge_covers_document_and_non_document_topbars() {
    for readonly in [false, true] {
        let shell = TestShell::open(seeded(readonly), 1280);
        for route in [
            DesktopRoute::Doc("doc-arch".into()),
            DesktopRoute::Doc("doc-journal-today".into()),
            DesktopRoute::AllDocs,
            DesktopRoute::Trash,
            DesktopRoute::Journals,
            DesktopRoute::Collection("col-rust-core".into()),
            DesktopRoute::Tag("rust".into()),
        ] {
            shell.state(|state| {
                if route == DesktopRoute::Journals {
                    state.select_journal_date(YESTERDAY);
                } else {
                    state.navigate_active_pane(route.clone());
                }
                assert_eq!(state.split.active().active_route(), &route);
            });
            let frame = shell.frame();
            let badge = frame.elements.get("desktop.topbar.readonly_sqlite_badge");
            assert_eq!(badge.is_some(), readonly, "{route:?}");
            if let Some(badge) = badge {
                assert!(!badge.interactive, "{route:?}");
            }
        }
    }
}

#[test]
fn topbar_document_actions_follow_pane_width_and_remain_available_in_more() {
    for (width, split, show_share, show_doc_actions) in [
        (299, false, false, false),
        (300, false, false, true),
        (499, false, false, true),
        (500, false, true, true),
        (1280, true, false, true),
    ] {
        let mut state = seeded(false);
        state.navigate_active_pane(DesktopRoute::Doc("doc-arch".into()));
        if split {
            state.open_split_edgeless_for_active_doc();
            state
                .split
                .active_mut()
                .set_mode(crate::split_view::DocViewMode::Page);
        }
        let shell = TestShell::open(state, width);
        let frame = shell.frame();
        for (id, expected) in [
            ("desktop.topbar.share", show_share),
            ("desktop.topbar.favorite", show_doc_actions),
            ("desktop.topbar.doc_info", show_doc_actions),
        ] {
            assert_eq!(
                frame.elements.contains_key(id),
                expected,
                "{id} at {width}px"
            );
        }
        shell.click("desktop.topbar.more");
        let menu = shell.frame();
        assert_eq!(
            menu.elements.contains_key("desktop.header.menu.share"),
            !show_share
        );
        assert!(menu.elements.contains_key("desktop.header.menu.favorite"));
        if !show_doc_actions {
            shell.click("desktop.header.menu.doc_info");
            assert!(shell.frame().elements.contains_key("desktop.header.dialog"));
        } else if split {
            shell.click("desktop.header.menu.share");
            assert!(
                shell
                    .frame()
                    .elements
                    .contains_key("desktop.header.share.copy")
            );
        }
    }
}
