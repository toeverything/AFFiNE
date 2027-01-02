//! L4 pure-Rust Web Desktop & Electron desktop application shell (`affine-desktop`).
//!
//! Owns the multi-pane `Workbench`, collapsible/resizable `AppSidebar`, multi-tab
//! Split View with live shared `affine-store` + `blocksuite-playground-doc` Page/Edgeless
//! synchronization and per-pane `NavHistory`, `Cmd/Ctrl+K` `QuickSearch`, centered
//! `PeekView`, physically isolated `ComposerDraftStore`, and `wasm32` mount entry.

#![forbid(unsafe_code)]

mod admin_modal;
pub mod cloud;
mod collection_prompt;
mod confirm_modal;
pub mod contributions;
mod create_workspace_modal;
mod dnd;
pub mod doc_store;
pub use affine_client::draft_store;
pub mod editor_host;
mod import_export;
pub mod locale_format;
pub(crate) mod motion;
mod open_mode;
pub mod pane_render;
pub mod peek_view;
pub mod quick_search;
#[cfg(not(target_family = "wasm"))]
pub mod route_spec;
pub mod settings_modal;
pub mod showcase;
pub mod sidebar;
mod sidebar_tree;
pub mod split_view;
#[cfg(not(target_family = "wasm"))]
pub mod sqlite_loader;
pub mod state;
pub mod views_extra;
pub mod wasm_entry;
pub(crate) mod widgets;
pub mod workbench;

#[cfg(not(target_arch = "wasm32"))]
use std::borrow::Cow;

use blocksuite_editor::theme::PlaygroundTheme;
use ui::{App, Hsla, Styled};
use ui_tokens::{DARK_THEME, LIGHT_THEME, Rgba, ThemeMode, ThemeTokens};
#[cfg(not(target_arch = "wasm32"))]
use ui_tokens::{bundled_font_bytes, bundled_script_font_bytes};

pub use admin_modal::{ADMIN_PAGE_ID_PREFIX, AdminPage, AdminScope};
pub use contributions::ShellServerFeatures;
pub use contributions::{
    BeforeDismissCallback, CONTRIBUTED_ID_PREFIX, CollectionDirectoryEntry, ConfirmDialogSpec,
    CornerState, CornerWidget, DocDirectoryEntry, DocMode, DocScope, DocSyncStatus,
    EdgelessRegionOutcome, EdgelessRegionToolCallback, EdgelessRegionToolEvent,
    EdgelessRegionToolSpec, EdgelessRegionToolVisibility, EditRejected, EditorAction,
    EditorActionEvent, EditorError, EditorHandle, EditorSelection, HostAction, HostActionSurface,
    PageEdit, PanelHandle, SaveFileOutcome, SettingsFocusStop, SettingsNavigationTarget,
    SettingsScope, SettingsSection, SettingsSectionAnchor, SettingsSectionContext, SettingsToggle,
    SettingsToggleConfirm, ShellConfigure, ShellConfirmModal, ShellDocDirectory, ShellEditors,
    ShellFileDialog, ShellLocale, ShellNavigation, ShellOpenMode, ShellPreferencesStore,
    ShellTheme, SidebarNavItem, SidebarTab, SidebarTabPlacement, StarterBarAction,
    TAB_VIEWS_PER_TAB, TagDirectoryEntry, TextCatalog, ToggleState, WindowContributions,
    register_text_catalog,
};
pub use doc_store::{
    DerivedWork, DesktopCollection, DesktopDocMeta, DesktopDocStore, DesktopWorkspace,
    WorkspaceKind,
};
#[cfg(not(target_family = "wasm"))]
pub use draft_store::DiskDraftBackend;
pub use draft_store::{
    AttachmentMeta, ComposerDraft, ComposerDraftStore, ContentHash, DesktopDraftBackend,
    DraftImportReport, DraftImportSource, DraftStorageBackend, DraftStoreError, DraftStoreResult,
    DraftStoreSnapshot, ElectronDualSourceDraftImporter, LegacyDraftAttachment, LegacyDraftRecord,
    MemoryDraftBackend, WebDesktopLegacyDraftImporter, validate_isolated_namespace,
};
pub use editor_host::DesktopEditorHost;
pub use motion::{MotionPolicy, set_desktop_motion_policy};
pub use peek_view::{PeekAction, PeekViewState};
pub use playground::HistoryGroupId;
pub use quick_search::{LabelContext, QuickCommandId, QuickSearchItem, QuickSearchState};
pub use sidebar::{SidebarSection, SidebarState};
pub use sidebar_tree::SidebarRowIndex;
pub use split_view::{DesktopRoute, DocViewMode, PaneId, PaneState, SplitLayout, TabItem};
pub use state::ThemePreference;
pub use ui_i18n::Locale;
pub use wasm_entry::{WebDesktopMountOptions, WebDesktopSignInIntent};
#[cfg(target_arch = "wasm32")]
pub use wasm_entry::{
    WebDesktopStore, flush_web_desktop, install_web_desktop_language_pool,
    refresh_web_desktop_language, register_web_desktop_font, wasm_desktop_main,
    web_desktop_missing_language_pools, web_desktop_workspace_ids,
};
#[cfg(not(target_arch = "wasm32"))]
pub use workbench::StoredBlobReader;
pub use workbench::{
    DesktopAppState, DesktopModal, DesktopShellView, DocInspectorTab, LOCAL_REGISTRY_WORKSPACE_ID,
    LocalDocStore, LocalWorkspaces, StoredDocs, StoredWorkspaces, WorkspaceBootstrap,
};

pub(crate) const SIDEBAR_TOGGLE_SVG: &[u8] = ui_tokens::icons::SIDEBAR.svg.as_bytes();
pub(crate) const SEARCH_ICON_SVG: &[u8] = ui_tokens::icons::SEARCH.svg.as_bytes();
pub(crate) const PLUS_ICON_SVG: &[u8] = ui_tokens::icons::PLUS.svg.as_bytes();
pub(crate) const DOC_ICON_SVG: &[u8] = ui_tokens::icons::PAGE.svg.as_bytes();
pub(crate) const EDGELESS_ICON_SVG: &[u8] = ui_tokens::icons::EDGELESS.svg.as_bytes();
pub(crate) const STAR_ICON_SVG: &[u8] = ui_tokens::icons::FAVORITE.svg.as_bytes();
pub(crate) const STAR_FILLED_SVG: &[u8] = ui_tokens::icons::FAVORITED.svg.as_bytes();
pub(crate) const JOURNAL_ICON_SVG: &[u8] = ui_tokens::icons::TODAY.svg.as_bytes();
pub(crate) const FOLDER_ICON_SVG: &[u8] = ui_tokens::icons::FOLDER.svg.as_bytes();
pub(crate) const COLLECTION_ICON_SVG: &[u8] = ui_tokens::icons::VIEW_LAYERS.svg.as_bytes();
pub(crate) const TAG_ICON_SVG: &[u8] = ui_tokens::icons::TAG.svg.as_bytes();
pub(crate) const TRASH_ICON_SVG: &[u8] = ui_tokens::icons::DELETE.svg.as_bytes();
pub(crate) const SETTINGS_ICON_SVG: &[u8] = ui_tokens::icons::SETTINGS.svg.as_bytes();
pub(crate) const SPLIT_ICON_SVG: &[u8] = ui_tokens::icons::SPLIT_VIEW.svg.as_bytes();
pub(crate) const INFO_ICON_SVG: &[u8] = ui_tokens::icons::INFORMATION.svg.as_bytes();
pub(crate) const CHEVRON_LEFT_SVG: &[u8] = ui_tokens::icons::ARROW_LEFT_SMALL.svg.as_bytes();
pub(crate) const CHEVRON_RIGHT_SVG: &[u8] = ui_tokens::icons::ARROW_RIGHT_SMALL.svg.as_bytes();
pub(crate) const CHEVRON_DOWN_SVG: &[u8] = ui_tokens::icons::ARROW_DOWN_SMALL.svg.as_bytes();
pub(crate) const CLOSE_ICON_SVG: &[u8] = ui_tokens::icons::CLOSE.svg.as_bytes();

/// Resolved color palette for the AFFiNE Web Desktop shell.
#[derive(Clone, Copy, Debug)]
pub struct DesktopPalette {
    pub bg_canvas: Hsla,
    pub bg_sidebar: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_hover: Hsla,
    pub bg_active: Hsla,
    pub bg_pill: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    /// `--affine-error-color`: destructive text, icons, and hover foreground.
    pub danger: Hsla,
    /// `--affine-background-error-color`: soft destructive hover fill.
    pub danger_soft: Hsla,
    pub scrim: Hsla,
    /// `--affine-v2-layer-background-hoverOverlay`: sidebar navigation rows.
    pub hover_overlay: Hsla,
    /// `--affine-hover-color`: sidebar tree nodes.
    pub hover_color: Hsla,
    /// `--affine-v2-icon-primary`: menu icons.
    pub icon_primary: Hsla,
    /// `--affine-v2-icon-disable`: icons of disabled menu rows.
    pub icon_disable: Hsla,
    /// `--affine-icon-secondary`: secondary icons and their outlines.
    pub icon_secondary: Hsla,
    /// `--affine-white`: white in the light theme and black in the dark theme.
    pub white: Hsla,
}

fn rgba_to_hsla(c: Rgba) -> Hsla {
    ui::Rgba {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    }
    .into()
}

pub fn playground_theme_for(mode: ThemeMode) -> PlaygroundTheme {
    match mode {
        ThemeMode::Light => PlaygroundTheme::Light,
        ThemeMode::Dark => PlaygroundTheme::Dark,
    }
}

pub(crate) fn theme_tokens_for(mode: ThemeMode) -> &'static ThemeTokens {
    match mode {
        ThemeMode::Light => &LIGHT_THEME,
        ThemeMode::Dark => &DARK_THEME,
    }
}

/// Resolves a CSS color token, or `fallback` when the theme does not define it.
pub(crate) fn theme_color(t: &ThemeTokens, css_var: &str, fallback: Rgba) -> Hsla {
    rgba_to_hsla(t.color(css_var).unwrap_or(fallback))
}

/// The color of `css_var`, which both themes define.
pub(crate) fn token_color(t: &ThemeTokens, css_var: &str) -> Hsla {
    t.color(css_var).map(rgba_to_hsla).unwrap_or_default()
}

pub(crate) fn theme_shadow<S: FromIterator<ui::BoxShadow>>(mode: ThemeMode, token: &str) -> S {
    theme_tokens_for(mode)
        .shadow(token)
        .into_iter()
        .flatten()
        .map(|layer| {
            ui::BoxShadow::new(
                ui::px(layer.offset_x),
                ui::px(layer.offset_y),
                ui::Rgba {
                    r: layer.r,
                    g: layer.g,
                    b: layer.b,
                    a: layer.a,
                }
                .into(),
            )
            .blur_radius(ui::px(layer.blur_radius))
            .spread_radius(ui::px(layer.spread_radius))
        })
        .collect()
}

pub fn palette_for(mode: ThemeMode) -> DesktopPalette {
    let t = theme_tokens_for(mode);
    let is_dark = mode == ThemeMode::Dark;
    DesktopPalette {
        bg_canvas: rgba_to_hsla(t.background_primary),
        bg_sidebar: if is_dark {
            ui::hsla(0.0, 0.0, 0.11, 1.0)
        } else {
            ui::hsla(0.0, 0.0, 0.965, 1.0)
        },
        bg_surface: rgba_to_hsla(t.background_secondary),
        bg_elevated: if is_dark {
            ui::hsla(0.0, 0.0, 0.16, 1.0)
        } else {
            ui::hsla(0.0, 0.0, 1.0, 1.0)
        },
        bg_hover: if is_dark {
            ui::hsla(0.0, 0.0, 1.0, 0.06)
        } else {
            ui::hsla(0.0, 0.0, 0.0, 0.045)
        },
        bg_active: if is_dark {
            ui::hsla(0.58, 0.72, 0.54, 0.22)
        } else {
            ui::hsla(0.58, 0.85, 0.52, 0.12)
        },
        bg_pill: if is_dark {
            ui::hsla(0.0, 0.0, 1.0, 0.08)
        } else {
            ui::hsla(0.0, 0.0, 0.0, 0.05)
        },
        text_primary: rgba_to_hsla(t.text_primary),
        text_secondary: rgba_to_hsla(t.text_secondary),
        text_muted: if is_dark {
            ui::hsla(0.0, 0.0, 0.56, 1.0)
        } else {
            ui::hsla(0.0, 0.0, 0.46, 1.0)
        },
        border: rgba_to_hsla(t.border),
        border_strong: if is_dark {
            ui::hsla(0.0, 0.0, 1.0, 0.18)
        } else {
            ui::hsla(0.0, 0.0, 0.0, 0.14)
        },
        accent: rgba_to_hsla(t.primary),
        accent_soft: if is_dark {
            ui::hsla(0.58, 0.75, 0.55, 0.18)
        } else {
            ui::hsla(0.58, 0.85, 0.52, 0.10)
        },
        danger: theme_color(
            t,
            "--affine-error-color",
            if is_dark {
                Rgba::new(188, 54, 42, 255)
            } else {
                Rgba::new(235, 67, 53, 255)
            },
        ),
        danger_soft: theme_color(
            t,
            "--affine-background-error-color",
            if is_dark {
                Rgba::new(46, 26, 24, 255)
            } else {
                Rgba::new(253, 236, 235, 255)
            },
        ),
        scrim: theme_color(t, "--affine-v2-layer-background-modal", t.background_modal),
        hover_overlay: theme_color(t, "--affine-v2-layer-background-hoverOverlay", t.hover),
        hover_color: rgba_to_hsla(t.hover),
        icon_primary: theme_color(t, "--affine-v2-icon-primary", t.text_primary),
        icon_disable: theme_color(t, "--affine-v2-icon-disable", t.text_secondary),
        icon_secondary: rgba_to_hsla(t.icon_secondary),
        white: theme_color(t, "--affine-white", Rgba::new(255, 255, 255, 255)),
    }
}

pub(crate) trait DesktopFlexExt: Styled {
    fn justify_between(mut self) -> Self {
        self.style().justify_content = Some(ui::JustifyContent::SpaceBetween);
        self
    }

    fn h_full(mut self) -> Self {
        self.style().size.height = Some(ui::relative(1.0).into());
        self
    }

    fn items_start(mut self) -> Self {
        self.style().align_items = Some(ui::AlignItems::FlexStart);
        self
    }

    fn items_stretch(mut self) -> Self {
        self.style().align_items = Some(ui::AlignItems::Stretch);
        self
    }

    fn min_w_0(mut self) -> Self {
        self.style().min_size.width = Some(ui::px(0.0).into());
        self
    }

    fn border_t_1(mut self) -> Self {
        self.style().border_widths.top = Some(ui::px(1.0).into());
        self
    }

    fn border_start_1(self, direction: ui::Direction) -> Self {
        ui_kit::LogicalStyled::border_s(self, ui::px(1.0), direction)
    }

    fn border_end_1(self, direction: ui::Direction) -> Self {
        ui_kit::LogicalStyled::border_e(self, ui::px(1.0), direction)
    }
}

impl<T: Styled> DesktopFlexExt for T {}

#[cfg(test)]
mod logical_border_tests {
    use ui::{Direction, Styled as _, div, px};

    use super::DesktopFlexExt as _;

    #[test]
    fn desktop_flex_ext_logical_borders_mirror_between_ltr_and_rtl() {
        let mut ltr_start = div().border_start_1(Direction::Ltr);
        assert_eq!(ltr_start.style().border_widths.left, Some(px(1.0).into()));
        assert_eq!(ltr_start.style().border_widths.right, None);

        let mut rtl_start = div().border_start_1(Direction::Rtl);
        assert_eq!(rtl_start.style().border_widths.right, Some(px(1.0).into()));
        assert_eq!(rtl_start.style().border_widths.left, None);

        let mut ltr_end = div().border_end_1(Direction::Ltr);
        assert_eq!(ltr_end.style().border_widths.right, Some(px(1.0).into()));
        assert_eq!(ltr_end.style().border_widths.left, None);

        let mut rtl_end = div().border_end_1(Direction::Rtl);
        assert_eq!(rtl_end.style().border_widths.left, Some(px(1.0).into()));
        assert_eq!(rtl_end.style().border_widths.right, None);
    }
}

/// Register bundled Inter, IBM Plex Mono, and script fallback fonts.
#[cfg(not(target_arch = "wasm32"))]
pub fn register_desktop_fonts(cx: &App) -> anyhow::Result<()> {
    let fonts = bundled_font_bytes()
        .into_iter()
        .chain(bundled_script_font_bytes())
        .map(Cow::Borrowed);

    #[cfg(target_os = "linux")]
    let fonts = fonts.chain(
        ui_tokens::linux_script_font_bytes()
            .into_iter()
            .map(Cow::Owned),
    );

    cx.text_system().add_fonts(fonts.collect())
}

/// Register web-fetched fonts queued via `register_web_desktop_font`.
#[cfg(target_arch = "wasm32")]
pub fn register_desktop_fonts(cx: &App) -> anyhow::Result<()> {
    blocksuite_editor::theme::register_bundled_fonts(cx)
}
