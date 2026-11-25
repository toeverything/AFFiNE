//! L4 pure-Rust mobile product shell for AFFiNE (`affine-mobile`).
//!
//! Renders Home, All Docs, Journals, Search, Settings, the workspace selector, and the Page
//! editor. Doc Info shows the document path and backlinks. The shell owns back navigation
//! and the production first-frame
//! `AccessibilityTree` export.

#![forbid(unsafe_code)]

pub mod a11y;
mod cloud_actions;
mod cloud_device_actions;
mod native_auth;
pub use native_auth::{NativeAuthAction, NativeAuthDispatch};
mod cloud_migration_actions;
mod cloud_source;
mod collab_actions;
pub mod contributions;
mod database_cell_actions;
mod doc_summary;
pub use contributions::ShellServerFeatures;
pub use contributions::{
    CONTRIBUTED_ID_PREFIX, CollectionDirectoryEntry, ContextAction, ContributedPresentation,
    ContributedSheet, DEFAULT_FONT_SCALE, DocDirectoryEntry, DocScope, DocSyncStatus, EditorError,
    HeaderAction, HeaderActionSurface, HostAction, HostActionEvent, HostActionSurface,
    KeyboardToolbarAction, MAX_FONT_SCALE, MIN_FONT_SCALE, MediaPickKind, MobileEditorAction,
    MobileEditorHandle, MobileEditors, PickStartError, PickedMediaInput, SemanticNode, SheetHandle,
    SheetSemantics, ShellConfigure, ShellDocDirectory, ShellFontScale, ShellLocale,
    ShellNavigation, ShellPreferencesStore, ShellTheme, StreamPorts, TagDirectoryEntry,
    WindowContributions, normalize_font_scale,
};
pub use playground::HistoryGroupId;
#[cfg(not(target_family = "wasm"))]
mod connected_workspace;
mod editor_awareness;
mod explorer_model;
mod export;
#[cfg(not(target_family = "wasm"))]
mod stored_previews;
pub use export::{ExportFormat, ExportOutcome, ExportPayload};
mod home_model;
#[cfg(not(target_family = "wasm"))]
pub mod host_sync_bridge;
pub mod locale_format;
pub mod public_reader;
mod shell_actions;
pub mod showcase;
pub mod state;
mod state_ops;
mod telemetry_hub;
pub mod views;
pub mod workspace_bridge;

use std::{borrow::Cow, cell::LazyCell, sync::Arc};

use playground::EditorFontStyle;
use ui::{App, Global, TextSystem};
use ui_tokens::{bundled_font_bytes, bundled_script_font_bytes};

pub use a11y::{
    InMemoryPlatformAccessibility, MobileA11yAction, SafeAreaMetrics, build_accessibility_tree,
    perform_a11y_action, perform_a11y_action_with_viewport, validate_accessibility_tree,
};
pub use public_reader::{PublicDocViewer, PublicReaderPhase};
pub use showcase::{seed_showcase_database_backlink, seed_showcase_state, show_session_workspace};
pub use state::{
    BackOutcome, ExperimentalFlag, MobileAppState, MobileBackCoordinator, MobileCollection,
    MobileDocBlock, MobileDocRecord, MobileRoute, MobileSheet, MobileTab, SettingRowInteraction,
    SettingsGroupId, SettingsState, ThemePreference, WorkStats, WorkspaceData, WorkspaceSummary,
};
pub use state_ops::{decode_scoped_doc_target, encode_scoped_doc_target};
pub use ui_i18n::Locale;
pub use views::{MobileShellView, NativeSelectionUi};
pub use workspace_bridge::{MobileWorkspaceBridge, blocks_from_snapshot};

#[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
const LINUX_CJK_FONT_CANDIDATES: [&str; 4] = [
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
];

/// Register bundled Inter, IBM Plex Mono, Noto Sans Arabic, and Noto Sans Hebrew fonts.
///
/// On native Linux (where headless `CosmicTextSystem::new_without_system_fonts` skips host font
/// scanning), also loads the first available system CJK fallback font so `zh-Hans` glyphs render
/// without bundling a CJK font into mobile binaries.
pub fn register_mobile_fonts(cx: &App) -> anyhow::Result<()> {
    let base_fonts = bundled_font_bytes()
        .into_iter()
        .chain(bundled_script_font_bytes())
        .map(Cow::Borrowed);

    #[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
    let fonts: Vec<Cow<'static, [u8]>> = {
        let mut list: Vec<Cow<'static, [u8]>> = base_fonts.collect();
        for path in LINUX_CJK_FONT_CANDIDATES {
            if let Ok(bytes) = std::fs::read(path)
                && !bytes.is_empty()
            {
                list.push(Cow::Owned(bytes));
                break;
            }
        }
        list
    };
    #[cfg(not(all(target_os = "linux", not(target_arch = "wasm32"))))]
    let fonts: Vec<Cow<'static, [u8]>> = base_fonts.collect();

    cx.text_system().add_fonts(fonts)
}

struct PageSerifFont(LazyCell<&'static str, Box<dyn FnOnce() -> &'static str>>);

impl Global for PageSerifFont {}

/// Set the font loader for the application's text system before opening the first page.
pub fn set_page_serif_font_loader(
    cx: &mut App,
    load: impl FnOnce(&TextSystem) -> &'static str + 'static,
) {
    if !cx.has_global::<PageSerifFont>() {
        let text = Arc::clone(cx.text_system());
        cx.set_global(PageSerifFont(LazyCell::new(Box::new(move || load(&text)))));
    }
}

fn page_serif_family(cx: &App, style: EditorFontStyle) -> Option<&'static str> {
    if style != EditorFontStyle::Serif || !cx.has_global::<PageSerifFont>() {
        return None;
    }
    Some(*cx.global::<PageSerifFont>().0)
}

#[cfg(not(target_family = "wasm"))]
pub use views::MAX_PICKED_MEDIA_BYTES;
