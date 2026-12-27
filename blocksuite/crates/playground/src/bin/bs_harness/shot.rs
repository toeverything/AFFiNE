//! `shot` and `compare` for the playground view.
//!
//! `shot --script <batch.json> [--out-dir <dir>]` opens the showcase document at the size of
//! the script (scale `1.0` only), puts the view into the state that `config.host` names, and
//! runs the steps. The host keys are:
//! - `theme`: `light` (default) or `dark`.
//! - `route`: `page` (default) or `edgeless`.
//! - `state`: an overlay state of `render --state` (an Edgeless state opens Edgeless).
//!
//! `compare` puts two screenshots side by side (`ui_harness::run_compare_cli`).

use anyhow::{Context as _, Result, bail};
use playground::{PlaygroundMode, PlaygroundOptions, PlaygroundTheme};
use serde::Deserialize;
use ui_harness::{DumpFields, ShotHost, ShotTarget};

use super::{HeadlessSession, OverlayState, apply_overlay_state, start_headless_session};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct HostConfig {
    theme: Option<String>,
    route: Option<String>,
    state: Option<String>,
}

impl ShotHost for HeadlessSession {
    fn shot_target(&self) -> ShotTarget<'_> {
        ShotTarget {
            platform: &self.platform,
            app: &self.app,
            window: self.window_handle.into(),
            headless_win: &self.headless_win,
        }
    }

    fn with_dump_capture<T>(run: impl FnOnce() -> T) -> T {
        playground::with_database_snapshots(run)
    }

    fn annotate_snapshot(&self, snapshot: &mut ui::FrameSnapshot) {
        ui_kit::apply_snapshot_meta(snapshot);
    }

    fn dump_fields(&self, frame: &ui::FrameSnapshot) -> Result<DumpFields> {
        self.app.update(|cx| {
            self.window_handle.read_with(cx, |view, _| {
                let mut fields = DumpFields::new();
                view.extend_dump_fields(
                    ui_harness::script::dump_element_bounds(frame),
                    &mut fields,
                );
                fields
            })
        })
    }
}

pub(super) fn run_shot(args: &[String]) -> Result<()> {
    ui_harness::run_shot_cli(args, |config| {
        if config.scale != 1.0 {
            bail!("bs-harness shot renders at scale 1.0, not {}", config.scale);
        }
        let host: HostConfig =
            serde_json::from_value(serde_json::Value::Object(config.host.clone()))
                .context("reading config.host")?;
        let mut options = PlaygroundOptions::default();
        if let Some(theme) = &host.theme {
            options.theme = PlaygroundTheme::parse(theme)
                .with_context(|| format!("unknown theme {theme:?} (light|dark)"))?;
        }
        if let Some(route) = &host.route {
            options.mode = PlaygroundMode::parse(route)
                .with_context(|| format!("unknown route {route:?} (page|edgeless)"))?;
        }
        let state = match &host.state {
            None => OverlayState::Default,
            Some(name) => OverlayState::parse(name).with_context(|| {
                let names: Vec<_> = OverlayState::ALL.iter().map(|s| s.name()).collect();
                format!("unknown state {name:?} ({})", names.join("|"))
            })?,
        };
        if state.is_edgeless() {
            options.mode = PlaygroundMode::Edgeless;
        }
        let session = start_headless_session(config.width, config.height, options)?;
        session.headless_win.request_frame();
        if state != OverlayState::Default {
            apply_overlay_state(&session, state)?;
        }
        Ok(session)
    })
}
