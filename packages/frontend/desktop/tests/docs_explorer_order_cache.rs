//! Docs explorer order and row-key cache verification and 1,024-document frame benchmark.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    time::Instant,
};

use affine_desktop::{
    DesktopAppState, DesktopCollection, DesktopRoute, DesktopShellView, register_desktop_fonts,
};
use affine_store::directory::DocMode;
use ui::{
    AppContext, Application, ApplicationHandle, Bounds, HeadlessPlatform, HeadlessWindow,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, Point,
    ScrollDelta, ScrollEvent, ScrollSource, SnapshotRect, TouchPhase, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use ui_tokens::ThemeMode;

thread_local! {
    static COUNTS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ROW_KEY_SLICE_ALLOCS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

fn record(bytes: usize) {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        if bytes == ROW_KEY_SLICE_BYTES {
            let _ = ROW_KEY_SLICE_ALLOCS.try_with(|allocs| allocs.set(allocs.get() + 1));
        }
        let _ = COUNTS.try_with(|counts| {
            let (calls, total) = counts.get();
            counts.set((calls + 1, total + bytes as u64));
        });
    }
}

// SAFETY: Delegates directly to `System` while tracking per-thread allocation counts in TLS.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const BENCH_DOCS: usize = 1_024;
// A row key holds a String and a u64. An Rc slice also holds two reference counts.
const ROW_KEY_SLICE_BYTES: usize = size_of::<(String, u64)>() * BENCH_DOCS + 2 * size_of::<usize>();
const BENCH_TAGS: [&str; 4] = ["rust", "architecture", "release", "design"];
const BASE_TIME: i64 = 1_900_000_000_000;

struct Shell {
    app: ApplicationHandle,
    handle: WindowHandle<DesktopShellView>,
    window: HeadlessWindow,
}

impl Shell {
    fn with_state(width: u32, state: DesktopAppState) -> Self {
        let platform = HeadlessPlatform::new(width, 800, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            register_desktop_fonts(cx).expect("desktop fonts");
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
            .expect("desktop window")
        });
        let window = platform.windows().remove(0);
        window.request_frame();
        window.request_frame();
        Self {
            app,
            handle,
            window,
        }
    }

    fn update<T>(
        &self,
        f: impl FnOnce(&mut DesktopShellView, &mut ui::Window, &mut ui::Context<DesktopShellView>) -> T,
    ) -> T {
        self.app
            .update(|cx| self.handle.update(cx, f).expect("desktop view"))
    }

    fn bounds(&self, id: &str) -> SnapshotRect {
        self.update(|_, window, _| window.frame_snapshot().elements[id].bounds)
    }

    fn contains(&self, id: &str) -> bool {
        self.update(|_, window, _| window.frame_snapshot().elements.contains_key(id))
    }

    fn text(&self, id: &str) -> Option<String> {
        self.update(|_, window, _| window.frame_snapshot().elements.get(id)?.text.clone())
    }

    fn visible_doc_ids_in_order(&self) -> Vec<String> {
        self.update(|_, window, _| {
            let snapshot = window.frame_snapshot();
            let mut rows: Vec<_> = snapshot
                .elements
                .iter()
                .filter_map(|(id, el)| {
                    let doc_id = id.strip_prefix("desktop.list.doc.")?;
                    Some((el.bounds.y, el.bounds.x, doc_id.to_owned()))
                })
                .collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            rows.into_iter().map(|(_, _, id)| id).collect()
        })
    }

    fn click_point(&self, pos: Point<ui::Pixels>) {
        self.window.simulate_click(pos);
        self.window.request_frame();
    }

    fn click(&self, id: &str) {
        let b = self.bounds(id);
        self.click_point(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
    }

    fn press(&self, id: &str, button: MouseButton, modifiers: Modifiers) {
        let b = self.bounds(id);
        let position = point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0));
        self.window
            .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                ..Default::default()
            }));
        self.window
            .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }));
        self.window.request_frame();
    }

    fn hover_point(&self, x: f32, y: f32) {
        self.window
            .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                ..Default::default()
            }));
        self.window.request_frame();
    }

    fn scroll(&self, x: f32, y: f32, delta: f32) {
        self.window
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(delta))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        self.window.request_frame();
    }

    /// Click an item (0-indexed) in the explorer Sort menu.
    fn select_sort_option(&self, index: usize) {
        let grid = self.bounds("desktop.explorer.grid");
        let sort_pos = point(
            px(grid.x + grid.width + 20.0),
            px(grid.y + grid.height / 2.0),
        );
        self.click_point(sort_pos);
        assert!(
            self.contains("desktop.explorer.menu"),
            "sort menu must open"
        );
        let menu = self.bounds("desktop.explorer.menu");
        let item_pos = point(
            px(menu.x + 60.0),
            px(menu.y + 4.0 + 14.0 + index as f32 * 28.0),
        );
        self.click_point(item_pos);
        assert!(
            !self.contains("desktop.explorer.menu"),
            "sort menu must close"
        );
    }

    /// Click an item (0: All, 1: Page, 2: Edgeless) in the explorer Filter menu.
    fn select_filter_option(&self, index: usize) {
        let select = self.bounds("desktop.explorer.select");
        let filter_pos = point(px(select.x - 20.0), px(select.y + select.height / 2.0));
        self.click_point(filter_pos);
        assert!(
            self.contains("desktop.explorer.menu"),
            "filter menu must open"
        );
        let menu = self.bounds("desktop.explorer.menu");
        let item_pos = point(
            px(menu.x + 60.0),
            px(menu.y + 4.0 + 14.0 + index as f32 * 28.0),
        );
        self.click_point(item_pos);
        assert!(
            !self.contains("desktop.explorer.menu"),
            "filter menu must close"
        );
    }

    fn measure_frame<F: FnMut()>(&self, mut trigger: F) -> (f64, u64, u64) {
        trigger();
        COUNTS.with(|counts| counts.set((0, 0)));
        COUNTING.with(|counting| counting.set(true));
        let start = Instant::now();
        self.window.request_frame();
        let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
        COUNTING.with(|counting| counting.set(false));
        let (calls, bytes) = COUNTS.with(Cell::get);
        (elapsed_ms, calls, bytes)
    }
}

fn large_explorer_state() -> (DesktopAppState, Vec<String>) {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let mut ids = Vec::with_capacity(BENCH_DOCS);
    for index in 0..BENCH_DOCS {
        let shuffled = (index * 37 + 13) % BENCH_DOCS;
        let mode = if index % 4 == 0 {
            DocMode::Edgeless
        } else {
            DocMode::Page
        };
        let id = state.store.create_doc(
            format!("Doc {shuffled:04} Design Review Note"),
            mode,
            None,
            BASE_TIME + index as i64 * 10,
        );
        if let Some(entry) = state.store.docs.get_mut(&id) {
            entry.meta.summary = format!(
                "Detailed summary for doc {shuffled:04} covering architecture, storage, and layout."
            );
            entry.meta.tags = BENCH_TAGS.iter().map(|t| (*t).to_owned()).collect();
        }
        ids.push(id);
    }
    // Rebuild derived views after direct tag/summary initialization.
    let last_id = ids.last().expect("last doc").clone();
    assert!(state.store.rename_doc(
        &last_id,
        "Doc 0999 Design Review Note",
        BASE_TIME + (BENCH_DOCS as i64) * 10,
    ));
    state.navigate_active_pane(DesktopRoute::AllDocs);
    (state, ids)
}

fn median_f64(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn median_u64(values: &mut [u64]) -> u64 {
    values.sort_unstable();
    values[values.len() / 2]
}

#[test]
fn bench_1024_docs_explorer_scroll_and_redraw_frames() {
    let (state, _ids) = large_explorer_state();
    let shell = Shell::with_state(1280, state);

    let mut redraw_allocs_by_mode = Vec::new();
    for (label, sort_index) in [
        ("Updated descending", None),
        ("Title ascending", Some(4usize)),
    ] {
        if let Some(index) = sort_index {
            shell.select_sort_option(index);
        }

        // Warmup frames after mode switch.
        for _ in 0..3 {
            shell.app.update(|cx| {
                shell
                    .handle
                    .update(cx, |_, _, cx| cx.notify())
                    .expect("notify");
            });
            shell.window.request_frame();
        }

        let mut redraw_ms = Vec::with_capacity(15);
        let mut redraw_calls = Vec::with_capacity(15);
        let mut redraw_bytes = Vec::with_capacity(15);
        for _ in 0..15 {
            let (ms, calls, bytes) = shell.measure_frame(|| {
                shell.app.update(|cx| {
                    shell
                        .handle
                        .update(cx, |_, _, cx| cx.notify())
                        .expect("notify");
                });
            });
            redraw_ms.push(ms);
            redraw_calls.push(calls);
            redraw_bytes.push(bytes);
        }

        let mut scroll_ms = Vec::with_capacity(15);
        let mut scroll_calls = Vec::with_capacity(15);
        let mut scroll_bytes = Vec::with_capacity(15);
        for step in 0..15 {
            let delta = if step % 2 == 0 { -64.0 } else { -48.0 };
            let (ms, calls, bytes) = shell.measure_frame(|| {
                shell
                    .window
                    .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                        position: point(px(640.0), px(400.0)),
                        delta: ScrollDelta::Pixels(point(px(0.0), px(delta))),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    }));
            });
            scroll_ms.push(ms);
            scroll_calls.push(calls);
            scroll_bytes.push(bytes);
        }

        let r_ms = median_f64(&mut redraw_ms);
        let r_calls = median_u64(&mut redraw_calls);
        let r_bytes = median_u64(&mut redraw_bytes);
        let s_ms = median_f64(&mut scroll_ms);
        let s_calls = median_u64(&mut scroll_calls);
        let s_bytes = median_u64(&mut scroll_bytes);
        println!(
            "[{label}] redraw median: {r_ms:.3} ms, {r_calls} allocs, {:.1} KB ({r_bytes} B) | scroll median: {s_ms:.3} ms, {s_calls} allocs, {:.1} KB ({s_bytes} B)",
            r_bytes as f64 / 1024.0,
            s_bytes as f64 / 1024.0,
        );
        // Uncached 1,024-doc frames allocate >9,200 (Updated) / >10,700 (Title) calls.
        assert!(
            r_calls < 8_200,
            "[{label}] redraw allocated too many calls ({r_calls}); order cache likely missed"
        );
        redraw_allocs_by_mode.push(r_calls);
    }

    // Cached Title redraws must not pay per-doc to_lowercase() allocations
    // (small delta reflects different visible rows in the viewport).
    assert!(
        redraw_allocs_by_mode[1].saturating_sub(redraw_allocs_by_mode[0]) < 600,
        "Title redraw allocs ({}) exceeded Updated ({}) by 600 or more",
        redraw_allocs_by_mode[1],
        redraw_allocs_by_mode[0]
    );

    // Continuous wheel scroll across 1,024 docs shifts visible rows cleanly.
    let before_scroll = shell.visible_doc_ids_in_order();
    shell.scroll(640.0, 400.0, -600.0);
    let after_scroll = shell.visible_doc_ids_in_order();
    assert_ne!(before_scroll, after_scroll);
}

#[test]
fn trash_hot_frame_does_not_copy_row_key_buffer_for_1024_docs() {
    let (mut state, ids) = large_explorer_state();
    let seeded_trash = state.store.trashed_docs().len();
    for id in ids.iter().take(BENCH_DOCS - seeded_trash) {
        assert!(state.store.trash_doc(id, BASE_TIME + 20_000));
    }
    assert_eq!(state.store.trashed_docs().len(), BENCH_DOCS);
    state.navigate_active_pane(DesktopRoute::Trash);
    let shell = Shell::with_state(1280, state);
    assert!(shell.contains("desktop.trash.view"));

    ROW_KEY_SLICE_ALLOCS.with(|allocs| allocs.set(0));
    COUNTING.with(|counting| counting.set(true));
    shell.update(|_, _, cx| cx.notify());
    shell.window.request_frame();
    COUNTING.with(|counting| counting.set(false));

    assert_eq!(
        ROW_KEY_SLICE_ALLOCS.with(Cell::get),
        0,
        "the frame must not copy the vector into an Rc slice"
    );
}

#[test]
fn explorer_order_sort_filter_mutations_routes_grid_and_selection_stay_accurate() {
    let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
    let doc_alpha = state
        .store
        .create_doc("Alpha Doc", DocMode::Page, None, BASE_TIME + 100);
    let doc_beta = state
        .store
        .create_doc("Beta Board", DocMode::Edgeless, None, BASE_TIME + 300);
    let doc_gamma = state
        .store
        .create_doc("Gamma Doc", DocMode::Page, None, BASE_TIME + 200);
    state.store.docs.get_mut(&doc_alpha).unwrap().meta.tags = vec!["architecture".into()];
    state.store.docs.get_mut(&doc_beta).unwrap().meta.tags = vec!["design".into()];
    state.store.docs.get_mut(&doc_gamma).unwrap().meta.tags = vec!["architecture".into()];
    state.store.collections.push(DesktopCollection {
        id: "col-cache-test".into(),
        name: "Cache Test Collection".into(),
        rules: vec![affine_client::domain::CollectionRule::IncludeDocIds(vec![
            doc_alpha.clone(),
            doc_gamma.clone(),
        ])],
    });
    state.store.toggle_favorite(&doc_alpha);
    state.store.toggle_favorite(&doc_alpha);
    state.navigate_active_pane(DesktopRoute::AllDocs);

    let shell = Shell::with_state(1280, state);

    // Default: Updated descending => beta (300), gamma (200), alpha (100), ...
    let initial = shell.visible_doc_ids_in_order();
    assert_eq!(
        &initial[..3],
        &[doc_beta.clone(), doc_gamma.clone(), doc_alpha.clone()]
    );

    // Hover & repeated frames keep identical order.
    let row = shell.bounds(&format!("desktop.list.doc.{doc_beta}"));
    shell.hover_point(row.x + 24.0, row.y + row.height / 2.0);
    assert_eq!(shell.visible_doc_ids_in_order(), initial);

    // Sort by Title ascending (index 4): Alpha Doc comes before Beta Board and Gamma Doc.
    shell.select_sort_option(4);
    let by_title = shell.visible_doc_ids_in_order();
    let pos_alpha = by_title.iter().position(|id| id == &doc_alpha).unwrap();
    let pos_beta = by_title.iter().position(|id| id == &doc_beta).unwrap();
    let pos_gamma = by_title.iter().position(|id| id == &doc_gamma).unwrap();
    assert!(pos_alpha < pos_beta && pos_beta < pos_gamma);

    // Sort by Title descending (index 5): Gamma comes before Beta and Alpha.
    shell.select_sort_option(5);
    let by_title_desc = shell.visible_doc_ids_in_order();
    let pos_alpha = by_title_desc
        .iter()
        .position(|id| id == &doc_alpha)
        .unwrap();
    let pos_beta = by_title_desc.iter().position(|id| id == &doc_beta).unwrap();
    let pos_gamma = by_title_desc
        .iter()
        .position(|id| id == &doc_gamma)
        .unwrap();
    assert!(pos_gamma < pos_beta && pos_beta < pos_alpha);

    // Sort by Created ascending (index 2) and descending (index 3).
    shell.select_sort_option(2);
    let by_created_asc = shell.visible_doc_ids_in_order();
    assert!(!by_created_asc.is_empty());
    shell.select_sort_option(3);
    let by_created_desc = shell.visible_doc_ids_in_order();
    assert_eq!(by_created_desc[0], doc_beta);

    // Filter to Edgeless (index 2): Page docs vanish, Edgeless remains.
    shell.select_filter_option(2);
    let edgeless_only = shell.visible_doc_ids_in_order();
    assert!(edgeless_only.contains(&doc_beta));
    assert!(!edgeless_only.contains(&doc_alpha));
    assert!(!edgeless_only.contains(&doc_gamma));

    // Back to All filter (index 0) and Updated descending (index 1).
    shell.select_filter_option(0);
    shell.select_sort_option(1);
    assert_eq!(
        &shell.visible_doc_ids_in_order()[..3],
        &[doc_beta.clone(), doc_gamma.clone(), doc_alpha.clone()]
    );

    // Mutate title & updated timestamp -> invalidates immediately.
    shell.update(|s, _, cx| {
        assert!(
            s.state
                .store
                .rename_doc(&doc_alpha, "Zeta Updated", BASE_TIME + 500)
        );
        cx.notify();
    });
    shell.window.request_frame();
    assert_eq!(shell.visible_doc_ids_in_order()[0], doc_alpha);

    // Create new doc -> appears first under Updated descending.
    let created = shell.update(|s, _, cx| {
        let id = s
            .state
            .store
            .create_doc("Newest Doc", DocMode::Page, None, BASE_TIME + 900);
        cx.notify();
        id
    });
    shell.window.request_frame();
    assert_eq!(shell.visible_doc_ids_in_order()[0], created);

    // Trash doc -> disappears immediately.
    shell.update(|s, _, cx| {
        assert!(s.state.store.trash_doc(&created, BASE_TIME + 910));
        cx.notify();
    });
    shell.window.request_frame();
    assert!(!shell.visible_doc_ids_in_order().contains(&created));

    // Update doc summary & timestamp via append_paragraph -> invalidates cleanly.
    shell.update(|s, _, cx| {
        assert!(
            s.state
                .store
                .append_paragraph(&doc_beta, "Updated summary paragraph", BASE_TIME + 905)
                .is_some()
        );
        cx.notify();
    });
    shell.window.request_frame();
    assert_eq!(shell.visible_doc_ids_in_order()[0], doc_beta);

    // Switch routes: Tag("architecture") and Collection("col-cache-test").
    shell.update(|s, _, cx| {
        s.state
            .navigate_active_pane(DesktopRoute::Tag("architecture".into()));
        cx.notify();
    });
    shell.window.request_frame();
    let tag_docs = shell.visible_doc_ids_in_order();
    assert!(tag_docs.contains(&doc_alpha));
    assert!(tag_docs.contains(&doc_gamma));
    assert!(!tag_docs.contains(&doc_beta));

    // Restore trashed doc -> returns to AllDocs immediately.
    shell.update(|s, _, cx| {
        s.state.navigate_active_pane(DesktopRoute::AllDocs);
        assert!(s.state.store.restore_doc(&created, BASE_TIME + 920));
        cx.notify();
    });
    shell.window.request_frame();
    assert_eq!(shell.visible_doc_ids_in_order()[0], created);

    shell.update(|s, _, cx| {
        s.state
            .navigate_active_pane(DesktopRoute::Collection("col-cache-test".into()));
        cx.notify();
    });
    shell.window.request_frame();
    assert_eq!(
        shell.visible_doc_ids_in_order(),
        vec![doc_alpha.clone(), doc_gamma.clone()]
    );

    // List <-> Grid toggle & Select + Shift+Click range selection.
    shell.click("desktop.explorer.grid");
    assert!(
        shell
            .bounds(&format!("desktop.list.doc.{doc_alpha}"))
            .height
            >= 148.0
    );
    shell.click("desktop.explorer.select");
    let shift = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    shell.press(
        &format!("desktop.list.doc.{doc_alpha}"),
        MouseButton::Left,
        Modifiers::default(),
    );
    shell.press(
        &format!("desktop.list.doc.{doc_gamma}"),
        MouseButton::Left,
        shift,
    );
    assert_eq!(
        shell.text("desktop.explorer.selected").as_deref(),
        Some("2 selected")
    );
    shell.click("desktop.explorer.select_all");
    assert_eq!(
        shell.text("desktop.explorer.selected").as_deref(),
        Some("0 selected")
    );
}
