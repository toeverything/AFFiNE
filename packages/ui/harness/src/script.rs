//! Declarative screenshot scripts for one headless window.
//!
//! A [`ShotBatch`] is JSON: a [`ShotConfig`] and a list of [`ShotStep`]s,
//! each tagged by `op`. [`run_steps`] sends real platform input (mouse,
//! scroll, keystrokes, the text input handler) through the window, draws a
//! frame before each step that reads or targets the screen when input changed
//! it, and writes screenshots, frame snapshots and element dumps.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use image::RgbaImage;
use serde::Serialize;
use ui::{
    AnyWindowHandle, ApplicationHandle, FrameSnapshot, HeadlessPlatform, HeadlessWindow, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    PlatformWindow as _, Point, ScrollDelta, ScrollEvent, ScrollSource, SnapshotRect, TouchPhase,
    audit_frame_snapshot, harness::ResolveError, point, px,
};

use crate::script_steps::validate_pointer_steps;
pub use crate::script_steps::{ShotBatch, ShotButton, ShotConfig, ShotModifiers, ShotStep};

/// The window that a script drives.
#[derive(Clone, Copy)]
pub struct ShotTarget<'a> {
    pub platform: &'a HeadlessPlatform,
    pub app: &'a ApplicationHandle,
    pub window: AnyWindowHandle,
    pub headless_win: &'a HeadlessWindow,
}

/// Additional `dump_ids` fields keyed by the ID of an existing snapshot element.
pub type DumpFields = BTreeMap<String, serde_json::Map<String, serde_json::Value>>;

/// Look up an element's bounds and content mask in the frame being dumped.
pub fn dump_element_bounds(
    frame: &FrameSnapshot,
) -> impl Fn(&str) -> Option<(SnapshotRect, SnapshotRect)> + '_ {
    move |id| {
        frame
            .elements
            .get(id)
            .map(|element| (element.bounds, element.content_mask))
    }
}

/// A harness session that owns a headless window.
pub trait ShotHost {
    fn shot_target(&self) -> ShotTarget<'_>;

    /// Enable host capture around a script that contains `dump_ids`, including window setup.
    fn with_dump_capture<T>(run: impl FnOnce() -> T) -> T
    where
        Self: Sized,
    {
        run()
    }

    /// Read host fields for the frame being dumped. The built-in fields are reserved.
    fn dump_fields(&self, _snapshot: &FrameSnapshot) -> Result<DumpFields> {
        Ok(DumpFields::new())
    }

    /// Add evidence that the renderer did not record (text metrics, semantic states) to a frame
    /// that `dump_ids` or `shot` reads.
    fn annotate_snapshot(&self, _snapshot: &mut FrameSnapshot) {}
}

impl ShotTarget<'_> {
    fn update<R>(&self, f: impl FnOnce(&mut ui::Window, &mut ui::App) -> R) -> Result<R> {
        self.app
            .update(|cx| self.window.update(cx, |_, window, cx| f(window, cx)))
    }

    /// Draw a frame and settle work that its render schedules at the current clock time.
    pub fn frame(&self) {
        for _ in 0..4 {
            self.headless_win.request_frame();
            if !self.platform.scheduler().tick() {
                return;
            }
            self.platform.run_until_parked();
        }
        self.headless_win.request_frame();
        self.platform.run_until_parked();
    }

    /// The last drawn frame. A key that the frame recorded more than once
    /// fails the step, because the later element hid the earlier one.
    fn snapshot(&self) -> Result<FrameSnapshot> {
        let snapshot = self.update(|window, _| window.frame_snapshot().clone())?;
        if !snapshot.repeated_ids().is_empty() {
            let repeated = snapshot
                .repeated_ids()
                .iter()
                .map(|(key, count)| format!("  {key} ({count} times)"))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("DuplicateSnapshotId: the frame recorded these keys more than once:\n{repeated}");
        }
        Ok(snapshot)
    }

    fn input(&self, event: PlatformInput) {
        self.headless_win.dispatch_input(event);
        self.platform.run_until_parked();
    }
}

/// Renders the last drawn frame to `out` as PNG, cropped to the element
/// `crop` (`(id, pad)`) when given, and returns the written image.
pub fn capture_png(
    target: &ShotTarget<'_>,
    out: &Path,
    crop: Option<(&str, f32)>,
) -> Result<RgbaImage> {
    let (image, scale) = target.update(|window, _| {
        window
            .render_to_image()
            .map(|image| (image, window.scale_factor()))
    })??;
    let image = match crop {
        None => image,
        Some((id, pad)) => {
            let rect = element_bounds(&target.snapshot()?, id)?;
            let (x, y, w, h) = crop_rect_physical(rect, pad, scale, image.width(), image.height())
                .with_context(|| format!("{id} has no visible pixels to crop"))?;
            image::imageops::crop_imm(&image, x, y, w, h).to_image()
        }
    };
    create_parent(out)?;
    image
        .save(out)
        .with_context(|| format!("writing {}", out.display()))?;
    Ok(image)
}

/// The device-pixel crop `(x, y, width, height)` of a logical `rect` grown by
/// `pad`, clamped to the image, or `None` when nothing remains.
pub fn crop_rect_physical(
    rect: SnapshotRect,
    pad: f32,
    scale: f32,
    img_w: u32,
    img_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = (img_w as f32, img_h as f32);
    let x0 = ((rect.x - pad) * scale).floor().clamp(0.0, w) as u32;
    let y0 = ((rect.y - pad) * scale).floor().clamp(0.0, h) as u32;
    let x1 = ((rect.right() + pad) * scale).ceil().clamp(0.0, w) as u32;
    let y1 = ((rect.bottom() + pad) * scale).ceil().clamp(0.0, h) as u32;
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

/// The bounds of the element at frame key `id`, or of the one element whose
/// local ID `id` is (see `FrameSnapshot::resolve`).
fn element_bounds(snapshot: &FrameSnapshot, id: &str) -> Result<SnapshotRect> {
    match snapshot.resolve(id) {
        Ok(element) => return Ok(element.bounds),
        Err(ResolveError::TargetNotFound { .. }) => {}
        Err(error) => bail!(error),
    }
    let candidates = nearest_ids(snapshot, id, 15)
        .into_iter()
        .map(|(id, b)| {
            format!(
                "  {id} [{:.1}, {:.1}, {:.1} x {:.1}]",
                b.x, b.y, b.width, b.height
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    bail!("TargetNotFound: {id} is not in the current frame; nearest ids:\n{candidates}")
}

/// The `limit` frame ids nearest to `query`: the longest shared prefix first,
/// then ids that contain the query or that the query contains, then by name.
pub fn nearest_ids<'a>(
    snapshot: &'a FrameSnapshot,
    query: &str,
    limit: usize,
) -> Vec<(&'a str, SnapshotRect)> {
    let mut ranked: Vec<_> = snapshot
        .elements
        .iter()
        .map(|(id, element)| {
            let prefix = id
                .chars()
                .zip(query.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let related = id.contains(query) || query.contains(id.as_str());
            (prefix, related, id.as_str(), element.bounds)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(b.2)));
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, id, bounds)| (id, bounds))
        .collect()
}

#[derive(Serialize)]
struct DumpedElement<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    surface: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<&'a str>,
    bounds: SnapshotRect,
    text: Option<&'a str>,
    role: serde_json::Value,
    interactive: bool,
    focused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_metrics: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<serde_json::Value>,
    #[serde(flatten)]
    fields: Option<&'a serde_json::Map<String, serde_json::Value>>,
}

fn dump_ids(snapshot: &FrameSnapshot, fields: &DumpFields, prefix: Option<&str>) -> Result<String> {
    let rows = snapshot
        .elements
        .values()
        .filter(|el| {
            prefix
                .is_none_or(|prefix| el.id.starts_with(prefix) || el.local_id().starts_with(prefix))
        })
        .map(|el| {
            Ok(DumpedElement {
                id: &el.id,
                surface: &el.surface,
                owner: el.owner.as_deref(),
                bounds: el.bounds,
                text: el.text.as_deref(),
                role: serde_json::to_value(el.role)?,
                interactive: el.interactive,
                focused: el.focused,
                text_metrics: el.text_metrics.map(serde_json::to_value).transpose()?,
                state: (!el.state.is_empty())
                    .then(|| serde_json::to_value(&el.state))
                    .transpose()?,
                fields: fields.get(&el.id),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::to_string_pretty(&rows)?)
}

fn create_parent(path: &Path) -> Result<()> {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))
        }
        _ => Ok(()),
    }
}

fn write_file(path: &Path, text: &str) -> Result<()> {
    create_parent(path)?;
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

struct Runner<'a, 'b> {
    t: &'b ShotTarget<'a>,
    host: Option<&'b dyn ShotHost>,
    base_dir: &'b Path,
    dirty: bool,
    written: Vec<PathBuf>,
    pointer: Pointer,
}

#[derive(Default)]
struct Pointer {
    position: Point<ui::Pixels>,
    button: MouseButton,
    modifiers: Modifiers,
}

impl Runner<'_, '_> {
    fn path(&self, path: &Path) -> PathBuf {
        self.base_dir.join(path)
    }

    /// The last drawn frame with the evidence that the host adds.
    fn snapshot(&self) -> Result<FrameSnapshot> {
        let mut snapshot = self.t.snapshot()?;
        if let Some(host) = self.host {
            host.annotate_snapshot(&mut snapshot);
        }
        Ok(snapshot)
    }

    fn point_of(&self, id: &str, offset: [f32; 2]) -> Result<Point<ui::Pixels>> {
        let b = element_bounds(&self.t.snapshot()?, id)?;
        Ok(point(
            px(b.x + b.width / 2.0 + offset[0]),
            px(b.y + b.height / 2.0 + offset[1]),
        ))
    }

    fn pointer_point(
        &self,
        id: &Option<String>,
        xy: Option<[f32; 2]>,
    ) -> Result<Point<ui::Pixels>> {
        debug_assert_ne!(id.is_some(), xy.is_some());
        if let Some(id) = id {
            return self.point_of(id, [0.0, 0.0]);
        }
        let [x, y] = xy.unwrap_or_default();
        Ok(point(px(x), px(y)))
    }

    fn mouse_move(&self, position: Point<ui::Pixels>, pressed: Option<MouseButton>, m: Modifiers) {
        self.t.input(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: pressed,
            modifiers: m,
        }));
    }

    fn pointer_down(&mut self, position: Point<ui::Pixels>, button: ShotButton, m: ShotModifiers) {
        let (button, modifiers) = (button.into(), m.to_modifiers());
        self.mouse_move(position, None, modifiers);
        self.t.input(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        self.pointer = Pointer {
            position,
            button,
            modifiers,
        };
    }

    fn pointer_move(
        &mut self,
        to: Point<ui::Pixels>,
        steps: u32,
        frames_dir: Option<&Path>,
    ) -> Result<()> {
        let frames_dir = frames_dir.map(|dir| self.path(dir));
        let from = self.pointer.position;
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            self.mouse_move(at, Some(self.pointer.button), self.pointer.modifiers);
            self.t.frame();
            if let Some(dir) = &frames_dir {
                let out = dir.join(format!("{i:04}.png"));
                capture_png(self.t, &out, None)?;
                self.written.push(out);
            }
        }
        self.pointer.position = to;
        self.dirty = false;
        Ok(())
    }

    fn pointer_up(&mut self) {
        self.t.input(PlatformInput::MouseUp(MouseUpEvent {
            button: self.pointer.button,
            position: self.pointer.position,
            modifiers: self.pointer.modifiers,
            click_count: 1,
        }));
        self.dirty = true;
    }

    fn click(
        &self,
        position: Point<ui::Pixels>,
        button: ShotButton,
        clicks: u32,
        m: ShotModifiers,
    ) -> Result<()> {
        if !(1..=3).contains(&clicks) {
            bail!("clicks must be 1, 2 or 3, not {clicks}");
        }
        let (button, modifiers) = (button.into(), m.to_modifiers());
        self.mouse_move(position, None, modifiers);
        for click_count in 1..=clicks as usize {
            self.t.input(PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            }));
            self.t.input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count,
            }));
        }
        Ok(())
    }

    /// Gives the focused input handler of the window to `f`, then puts it back.
    fn with_input_handler(&self, f: impl FnOnce(&mut ui::PlatformInputHandler)) -> Result<()> {
        let mut window = self.t.headless_win.clone();
        let mut handler = window
            .take_input_handler()
            .context("no focused text input in the last frame; click a text field first")?;
        f(&mut handler);
        window.set_input_handler(handler);
        self.t.platform.run_until_parked();
        Ok(())
    }

    fn run(&mut self, step: &ShotStep) -> Result<()> {
        if self.dirty && step.needs_fresh_frame() {
            self.t.frame();
        }
        self.dirty = true;
        match step {
            ShotStep::WaitFrames { n } => {
                (0..*n).for_each(|_| self.t.frame());
                self.dirty = *n == 0;
            }
            ShotStep::AdvanceMs { ms, fps } => {
                if *fps == 0 {
                    bail!("fps must be above 0");
                }
                let frame_ns = 1_000_000_000 / u64::from(*fps);
                let mut left = ms.saturating_mul(1_000_000);
                while left > 0 {
                    let dt = left.min(frame_ns.max(1));
                    left -= dt;
                    self.t.platform.advance_clock(Duration::from_nanos(dt));
                    self.t.platform.run_until_parked();
                    self.t.frame();
                }
                self.dirty = *ms == 0;
            }
            ShotStep::DumpIds { prefix, out } => {
                let snapshot = self.snapshot()?;
                let fields = self
                    .host
                    .map(|host| host.dump_fields(&snapshot))
                    .transpose()?
                    .unwrap_or_default();
                let json = dump_ids(&snapshot, &fields, prefix.as_deref())?;
                match out {
                    Some(out) => {
                        let out = self.path(out);
                        write_file(&out, &json)?;
                        self.written.push(out);
                    }
                    None => println!("{json}"),
                }
            }
            ShotStep::ClickId {
                id,
                button,
                clicks,
                modifiers,
                offset,
            } => {
                let at = self.point_of(id, *offset)?;
                self.click(at, *button, *clicks, *modifiers)?;
            }
            ShotStep::ClickXy {
                x,
                y,
                button,
                clicks,
                modifiers,
            } => {
                self.click(point(px(*x), px(*y)), *button, *clicks, *modifiers)?;
            }
            ShotStep::HoverId { id, offset } => {
                let at = self.point_of(id, *offset)?;
                self.mouse_move(at, None, Modifiers::default());
            }
            ShotStep::HoverXy { x, y } => {
                self.mouse_move(point(px(*x), px(*y)), None, Modifiers::default());
            }
            ShotStep::Drag {
                from_id,
                from_xy,
                to_id,
                to_xy,
                steps,
                button,
                modifiers,
            } => {
                let from = self.pointer_point(from_id, *from_xy)?;
                let to = self.pointer_point(to_id, *to_xy)?;
                self.pointer_down(from, *button, *modifiers);
                self.pointer_move(to, (*steps).max(1), None)?;
                self.pointer_up();
            }
            ShotStep::PointerDown {
                id,
                xy,
                button,
                modifiers,
            } => {
                let from = self.pointer_point(id, *xy)?;
                self.pointer_down(from, *button, *modifiers);
            }
            ShotStep::PointerMove {
                id,
                xy,
                steps,
                frames_dir,
            } => {
                let to = self.pointer_point(id, *xy)?;
                self.pointer_move(to, *steps, frames_dir.as_deref())?;
            }
            ShotStep::PointerUp {} => self.pointer_up(),
            ShotStep::Scroll { id, x, y, dx, dy } => {
                let position = match (id, x, y) {
                    (Some(id), None, None) => self.point_of(id, [0.0, 0.0])?,
                    (None, Some(x), Some(y)) => point(px(*x), px(*y)),
                    _ => bail!("scroll needs an id or both x and y"),
                };
                self.t.input(PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(*dx), px(*dy))),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }));
            }
            ShotStep::Key {
                key,
                cmd,
                ctrl,
                meta,
                alt,
                shift,
            } => {
                let modifiers = ShotModifiers {
                    cmd: *cmd,
                    ctrl: *ctrl,
                    meta: *meta,
                    alt: *alt,
                    shift: *shift,
                };
                let stroke = Keystroke {
                    modifiers: modifiers.to_modifiers(),
                    key: key.clone(),
                    key_char: None,
                };
                self.t
                    .update(|window, cx| window.dispatch_keystroke(stroke, cx))?;
                self.t.platform.run_until_parked();
            }
            ShotStep::TypeText { text } => {
                self.with_input_handler(|h| h.replace_text_in_range(None, text))?;
            }
            ShotStep::ImePreedit {
                text,
                selected_utf16,
            } => {
                let selected = selected_utf16.map(|[start, end]| start..end);
                self.with_input_handler(|h| match text.is_empty() {
                    true => h.unmark_text(),
                    false => h.replace_and_mark_text_in_range(None, text, selected),
                })?;
            }
            ShotStep::Shot {
                out,
                crop_id,
                pad,
                snapshot_out,
                audit,
            } => {
                self.dirty = false;
                let out = self.path(out);
                capture_png(self.t, &out, crop_id.as_deref().map(|id| (id, *pad)))?;
                self.written.push(out.clone());
                let snapshot = self.snapshot()?;
                if let Some(snapshot_out) = snapshot_out {
                    let snapshot_out = self.path(snapshot_out);
                    write_file(&snapshot_out, &serde_json::to_string_pretty(&snapshot)?)?;
                    self.written.push(snapshot_out);
                }
                let violations = if *audit {
                    audit_frame_snapshot(&snapshot)
                } else {
                    Vec::new()
                };
                if !violations.is_empty() {
                    let lines: Vec<_> = violations
                        .iter()
                        .map(|v| {
                            format!(
                                "  {} {} @ {}: {}",
                                v.rule, v.element_id, v.callsite, v.message
                            )
                        })
                        .collect();
                    bail!(
                        "{} audit violations in {}:\n{}",
                        violations.len(),
                        out.display(),
                        lines.join("\n")
                    );
                }
            }
        }
        Ok(())
    }
}

fn prepare_steps(steps: &[ShotStep], base_dir: &Path) -> Result<()> {
    validate_pointer_steps(steps)?;
    let mut seen = HashSet::new();
    let mut frame_dirs = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let ShotStep::PointerMove {
            frames_dir: Some(dir),
            ..
        } = step
        else {
            continue;
        };
        let dir = base_dir.join(dir);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("step {index}: creating frames_dir {}", dir.display()))?;
        let canonical = dir
            .canonicalize()
            .with_context(|| format!("step {index}: resolving frames_dir {}", dir.display()))?;
        if !seen.insert(canonical.clone()) {
            bail!(
                "step {index}: frames_dir {} was already used in this script",
                dir.display()
            );
        }
        frame_dirs.push((index, canonical));
    }
    for (index, dir) in frame_dirs {
        clear_stale_frames(&dir)
            .with_context(|| format!("step {index}: clearing frames_dir {}", dir.display()))?;
    }
    Ok(())
}

fn clear_stale_frames(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let numbered_png = name
            .to_str()
            .and_then(|name| name.strip_suffix(".png"))
            .is_some_and(|stem| stem.len() == 4 && stem.bytes().all(|byte| byte.is_ascii_digit()));
        if numbered_png && entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Runs `steps` in order against `target`. Relative paths resolve against
/// `base_dir`. Returns the files that the steps wrote.
pub fn run_steps(
    target: &ShotTarget<'_>,
    steps: &[ShotStep],
    base_dir: &Path,
) -> Result<Vec<PathBuf>> {
    prepare_steps(steps, base_dir)?;
    run_validated_steps(target, None, steps, base_dir)
}

fn run_validated_steps(
    target: &ShotTarget<'_>,
    host: Option<&dyn ShotHost>,
    steps: &[ShotStep],
    base_dir: &Path,
) -> Result<Vec<PathBuf>> {
    let mut runner = Runner {
        t: target,
        host,
        base_dir,
        dirty: true,
        written: Vec::new(),
        pointer: Pointer::default(),
    };
    let mut frames = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let span = crate::trace::is_active().then(|| {
            let value = serde_json::to_value(step).unwrap_or_default();
            crate::trace::step_span(index, value["op"].as_str().unwrap_or("step"))
        });
        runner
            .run(step)
            .with_context(|| format!("step {index}: {step:?}"))?;
        drop(span);
        if crate::trace::is_active() {
            target.update(|window, _| window.drain_frame_records(&mut frames))?;
            crate::trace::record_frames(&frames);
            frames.clear();
        }
    }
    Ok(runner.written)
}

const SHOT_USAGE: &str = "usage: shot --script <batch.json> [--out-dir <dir>]";

/// `shot --script <batch.json> [--out-dir <dir>]`: reads the batch, lets
/// `open` start the host for its configuration, runs the steps, and prints
/// the written files as JSON. Relative output paths resolve against
/// `--out-dir`, else the directory of the script.
pub fn run_shot_cli<H: ShotHost>(
    args: &[String],
    open: impl FnOnce(&ShotConfig) -> Result<H>,
) -> Result<()> {
    let (mut script, mut out_dir) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .map(PathBuf::from)
            .with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--script" => script = Some(value?),
            "--out-dir" => out_dir = Some(value?),
            other => bail!("unknown shot argument {other}; {SHOT_USAGE}"),
        }
    }
    let script = script.context(SHOT_USAGE)?;
    let text = std::fs::read_to_string(&script)
        .with_context(|| format!("reading {}", script.display()))?;
    let batch: ShotBatch =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", script.display()))?;
    let base_dir =
        out_dir.unwrap_or_else(|| script.parent().unwrap_or(Path::new("")).to_path_buf());
    prepare_steps(&batch.steps, &base_dir)
        .with_context(|| format!("validating {}", script.display()))?;
    let run = || {
        let host = open(&batch.config)?;
        run_validated_steps(&host.shot_target(), Some(&host), &batch.steps, &base_dir)
    };
    let written = if batch
        .steps
        .iter()
        .any(|step| matches!(step, ShotStep::DumpIds { .. }))
    {
        H::with_dump_capture(run)?
    } else {
        run()?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({ "written": written }))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    use ui::{
        Application, Bounds, Context, FocusHandle, IntoElement, KeyDownEvent, Render, Window,
        WindowBounds, WindowOptions, div, prelude::*, size,
    };

    #[test]
    fn dump_ids_lists_text_metrics_and_states_only_when_measured() {
        let mut snapshot = FrameSnapshot::new(40.0, 30.0, 1.0);
        for id in ["plain", "measured"] {
            snapshot.record(ui::DebugElementSnapshot::new(
                id,
                snapshot.viewport,
                snapshot.viewport,
            ));
        }
        let el = snapshot.elements.evidence_mut(&[], "measured").unwrap();
        let metrics = el.text_metrics.get_or_insert_with(Default::default);
        metrics.line_count = 1;
        metrics.overflowed = true;
        el.state.insert("expanded".into(), false.into());
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&dump_ids(&snapshot, &DumpFields::new(), None).unwrap()).unwrap();
        assert_eq!(rows[0]["id"], "measured");
        assert_eq!(rows[0]["text_metrics"]["overflowed"], true);
        assert_eq!(rows[0]["state"], serde_json::json!({ "expanded": false }));
        assert!(rows[1].get("text_metrics").is_none() && rows[1].get("state").is_none());
    }

    #[test]
    fn dump_fields_append_after_existing_keys_and_respect_the_prefix() {
        let mut snapshot = FrameSnapshot::new(40.0, 30.0, 1.0);
        for id in ["second", "first"] {
            snapshot.record(ui::DebugElementSnapshot::new(
                id,
                snapshot.viewport,
                snapshot.viewport,
            ));
        }
        let fields = DumpFields::from_iter([
            (
                "first".into(),
                serde_json::Map::from_iter([("value".into(), 1.into())]),
            ),
            (
                "second".into(),
                serde_json::Map::from_iter([("value".into(), 2.into())]),
            ),
            (
                "missing".into(),
                serde_json::Map::from_iter([("value".into(), 3.into())]),
            ),
        ]);
        for (prefix, rows) in [(None, 2), (Some("first"), 1), (Some("missing"), 0)] {
            let old = dump_ids(&snapshot, &DumpFields::new(), prefix).unwrap();
            let new = dump_ids(&snapshot, &fields, prefix).unwrap();
            let actual: Vec<serde_json::Value> = serde_json::from_str(&new).unwrap();
            assert_eq!(actual.len(), rows);
            let expected = old.replacen(
                "\"focused\": false",
                "\"focused\": false,\n    \"value\": 1",
                1,
            );
            let expected = if rows == 2 {
                let split = "\"value\": 1";
                let (head, tail) = expected.split_once(split).unwrap();
                let tail = tail.replacen(
                    "\"focused\": false",
                    "\"focused\": false,\n    \"value\": 2",
                    1,
                );
                format!("{head}{split}{tail}")
            } else {
                expected
            };
            assert_eq!(new, expected);
        }
    }

    #[test]
    fn crop_rect_physical_scales_pads_and_clamps() {
        let rect = SnapshotRect::new(10.0, 20.0, 30.0, 40.0);
        let cases = [
            // (rect, pad, scale, image size, expected)
            (rect, 0.0, 1.0, (100, 100), Some((10, 20, 30, 40))),
            (rect, 0.0, 2.0, (200, 200), Some((20, 40, 60, 80))),
            (rect, 2.5, 2.0, (200, 200), Some((15, 35, 70, 90))),
            (
                SnapshotRect::new(-5.0, -5.0, 10.0, 10.0),
                0.0,
                2.0,
                (200, 200),
                Some((0, 0, 10, 10)),
            ),
            (rect, 1000.0, 1.0, (100, 80), Some((0, 0, 100, 80))),
            (
                SnapshotRect::new(150.0, 10.0, 10.0, 10.0),
                0.0,
                1.0,
                (100, 100),
                None,
            ),
            (
                SnapshotRect::new(10.0, 10.0, 0.0, 0.0),
                0.0,
                1.0,
                (100, 100),
                None,
            ),
            (
                SnapshotRect::new(10.4, 10.6, 1.2, 1.2),
                0.0,
                2.0,
                (100, 100),
                Some((20, 21, 4, 3)),
            ),
        ];
        for (rect, pad, scale, (w, h), expected) in cases {
            assert_eq!(
                crop_rect_physical(rect, pad, scale, w, h),
                expected,
                "{rect:?} pad={pad} scale={scale}"
            );
        }
    }

    #[test]
    fn shot_steps_parse_all_ops_with_defaults() {
        let json = r#"{"config": {"width": 390, "host": {"theme": "dark"}}, "steps": [
            {"op": "wait_frames"},
            {"op": "advance_ms", "ms": 150},
            {"op": "dump_ids", "prefix": "overlay."},
            {"op": "click_id", "id": "a", "clicks": 2, "modifiers": {"shift": true}, "offset": [1, 2]},
            {"op": "click_xy", "x": 1, "y": 2, "button": "right"},
            {"op": "hover_id", "id": "a"},
            {"op": "hover_xy", "x": 3, "y": 4},
            {"op": "drag", "from_id": "a", "to_xy": [5, 6]},
            {"op": "pointer_down", "id": "a"},
            {"op": "pointer_move", "xy": [5, 6]},
            {"op": "pointer_up"},
            {"op": "scroll", "id": "a", "dy": -120},
            {"op": "key", "key": "z", "cmd": true, "shift": true},
            {"op": "type_text", "text": "中文 abc 😀"},
            {"op": "ime_preedit", "text": "ni", "selected_utf16": [2, 2]},
            {"op": "ime_preedit", "text": ""},
            {"op": "shot", "out": "a.png", "crop_id": "a"}
        ]}"#;
        let batch: ShotBatch = serde_json::from_str(json).unwrap();
        assert_eq!(
            (batch.config.width, batch.config.height, batch.config.scale),
            (390, 800, 1.0)
        );
        assert_eq!(batch.config.host["theme"], "dark");
        let expected = [
            ShotStep::WaitFrames { n: 1 },
            ShotStep::AdvanceMs { ms: 150, fps: 60 },
            ShotStep::DumpIds {
                prefix: Some("overlay.".into()),
                out: None,
            },
            ShotStep::ClickId {
                id: "a".into(),
                button: ShotButton::Left,
                clicks: 2,
                modifiers: ShotModifiers {
                    shift: true,
                    ..Default::default()
                },
                offset: [1.0, 2.0],
            },
            ShotStep::ClickXy {
                x: 1.0,
                y: 2.0,
                button: ShotButton::Right,
                clicks: 1,
                modifiers: ShotModifiers::default(),
            },
            ShotStep::HoverId {
                id: "a".into(),
                offset: [0.0, 0.0],
            },
            ShotStep::HoverXy { x: 3.0, y: 4.0 },
            ShotStep::Drag {
                from_id: Some("a".into()),
                from_xy: None,
                to_id: None,
                to_xy: Some([5.0, 6.0]),
                steps: 6,
                button: ShotButton::Left,
                modifiers: ShotModifiers::default(),
            },
            ShotStep::PointerDown {
                id: Some("a".into()),
                xy: None,
                button: ShotButton::Left,
                modifiers: ShotModifiers::default(),
            },
            ShotStep::PointerMove {
                id: None,
                xy: Some([5.0, 6.0]),
                steps: 1,
                frames_dir: None,
            },
            ShotStep::PointerUp {},
            ShotStep::Scroll {
                id: Some("a".into()),
                x: None,
                y: None,
                dx: 0.0,
                dy: -120.0,
            },
            ShotStep::Key {
                key: "z".into(),
                cmd: true,
                ctrl: false,
                meta: false,
                alt: false,
                shift: true,
            },
            ShotStep::TypeText {
                text: "中文 abc 😀".into(),
            },
            ShotStep::ImePreedit {
                text: "ni".into(),
                selected_utf16: Some([2, 2]),
            },
            ShotStep::ImePreedit {
                text: String::new(),
                selected_utf16: None,
            },
            ShotStep::Shot {
                out: "a.png".into(),
                crop_id: Some("a".into()),
                pad: 0.0,
                snapshot_out: None,
                audit: false,
            },
        ];
        assert_eq!(batch.steps, expected);
        for bad in [
            r#"{"op": "click_id", "id": "a", "click": 2}"#,
            r#"{"op": "teleport"}"#,
            r#"{"op": "advance_ms"}"#,
            r#"{"op": "pointer_up", "button": "right"}"#,
            r#"{"op": "pointer_up", "id": "pointer.target"}"#,
            r#"{"op": "pointer_up", "xy": [10, 20]}"#,
        ] {
            assert!(serde_json::from_str::<ShotStep>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn cmd_sets_one_platform_modifier_per_os() {
        let cmd = ShotModifiers {
            cmd: true,
            ..Default::default()
        };
        let cases = [
            // (modifiers, macOS, expected (control, platform))
            (cmd, true, (false, true)),
            (cmd, false, (true, false)),
            (
                ShotModifiers {
                    ctrl: true,
                    ..Default::default()
                },
                true,
                (true, false),
            ),
            (
                ShotModifiers {
                    meta: true,
                    ..Default::default()
                },
                false,
                (false, true),
            ),
            (ShotModifiers::default(), true, (false, false)),
        ];
        for (input, macos, (control, platform)) in cases {
            let m = input.for_os(macos);
            assert_eq!(
                (m.control, m.platform),
                (control, platform),
                "{input:?} macos={macos}"
            );
        }
        let shifted = ShotModifiers {
            shift: true,
            alt: true,
            ..Default::default()
        }
        .for_os(true);
        assert!(shifted.shift && shifted.alt && !shifted.control && !shifted.platform);
    }

    #[test]
    fn missing_id_lists_nearest_candidates() {
        let mut snapshot = FrameSnapshot::new(100.0, 100.0, 1.0);
        let rect = SnapshotRect::new(1.0, 2.0, 3.0, 4.0);
        for i in 0..20 {
            snapshot.record(ui::DebugElementSnapshot::new(
                format!("zz.{i:02}"),
                rect,
                rect,
            ));
        }
        for id in [
            "overlay.picker",
            "overlay.picker.item.text",
            "overlay.toolbar",
            "panel",
        ] {
            snapshot.record(ui::DebugElementSnapshot::new(id, rect, rect));
        }
        let ids: Vec<_> = nearest_ids(&snapshot, "overlay.picker.item", 15)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids.len(), 15);
        assert_eq!(
            &ids[..5],
            [
                "overlay.picker.item.text",
                "overlay.picker",
                "overlay.toolbar",
                "panel",
                "zz.00"
            ]
        );
        let message = element_bounds(&snapshot, "overlay.picker.item")
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("overlay.picker.item.text [1.0, 2.0, 3.0 x 4.0]"),
            "{message}"
        );
        assert_eq!(message.lines().count(), 16, "{message}");
    }

    struct Probe {
        focus: FocusHandle,
        log: Rc<RefCell<Vec<String>>>,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Probe {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            // Every requested frame draws, so the count is the number of frames.
            self.renders.set(self.renders.get() + 1);
            window.request_animation_frame();
            let (clicks, keys) = (self.log.clone(), self.log.clone());
            div()
                .size_full()
                .pt(px(10.0))
                .pl(px(30.0))
                .bg(ui::rgb(0xffffff))
                .track_focus(&self.focus)
                .on_key_down(move |ev: &KeyDownEvent, _, _| {
                    let m = ev.keystroke.modifiers;
                    keys.borrow_mut().push(format!(
                        "key {} {} {}",
                        ev.keystroke.key, m.control, m.platform
                    ));
                })
                .child(
                    div()
                        .snapshot(ui::snap_id!("probe.button"), None)
                        .w(px(40.0))
                        .h(px(20.0))
                        .bg(ui::rgb(0xff0000))
                        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, _| {
                            clicks.borrow_mut().push(format!("down {}", ev.click_count));
                        }),
                )
        }
    }

    struct Session {
        platform: Rc<HeadlessPlatform>,
        app: ApplicationHandle,
        window: AnyWindowHandle,
        headless_win: HeadlessWindow,
    }

    impl ShotHost for Session {
        fn shot_target(&self) -> ShotTarget<'_> {
            ShotTarget {
                platform: &self.platform,
                app: &self.app,
                window: self.window,
                headless_win: &self.headless_win,
            }
        }
    }

    fn open_test_window<V: Render + 'static>(
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
    ) -> Session {
        let platform = HeadlessPlatform::new(200, 100, 2.0);
        let opened = Rc::new(RefCell::new(None));
        let opened_in = opened.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(200.0), px(100.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |window, cx| cx.new(|cx| build(window, cx)),
            );
            *opened_in.borrow_mut() = Some(window.map(AnyWindowHandle::from));
        });
        let window = opened.borrow_mut().take().unwrap().unwrap();
        let headless_win = platform.windows().into_iter().next().unwrap();
        Session {
            platform,
            app,
            window,
            headless_win,
        }
    }

    fn open_probe() -> (Session, Rc<RefCell<Vec<String>>>, Rc<Cell<usize>>) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let renders = Rc::new(Cell::new(0));
        let (log_in, renders_in) = (log.clone(), renders.clone());
        let session = open_test_window(move |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            Probe {
                focus,
                log: log_in,
                renders: renders_in,
            }
        });
        (session, log, renders)
    }

    #[derive(Clone, Debug, PartialEq)]
    enum PointerAction {
        Frame,
        Move(Option<MouseButton>, Point<ui::Pixels>, Modifiers),
        Down(MouseButton, Point<ui::Pixels>, Modifiers, usize, bool),
        Up(MouseButton, Point<ui::Pixels>, Modifiers, usize),
    }

    #[derive(Default)]
    struct PointerProbe {
        actions: Vec<PointerAction>,
        held_x: Option<u8>,
        move_target_on_press: bool,
    }

    impl Render for PointerProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.actions.push(PointerAction::Frame);
            window.request_animation_frame();
            let color = self
                .held_x
                .map_or(0xffffff, |x| (u32::from(x) << 16) | 0xff);
            let target_left = if self.move_target_on_press && self.held_x.is_some() {
                130.0
            } else {
                90.0
            };
            div()
                .size_full()
                .bg(ui::rgb(color))
                .capture_any_mouse_down(cx.listener(|view, event: &MouseDownEvent, _, cx| {
                    view.actions.push(PointerAction::Down(
                        event.button,
                        event.position,
                        event.modifiers,
                        event.click_count,
                        event.first_mouse,
                    ));
                    view.held_x = Some(f32::from(event.position.x) as u8);
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                    view.actions.push(PointerAction::Move(
                        event.pressed_button,
                        event.position,
                        event.modifiers,
                    ));
                    if event.pressed_button.is_some() {
                        view.held_x = Some(f32::from(event.position.x) as u8);
                        cx.notify();
                    }
                }))
                .capture_any_mouse_up(cx.listener(|view, event: &MouseUpEvent, _, cx| {
                    view.actions.push(PointerAction::Up(
                        event.button,
                        event.position,
                        event.modifiers,
                        event.click_count,
                    ));
                    view.held_x = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .snapshot(ui::snap_id!("pointer.target"), None)
                        .absolute()
                        .left(px(target_left))
                        .top(px(10.0))
                        .w(px(20.0))
                        .h(px(20.0)),
                )
        }
    }

    fn run_json(session: &Session, json: &str, dir: &Path) -> Result<Vec<PathBuf>> {
        let steps: Vec<ShotStep> = serde_json::from_str(json)?;
        run_steps(&session.shot_target(), &steps, dir)
    }

    fn pointer_actions(session: &Session) -> Vec<PointerAction> {
        session
            .shot_target()
            .update(|window, cx| {
                let view = window.root::<PointerProbe>().unwrap().unwrap();
                view.read(cx).actions.clone()
            })
            .unwrap()
    }

    fn record_drag(json: &str, move_target_on_press: bool) -> Vec<PointerAction> {
        let session = open_test_window(move |_, _| PointerProbe {
            move_target_on_press,
            ..PointerProbe::default()
        });
        let initial = pointer_actions(&session).len();
        run_json(&session, json, Path::new("")).unwrap();
        pointer_actions(&session).split_off(initial)
    }

    #[test]
    fn pointer_steps_match_drag_events_and_refresh_after_press() {
        use MouseButton::Left;
        use PointerAction::{Down, Frame, Move, Up};

        let at = |x, y| point(px(x), px(y));
        let m = Modifiers::default();
        let legacy_order = [
            Frame,
            Move(None, at(10.0, 20.0), m),
            Down(Left, at(10.0, 20.0), m, 1, false),
            Move(Some(Left), at(20.0, 25.0), m),
            Frame,
            Move(Some(Left), at(30.0, 30.0), m),
            Frame,
            Move(Some(Left), at(40.0, 35.0), m),
            Frame,
            Move(Some(Left), at(50.0, 40.0), m),
            Frame,
            Move(Some(Left), at(60.0, 45.0), m),
            Frame,
            Move(Some(Left), at(70.0, 50.0), m),
            Frame,
            Up(Left, at(70.0, 50.0), m, 1),
        ];
        let cases = [
            (
                r#"[{"op":"drag","from_xy":[10,20],"to_xy":[70,50]}]"#,
                r#"[
                    {"op":"pointer_down","xy":[10,20]},
                    {"op":"pointer_move","xy":[70,50],"steps":6},
                    {"op":"pointer_up"}
                ]"#,
                6,
                Some(legacy_order.as_slice()),
            ),
            (
                r#"[{"op":"drag","from_xy":[10,20],"to_id":"pointer.target","steps":1,
                    "button":"right","modifiers":{"shift":true,"alt":true}}]"#,
                r#"[
                    {"op":"pointer_down","xy":[10,20],"button":"right",
                     "modifiers":{"shift":true,"alt":true}},
                    {"op":"pointer_move","id":"pointer.target"},
                    {"op":"pointer_up"}
                ]"#,
                1,
                None,
            ),
            (
                r#"[{"op":"drag","from_id":"pointer.target","to_xy":[10,20],"steps":0}]"#,
                r#"[
                    {"op":"pointer_down","id":"pointer.target"},
                    {"op":"pointer_move","xy":[10,20]},
                    {"op":"pointer_up"}
                ]"#,
                1,
                None,
            ),
        ];
        for (drag, split, moves, order) in cases {
            let legacy = record_drag(drag, false);
            if let Some(order) = order {
                assert_eq!(legacy, order, "{drag}");
            }
            let frames = legacy.iter().filter(|action| **action == Frame).count();
            assert_eq!(frames, moves + 1, "{drag}");
            let mut split_order = legacy;
            split_order.insert(3, Frame);
            assert_eq!(record_drag(split, false), split_order, "{split}");
        }
    }

    #[test]
    fn id_target_uses_the_layout_at_its_step() {
        use MouseButton::Left;
        use PointerAction::{Frame, Move, Up};

        let cases = [
            (
                r#"[{"op":"drag","from_xy":[10,20],"to_id":"pointer.target","steps":1}]"#,
                100.0,
                2,
            ),
            (
                r#"[
                    {"op":"pointer_down","xy":[10,20]},
                    {"op":"pointer_move","id":"pointer.target"},
                    {"op":"pointer_up"}
                ]"#,
                140.0,
                3,
            ),
        ];
        for (json, x, frames) in cases {
            let actions = record_drag(json, true);
            let at = point(px(x), px(20.0));
            let m = Modifiers::default();
            assert_eq!(
                &actions[actions.len() - 3..],
                [Move(Some(Left), at, m), Frame, Up(Left, at, m, 1)],
                "{json}"
            );
            assert_eq!(
                actions.iter().filter(|action| **action == Frame).count(),
                frames
            );
        }
    }

    #[test]
    fn pointer_frames_replace_old_numbers_and_shots_show_the_held_position() {
        let session = open_test_window(|_, _| PointerProbe::default());
        let dir = std::env::temp_dir().join(format!("ui-harness-pointer-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a/0007.png")).unwrap();
        for name in ["0006.png", "00000.png", "notes.png"] {
            std::fs::write(dir.join("a").join(name), b"old").unwrap();
        }
        let written = run_json(
            &session,
            r#"[
                {"op":"pointer_down","xy":[10,20]},
                {"op":"pointer_move","xy":[60,20],"steps":5,"frames_dir":"a"},
                {"op":"advance_ms","ms":100},
                {"op":"shot","out":"held.png"},
                {"op":"pointer_move","xy":[70,20],"frames_dir":"b"},
                {"op":"pointer_up"},
                {"op":"shot","out":"released.png"}
            ]"#,
            &dir,
        )
        .unwrap();
        let expected = [
            ("a/0001.png", [20, 0, 255, 255]),
            ("a/0002.png", [30, 0, 255, 255]),
            ("a/0003.png", [40, 0, 255, 255]),
            ("a/0004.png", [50, 0, 255, 255]),
            ("a/0005.png", [60, 0, 255, 255]),
            ("held.png", [60, 0, 255, 255]),
            ("b/0001.png", [70, 0, 255, 255]),
            ("released.png", [255, 255, 255, 255]),
        ];
        assert_eq!(written, expected.map(|(path, _)| dir.join(path)));
        for (path, rgba) in expected {
            let image = image::open(dir.join(path)).unwrap().into_rgba8();
            assert_eq!(image.get_pixel(4, 4).0, rgba, "{path}");
        }
        assert!(!dir.join("a/0006.png").exists());
        assert!(dir.join("a/0007.png").is_dir());
        for name in ["00000.png", "notes.png"] {
            assert_eq!(std::fs::read(dir.join("a").join(name)).unwrap(), b"old");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_pointer_scripts_report_the_step() {
        let cases = [
            (
                r#"[{"op":"pointer_up"}]"#,
                "step 0: pointer_up needs pointer_down first",
            ),
            (
                r#"[{"op":"pointer_move","xy":[5,10]}]"#,
                "step 0: pointer_move needs pointer_down first",
            ),
            (
                r#"[{"op":"pointer_down","xy":[5,10]},{"op":"pointer_down","xy":[6,10]}]"#,
                "step 1: pointer_down follows pointer_down at step 0 without pointer_up",
            ),
            (
                r#"[{"op":"wait_frames"},{"op":"pointer_down","xy":[5,10]},{"op":"wait_frames"}]"#,
                "step 1: pointer_down needs pointer_up before the script ends",
            ),
            (
                r#"[{"op":"pointer_down","id":"pointer.target","xy":[5,10]}]"#,
                "step 0: pointer_down needs exactly one of id and xy",
            ),
            (
                r#"[{"op":"pointer_down","xy":[5,10]},{"op":"pointer_move"}]"#,
                "step 1: pointer_move needs exactly one of id and xy",
            ),
            (
                r#"[{"op":"pointer_down","xy":[5,10]},{"op":"pointer_move","xy":[6,10],"steps":0}]"#,
                "step 1: pointer_move steps must be above 0",
            ),
            (
                r#"[{"op":"pointer_down","xy":[5,10]},{"op":"hover_xy","x":5,"y":10}]"#,
                "step 1: call pointer_up before a click, hover, or drag",
            ),
            (
                r#"[{"op":"drag","from_id":"source","from_xy":[5,10],"to_xy":[20,30]}]"#,
                "step 0: drag needs exactly one of an id and an xy point at each end",
            ),
        ];
        for (json, expected) in cases {
            let steps: Vec<ShotStep> = serde_json::from_str(json).unwrap();
            let error = validate_pointer_steps(&steps).unwrap_err();
            assert_eq!(error.to_string(), expected, "{json}");
        }
    }

    #[test]
    fn duplicate_frame_dirs_fail_before_input_or_output() {
        let session = open_test_window(|_, _| PointerProbe::default());
        let dir = std::env::temp_dir().join(format!(
            "ui-harness-duplicate-frames-{}",
            std::process::id()
        ));
        let out = dir.join("output");
        let frames = out.join("frames");
        std::fs::create_dir_all(&frames).unwrap();
        let sentinel = frames.join("0001.png");
        std::fs::write(&sentinel, b"prior output").unwrap();
        let json = r#"[
            {"op":"pointer_down","xy":[5,10]},
            {"op":"pointer_move","xy":[6,10],"frames_dir":"frames"},
            {"op":"pointer_move","xy":[7,10],"frames_dir":"frames/."},
            {"op":"pointer_up"}
        ]"#;
        let before = pointer_actions(&session);
        let error = run_json(&session, json, &out).unwrap_err();
        let expected = format!(
            "step 2: frames_dir {} was already used in this script",
            out.join("frames/.").display()
        );
        assert_eq!(error.to_string(), expected);
        assert_eq!(pointer_actions(&session), before);

        let script = dir.join("batch.json");
        std::fs::write(&script, format!(r#"{{"steps":{json}}}"#)).unwrap();
        let opened = Cell::new(false);
        let error = run_shot_cli::<Session>(
            &[
                "--script".into(),
                script.to_string_lossy().into_owned(),
                "--out-dir".into(),
                out.to_string_lossy().into_owned(),
            ],
            |_| {
                opened.set(true);
                bail!("the host opened before validation");
            },
        )
        .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            format!("validating {}: {expected}", script.display())
        );
        assert!(!opened.get());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"prior output");
        assert_eq!(std::fs::read_dir(&frames).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn frame_steps_leave_no_stale_frame_and_xy_steps_draw_one() {
        let (session, _, renders) = open_probe();
        let dir = std::env::temp_dir().join(format!("ui-harness-frames-{}", std::process::id()));
        let shot: ShotStep = serde_json::from_str(r#"{"op": "shot", "out": "a.png"}"#).unwrap();
        let cases = [
            // (step before a shot, frames drawn)
            (r#"{"op": "wait_frames", "n": 2}"#, 2),
            (r#"{"op": "advance_ms", "ms": 32}"#, 2),
            (r#"{"op": "wait_frames", "n": 0}"#, 1),
            (r#"{"op": "click_xy", "x": 5, "y": 5}"#, 2),
            (r#"{"op": "hover_xy", "x": 5, "y": 5}"#, 2),
        ];
        for (json, frames) in cases {
            let steps = [serde_json::from_str(json).unwrap(), shot.clone()];
            let before = renders.get();
            run_steps(&session.shot_target(), &steps, &dir).unwrap();
            assert_eq!(renders.get() - before, frames, "{json}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[derive(Default)]
    struct PaintAfterClick {
        requested: bool,
        color: Option<u32>,
    }

    impl Render for PaintAfterClick {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if std::mem::take(&mut self.requested) {
                let paint = cx.background_executor().spawn(async { 0x00ff00 });
                cx.spawn(async move |view, cx| {
                    let color = paint.await;
                    let _ = view.update(cx, |view, cx| {
                        view.color = Some(color);
                        cx.notify();
                    });
                })
                .detach();
            }
            div()
                .id("paint-after-click")
                .size_full()
                .bg(ui::rgb(self.color.unwrap_or(0xff0000)))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.requested = true;
                    cx.notify();
                }))
        }
    }

    #[test]
    fn shot_after_click_includes_paint_from_background_task() {
        let session = open_test_window(|_, _| PaintAfterClick::default());
        let dir =
            std::env::temp_dir().join(format!("ui-harness-async-shot-{}", std::process::id()));
        run_json(
            &session,
            r#"[
                {"op": "click_xy", "x": 30, "y": 30},
                {"op": "shot", "out": "paint.png"}
            ]"#,
            &dir,
        )
        .unwrap();
        let shot = image::open(dir.join("paint.png")).unwrap().into_rgba8();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(shot.get_pixel(60, 60).0, [0, 255, 0, 255]);
    }

    #[test]
    fn shot_script_drives_clicks_keys_and_cropped_shots_at_2x() {
        let (session, log, _) = open_probe();
        let dir = std::env::temp_dir().join(format!("ui-harness-shot-{}", std::process::id()));
        let steps: Vec<ShotStep> = serde_json::from_str(
            r#"[
                {"op": "click_id", "id": "probe.button", "clicks": 2},
                {"op": "key", "key": "z", "cmd": true},
                {"op": "dump_ids", "prefix": "probe.", "out": "ids.json"},
                {"op": "shot", "out": "crop.png", "crop_id": "probe.button", "pad": 2},
                {"op": "click_id", "id": "probe.missing"}
            ]"#,
        )
        .unwrap();
        let error = run_steps(&session.shot_target(), &steps, &dir).unwrap_err();
        assert!(
            format!("{error:#}").contains("probe.button [30.0, 10.0, 40.0 x 20.0]"),
            "{error:#}"
        );

        let mac = cfg!(target_os = "macos");
        assert_eq!(
            *log.borrow(),
            ["down 1", "down 2", &format!("key z {} {}", !mac, mac)]
        );
        let ids: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("ids.json")).unwrap()).unwrap();
        assert_eq!(ids[0]["id"], "probe.button");
        assert_eq!(ids[0]["bounds"]["width"], 40.0);
        let crop = image::open(dir.join("crop.png")).unwrap().into_rgba8();
        assert_eq!(crop.dimensions(), (88, 48));
        assert_eq!(crop.get_pixel(44, 24).0, [0xff, 0, 0, 0xff]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Two surfaces with an equal local ID, and a key recorded twice once
    /// `repeat` is set.
    struct Surfaces {
        repeat: bool,
    }

    impl Render for Surfaces {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let twin = |surface: &'static str| {
                div().snapshot_surface(ui::snap_id!("{surface}")).child(
                    div()
                        .snapshot(ui::snap_id!("twin"), None)
                        .w(px(40.0))
                        .h(px(20.0)),
                )
            };
            div()
                .size_full()
                .child(twin("pane.0"))
                .child(twin("pane.1"))
                .children(
                    (0..2 * usize::from(self.repeat))
                        .map(|_| div().snapshot(ui::snap_id!("again"), None).size(px(30.0))),
                )
        }
    }

    #[test]
    fn id_steps_resolve_local_ids_and_fail_on_ambiguity_misses_and_repeated_keys() {
        let cases = [
            // (repeat, target, error prefix and lines it lists)
            (false, "pane.1/twin", None),
            (
                false,
                "twin",
                Some(&["AmbiguousTarget", "  pane.0/twin", "  pane.1/twin"][..]),
            ),
            (
                false,
                "pane.2/twin",
                Some(&["TargetNotFound", "  pane.0/twin"][..]),
            ),
            (
                true,
                "pane.1/twin",
                Some(&["DuplicateSnapshotId", "  again (2 times)"][..]),
            ),
        ];
        for (repeat, target, expected) in cases {
            let session = open_test_window(move |_, _| Surfaces { repeat });
            let json = format!(r#"[{{"op":"click_id","id":"{target}"}}]"#);
            let result = run_json(&session, &json, Path::new(""));
            match (expected, result) {
                (None, Ok(_)) => {}
                (Some(lines), Err(error)) => {
                    let message = format!("{error:#}");
                    for line in lines {
                        assert!(message.contains(line), "{target}: {line} in {message}");
                    }
                }
                (expected, result) => panic!("{target}: {expected:?} but {result:?}"),
            }
        }
    }
}
