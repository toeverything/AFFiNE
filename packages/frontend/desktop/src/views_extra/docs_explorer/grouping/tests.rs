use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};

use affine_store::workspace_db::{NavigationEdit, WorkspaceTag};
use ui::{
    AppContext, Application, Bounds, Context, Entity, HeadlessPlatform, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Window, WindowBounds,
    WindowOptions, point, px, size,
};

use super::*;
use crate::{
    DesktopAppState, DesktopShellView, palette_for, register_desktop_fonts,
    views_extra::{
        PaneLocation,
        docs_explorer::cache::{ExplorerOrderLru, RevSet},
    },
};

#[test]
fn cmp_lowercase_and_tag_grouping_match_to_lowercase_without_uppercase_inversion() {
    let labels = [
        "[draft]",
        "_alpha",
        "Alpha",
        "beta",
        "Éclair",
        "eclair",
        "İstanbul",
        "zebra",
        "文档",
    ];
    for &lhs in &labels {
        for &rhs in &labels {
            assert_eq!(
                cmp_lowercase(lhs, rhs),
                lhs.to_lowercase().cmp(&rhs.to_lowercase()),
                "mismatch comparing {lhs:?} vs {rhs:?}"
            );
        }
    }

    let mut store = DesktopDocStore::seed_showcase("2026-12-03");
    for (idx, name) in ["zebra", "_alpha", "Beta", "[draft]", "Alpha", "Éclair"]
        .into_iter()
        .enumerate()
    {
        store
            .directory
            .db_mut()
            .edit_navigation(
                &NavigationEdit::CreateTag(WorkspaceTag {
                    id: format!("tag-{idx}"),
                    name: name.into(),
                    color: "var(--affine-tag-blue)".into(),
                }),
                2_000_000_000 + idx as i64,
            )
            .expect("create tag");
    }
    store.load_navigation();

    let d0 = store.create_doc("One", DocMode::Page, None, 2_000_000_010);
    let d1 = store.create_doc("Two", DocMode::Page, None, 2_000_000_020);
    // Include duplicate tag ids on one document to verify deduplication without per-doc BTreeSet.
    store.docs.get_mut(&d0).expect("d0").meta.tags = vec![
        "tag-0".into(),
        "tag-1".into(),
        "tag-1".into(),
        "tag-3".into(),
        "tag-5".into(),
    ];
    store.docs.get_mut(&d1).expect("d1").meta.tags = vec!["tag-2".into(), "tag-4".into()];
    store.touch_meta();

    let props = store.explorer_property_snapshot();
    let builtin = store.builtin_property_snapshot();
    let docs = [&store.docs[&d0].meta, &store.docs[&d1].meta];
    let groups = group_docs(
        &ExplorerGroupBy::Tags,
        &docs,
        &store,
        (&props, &builtin),
        "2026-12-03",
        ThemeMode::Light,
        Locale::En,
    );
    let tag_labels: Vec<&str> = groups
        .iter()
        .filter(|g| !g.key.is_empty())
        .map(|g| g.label.as_str())
        .collect();
    assert_eq!(
        tag_labels,
        vec!["[draft]", "_alpha", "Alpha", "Beta", "zebra", "Éclair"]
    );
    let alpha_group = groups
        .iter()
        .find(|g| g.key == "tag-1")
        .expect("_alpha group");
    assert_eq!(
        alpha_group.doc_ids.iter().filter(|id| *id == &d0).count(),
        1
    );
}

#[test]
fn tag_grouping_places_dangling_only_docs_in_untagged_without_orphan_header() {
    let mut store = DesktopDocStore::seed_showcase("2026-12-10");
    let d_only_orphan = store.create_doc("Orphan Only", DocMode::Page, None, 2_000_000_010);
    let d_mixed = store.create_doc("Mixed", DocMode::Page, None, 2_000_000_020);
    store.docs.get_mut(&d_only_orphan).expect("d0").meta.tags = vec!["ZMUt3P1UEZ".into()];
    store.docs.get_mut(&d_mixed).expect("d1").meta.tags = vec!["ZMUt3P1UEZ".into(), "rust".into()];
    store.touch_meta();

    let props = store.explorer_property_snapshot();
    let builtin = store.builtin_property_snapshot();
    let docs = [&store.docs[&d_only_orphan].meta, &store.docs[&d_mixed].meta];
    let groups = group_docs(
        &ExplorerGroupBy::Tags,
        &docs,
        &store,
        (&props, &builtin),
        "2026-12-10",
        ThemeMode::Light,
        Locale::En,
    );
    assert!(
        !groups
            .iter()
            .any(|g| g.key == "ZMUt3P1UEZ" || g.label == "ZMUt3P1UEZ")
    );
    let rust_group = groups.iter().find(|g| g.key == "rust").expect("rust group");
    assert_eq!(rust_group.doc_ids.as_ref(), &[d_mixed]);
    let untagged = groups
        .iter()
        .find(|g| g.key.is_empty())
        .expect("untagged group");
    assert_eq!(untagged.doc_ids.as_ref(), &[d_only_orphan]);
}

struct HeaderTestView {
    shell: Entity<DesktopShellView>,
    location: PaneLocation,
    group: ExplorerGroup,
    strong_count_delta: Rc<Cell<usize>>,
    controls_slot: Rc<RefCell<Option<Controls>>>,
}

impl ui::Render for HeaderTestView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = Controls::keyed(self.shell.clone(), self.location.clone(), window, cx);
        *self.controls_slot.borrow_mut() = Some(controls.clone());
        let (selecting, selected) = {
            let state = controls.state.read(cx);
            (state.selecting, state.selected.clone())
        };
        let before = Rc::strong_count(&self.group.doc_ids);
        let element = render_group_header(
            &self.group,
            false,
            (selecting, true),
            &selected,
            palette_for(ThemeMode::Light),
            &controls,
            cx,
        );
        let after = Rc::strong_count(&self.group.doc_ids);
        self.strong_count_delta.set(after - before);
        element
    }
}

#[test]
fn grouped_1000_docs_share_rc_doc_ids_and_group_select_all_enters_select_mode_without_collapsing() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-03");
    let mut created_ids = Vec::with_capacity(1_000);
    for idx in 0..1_000 {
        let id = state.store.create_doc(
            format!("Group Doc {idx:04}"),
            DocMode::Page,
            None,
            2_000_000_000_000 + idx as i64,
        );
        created_ids.push(id);
    }

    let mut lru = ExplorerOrderLru::default();
    let collapsed = RevSet::default();
    let empty = RevSet::default();
    let visible = Arc::clone(&state.store.views().visible);
    let cached = lru.resolve(
        &state.store,
        None,
        visible,
        DocOrder::Created,
        true,
        Some(ExplorerGroupBy::DocPrimaryMode),
        &collapsed,
        false,
        &empty,
        "2026-12-03",
        ThemeMode::Light,
        Locale::En,
        "en",
    );

    let page_group = cached.group_by_key("page").expect("page group lookup");
    assert!(cached.group_by_key("missing-group").is_none());
    assert!(page_group.doc_ids.len() >= 1_000);
    assert_eq!(
        group_display_order(&cached.groups).len(),
        cached.order_ids.len()
    );
    let group = page_group.clone();
    assert!(Rc::ptr_eq(&group.doc_ids, &page_group.doc_ids));
    drop(cached);

    let platform = HeadlessPlatform::new(960, 200, 1.0);
    let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
    let strong_count_delta = Rc::new(Cell::new(0));
    let controls_slot = Rc::new(RefCell::new(None));
    let delta_ref = Rc::clone(&strong_count_delta);
    let controls_ref = Rc::clone(&controls_slot);
    let group_for_view = group.clone();
    let handle = app
        .update(|cx| {
            register_desktop_fonts(cx).expect("fonts");
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(960.0), px(200.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    let shell = cx.new(|cx| DesktopShellView::new(state, cx));
                    let location = PaneLocation::read(shell.read(cx), 0).expect("pane 0");
                    cx.new(|_| HeaderTestView {
                        shell,
                        location,
                        group: group_for_view,
                        strong_count_delta: delta_ref,
                        controls_slot: controls_ref,
                    })
                },
            )
        })
        .expect("open window");
    let window = platform.windows().into_iter().next().expect("window");
    window.request_frame();

    // render_group_header shares the existing Rc<[String]> without cloning 1,000 Strings.
    assert_eq!(strong_count_delta.get(), 1);
    let expected_ptr = Rc::as_ptr(&group.doc_ids);

    let click_select = || {
        let bounds = app
            .update(|cx| {
                handle.update(cx, |_, window, _| {
                    window.frame_snapshot().elements["desktop.explorer.group_select.page"].bounds
                })
            })
            .expect("bounds");
        let pos = point(
            px(bounds.x + bounds.width / 2.0),
            px(bounds.y + bounds.height / 2.0),
        );
        window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
            position: pos,
            ..Default::default()
        }));
        window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: Default::default(),
            click_count: 1,
            ..Default::default()
        }));
        window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: pos,
            modifiers: Default::default(),
            click_count: 1,
        }));
        window.request_frame();
    };

    // Outside select mode, Select all starts select mode and inserts every document in the
    // group, and the group stays expanded.
    app.update(|cx| {
        let controls = controls_slot.borrow().as_ref().expect("controls").clone();
        assert!(!controls.state.read(cx).selecting);
    });
    click_select();
    let selected_len = app.update(|cx| {
        let controls = controls_slot.borrow().as_ref().expect("controls").clone();
        let st = controls.state.read(cx);
        assert!(st.selecting);
        assert!(!st.collapsed_groups.contains("page"));
        for id in &created_ids {
            assert!(st.selected.contains(id), "missing selected doc {id}");
        }
        st.selected.len()
    });
    assert_eq!(selected_len, group.doc_ids.len());
    assert_eq!(Rc::as_ptr(&group.doc_ids), expected_ptr);

    // Second click: Clear selection removes every document in the group.
    click_select();
    app.update(|cx| {
        let controls = controls_slot.borrow().as_ref().expect("controls").clone();
        assert!(controls.state.read(cx).selected.is_empty());
    });
}

#[test]
fn explorer_updated_at_grouping_ordering_and_display_distinguish_never_updated_docs() {
    use affine_store::directory::{CreateDocId, CreateDocRequest, DocId};

    const T0: i64 = 1_796_300_000_000; // 2026-12-03
    const T_EDITED_EARLY: i64 = 1_796_213_600_000; // 2026-12-02
    const T_EDITED_LATE: i64 = 1_796_472_800_000; // 2026-12-05

    let mut seed = DesktopDocStore::seed_showcase("2026-12-05");
    let never = seed
        .directory
        .create_doc(CreateDocRequest {
            id: CreateDocId::explicit(DocId::new("doc-never").unwrap()),
            title: "Never Updated".into(),
            mode: DocMode::Page,
            now_ms: T0,
        })
        .expect("create never-updated doc");
    let early = seed
        .directory
        .create_live_doc(CreateDocRequest {
            id: CreateDocId::explicit(DocId::new("doc-early").unwrap()),
            title: "Early Updated".into(),
            mode: DocMode::Page,
            now_ms: T_EDITED_EARLY,
        })
        .expect("create early doc");
    let late = seed
        .directory
        .create_live_doc(CreateDocRequest {
            id: CreateDocId::explicit(DocId::new("doc-late").unwrap()),
            title: "Late Updated".into(),
            mode: DocMode::Page,
            now_ms: T_EDITED_LATE,
        })
        .expect("create late doc");
    let root_update = seed
        .directory
        .db()
        .root()
        .encode_update_v1()
        .expect("encode root");
    let ws_id = seed.active_workspace().id.clone();
    let stored = std::collections::BTreeMap::from([(ws_id, vec![root_update])]);
    let mut store = DesktopDocStore::seed_showcase("2026-12-05");
    let _session = store
        .open_local_session(Some(&stored), T0, |frames| Ok(frames[0].clone()))
        .expect("load workspace");
    let never_id = never.doc_id.as_str().to_owned();
    let early_id = early.doc_id.as_str().to_owned();
    let late_id = late.doc_id.as_str().to_owned();
    let ids: Arc<[String]> = Arc::from([never_id.clone(), early_id.clone(), late_id.clone()]);

    let mut lru = ExplorerOrderLru::default();
    let empty = RevSet::default();
    let resolve = |lru: &mut ExplorerOrderLru,
                   store: &DesktopDocStore,
                   asc: bool,
                   group_by: Option<ExplorerGroupBy>| {
        lru.resolve(
            store,
            None,
            Arc::clone(&ids),
            DocOrder::Updated,
            asc,
            group_by,
            &empty,
            false,
            &empty,
            "2026-12-05",
            ThemeMode::Light,
            Locale::En,
            "en",
        )
    };

    for (asc, expected) in [
        (false, [late_id.clone(), early_id.clone(), never_id.clone()]),
        (true, [early_id.clone(), late_id.clone(), never_id.clone()]),
    ] {
        let ungrouped = resolve(&mut lru, &store, asc, None);
        // Dated docs respect asc/desc; never-updated doc always sorts last.
        assert_eq!(
            ungrouped.order_ids.as_slice(),
            &expected,
            "ungrouped asc={asc}"
        );
        let grouped = resolve(&mut lru, &store, asc, Some(ExplorerGroupBy::UpdatedAt));
        assert_eq!(grouped.order_ids.as_slice(), &expected, "grouped asc={asc}");
        let never_group = grouped
            .group_by_key("")
            .expect("never-updated bucket must exist");
        assert_eq!(
            never_group.label,
            Key::ShellWorkbenchNeverUpdated.t(Locale::En)
        );
        assert_eq!(
            never_group.doc_ids.as_ref(),
            std::slice::from_ref(&never_id)
        );

        let never_meta = &store.get_doc(&never_id).expect("never meta").meta;
        let early_meta = &store.get_doc(&early_id).expect("early meta").meta;
        assert!(
            grouped
                .row_display(never_meta, &store, ThemeMode::Light, Locale::En)
                .updated_label
                .is_none()
        );
        assert!(
            grouped
                .row_display(early_meta, &store, ThemeMode::Light, Locale::En)
                .updated_label
                .is_some()
        );
    }

    // Real edit populates updated_date_ms, moves doc out of Never Updated, and updates order.
    assert!(store.rename_doc(&never_id, "Now Updated", T_EDITED_LATE + 1_000));
    let after_grouped = resolve(&mut lru, &store, false, Some(ExplorerGroupBy::UpdatedAt));
    assert!(after_grouped.group_by_key("").is_none());
    let edited_meta = &store.get_doc(&never_id).expect("edited meta").meta;
    assert!(
        after_grouped
            .row_display(edited_meta, &store, ThemeMode::Light, Locale::En)
            .updated_label
            .is_some()
    );
    let after_desc = resolve(&mut lru, &store, false, None);
    assert_eq!(
        after_desc.order_ids.as_slice(),
        &[never_id.clone(), late_id.clone(), early_id.clone()]
    );
    let after_asc = resolve(&mut lru, &store, true, None);
    assert_eq!(
        after_asc.order_ids.as_slice(),
        &[early_id, late_id, never_id]
    );
}

#[test]
fn memory_mounted_edit_past_throttle_invalidates_warm_explorer_order_and_groups() {
    use std::{cell::Cell, rc::Rc};

    use affine_store::directory::DocMode;
    use blocksuite_playground_doc::{client_id_from_seed, session::PageDocSession};

    use crate::doc_store::DocEditImpact;

    const T_EARLY: i64 = 1_796_212_800_000; // 2026-12-02T12:00:00Z
    const T_MID: i64 = 1_796_385_600_000; // 2026-12-04T12:00:00Z
    const T_LATE: i64 = 1_796_472_000_000; // 2026-12-05T12:00:00Z

    let clock = Rc::new(Cell::new(T_EARLY));
    let mut store = DesktopDocStore::seed_showcase("2026-12-05");
    let clock_ref = Rc::clone(&clock);
    store.wall_clock = Some(Rc::new(move || clock_ref.get()));

    let doc_a = store.create_doc("Doc A", DocMode::Page, None, T_EARLY);
    let _lead = store
        .append_paragraph(&doc_a, "Lead summary", T_EARLY)
        .unwrap();
    let body = store.append_paragraph(&doc_a, "Body", T_EARLY).unwrap();

    clock.set(T_MID);
    let doc_b = store.create_doc("Doc B", DocMode::Page, None, T_MID);

    let ids: Arc<[String]> = Arc::from([doc_a.clone(), doc_b.clone()]);
    let empty = RevSet::default();
    let resolve = |lru: &mut ExplorerOrderLru, store: &DesktopDocStore| {
        lru.resolve(
            store,
            None,
            Arc::clone(&ids),
            DocOrder::Updated,
            false,
            Some(ExplorerGroupBy::UpdatedAt),
            &empty,
            false,
            &empty,
            "2026-12-05",
            ThemeMode::Light,
            Locale::En,
            "en",
        )
    };

    // Pre-warm ExplorerOrderLru: doc_b (Dec 4) precedes doc_a (Dec 2).
    let mut warm_lru = ExplorerOrderLru::default();
    let before = resolve(&mut warm_lru, &store);
    assert_eq!(before.order_ids.as_slice(), &[doc_b.clone(), doc_a.clone()]);

    // Advance wall_clock past 1_000 ms window to Dec 5 and edit body paragraph only.
    let base = store
        .get_doc(&doc_a)
        .unwrap()
        .try_session()
        .unwrap()
        .encode_update_v1()
        .unwrap();
    let mut peer = PageDocSession::new(&doc_a, client_id_from_seed(84)).unwrap();
    peer.apply_remote_update_v1(&base).unwrap();
    let edit = peer
        .insert_text(&body, "prop:text", 4, " later", T_LATE as u64)
        .unwrap()
        .unwrap()
        .update;

    clock.set(T_LATE);
    let impact = store.apply_mounted_doc_update(&doc_a, &edit, &|_, _| {});
    assert_eq!(impact, Some(DocEditImpact::Shell));

    let warm_after = resolve(&mut warm_lru, &store);
    let mut cold_lru = ExplorerOrderLru::default();
    let cold_after = resolve(&mut cold_lru, &store);

    assert_eq!(
        warm_after.order_ids.as_slice(),
        &[doc_a.clone(), doc_b.clone()]
    );
    assert_eq!(warm_after.order_ids, cold_after.order_ids);
    let warm_groups: Vec<(&str, &[String])> = warm_after
        .groups
        .iter()
        .map(|g| (g.key.as_str(), g.doc_ids.as_ref()))
        .collect();
    let cold_groups: Vec<(&str, &[String])> = cold_after
        .groups
        .iter()
        .map(|g| (g.key.as_str(), g.doc_ids.as_ref()))
        .collect();
    assert_eq!(warm_groups, cold_groups);
}
