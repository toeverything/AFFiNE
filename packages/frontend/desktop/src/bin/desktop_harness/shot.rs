//! `shot` and `compare` for the desktop shell.
//!
//! `shot --script <batch.json> [--out-dir <dir>]` opens the shell at the size and scale of
//! the script, puts it into the state that `config.host` names, and runs the steps. The
//! host keys are:
//! - `theme`: `light` (default) or `dark`.
//! - `fixture`: `showcase` (default), `cloud-collab` (the showcase signed in to the gallery
//!   cloud, with members, publication, and history data), or `sqlite:<path>` (a `.affine`
//!   file opened read-only; the run fails when the file changed).
//! - `route`: one route or a list of routes of `affine_desktop::route_spec`, applied in order.
//! - `admin_setup`: with `cloud-collab`, the gallery server reports that it has no account
//!   yet and the sign-in dialog opens, so the shell shows the `Setup` page of the
//!   administration dialog.
//!
//! `compare` puts two screenshots side by side (`ui_harness::run_compare_cli`).

use std::path::PathBuf;

use affine_desktop::{ContentHash, DesktopAppState, DesktopDocStore, route_spec::RouteSpec};
use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use ui_harness::{DumpFields, ShotHost, ShotTarget};
use ui_tokens::ThemeMode;

use super::{
    DesktopSession, admin_gallery_ports::GalleryAdmin, cloud_gallery::attach_collab_fixture,
    start_session,
};

/// The date that the showcase uses as today, so journal states are the same on each run.
const SHOT_TODAY: &str = "2026-11-28";

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct HostConfig {
    theme: Option<String>,
    fixture: Option<String>,
    route: Routes,
    admin_setup: bool,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Routes {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl Routes {
    fn list(&self) -> &[String] {
        match self {
            Self::None => &[],
            Self::One(route) => std::slice::from_ref(route),
            Self::Many(routes) => routes,
        }
    }
}

impl ShotHost for DesktopSession {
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

    fn dump_fields(&self, frame: &ui::FrameSnapshot) -> Result<DumpFields> {
        self.app.update(|cx| {
            self.window_handle.read_with(cx, |view, cx| {
                let mut fields = DumpFields::new();
                let host = view.editor_host();
                let panes = view
                    .state()
                    .split
                    .panes
                    .iter()
                    .filter_map(|pane| host.pane_entity(pane.id));
                for editor in panes.chain(host.peek_entity()) {
                    editor.read(cx).extend_dump_fields(
                        ui_harness::script::dump_element_bounds(frame),
                        &mut fields,
                    );
                }
                fields
            })
        })
    }
}

pub(super) fn run_shot(args: &[String]) -> Result<()> {
    let mut sqlite: Option<(PathBuf, ContentHash)> = None;
    ui_harness::run_shot_cli(args, |config| {
        let host: HostConfig =
            serde_json::from_value(serde_json::Value::Object(config.host.clone()))
                .context("reading config.host")?;
        let theme = match host.theme.as_deref() {
            None | Some("light") => ThemeMode::Light,
            Some("dark") => ThemeMode::Dark,
            Some(other) => bail!("unknown theme {other:?} (light|dark)"),
        };
        let fixture = host.fixture.as_deref().unwrap_or("showcase");
        let state = match fixture.split_once(':') {
            Some(("sqlite", path)) => {
                let path = PathBuf::from(path);
                let bytes =
                    std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                sqlite = Some((path.clone(), ContentHash::of_bytes(&bytes)));
                let (store, _) = DesktopDocStore::open_sqlite_file(&path)?;
                DesktopAppState::from_doc_store_in_memory(store, theme, SHOT_TODAY)
            }
            None if matches!(fixture, "showcase" | "cloud-collab") => {
                DesktopAppState::seed_showcase(theme, SHOT_TODAY)
            }
            _ => bail!("unknown fixture {fixture:?} (showcase|cloud-collab|sqlite:<path>)"),
        };
        let session = start_session(config.width, config.height, config.scale, state)?;
        if fixture == "cloud-collab" {
            let admin = GalleryAdmin::default();
            attach_collab_fixture(&session, admin.clone())?;
            if host.admin_setup {
                admin.setup.set(true);
                session.app.update(|cx| {
                    session.window_handle.update(cx, |view, _, cx| {
                        view.open_cloud_sign_in(None, None, String::new(), cx);
                    })
                })?;
                session.platform.run_until_parked();
            }
        }
        for route in host.route.list() {
            let spec = RouteSpec::parse(route).map_err(|e| anyhow!(e))?;
            session
                .update_state(|state| spec.apply(state))?
                .map_err(|e| anyhow!("route {route:?}: {e}"))?;
            if let Some(id) = spec.settings_tab_id() {
                let frame = session.frame()?;
                let bounds = frame
                    .elements
                    .get(id)
                    .with_context(|| format!("route {route:?}: the frame shows no {id}"))?
                    .bounds;
                session.headless_win.simulate_click(ui::point(
                    ui::px(bounds.x + bounds.width / 2.0),
                    ui::px(bounds.y + bounds.height / 2.0),
                ));
                session.platform.run_until_parked();
            }
        }
        Ok(session)
    })?;
    if let Some((path, before)) = sqlite {
        let after = ContentHash::of_bytes(&std::fs::read(&path)?);
        anyhow::ensure!(
            before == after,
            "{} changed during the read-only shot",
            path.display()
        );
    }
    Ok(())
}
