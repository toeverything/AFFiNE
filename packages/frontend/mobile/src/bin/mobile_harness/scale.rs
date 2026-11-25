//! `mobile-harness scale-probe [--json <path>] [--png <dir>]`: per-frame timings and heap
//! allocations of the Explorer, folder, Search, drawer, and Page routes and of a steady bridge
//! sync pair with 10 / 100 / 1,000 extra documents at a fixed `390×844` viewport, plus the
//! deterministic work counters (built list rows, derived rebuilds, bridge bytes read) for each
//! case. With `--png`, it renders 1,000-document lists at several scroll offsets instead.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

use affine_client::{DirectKind, HostKind, NavTarget, Origin, WorkspaceSession};
use affine_mobile::{
    MobileAppState, MobileDocRecord, MobileLocale, MobileSheet, MobileTab, MobileWorkspaceBridge,
    seed_showcase_state,
};
use affine_store::workspace_db::FolderRow;
use anyhow::Result;
use serde_json::{Value, json};
use ui_tokens::ThemeMode;

use super::{MobileSession, start_session};

/// Whether `CountingAllocator` counts. It is off outside `allocations_of`.
static COUNT_ALLOCATIONS: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Requested bytes that the thread counted.
    static THREAD_BYTES: Cell<u64> = const { Cell::new(0) };
}

/// The system allocator with per-thread byte totals, so a probe can report what one frame
/// allocates. The totals depend on the work only, not on timing.
struct CountingAllocator;

fn record_allocation(bytes: usize) {
    if COUNT_ALLOCATIONS.load(Ordering::Relaxed) {
        let _ = THREAD_BYTES.try_with(|b| b.set(b.get() + bytes as u64));
    }
}

// SAFETY: Every call goes to `System` with its arguments unchanged, and the totals are a
// `Cell` in thread-local storage that needs no allocation.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Milliseconds and requested heap bytes of `work` on this thread.
fn measure(work: impl FnOnce()) -> (f64, u64) {
    let before = THREAD_BYTES.with(Cell::get);
    COUNT_ALLOCATIONS.store(true, Ordering::Relaxed);
    let start = ui::clock_now();
    work();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    COUNT_ALLOCATIONS.store(false, Ordering::Relaxed);
    (ms, THREAD_BYTES.with(Cell::get) - before)
}

const SIZES: [usize; 3] = [10, 100, 1_000];
const FRAMES: usize = 24;
const SCALE_FOLDER: &str = "f-scale";
/// Maximum Home document rows mounted at `390×844` (`ceil(724 / 72) + 1 + 2 * 2` overscan).
const MAX_HOME_MOUNTED_ROWS: u64 = 16;

fn summary(samples: &[(f64, u64)]) -> Value {
    let mut ms: Vec<f64> = samples.iter().map(|s| s.0).collect();
    ms.sort_by(f64::total_cmp);
    let pick = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
    let bytes: u64 = samples.iter().map(|s| s.1).sum();
    json!({
        "median_ms": pick(0.5),
        "p95_ms": pick(0.95),
        "bytes_per_frame": bytes / samples.len() as u64,
    })
}

/// Showcase state with `n` extra documents, all linked from one root folder.
fn scale_state(n: usize) -> MobileAppState {
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    let ws = state.active_workspace_mut();
    ws.folder_rows.push(FolderRow {
        id: SCALE_FOLDER.into(),
        parent_id: None,
        data: "Scale".into(),
        folder_type: "folder".into(),
        index: "Zz".into(),
    });
    for i in 0..n {
        ws.folder_rows.push(FolderRow {
            id: format!("l-scale-{i:05}"),
            parent_id: Some(SCALE_FOLDER.into()),
            data: format!("doc-scale-{i:05}"),
            folder_type: "doc".into(),
            index: format!("a{i:05}"),
        });
    }
    ws.folder_revision += 1;
    ws.docs_mut().extend((0..n).map(|i| MobileDocRecord {
        id: format!("doc-scale-{i:05}"),
        title: format!("Spec Document #{i:05}"),
        body_preview: format!("Body preview for scale document #{i:05}."),
        tags: vec!["rust".into()],
        updated_at_ms: 1_764_000_000 + i as i64,
        is_favorite: i % 50 == 0,
        trashed: false,
        journal_date: None,
        primary_mode: affine_mobile::state::DocMode::Page,
        clock: 1,
        outgoing_edges: Vec::new(),
        blocks: Vec::new(),
    }));
    state
}

/// Measure `FRAMES` frames after `step` changes the state before each one.
fn frames(session: &MobileSession, mut step: impl FnMut(&mut MobileAppState)) -> Result<Value> {
    let mut samples = Vec::with_capacity(FRAMES);
    let stats_before = session.update_state(|s| s.work_stats())?;
    for _ in 0..FRAMES {
        session.update_state(&mut step)?;
        samples.push(measure(|| session.draw()));
    }
    let stats = session.update_state(|s| s.work_stats())?;
    let mut out = summary(&samples);
    out["explorer_builds"] = json!(stats.explorer_builds - stats_before.explorer_builds);
    out["home_builds"] = json!(stats.home_builds - stats_before.home_builds);
    out["search_builds"] = json!(stats.search_builds - stats_before.search_builds);
    out["drawer_builds"] = json!(stats.drawer_builds - stats_before.drawer_builds);
    out["index_builds"] = json!(stats.index_builds - stats_before.index_builds);
    out["breadcrumb_builds"] = json!(stats.breadcrumb_builds - stats_before.breadcrumb_builds);
    out["explorer_mounted_rows"] = json!(stats.explorer_mounted_rows);
    out["home_mounted_rows"] = json!(stats.home_mounted_rows);
    Ok(out)
}

fn route_cases(n: usize) -> Result<Value> {
    let session = start_session(390, 844, 1.0, scale_state(n))?;
    session.draw();
    let mut out = json!({});

    session.update_state(|s| s.switch_tab(MobileTab::Home, 0.0))?;
    session.draw();
    let home_report = frames(&session, |s| s.scroll_home_by(144.0, f32::MAX))?;
    let home_mounted = home_report["home_mounted_rows"]
        .as_u64()
        .unwrap_or(u64::MAX);
    anyhow::ensure!(
        home_mounted <= MAX_HOME_MOUNTED_ROWS,
        "home mounted rows {home_mounted} exceeded bound {MAX_HOME_MOUNTED_ROWS} at n={n}"
    );
    out["home"] = home_report;

    session.update_state(|s| s.switch_tab(MobileTab::Explorer, 0.0))?;
    session.draw();
    out["explorer"] = frames(&session, |s| s.scroll_explorer_by(138.0, f32::MAX))?;

    session.update_state(|s| {
        s.navigate_target(
            NavTarget::Folder(SCALE_FOLDER.into()),
            Origin::Direct(DirectKind::AllDocs),
        );
    })?;
    session.draw();
    out["folder"] = frames(&session, |s| s.scroll_explorer_by(138.0, f32::MAX))?;

    session.update_state(|s| {
        s.switch_tab(MobileTab::Search, 0.0);
        s.search_query = "Spec".into();
    })?;
    session.draw();
    out["search"] = frames(&session, |_| {})?;

    session.update_state(|s| {
        s.switch_tab(MobileTab::Home, 0.0);
        s.open_workspace_drawer(None, 0.0);
        s.settle_animations(1_000.0);
    })?;
    session.draw();
    out["drawer"] = frames(&session, |_| {})?;

    session.update_state(|s| {
        s.close_sheet(1_000.0);
        s.settle_animations(2_000.0);
        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    })?;
    session.draw();
    out["page"] = frames(&session, |_| {})?;
    anyhow::ensure!(
        session.update_state(|s| s.active_sheet == MobileSheet::None)?,
        "drawer must be closed before measuring the page"
    );
    Ok(out)
}

/// Steady `sync_from_state` + `sync_into_state` pair with `n` documents cached in the shell.
fn bridge_case(n: usize) -> Result<Value> {
    let session = WorkspaceSession::new(
        "ws-scale",
        "u-scale",
        4242,
        HostKind::Native,
        "local",
        "https://app.affine.pro",
        1_000,
    )?;
    let mut bridge = MobileWorkspaceBridge::new(session);
    let mut state = seed_showcase_state(MobileLocale::En, ThemeMode::Light, "2026-11-25");
    bridge.sync_into_state(&mut state, 1_000);
    for i in 0..n {
        bridge.create_and_open_document(
            &mut state,
            &format!("Scale {i:05}"),
            None,
            1_100 + i as i64,
        )?;
    }
    let cached = state.active_workspace().doc_crdt_updates().len();
    let cached_bytes: usize = state
        .active_workspace()
        .doc_crdt_updates()
        .values()
        .map(Vec::len)
        .sum();
    let now = 10_000 + n as i64;
    bridge.sync_from_state(&state, now)?;
    bridge.sync_into_state(&mut state, now);
    let bytes_before = bridge.merged_crdt_bytes();
    let mut samples = Vec::with_capacity(FRAMES);
    for _ in 0..FRAMES {
        let mut result = Ok(0);
        samples.push(measure(|| {
            result = bridge.sync_from_state(&state, now);
            bridge.sync_into_state(&mut state, now);
        }));
        result?;
    }
    let mut out = summary(&samples);
    out["cached_docs"] = json!(cached);
    out["cached_bytes"] = json!(cached_bytes);
    out["merged_crdt_bytes"] = json!(bridge.merged_crdt_bytes() - bytes_before);
    Ok(out)
}

/// Render 1,000-document Explorer and folder lists at several scroll offsets in light, dark,
/// and right-to-left states into `out_dir`.
fn render_scale_pngs(out_dir: &std::path::Path) -> Result<()> {
    for (tag, locale, theme) in [
        ("light", MobileLocale::En, ThemeMode::Light),
        ("dark", MobileLocale::En, ThemeMode::Dark),
        ("rtl", MobileLocale::Ar, ThemeMode::Light),
    ] {
        let mut state = scale_state(1_000);
        state.settings.locale = locale;
        state.settings.theme_preference = match theme {
            ThemeMode::Light => affine_mobile::ThemePreference::Light,
            ThemeMode::Dark => affine_mobile::ThemePreference::Dark,
        };
        let session = start_session(390, 844, 2.0, state)?;
        for (route, folder) in [("explorer", false), ("folder", true)] {
            session.update_state(|s| {
                s.switch_tab(MobileTab::Explorer, 0.0);
                if folder {
                    s.navigate_target(
                        NavTarget::Folder(SCALE_FOLDER.into()),
                        Origin::Direct(DirectKind::AllDocs),
                    );
                }
            })?;
            for scroll in [0.0_f32, 123.0, 23_000.0, 1.0e9] {
                session.update_state(|s| {
                    s.explorer_scroll_y = scroll;
                })?;
                session.render_png(
                    &out_dir.join(format!("scale-{route}-{tag}-{scroll}.png")),
                    false,
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn run_scale_probe(json_out: Option<PathBuf>, png_dir: Option<PathBuf>) -> Result<()> {
    if let Some(dir) = png_dir {
        return render_scale_pngs(&dir);
    }
    let mut report = json!({ "viewport": "390x844", "frames": FRAMES });
    for n in SIZES {
        let mut cases = route_cases(n)?;
        cases["bridge-stable-pair"] = bridge_case(n)?;
        report[n.to_string()] = cases;
    }
    let text = serde_json::to_string_pretty(&report)?;
    println!("{text}");
    if let Some(path) = json_out {
        std::fs::write(path, text)?;
    }
    Ok(())
}
