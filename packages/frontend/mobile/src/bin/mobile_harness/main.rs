//! Deterministic offscreen verification CLI for `affine-mobile`:
//! - `audit-matrix`: 5 viewports × 2 themes × 3 locales = 30 states × 6 routes
//! - `fps-replay`: 60 / 120 / 24 / 7 fps byte-identical terminal `FrameSnapshot` replay
//! - `gallery --out <dir>`: 7 offscreen PNGs (`390×844 @ 2x = 780×1688`) in `< 5s`
//! - `collab-gallery --out <dir>`: the collaboration sheets and the public reader in both themes
//! - `page-chrome-gallery --out <dir>`: the page header, `Doc Info` links and properties,
//!   `Today's activity`, and the immersive Edgeless chrome in both themes
//! - `scale-probe [--json <path>] [--png <dir>]`: 10 / 100 / 1,000-document frame costs and
//!   work counters, or 1,000-document list PNGs

mod audit_matrix;
mod cloud_fixtures;
mod collab_gallery;
mod discussion_gallery;
mod export_gallery;
mod notify_gallery;
mod page_chrome_gallery;
mod scale;
mod shell_gallery;
mod shot;

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use affine_client::{DirectKind, Origin};
use affine_mobile::{
    BackOutcome, Locale, MobileAppState, MobileBackCoordinator, MobileSheet, MobileShellView,
    MobileTab, register_mobile_fonts, seed_showcase_state,
};
use anyhow::{Context as _, Result, bail};
use ui::{
    Application, ApplicationHandle, Bounds, FrameSnapshot, HeadlessPlatform, HeadlessWindow,
    Platform as _, PlatformTextSystem, WindowBounds, WindowHandle, WindowOptions, point,
    prelude::*, px, size,
};
use ui_tokens::ThemeMode;

const VIEWPORTS: [(u32, u32); 6] = [
    (320, 568),
    (375, 667),
    (390, 844),
    (430, 932),
    (844, 390),
    (568, 320),
];
const FPS_RATES: [u32; 4] = [60, 120, 24, 7];

pub(crate) struct MobileSession {
    platform: Rc<HeadlessPlatform>,
    app: ApplicationHandle,
    window_handle: WindowHandle<MobileShellView>,
    headless_win: HeadlessWindow,
}

thread_local! {
    /// The text system that the first session of this thread created and loaded with the
    /// mobile fonts. Later sessions of the thread use it again instead of parsing the fonts.
    static TEXT_SYSTEM: RefCell<Option<Arc<dyn PlatformTextSystem>>> = const { RefCell::new(None) };
}

pub(crate) fn start_session(
    width: u32,
    height: u32,
    scale_factor: f32,
    state: MobileAppState,
) -> Result<MobileSession> {
    start_session_with_view(width, height, scale_factor, |cx| {
        MobileShellView::new(state, cx)
    })
}

fn start_session_with_view(
    width: u32,
    height: u32,
    scale_factor: f32,
    build_view: impl FnOnce(&mut ui::Context<MobileShellView>) -> MobileShellView + 'static,
) -> Result<MobileSession> {
    let text_system = TEXT_SYSTEM.with_borrow(Clone::clone);
    let fonts_loaded = text_system.is_some();
    let platform = match text_system {
        Some(text_system) => {
            HeadlessPlatform::new_with_text_system(width, height, scale_factor, text_system)
        }
        None => HeadlessPlatform::new(width, height, scale_factor),
    };
    let init_cell: Rc<RefCell<Option<Result<WindowHandle<MobileShellView>>>>> =
        Rc::new(RefCell::new(None));
    let init_out = init_cell.clone();
    let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
        let res = (|| -> Result<WindowHandle<MobileShellView>> {
            if !fonts_loaded {
                register_mobile_fonts(cx).context("registering mobile fonts")?;
            }
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(width as f32), px(height as f32)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| cx.new(build_view),
            )
            .context("opening headless MobileShellView window")
        })();
        *init_out.borrow_mut() = Some(res);
    });

    let window_handle = init_cell
        .borrow_mut()
        .take()
        .context("headless app did not execute")??;
    let headless_win = platform
        .windows()
        .into_iter()
        .next()
        .context("headless window not registered")?;
    if !fonts_loaded {
        TEXT_SYSTEM.set(Some(platform.text_system()));
    }

    Ok(MobileSession {
        platform,
        app,
        window_handle,
        headless_win,
    })
}

impl MobileSession {
    pub(crate) fn update_state<R>(&self, f: impl FnOnce(&mut MobileAppState) -> R) -> Result<R> {
        let res = self.app.update(|cx| {
            self.window_handle.update(cx, |view, _, cx| {
                let out = f(view.state_mut());
                cx.notify();
                out
            })
        })?;
        self.platform.run_until_parked();
        Ok(res)
    }

    /// Change the view with its context, as a host does.
    pub(crate) fn update_view<R>(
        &self,
        f: impl FnOnce(&mut MobileShellView, &mut ui::Context<MobileShellView>) -> R,
    ) -> Result<R> {
        let res = self.app.update(|cx| {
            self.window_handle.update(cx, |view, _, cx| {
                let out = f(view, cx);
                cx.notify();
                out
            })
        })?;
        self.platform.run_until_parked();
        Ok(res)
    }

    /// Draw one frame of the window when the view changed since the last one.
    pub(crate) fn draw(&self) {
        self.headless_win.request_frame();
    }

    fn frame(&self) -> Result<FrameSnapshot> {
        self.headless_win.request_frame();
        self.app.update(|cx| {
            self.window_handle
                .update(cx, |_, window, _| window.frame_snapshot().clone())
        })
    }

    /// Renders the window into a PNG at `out_path`. With `fast_png`, the encoder uses the
    /// `Sub` filter instead of the default adaptive one: same pixels, larger file.
    pub(crate) fn render_png(&self, out_path: &Path, fast_png: bool) -> Result<usize> {
        self.headless_win.request_frame();
        let (image, glyph_count) = self.app.update(|cx| {
            self.window_handle.update(cx, |_, window, _| {
                let glyphs = window.rendered_scene().monochrome_sprites.len();
                let img = window.render_to_image()?;
                Ok::<_, anyhow::Error>((img, glyphs))
            })
        })??;
        anyhow::ensure!(
            glyph_count > 0,
            "rendered 0 glyphs for {}",
            out_path.display()
        );
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let written = if fast_png {
            std::fs::File::create(out_path)
                .map_err(anyhow::Error::from)
                .and_then(|file| {
                    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
                    let encoder = PngEncoder::new_with_quality(
                        std::io::BufWriter::new(file),
                        CompressionType::Fast,
                        FilterType::Sub,
                    );
                    Ok(image.write_with_encoder(encoder)?)
                })
        } else {
            image.save(out_path).map_err(anyhow::Error::from)
        };
        written.with_context(|| format!("writing PNG {}", out_path.display()))?;
        Ok(glyph_count)
    }
}

fn current_seq(s: &MobileAppState) -> u64 {
    s.active_workspace().history.current().map_or(1, |e| e.seq)
}

pub(crate) fn open_doclink_multi(s: &mut MobileAppState) {
    s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
    let arch_seq = current_seq(s);
    s.open_doc(
        "doc-sync",
        Origin::DocLink {
            parent_seq: arch_seq,
            block_id: None,
        },
    );
}

/// Worker threads for the audit and gallery commands: the available cores, at most 4, so
/// that memory stays bounded and the workers do not queue on the shared headless GPU device.
fn default_jobs() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(4)
}

/// Runs `work` on every item across `jobs` threads and returns the results in item order,
/// whichever worker finishes first. Each worker keeps its own text system for its items.
pub(crate) fn run_in_order<T: Sync, R: Send>(
    items: &[T],
    jobs: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    if jobs <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut results: Vec<Option<R>> = items.iter().map(|_| None).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs.min(items.len()))
            .map(|index| {
                std::thread::Builder::new()
                    .name(format!("mobile-harness-{index}"))
                    // The same stack as the main thread, which ran these items before.
                    .stack_size(8 << 20)
                    .spawn_scoped(scope, || {
                        let mut done = Vec::new();
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let Some(item) = items.get(index) else {
                                return done;
                            };
                            done.push((index, work(item)));
                        }
                    })
                    .expect("spawning a harness worker thread")
            })
            .collect();
        for worker in workers {
            let done = worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            for (index, result) in done {
                results[index] = Some(result);
            }
        }
    });
    results
        .into_iter()
        .map(|result| result.expect("every item has a result"))
        .collect()
}

/// Keeps the items whose name contains `only` (all items without it), and fails when no
/// item is left, so that a misspelt pattern cannot pass with nothing checked.
pub(crate) fn select_only<T>(
    items: &mut Vec<T>,
    only: Option<&str>,
    name: impl Fn(&T) -> String,
) -> Result<()> {
    if let Some(pattern) = only {
        let total = items.len();
        items.retain(|item| name(item).contains(pattern));
        anyhow::ensure!(
            !items.is_empty(),
            "--only {pattern:?} matches none of the {total} items"
        );
    }
    Ok(())
}

fn frame_interval(fps: u32) -> Duration {
    Duration::from_nanos((1_000_000_000_u64 + u64::from(fps) / 2) / u64::from(fps))
}

fn step_for(session: &MobileSession, fps: u32, total_ms: u64) -> Result<f64> {
    let dt = frame_interval(fps);
    let mut elapsed = Duration::ZERO;
    let target = Duration::from_millis(total_ms);
    while elapsed < target {
        session.platform.advance_clock(dt);
        elapsed += dt;
        session.frame()?;
    }
    Ok(elapsed.as_secs_f64() * 1000.0)
}

fn run_fps_replay() -> Result<()> {
    let mut reference_json: Option<String> = None;
    let mut mid_flight_counts: Vec<usize> = Vec::new();

    for fps in FPS_RATES {
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let session = start_session(390, 844, 1.0, state)?;
        session.frame()?;

        let mut clock_ms = 0.0_f64;

        // 1. Tab switch -> Explorer.
        session.update_state(|s| s.switch_tab(MobileTab::Explorer, clock_ms))?;
        clock_ms += step_for(&session, fps, 300)?;

        // 2. Open multi-location doc `doc-arch`.
        session.update_state(|s| s.open_doc("doc-arch", Origin::Direct(DirectKind::AllDocs)))?;
        session.frame()?;

        // 3. Open & close Location & Trail Sheet, verifying mid-flight sheet presence.
        session.update_state(|s| s.open_sheet(MobileSheet::LocationAndTrail, clock_ms))?;
        clock_ms += step_for(&session, fps, 100)?;
        let mid_snap = session.frame()?;
        anyhow::ensure!(
            mid_snap.elements.contains_key("mobile.sheet.panel"),
            "expected mobile.sheet.panel during mid-flight open at {fps} fps"
        );
        mid_flight_counts.push(mid_snap.elements.len());
        clock_ms += step_for(&session, fps, 260)?;

        session.update_state(|s| s.close_sheet(clock_ms))?;
        clock_ms += step_for(&session, fps, 80)?;
        let mid_close_snap = session.frame()?;
        anyhow::ensure!(
            mid_close_snap.elements.contains_key("mobile.sheet.panel"),
            "expected closing sheet content retained mid-flight at {fps} fps"
        );
        clock_ms += step_for(&session, fps, 280)?;

        // 4. Open doc-sync via DocLink, click breadcrumb ancestor doc-arch (Push), then Back gesture.
        let arch_seq = session.update_state(|s| current_seq(s))?;
        session.update_state(|s| {
            s.open_doc(
                "doc-sync",
                Origin::DocLink {
                    parent_seq: arch_seq,
                    block_id: None,
                },
            );
        })?;
        session.frame()?;

        session.update_state(|s| {
            let d = s.derive_breadcrumb();
            if let Some(ancestor) = d.crumbs.iter().find(|c| c.id == "doc:doc-arch") {
                let action = ancestor.action.clone();
                s.click_breadcrumb(&action, clock_ms);
            }
        })?;
        session.frame()?;

        let outcome = session.update_state(|s| MobileBackCoordinator::handle_back(s, clock_ms))?;
        anyhow::ensure!(
            outcome == BackOutcome::NavigatedBack,
            "expected Back gesture to return to doc-sync at {fps} fps, got {outcome:?}"
        );
        step_for(&session, fps, 100)?;

        let terminal_snap = session.frame()?;
        let terminal_json = serde_json::to_string(&terminal_snap)?;
        match &reference_json {
            Some(ref_json) => {
                if &terminal_json != ref_json {
                    bail!("fps-replay terminal FrameSnapshot mismatch at {fps} fps");
                }
            }
            None => reference_json = Some(terminal_json),
        }
        println!("fps-replay {fps:>3} fps: OK (byte-identical terminal FrameSnapshot)");
    }

    println!("fps-replay passed across 60 / 120 / 24 / 7 fps.");

    // Exact same-timestamp RGBA pixel comparison across 100 / 50 / 25 fps at t = 120 ms (mid-flight)
    // and t = 320 ms (terminal, common multiple of 10/20/40 ms) to prove frame-rate-independent visual output.
    let mut ref_mid_rgba: Option<Vec<u8>> = None;
    let mut ref_end_rgba: Option<Vec<u8>> = None;
    for fps in [100_u32, 50, 25] {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
        let session = start_session(390, 844, 1.0, state)?;
        session.frame()?;
        session.update_state(|s| s.open_sheet(MobileSheet::LocationAndTrail, 0.0))?;
        step_for(&session, fps, 120)?;
        let mid_rgba = session
            .app
            .update(|cx| {
                session
                    .window_handle
                    .update(cx, |_, window, _| window.render_to_image())
            })??
            .into_raw();
        match &ref_mid_rgba {
            Some(expected) => anyhow::ensure!(
                &mid_rgba == expected,
                "mid-flight t=120ms RGBA mismatch at {fps} fps"
            ),
            None => ref_mid_rgba = Some(mid_rgba),
        }

        step_for(&session, fps, 200)?;
        let end_rgba = session
            .app
            .update(|cx| {
                session
                    .window_handle
                    .update(cx, |_, window, _| window.render_to_image())
            })??
            .into_raw();
        match &ref_end_rgba {
            Some(expected) => anyhow::ensure!(
                &end_rgba == expected,
                "terminal t=320ms RGBA mismatch at {fps} fps"
            ),
            None => ref_end_rgba = Some(end_rgba),
        }
        println!("fps-replay {fps:>3} fps RGBA: OK (byte-identical at t=120ms and t=320ms)");
    }
    Ok(())
}

pub(crate) fn parse_jobs(value: Option<String>) -> Result<usize> {
    let jobs: usize = value.context("--jobs requires a count")?.parse()?;
    anyhow::ensure!(jobs >= 1, "--jobs must be at least 1");
    Ok(jobs)
}

ui_harness::install_counting_allocator!();

fn main() -> Result<()> {
    let trace = ui_harness::trace::TraceSession::from_env("AFFINE_TRACE", "mobile-harness")?;
    run_command()?;
    trace.map(|session| session.finish()).transpose()?;
    Ok(())
}

fn run_command() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(cmd) = args.next() else {
        bail!(
            "usage: mobile-harness <audit-matrix [--jobs <n>] [--only <pattern>] [--snapshots <dir>] | fps-replay | gallery [--out <dir>] [--fast-png] | shell-gallery [--out <dir>] [--jobs <n>] [--only <pattern>] [--fast-png] | collab-gallery [--out <dir>] [--only <pattern>] [--fast-png] | page-chrome-gallery [--out <dir>] [--only <pattern>] [--fast-png] | export-gallery [--out <dir>] | notify-gallery [--out <dir>] [--fast-png] | scale-probe [--json <path>] [--png <dir>] | shot --script <batch.json> [--out-dir <dir>] | compare <left.png> <right.png> --out <out.png> [...]>"
        );
    };
    match cmd.as_str() {
        "audit-matrix" => {
            let mut jobs = default_jobs();
            let mut only = None;
            let mut snapshots = None;
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--jobs" => jobs = parse_jobs(args.next())?,
                    "--only" => only = Some(args.next().context("--only requires a pattern")?),
                    "--snapshots" => {
                        snapshots = Some(PathBuf::from(
                            args.next().context("--snapshots requires a directory")?,
                        ))
                    }
                    other => bail!("unknown audit-matrix flag `{other}`"),
                }
            }
            audit_matrix::run_audit_matrix(jobs, only.as_deref(), snapshots.as_deref())
        }
        "fps-replay" => run_fps_replay(),
        "gallery" => shell_gallery::run_gallery(shell_gallery::parse_gallery_args(
            &mut args,
            "evidence/mobile-gallery",
            false,
        )?),
        "shell-gallery" => shell_gallery::run_shell_gallery(shell_gallery::parse_gallery_args(
            &mut args,
            "evidence/mobile-shell",
            true,
        )?),
        "export-gallery" => export_gallery::run(shell_gallery::parse_gallery_args(
            &mut args,
            "mobile-export-gallery",
            false,
        )?),
        "page-chrome-gallery" => page_chrome_gallery::run_page_chrome_gallery(
            shell_gallery::parse_gallery_args(&mut args, "evidence/mobile-page-chrome", true)?,
        ),
        "notify-gallery" => notify_gallery::run_notify_gallery(shell_gallery::parse_gallery_args(
            &mut args,
            "evidence/mobile-notify",
            false,
        )?),
        "collab-gallery" => collab_gallery::run_collab_gallery(shell_gallery::parse_gallery_args(
            &mut args,
            "evidence/mobile-collab",
            true,
        )?),
        "scale-probe" => {
            let rest: Vec<String> = args.collect();
            let value = |flag: &str| {
                rest.iter()
                    .position(|a| a == flag)
                    .and_then(|i| rest.get(i + 1))
                    .map(PathBuf::from)
            };
            scale::run_scale_probe(value("--json"), value("--png"))
        }
        "shot" => shot::run_shot(&args.collect::<Vec<_>>()),
        "compare" => ui_harness::run_compare_cli(&args.collect::<Vec<_>>()),
        other => bail!("unknown subcommand `{other}`"),
    }
}
