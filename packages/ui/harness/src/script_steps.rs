use std::path::PathBuf;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use ui::{Modifiers, MouseButton};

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

    pub(super) fn for_os(self, macos: bool) -> Modifiers {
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
    PointerDown {
        id: Option<String>,
        xy: Option<[f32; 2]>,
        #[serde(default)]
        button: ShotButton,
        #[serde(default)]
        modifiers: ShotModifiers,
    },
    PointerMove {
        id: Option<String>,
        xy: Option<[f32; 2]>,
        #[serde(default = "one")]
        steps: u32,
        frames_dir: Option<PathBuf>,
    },
    PointerUp {},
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
    pub(super) fn needs_fresh_frame(&self) -> bool {
        !matches!(self, Self::WaitFrames { .. } | Self::AdvanceMs { .. })
    }
}

pub(super) fn validate_pointer_steps(steps: &[ShotStep]) -> Result<()> {
    let mut down = None;
    for (index, step) in steps.iter().enumerate() {
        match step {
            ShotStep::PointerDown { id, xy, .. } => {
                if let Some(down) = down {
                    bail!(
                        "step {index}: pointer_down follows pointer_down at step {down} without pointer_up"
                    );
                }
                if id.is_some() == xy.is_some() {
                    bail!("step {index}: pointer_down needs exactly one of id and xy");
                }
                down = Some(index);
            }
            ShotStep::PointerMove { id, xy, steps, .. } => {
                if down.is_none() {
                    bail!("step {index}: pointer_move needs pointer_down first");
                }
                if id.is_some() == xy.is_some() {
                    bail!("step {index}: pointer_move needs exactly one of id and xy");
                }
                if *steps == 0 {
                    bail!("step {index}: pointer_move steps must be above 0");
                }
            }
            ShotStep::PointerUp {} => {
                if down.take().is_none() {
                    bail!("step {index}: pointer_up needs pointer_down first");
                }
            }
            ShotStep::ClickId { .. }
            | ShotStep::ClickXy { .. }
            | ShotStep::HoverId { .. }
            | ShotStep::HoverXy { .. }
            | ShotStep::Drag { .. }
                if down.is_some() =>
            {
                bail!("step {index}: call pointer_up before a click, hover, or drag");
            }
            ShotStep::Drag {
                from_id,
                from_xy,
                to_id,
                to_xy,
                ..
            } => {
                if from_id.is_some() == from_xy.is_some() || to_id.is_some() == to_xy.is_some() {
                    bail!(
                        "step {index}: drag needs exactly one of an id and an xy point at each end"
                    );
                }
            }
            _ => {}
        }
    }
    if let Some(index) = down {
        bail!("step {index}: pointer_down needs pointer_up before the script ends");
    }
    Ok(())
}
