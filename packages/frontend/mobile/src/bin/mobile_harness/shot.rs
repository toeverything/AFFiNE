//! Scripted offscreen screenshots for `affine-mobile` (`mobile-harness shot`).

use std::path::Path;

use affine_client::{DirectKind, Origin};
use affine_mobile::{
    Locale, MobileAppState, MobileSheet, MobileTab, seed_showcase_state, state::DocMode,
};
use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use ui::{AnyWindowHandle, Edges, WindowInsets, px};
use ui_harness::{ShotConfig, ShotHost, ShotTarget, run_shot_cli};
use ui_tokens::ThemeMode;

use super::{MobileSession, start_session};

const DEFAULT_MOBILE_WIDTH: u32 = 390;
const DEFAULT_MOBILE_HEIGHT: u32 = 844;
const DEFAULT_MOBILE_SCALE: f32 = 2.0;
const DEFAULT_SHOWCASE_DATE: &str = "2026-11-25";

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct MobileHostConfig {
    theme: Option<String>,
    rtl: bool,
    locale: Option<String>,
    fixture: Option<String>,
    route: Option<String>,
    doc_id: Option<String>,
    /// Top and bottom safe area of the phone, for example `[47, 34]`.
    safe_area: Option<[f32; 2]>,
    /// Height of a docked software keyboard over the bottom edge, for example `334`.
    ime_bottom: Option<f32>,
}

impl ShotHost for MobileSession {
    fn shot_target(&self) -> ShotTarget<'_> {
        ShotTarget {
            platform: self.platform.as_ref(),
            app: &self.app,
            window: AnyWindowHandle::from(self.window_handle),
            headless_win: &self.headless_win,
        }
    }
}

/// Runs `mobile-harness shot --script <batch.json> [--out-dir <dir>]`.
pub(crate) fn run_shot(args: &[String]) -> Result<()> {
    run_shot_cli(args, open_mobile_session)
}

fn resolve_viewport(config: &ShotConfig) -> (u32, u32, f32) {
    let def = ShotConfig::default();
    if config.width == def.width
        && config.height == def.height
        && (config.scale - def.scale).abs() < f32::EPSILON
    {
        (
            DEFAULT_MOBILE_WIDTH,
            DEFAULT_MOBILE_HEIGHT,
            DEFAULT_MOBILE_SCALE,
        )
    } else {
        (config.width, config.height, config.scale)
    }
}

fn parse_theme(theme: Option<&str>) -> Result<ThemeMode> {
    match theme.unwrap_or("light").to_ascii_lowercase().as_str() {
        "light" => Ok(ThemeMode::Light),
        "dark" => Ok(ThemeMode::Dark),
        other => bail!("unknown theme `{other}`; expected `light` or `dark`"),
    }
}

fn parse_locale(locale: Option<&str>, rtl: bool) -> Result<Locale> {
    match locale.unwrap_or("en") {
        "rtl" => Ok(Locale::Fa),
        raw => match Locale::parse_exact(raw) {
            Some(Locale::En) if rtl => Ok(Locale::Fa),
            Some(locale) => Ok(locale),
            None => bail!(
                "unknown locale `{raw}`; expected a language tag such as `en`, `zh-Hans`, `ar`, or `fa`"
            ),
        },
    }
}

fn parse_sheet(name: &str) -> Result<(MobileSheet, bool)> {
    let key: String = name
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect();
    let sheet = match key.as_str() {
        "workspaceselector" => (MobileSheet::WorkspaceSelector, false),
        "docactions" => (MobileSheet::DocActions, true),
        "explorerdocactions" => (MobileSheet::ExplorerDocActions, false),
        "locationandtrail" => (MobileSheet::LocationAndTrail, true),
        "confirmdeletedoc" => (MobileSheet::ConfirmDeleteDoc, true),
        "confirmtrashdoc" => (MobileSheet::ConfirmTrashDoc, true),
        "toc" => (MobileSheet::Toc, true),
        "journalconflicts" => (MobileSheet::JournalConflicts, false),
        "journalconflictops" => (MobileSheet::JournalConflictOps, false),
        "experimental" => (MobileSheet::Experimental, false),
        "docinfo" => (MobileSheet::DocInfo, true),
        "signin" => (MobileSheet::SignIn, false),
        "addserver" => (MobileSheet::AddServer, false),
        "account" => (MobileSheet::Account, false),
        "confirmsignout" => (MobileSheet::ConfirmSignOut, false),
        "enablecloud" => (MobileSheet::EnableCloud, false),
        "members" => (MobileSheet::Members, false),
        "inviteaccept" => (MobileSheet::InviteAccept, false),
        "share" => (MobileSheet::Share, true),
        "history" => (MobileSheet::History, true),
        "export" => (MobileSheet::Export, true),
        "comments" => (MobileSheet::Comments, true),
        "notifications" => (MobileSheet::Notifications, false),
        "journalactivity" => (MobileSheet::JournalActivity, false),
        _ => bail!("unknown sheet `{name}`"),
    };
    Ok(sheet)
}

fn default_doc_id(state: &MobileAppState, requested: Option<&str>) -> Result<String> {
    if let Some(id) = requested {
        return Ok(id.to_string());
    }
    let ws = state.active_workspace();
    if let Some(doc) = ws.docs().iter().find(|d| !d.trashed) {
        return Ok(doc.id.clone());
    }
    ws.docs()
        .first()
        .map(|d| d.id.clone())
        .context("active workspace has no documents")
}

fn apply_route(state: &mut MobileAppState, route: &str, doc_id: Option<&str>) -> Result<()> {
    match route {
        "home" => state.switch_tab(MobileTab::Home, 0.0),
        "explorer" | "all" | "all_docs" => state.switch_tab(MobileTab::Explorer, 0.0),
        "journals" => state.switch_tab(MobileTab::Journals, 0.0),
        "search" => state.switch_tab(MobileTab::Search, 0.0),
        "settings" => state.open_settings(),
        "page" => {
            let id = default_doc_id(state, doc_id)?;
            state.open_doc(&id, Origin::Direct(DirectKind::Home));
            state.set_page_view_mode(&id, DocMode::Page, 0.0);
        }
        "edgeless" => {
            let id = default_doc_id(state, doc_id)?;
            state.open_doc(&id, Origin::Direct(DirectKind::Home));
            state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
        }
        other if other.starts_with("sheet:") => {
            let name = &other["sheet:".len()..];
            let (sheet, needs_doc) = parse_sheet(name)?;
            if needs_doc {
                let id = default_doc_id(state, doc_id)?;
                state.open_doc(&id, Origin::Direct(DirectKind::Home));
            }
            state.open_sheet(sheet, 0.0);
            state.settle_animations(1_000.0);
        }
        other => bail!(
            "unknown mobile route `{other}`; expected `home`, `explorer`, `journals`, `search`, `page`, `edgeless`, `settings`, or `sheet:<name>`"
        ),
    }
    Ok(())
}

#[cfg(feature = "block-search")]
fn load_sqlite_readonly(path: &Path, locale: Locale, theme: ThemeMode) -> Result<MobileAppState> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut state = seed_showcase_state(locale, theme, DEFAULT_SHOWCASE_DATE);
    let session = rt.block_on(async {
        let store = affine_client::SqliteWorkspaceStore::open_existing_file(path).await?;
        let mut session = store
            .load_workspace_session(
                affine_store::LOCAL_USER_ID,
                0,
                affine_client::HostKind::Native,
                "local",
                affine_client::official_cloud_base_url(
                    affine_client::PlatformKind::Ios,
                    affine_client::BuildChannel::Stable,
                ),
                0,
            )
            .await?;
        let doc_ids: Vec<String> = session
            .directory()
            .lock_directory()
            .visible_doc_ids()?
            .into_iter()
            .map(|id| id.as_str().to_owned())
            .collect();
        for doc_id in doc_ids {
            let _ = store
                .open_or_hydrate_document(&mut session, &doc_id, 0)
                .await;
        }
        store.storage().close().await;
        Ok::<_, anyhow::Error>(session)
    })?;
    let mut bridge = affine_mobile::MobileWorkspaceBridge::new(session);
    bridge.sync_into_state(&mut state, 0);
    Ok(state)
}

#[cfg(not(feature = "block-search"))]
fn load_sqlite_readonly(path: &Path, _locale: Locale, _theme: ThemeMode) -> Result<MobileAppState> {
    bail!(
        "loading sqlite fixture `{}` requires `--features harness,block-search`",
        path.display()
    );
}

fn load_fixture(fixture: Option<&str>, locale: Locale, theme: ThemeMode) -> Result<MobileAppState> {
    match fixture.unwrap_or("showcase") {
        "showcase" => Ok(seed_showcase_state(locale, theme, DEFAULT_SHOWCASE_DATE)),
        other if other.starts_with("sqlite:") => {
            let path = Path::new(&other["sqlite:".len()..]);
            load_sqlite_readonly(path, locale, theme)
        }
        other => bail!("unknown fixture `{other}`; expected `showcase` or `sqlite:<path>`"),
    }
}

fn open_mobile_session(config: &ShotConfig) -> Result<MobileSession> {
    let host_value = serde_json::Value::Object(config.host.clone());
    let host: MobileHostConfig =
        serde_json::from_value(host_value).context("parsing mobile shot config.host")?;
    let theme = parse_theme(host.theme.as_deref())?;
    let locale = parse_locale(host.locale.as_deref(), host.rtl)?;
    let mut state = load_fixture(host.fixture.as_deref(), locale, theme)?;
    apply_route(
        &mut state,
        host.route.as_deref().unwrap_or("home"),
        host.doc_id.as_deref(),
    )?;
    let (width, height, scale) = resolve_viewport(config);
    let session = start_session(width, height, scale, state)?;
    if host.safe_area.is_some() || host.ime_bottom.is_some() {
        let [top, bottom] = host.safe_area.unwrap_or_default();
        session.update_view(|view, _| {
            view.set_insets_override(Some(WindowInsets {
                safe_area: Edges {
                    top: px(top),
                    bottom: px(bottom),
                    ..Edges::default()
                },
                ime: Edges {
                    bottom: px(host.ime_bottom.unwrap_or_default()),
                    ..Edges::default()
                },
                ..WindowInsets::default()
            }));
        })?;
    }
    session.platform.run_until_parked();
    session.frame()?;
    session.platform.run_until_parked();
    session.frame()?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_defaults_to_mobile_390x844_at_2x() {
        assert_eq!(resolve_viewport(&ShotConfig::default()), (390, 844, 2.0));
        let custom = ShotConfig {
            width: 430,
            height: 932,
            scale: 3.0,
            host: serde_json::Map::new(),
        };
        assert_eq!(resolve_viewport(&custom), (430, 932, 3.0));
    }

    #[test]
    fn routes_and_sheets_validate_and_reject_unknown_values() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, DEFAULT_SHOWCASE_DATE);
        for route in [
            "home",
            "explorer",
            "journals",
            "search",
            "page",
            "edgeless",
            "settings",
            "sheet:doc_info",
            "sheet:workspace-selector",
        ] {
            apply_route(&mut state, route, None).unwrap_or_else(|e| panic!("{route}: {e}"));
        }
        assert!(apply_route(&mut state, "unknown-route", None).is_err());
        assert!(apply_route(&mut state, "sheet:nonexistent", None).is_err());
        assert!(parse_theme(Some("sepia")).is_err());
        assert!(parse_locale(Some("xx"), false).is_err());
        assert!(load_fixture(Some("memory:bad"), Locale::En, ThemeMode::Light).is_err());
    }
}
