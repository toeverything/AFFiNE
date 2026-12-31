//! Release benchmark for Edgeless scene preparation with a fixed synthetic board.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::{BTreeMap, HashMap},
    hint::black_box,
    time::Instant,
};

use blocksuite_editor::{
    FormFactor, PlaygroundTheme,
    edgeless::{
        DragItemInitial, EdgelessCanvasState, EdgelessGesture, EdgelessRenderInput,
        prepare_edgeless_scene,
    },
};
use blocksuite_playground_doc::read::{BlockContent, PageSnapshot, SurfaceElementKind};
use ui::{AppContext, Application, HeadlessPlatform, IntoElement, Window, div};

#[path = "fixtures/synthetic_surface.rs"]
mod fixture;

use fixture::seed_board;

#[derive(Clone, Copy, Default)]
struct Allocations {
    calls: usize,
    bytes: usize,
}

thread_local! {
    static COUNTS: Cell<Option<Allocations>> = const { Cell::new(None) };
}

struct CountingAllocator;

impl CountingAllocator {
    fn record(bytes: usize) {
        let _ = COUNTS.try_with(|counts| {
            if let Some(mut totals) = counts.get() {
                totals.calls += 1;
                totals.bytes += bytes;
                counts.set(Some(totals));
            }
        });
    }
}

// The allocator forwards all requests to System. The counter is thread local and allocation free.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        Self::record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn prepare(state: &mut EdgelessCanvasState, doc: &PageSnapshot, rev: u64, window: &Window) {
    let theme = PlaygroundTheme::Light;
    let input = EdgelessRenderInput {
        snapshot: doc,
        doc_rev: rev,
        env_rev: 1,
        preview_rev: 0,
        preedit_nonce: 0,
        theme,
        palette: &theme.palette(),
        page_titles: &BTreeMap::new(),
        images: &HashMap::new(),
        pdf_previews: None,
        audio_paints: None,
        doc_directory: None,
        viewport_width: 1280.,
        viewport_height: 800.,
        direction: ui::Direction::Ltr,
        locale: ui_i18n::Locale::En,
        form_factor: FormFactor::Desktop,
        utc_offset_minutes: 0,
        utc_offset_at: None,
        editing_selection: None,
        local_collapsed: None,
        default_code_line_numbers: None,
    };
    black_box(prepare_edgeless_scene(state, &input, window));
}

fn measure(name: &str, mut frame: impl FnMut(u64)) {
    const FRAMES: u64 = 60;
    let mut samples = Vec::with_capacity(FRAMES as usize);
    let mut totals = Allocations::default();
    for i in 0..FRAMES + 5 {
        COUNTS.set(Some(Allocations::default()));
        let start = Instant::now();
        frame(i);
        let elapsed = start.elapsed();
        let allocated = COUNTS.replace(None).unwrap();
        if i >= 5 {
            samples.push(elapsed.as_secs_f64() * 1e3);
            totals.calls += allocated.calls;
            totals.bytes += allocated.bytes;
        }
    }
    samples.sort_by(f64::total_cmp);
    println!(
        "{name} frames={FRAMES} p50_ms={:.3} p95_ms={:.3} mean_allocs={:.1} mean_bytes={:.1}",
        samples[29],
        samples[56],
        totals.calls as f64 / FRAMES as f64,
        totals.bytes as f64 / FRAMES as f64,
    );
}

struct EmptySurface;

impl ui::Render for EmptySurface {
    fn render(&mut self, _: &mut Window, _: &mut ui::Context<Self>) -> impl IntoElement {
        div()
    }
}

#[test]
#[ignore = "run in Release to measure scene preparation"]
fn synthetic_board_drag_and_label_edit() {
    let first = seed_board("Attached label");
    let next = seed_board("Attached label!");
    let app = Application::with_platform(HeadlessPlatform::new(1280, 800, 1.))
        .run_embedded(|cx| blocksuite_editor::register_bundled_fonts(cx).unwrap());
    app.update(|cx| {
        cx.open_window(ui::WindowOptions::default(), |window, cx| {
            let mut state = EdgelessCanvasState::new();
            prepare(&mut state, &first, 1, window);
            assert_eq!(state.authoring.painted_items.len(), 250);
            state.authoring.gesture = Some(EdgelessGesture::DragSelection {
                start_world: (0., 0.),
                current_world: (0., 0.),
                initial: state
                    .authoring
                    .painted_items
                    .iter()
                    .map(|item| DragItemInitial {
                        id: item.id.clone(),
                        kind: item.kind,
                        surface_id: item.surface_id.clone(),
                        rect: item.rect,
                        rotate_deg: item.rotate_deg,
                        scale: item.scale,
                        flavour: None,
                        connector_source: None,
                        connector_target: None,
                        connector_label_xywh: None,
                    })
                    .collect(),
                shift: false,
                alt_clone: false,
                pending_dblclick: None,
            });
            measure("full_selection_drag", |i| {
                if let Some(EdgelessGesture::DragSelection { current_world, .. }) =
                    &mut state.authoring.gesture
                {
                    *current_world = ((i + 2) as f32, (i % 27 + 1) as f32);
                }
                prepare(&mut state, &first, 1, window);
            });
            state.authoring.gesture = None;
            measure("shape_label_keystroke", |i| {
                prepare(
                    &mut state,
                    if i % 2 == 0 { &next } else { &first },
                    i + 2,
                    window,
                );
            });
            let Some(BlockContent::Surface { elements, .. }) =
                first.root.as_ref().map(|r| &r.children[0].content)
            else {
                panic!("synthetic surface missing");
            };
            assert_eq!(
                elements
                    .iter()
                    .filter(|e| matches!(e.kind, SurfaceElementKind::Connector(_)))
                    .count(),
                52
            );
            cx.new(|_| EmptySurface)
        })
        .unwrap();
    });
}
