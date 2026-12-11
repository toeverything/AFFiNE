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
pub use contributions::{
    CONTRIBUTED_ID_PREFIX, CollectionDirectoryEntry, ContextAction, ContributedPresentation,
    ContributedSheet, DocDirectoryEntry, DocScope, DocSyncStatus, EditorError, HeaderAction,
    HeaderActionSurface, HostAction, HostActionEvent, HostActionSurface, KeyboardToolbarAction,
    MediaPickKind, MobileEditorAction, MobileEditorHandle, MobileEditors, PickStartError,
    PickedMediaInput, SheetHandle, ShellConfigure, ShellDocDirectory, ShellLocale, ShellNavigation,
    ShellPreferencesStore, ShellTheme, StreamPorts, TagDirectoryEntry, WindowContributions,
};
#[cfg(not(target_family = "wasm"))]
mod connected_workspace;
mod editor_awareness;
mod explorer_model;
mod export;
pub use export::{ExportFormat, ExportPayload};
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

use std::borrow::Cow;

use ui::App;
use ui_tokens::{bundled_font_bytes, bundled_script_font_bytes};

pub use a11y::{
    InMemoryPlatformAccessibility, MobileA11yAction, SafeAreaMetrics, build_accessibility_tree,
    perform_a11y_action, perform_a11y_action_with_viewport, validate_accessibility_tree,
};
pub use public_reader::{PublicDocViewer, PublicReaderPhase};
pub use showcase::{seed_showcase_database_backlink, seed_showcase_state};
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

#[cfg(not(target_family = "wasm"))]
pub use views::MAX_PICKED_MEDIA_BYTES;
