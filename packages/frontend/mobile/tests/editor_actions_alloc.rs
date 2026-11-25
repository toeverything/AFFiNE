//! Allocation-counted regression test for steady-frame mobile contribution synchronization
//! (`sync_contributions_for_frame` with 0 actions and 3 actions in Phone Edgeless mode).

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
    rc::Rc,
};

use affine_mobile::{
    ContributedPresentation, ContributedSheet, HostAction, HostActionSurface, Locale,
    MobileEditorAction, MobileEditors, MobileShellView, SheetHandle, ShellFontScale,
    ShellServerFeatures, WindowContributions, register_mobile_fonts, seed_showcase_state,
    state::DocMode,
};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{
    Application, Bounds, Context, HeadlessPlatform, IntoElement, Render, Styled as _, Window,
    WindowBounds, WindowHandle, WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::ThemeMode;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOC_COUNT: Cell<u64> = const { Cell::new(0) };
    static ALLOC_BYTES: Cell<u64> = const { Cell::new(0) };
}

struct CountingAllocator;

fn record(bytes: usize) {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = ALLOC_COUNT.try_with(|n| n.set(n.get() + 1));
        let _ = ALLOC_BYTES.try_with(|total| total.set(total.get() + bytes as u64));
    }
}

// SAFETY: Every call forwards unchanged to `System`, and per-thread counters use `Cell` in TLS.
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

fn count_allocs<R>(f: impl FnOnce() -> R) -> (R, u64, u64) {
    ALLOC_COUNT.with(|n| n.set(0));
    ALLOC_BYTES.with(|b| b.set(0));
    COUNTING.with(|c| c.set(true));
    let out = f();
    COUNTING.with(|c| c.set(false));
    let allocs = ALLOC_COUNT.with(Cell::get);
    let bytes = ALLOC_BYTES.with(Cell::get);
    (out, allocs, bytes)
}

fn sample_action(id: &'static str) -> HostAction {
    HostAction {
        id,
        label: "Sample Action",
        description: "Neutral sample action",
        group: "Sample",
        icon: "edit",
        keywords: &["sample"],
        show_label: true,
        accent: false,
        icon_svg: None,
    }
}

fn open_phone_edgeless_with_selection(
    configure: Option<fn(&mut affine_mobile::WindowContributions<'_>)>,
) -> (
    ui::ApplicationHandle,
    Rc<HeadlessPlatform>,
    ui::HeadlessWindow,
    WindowHandle<MobileShellView>,
) {
    let platform = HeadlessPlatform::new(390, 844, 2.0);
    let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-11");
    let win_slot: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
    let win_out = win_slot.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        register_mobile_fonts(cx).expect("register mobile fonts");
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..WindowOptions::default()
        };
        let win = cx
            .open_window(options, move |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell.state.settings.enable_mobile_edgeless_editing = true;
                    let doc_id = shell.state.active_workspace().docs()[0].id.clone();
                    shell.state.open_document(&doc_id, 0.0);
                    shell
                        .state
                        .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
                    if let Some(cfg) = configure {
                        shell.configure(cfg);
                    }
                    shell
                })
            })
            .expect("open mobile window");
        *win_out.borrow_mut() = Some(win);
    });
    let win = win_slot.borrow_mut().take().expect("window handle");
    let headless = platform.windows().into_iter().next().expect("headless");
    headless.request_frame();
    platform.run_until_parked();
    app.update(|cx| {
        win.update(cx, |shell, _, cx| {
            let editor = shell.page_editor().expect("mounted page editor").clone();
            editor.update(cx, |view, cx| {
                let first_id = view
                    .shared_page_snapshot()
                    .and_then(|snap| {
                        snap.root
                            .as_ref()
                            .and_then(|root| root.children.first())
                            .map(|node| node.id.clone())
                    })
                    .unwrap_or_else(|| "note-1".to_owned());
                view.edgeless_set_selection(vec![first_id], cx);
            });
            cx.notify();
        })
        .expect("select edgeless item");
    });
    headless.request_frame();
    platform.run_until_parked();
    (app, platform, headless, win)
}

#[test]
fn sync_contributions_for_frame_zero_heap_allocations_on_steady_frames() {
    // Case 1: 0 registered actions in Phone Edgeless with active selection.
    let (app0, _platform0, _headless0, win0) = open_phone_edgeless_with_selection(None);
    app0.update(|cx| {
        win0.update(cx, |shell, _, cx| {
            // Warm up once, then measure 5 steady sync calls.
            shell.sync_contributions_for_frame(cx);
            let ((), allocs, bytes) = count_allocs(|| {
                for _ in 0..5 {
                    shell.sync_contributions_for_frame(cx);
                }
            });
            assert_eq!(
                (allocs, bytes),
                (0, 0),
                "0-action steady sync_contributions_for_frame must allocate 0 times / 0 bytes"
            );
        })
        .expect("0-action sync");
    });

    // Case 2: 3 registered actions (2 EdgelessSelection + 1 SlashMenu) in Phone Edgeless with
    // active selection.
    thread_local! {
        static EVAL_A: Cell<usize> = const { Cell::new(0) };
        static EVAL_B: Cell<usize> = const { Cell::new(0) };
        static EVAL_C: Cell<usize> = const { Cell::new(0) };
        static EDITORS_HANDLE: RefCell<Option<MobileEditors>> = const { RefCell::new(None) };
    }
    fn configure_three(contrib: &mut affine_mobile::WindowContributions<'_>) {
        EDITORS_HANDLE.with(|slot| *slot.borrow_mut() = Some(contrib.editors()));
        contrib.add_editor_action(MobileEditorAction {
            action: sample_action("contrib.alloc_edgeless_a"),
            label_in: None,
            description_in: None,
            group_in: None,
            surfaces: vec![HostActionSurface::EdgelessSelection],
            visible: Some(Rc::new(|_, _| {
                EVAL_A.with(|n| n.set(n.get() + 1));
                true
            })),
            run: Rc::new(|_, _, _| {}),
        });
        contrib.add_editor_action(MobileEditorAction {
            action: sample_action("contrib.alloc_edgeless_b"),
            label_in: None,
            description_in: None,
            group_in: None,
            surfaces: vec![HostActionSurface::EdgelessSelection],
            visible: Some(Rc::new(|_, _| {
                EVAL_B.with(|n| n.set(n.get() + 1));
                false
            })),
            run: Rc::new(|_, _, _| {}),
        });
        contrib.add_editor_action(MobileEditorAction {
            action: sample_action("contrib.alloc_slash_c"),
            label_in: None,
            description_in: None,
            group_in: None,
            surfaces: vec![HostActionSurface::SlashMenu],
            visible: Some(Rc::new(|_, _| {
                EVAL_C.with(|n| n.set(n.get() + 1));
                true
            })),
            run: Rc::new(|_, _, _| {}),
        });
    }

    let (app3, _platform3, _headless3, win3) =
        open_phone_edgeless_with_selection(Some(configure_three));
    app3.update(|cx| {
        win3.update(cx, |shell, _, cx| {
            // Warm up once, then measure 5 steady sync calls.
            shell.sync_contributions_for_frame(cx);
            let before = (
                EVAL_A.with(Cell::get),
                EVAL_B.with(Cell::get),
                EVAL_C.with(Cell::get),
            );
            let ((), allocs, bytes) = count_allocs(|| {
                for _ in 0..5 {
                    shell.sync_contributions_for_frame(cx);
                }
            });
            let after = (
                EVAL_A.with(Cell::get),
                EVAL_B.with(Cell::get),
                EVAL_C.with(Cell::get),
            );
            assert_eq!(
                (allocs, bytes),
                (0, 0),
                "3-action Phone Edgeless steady sync_contributions_for_frame must allocate 0 times / 0 bytes"
            );
            assert_eq!(
                after,
                (before.0 + 5, before.1 + 5, before.2 + 5),
                "each registered action must evaluate shows() exactly once per frame"
            );
        })
        .expect("3-action sync");
    });

    // Case 3: Cloud workspace with non-canonical trailing-slash server_endpoint
    // (`https://cloud.example.com/`): steady frames must still allocate 0 times / 0 bytes, and
    // switching server_endpoint or account_id must rebind and update `scope.account`.
    let editors = EDITORS_HANDLE
        .with(|slot| slot.borrow().clone())
        .expect("editors handle");
    app3.update(|cx| {
        win3.update(cx, |shell, _, cx| {
            let ws = shell.state.active_workspace_mut();
            ws.summary.is_cloud = true;
            ws.scope.server_endpoint = "https://cloud.example.com/".into();
            ws.scope.account_id = "user-1".into();
            // Warm up once to populate canonicalized `scope.account` and raw inputs.
            shell.sync_contributions_for_frame(cx);

            let before = (
                EVAL_A.with(Cell::get),
                EVAL_B.with(Cell::get),
                EVAL_C.with(Cell::get),
            );
            let ((), allocs, bytes) = count_allocs(|| {
                for _ in 0..5 {
                    shell.sync_contributions_for_frame(cx);
                }
            });
            let after = (
                EVAL_A.with(Cell::get),
                EVAL_B.with(Cell::get),
                EVAL_C.with(Cell::get),
            );
            assert_eq!(
                (allocs, bytes),
                (0, 0),
                "cloud trailing-slash steady sync_contributions_for_frame must allocate 0 times / 0 bytes"
            );
            assert_eq!(
                after,
                (before.0 + 5, before.1 + 5, before.2 + 5),
                "cloud steady frames must evaluate shows() exactly once per action per frame"
            );
        })
        .expect("cloud steady sync");
    });
    app3.update(|cx| {
        let account = editors
            .active(cx)
            .expect("active cloud handle")
            .scope()
            .account
            .clone()
            .expect("canonical cloud account scope");
        assert_eq!(
            account.origin,
            CanonicalOrigin::parse("https://cloud.example.com").expect("origin")
        );
        assert_eq!(account.user_id, "user-1");
    });

    // Changing `server_endpoint` and `account_id` must rebuild live scope and rebind cleanly.
    app3.update(|cx| {
        win3.update(cx, |shell, _, cx| {
            let ws = shell.state.active_workspace_mut();
            ws.scope.server_endpoint = "https://other.example.com/".into();
            ws.scope.account_id = "user-2".into();
            shell.sync_contributions_for_frame(cx);

            let ((), allocs, bytes) = count_allocs(|| {
                for _ in 0..5 {
                    shell.sync_contributions_for_frame(cx);
                }
            });
            assert_eq!(
                (allocs, bytes),
                (0, 0),
                "rebound cloud trailing-slash steady frames must allocate 0 times / 0 bytes"
            );
        })
        .expect("cloud endpoint/account switch");
    });
    app3.update(|cx| {
        let account = editors
            .active(cx)
            .expect("rebound cloud handle")
            .scope()
            .account
            .clone()
            .expect("updated cloud account scope");
        assert_eq!(
            account.origin,
            CanonicalOrigin::parse("https://other.example.com").expect("other origin")
        );
        assert_eq!(account.user_id, "user-2");
    });
}

#[test]
fn server_features_allocate_nothing_on_steady_cloud_frames() {
    thread_local! {
        static FEATURES: RefCell<Option<ShellServerFeatures>> = const { RefCell::new(None) };
    }
    fn configure(slots: &mut WindowContributions<'_>) {
        FEATURES.with(|features| *features.borrow_mut() = Some(slots.server_features()));
    }
    let (app, _, _, win) = open_phone_edgeless_with_selection(Some(configure));
    let features = FEATURES.with(|features| features.borrow_mut().take().unwrap());
    app.update(|cx| {
        win.update(cx, |shell, _, cx| {
            let scope = AccountScope {
                origin: CanonicalOrigin::parse("https://notes.example.com").unwrap(),
                user_id: "lin".into(),
            };
            shell
                .state
                .cloud
                .registry
                .add_self_hosted_server(
                    "notes",
                    scope.origin.as_str(),
                    Some(serde_json::json!({"version": "0.28.0", "features": ["Sync", "Indexer"]})),
                )
                .unwrap();
            shell
                .state
                .register_signed_in_account(scope.clone(), "", "Cloud", 0.0);
            let ws = shell.state.active_workspace_mut();
            ws.summary.is_cloud = true;
            ws.scope.server_endpoint = "https://Notes.Example.com:443/".into();
            ws.scope.account_id = scope.user_id.clone();
            for seal_other_workspace in [false, true] {
                if seal_other_workspace {
                    shell
                        .state
                        .revoke_access(&scope, Some("other-workspace"), 0.0);
                    assert!(
                        shell
                            .state
                            .cloud
                            .is_workspace_sealed(&scope, "other-workspace")
                    );
                }
                shell.sync_contributions(cx);
                let ((), allocs, bytes) = count_allocs(|| {
                    for _ in 0..5 {
                        shell.sync_contributions(cx);
                        assert_eq!(features.has_feature(&scope, "Sync", cx), Some(true));
                        assert_eq!(features.has_feature(&scope, "Comment", cx), Some(false));
                    }
                });
                assert_eq!((allocs, bytes), (0, 0));
            }
        })
        .unwrap();
    });
}

struct FontScaleReaderSheet {
    font_scale: ShellFontScale,
    last_observed: Rc<Cell<f32>>,
}

impl Render for FontScaleReaderSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let factor = self.font_scale.read(cx);
        let scaled = self.font_scale.scale(cx, 16.0);
        self.last_observed.set(factor);
        ui::div()
            .id("contrib.alloc_font_scale_sheet")
            .h(px(60.0))
            .text_size(px(scaled))
    }
}

#[test]
fn font_scale_allocates_nothing_on_steady_frames_empty_and_mounted() {
    // Case 1: Empty contributions (no handles or UI slots registered) allocate 0 bytes on steady
    // `sync_contributions` calls.
    let (app_empty, _platform_empty, _headless_empty, win_empty) =
        open_phone_edgeless_with_selection(None);
    app_empty.update(|cx| {
        win_empty
            .update(cx, |shell, _, cx| {
                shell.sync_contributions(cx);
                let ((), allocs, bytes) = count_allocs(|| {
                    for _ in 0..5 {
                        shell.sync_contributions(cx);
                    }
                });
                assert_eq!(
                    (allocs, bytes),
                    (0, 0),
                    "empty-contributions steady sync_contributions must allocate 0 times / 0 bytes"
                );
            })
            .expect("empty font_scale steady sync");
    });

    // Case 2: Mounted contributed bottom sheet reading `ShellFontScale` allocates 0 bytes on
    // steady `sync_contributions` + `read`/`scale` calls both before and after a single-frame
    // `1.0 -> 1.3` update.
    thread_local! {
        static FONT_SCALE_SLOT: RefCell<Option<ShellFontScale>> = const { RefCell::new(None) };
        static SHEETS_SLOT: RefCell<Option<SheetHandle>> = const { RefCell::new(None) };
        static VIEW_OBSERVED_SLOT: RefCell<Option<Rc<Cell<f32>>>> = const { RefCell::new(None) };
    }
    fn configure_font_scale(slots: &mut WindowContributions<'_>) {
        let font_scale = slots.font_scale();
        let last_observed = Rc::new(Cell::new(0.0));
        FONT_SCALE_SLOT.with(|slot| *slot.borrow_mut() = Some(font_scale.clone()));
        SHEETS_SLOT.with(|slot| *slot.borrow_mut() = Some(slots.sheets()));
        VIEW_OBSERVED_SLOT.with(|slot| *slot.borrow_mut() = Some(last_observed.clone()));
        slots.register_bottom_sheet(ContributedSheet {
            id: "contrib.alloc_font_scale",
            title: "Scale",
            title_in: None,
            takes_text: false,
            presentation: ContributedPresentation::default(),
            visible: None,
            build: Rc::new(move |_, _, cx| {
                let font_scale = font_scale.clone();
                let last_observed = last_observed.clone();
                cx.new(move |_| FontScaleReaderSheet {
                    font_scale,
                    last_observed,
                })
                .into()
            }),
        });
    }

    let (app, platform, headless, win) =
        open_phone_edgeless_with_selection(Some(configure_font_scale));
    let font_scale = FONT_SCALE_SLOT.with(|slot| slot.borrow_mut().take().unwrap());
    let sheets = SHEETS_SLOT.with(|slot| slot.borrow_mut().take().unwrap());
    let view_observed = VIEW_OBSERVED_SLOT.with(|slot| slot.borrow_mut().take().unwrap());

    assert!(app.update(|cx| sheets.open_bottom_sheet("contrib.alloc_font_scale", cx)));
    headless.request_frame();
    platform.run_until_parked();
    assert_eq!(view_observed.get(), 1.0);

    for target_scale in [1.0_f32, 1.3_f32] {
        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                shell.state.font_scale = target_scale;
                cx.notify();
            })
            .expect("update font scale");
        });
        headless.request_frame();
        platform.run_until_parked();
        assert_eq!(
            view_observed.get(),
            target_scale,
            "mounted sheet view must observe {target_scale} on frame render before manual warmup"
        );

        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                // Warm up once, then measure 5 steady sync + read/scale calls.
                shell.sync_contributions(cx);
                let _ = font_scale.read(cx);
                let ((), allocs, bytes) = count_allocs(|| {
                    for _ in 0..5 {
                        shell.sync_contributions(cx);
                        assert_eq!(font_scale.read(cx), target_scale);
                        assert_eq!(font_scale.scale(cx, 16.0), 16.0 * target_scale);
                    }
                });
                assert_eq!(
                    (allocs, bytes),
                    (0, 0),
                    "mounted ShellFontScale steady sync/read at {target_scale} must allocate 0 times / 0 bytes"
                );
            })
            .expect("mounted font_scale steady sync");
        });
    }
}
