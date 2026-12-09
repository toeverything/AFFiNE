//! Declarative screenshot scripts for one headless window.
//!
//! A [`ShotBatch`] is JSON: a [`ShotConfig`] and a list of [`ShotStep`]s,
//! each tagged by `op`. [`run_steps`] sends real platform input (mouse,
//! scroll, keystrokes, the text input handler) through the window, draws a
//! frame before each step that reads or targets the screen when input changed
//! it, and writes screenshots, frame snapshots and element dumps.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use image::RgbaImage;
use serde::{Deserialize, Serialize};
use ui::{
    AnyWindowHandle, ApplicationHandle, FrameSnapshot, HeadlessPlatform, HeadlessWindow, Keystroke,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    PlatformWindow as _, Point, ScrollDelta, ScrollEvent, ScrollSource, SnapshotRect, TouchPhase,
    audit_frame_snapshot, point, px,
};

/// Window size and scale for the host that opens the view, and settings that
/// only the host reads (for example a theme).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShotConfig {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub host: serde_json::Map<String, serde_json::Value>,
}

impl Default for ShotConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            scale: 1.0,
            host: serde_json::Map::new(),
        }
    }
}

/// One script file: the window configuration and the steps to run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotBatch {
    #[serde(default)]
    pub config: ShotConfig,
    pub steps: Vec<ShotStep>,
}

/// Modifier keys. `cmd` is the platform command key: `platform` on macOS and
/// `control` elsewhere. `meta` is always `platform`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShotModifiers {
    pub cmd: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
}

impl ShotModifiers {
    /// The modifiers for the host OS.
    pub fn to_modifiers(self) -> Modifiers {
        self.for_os(cfg!(target_os = "macos"))
    }

    fn for_os(self, macos: bool) -> Modifiers {
        Modifiers {
            control: self.ctrl || (self.cmd && !macos),
            alt: self.alt,
            shift: self.shift,
            platform: self.meta || (self.cmd && macos),
            function: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShotButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl From<ShotButton> for MouseButton {
    fn from(button: ShotButton) -> Self {
        match button {
            ShotButton::Left => MouseButton::Left,
            ShotButton::Right => MouseButton::Right,
            ShotButton::Middle => MouseButton::Middle,
        }
    }
}

/// One script step. Positions are logical pixels. An `offset` moves the
/// target point from the center of the element.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShotStep {
    WaitFrames {
        #[serde(default = "one")]
        n: u32,
    },
    AdvanceMs {
        ms: u64,
        #[serde(default = "sixty")]
        fps: u32,
    },
    DumpIds {
        prefix: Option<String>,
        out: Option<PathBuf>,
    },
    ClickId {
        id: String,
        #[serde(default)]
        button: ShotButton,
        #[serde(default = "one")]
        clicks: u32,
        #[serde(default)]
        modifiers: ShotModifiers,
        #[serde(default)]
        offset: [f32; 2],
    },
    ClickXy {
        x: f32,
        y: f32,
        #[serde(default)]
        button: ShotButton,
        #[serde(default = "one")]
        clicks: u32,
        #[serde(default)]
        modifiers: ShotModifiers,
    },
    HoverId {
        id: String,
        #[serde(default)]
        offset: [f32; 2],
    },
    HoverXy {
        x: f32,
        y: f32,
    },
    Drag {
        from_id: Option<String>,
        from_xy: Option<[f32; 2]>,
        to_id: Option<String>,
        to_xy: Option<[f32; 2]>,
        #[serde(default = "six")]
        steps: u32,
        #[serde(default)]
        button: ShotButton,
        #[serde(default)]
        modifiers: ShotModifiers,
    },
    Scroll {
        id: Option<String>,
        x: Option<f32>,
        y: Option<f32>,
        #[serde(default)]
        dx: f32,
        dy: f32,
    },
    Key {
        key: String,
        #[serde(default)]
        cmd: bool,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        meta: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
    },
    TypeText {
        text: String,
    },
    ImePreedit {
        text: String,
        selected_utf16: Option<[usize; 2]>,
    },
    Shot {
        out: PathBuf,
        crop_id: Option<String>,
        #[serde(default)]
        pad: f32,
        snapshot_out: Option<PathBuf>,
        #[serde(default)]
        audit: bool,
    },
}

fn one() -> u32 {
    1
}
fn six() -> u32 {
    6
}
fn sixty() -> u32 {
    60
}

impl ShotStep {
    /// Steps that read or target the screen draw the frame that earlier input
    /// made stale, so a popover that input opened has its hitboxes and its
    /// input handler.
    fn needs_fresh_frame(&self) -> bool {
        !matches!(self, Self::WaitFrames { .. } | Self::AdvanceMs { .. })
    }
}

/// The window that a script drives.
#[derive(Clone, Copy)]
pub struct ShotTarget<'a> {
    pub platform: &'a HeadlessPlatform,
    pub app: &'a ApplicationHandle,
    pub window: AnyWindowHandle,
    pub headless_win: &'a HeadlessWindow,
}

/// A harness session that owns a headless window.
pub trait ShotHost {
    fn shot_target(&self) -> ShotTarget<'_>;
}

impl ShotTarget<'_> {
    fn update<R>(&self, f: impl FnOnce(&mut ui::Window, &mut ui::App) -> R) -> Result<R> {
        self.app
            .update(|cx| self.window.update(cx, |_, window, cx| f(window, cx)))
    }

    fn frame(&self) {
        self.headless_win.request_frame();
        self.platform.run_until_parked();
    }

    fn snapshot(&self) -> Result<FrameSnapshot> {
        self.update(|window, _| window.frame_snapshot().clone())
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

fn element_bounds(snapshot: &FrameSnapshot, id: &str) -> Result<SnapshotRect> {
    if let Some(element) = snapshot.elements.get(id) {
        return Ok(element.bounds);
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
    bail!("{id} is not in the current frame; nearest ids:\n{candidates}")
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
    bounds: SnapshotRect,
    text: Option<&'a str>,
    role: serde_json::Value,
    interactive: bool,
    focused: bool,
}

fn dump_ids(snapshot: &FrameSnapshot, prefix: Option<&str>) -> Result<String> {
    let rows = snapshot
        .elements
        .values()
        .filter(|el| prefix.is_none_or(|prefix| el.id.starts_with(prefix)))
        .map(|el| {
            Ok(DumpedElement {
                id: &el.id,
                bounds: el.bounds,
                text: el.text.as_deref(),
                role: serde_json::to_value(el.role)?,
                interactive: el.interactive,
                focused: el.focused,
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
    base_dir: &'b Path,
    dirty: bool,
    written: Vec<PathBuf>,
}

impl Runner<'_, '_> {
    fn path(&self, path: &Path) -> PathBuf {
        self.base_dir.join(path)
    }

    fn point_of(&self, id: &str, offset: [f32; 2]) -> Result<Point<ui::Pixels>> {
        let b = element_bounds(&self.t.snapshot()?, id)?;
        Ok(point(
            px(b.x + b.width / 2.0 + offset[0]),
            px(b.y + b.height / 2.0 + offset[1]),
        ))
    }

    fn either_point(&self, id: &Option<String>, xy: Option<[f32; 2]>) -> Result<Point<ui::Pixels>> {
        match (id, xy) {
            (Some(id), None) => self.point_of(id, [0.0, 0.0]),
            (None, Some([x, y])) => Ok(point(px(x), px(y))),
            _ => bail!("give exactly one of an id and an xy point"),
        }
    }

    fn mouse_move(&self, position: Point<ui::Pixels>, pressed: Option<MouseButton>, m: Modifiers) {
        self.t.input(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: pressed,
            modifiers: m,
        }));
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
                let json = dump_ids(&self.t.snapshot()?, prefix.as_deref())?;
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
                let from = self.either_point(from_id, *from_xy)?;
                let to = self.either_point(to_id, *to_xy)?;
                let (button, modifiers) = (MouseButton::from(*button), modifiers.to_modifiers());
                self.mouse_move(from, None, modifiers);
                self.t.input(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position: from,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
                let steps = (*steps).max(1);
                for i in 1..=steps {
                    let t = i as f32 / steps as f32;
                    let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                    self.mouse_move(at, Some(button), modifiers);
                    self.t.frame();
                }
                self.t.input(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: to,
                    modifiers,
                    click_count: 1,
                }));
            }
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
                let snapshot = self.t.snapshot()?;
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

/// Runs `steps` in order against `target`. Relative paths resolve against
/// `base_dir`. Returns the files that the steps wrote.
pub fn run_steps(
    target: &ShotTarget<'_>,
    steps: &[ShotStep],
    base_dir: &Path,
) -> Result<Vec<PathBuf>> {
    let mut runner = Runner {
        t: target,
        base_dir,
        dirty: true,
        written: Vec::new(),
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
    let host = open(&batch.config)?;
    let written = run_steps(&host.shot_target(), &batch.steps, &base_dir)?;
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
            "overlay.slash_menu",
            "overlay.slash_menu.item.text",
            "overlay.format_toolbar",
            "menu",
        ] {
            snapshot.record(ui::DebugElementSnapshot::new(id, rect, rect));
        }
        let ids: Vec<_> = nearest_ids(&snapshot, "overlay.slash_menu.item", 15)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids.len(), 15);
        assert_eq!(
            &ids[..5],
            [
                "overlay.slash_menu.item.text",
                "overlay.slash_menu",
                "overlay.format_toolbar",
                "menu",
                "zz.00"
            ]
        );
        let message = element_bounds(&snapshot, "overlay.slash_menu.item")
            .unwrap_err()
            .to_string();
        assert!(
            message.contains("overlay.slash_menu.item.text [1.0, 2.0, 3.0 x 4.0]"),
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
                        .snapshot("probe.button", None)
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

    fn open_probe() -> (Session, Rc<RefCell<Vec<String>>>, Rc<Cell<usize>>) {
        let platform = HeadlessPlatform::new(200, 100, 2.0);
        let log = Rc::new(RefCell::new(Vec::new()));
        let renders = Rc::new(Cell::new(0));
        let opened = Rc::new(RefCell::new(None));
        let (log_in, renders_in, opened_in) = (log.clone(), renders.clone(), opened.clone());
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            let window = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(200.0), px(100.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |window, cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    cx.new(|_| Probe {
                        focus,
                        log: log_in,
                        renders: renders_in,
                    })
                },
            );
            *opened_in.borrow_mut() = Some(window.map(AnyWindowHandle::from));
        });
        let window = opened.borrow_mut().take().unwrap().unwrap();
        let headless_win = platform.windows().into_iter().next().unwrap();
        let session = Session {
            platform,
            app,
            window,
            headless_win,
        };
        (session, log, renders)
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
}
