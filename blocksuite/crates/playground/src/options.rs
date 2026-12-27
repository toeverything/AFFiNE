//! View mode and initial configuration of a [`PlaygroundView`](crate::PlaygroundView).

use crate::{EditorCapabilities, FormFactor, PlaygroundTheme, PointerKind, RoomConfig};

/// Active view mode for the playground frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaygroundMode {
    #[default]
    Page,
    Edgeless,
}

impl PlaygroundMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "page" => Some(Self::Page),
            "edgeless" => Some(Self::Edgeless),
            _ => None,
        }
    }
}

/// Initial configuration of a [`PlaygroundView`](crate::PlaygroundView).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaygroundOptions {
    pub theme: PlaygroundTheme,
    pub mode: PlaygroundMode,
    /// Live room to join. Without one the view shows the built-in showcase document.
    pub room: Option<RoomConfig>,
    /// Primary pointer modality reported by the host platform.
    pub pointer_kind: PointerKind,
    /// Physical device form factor reported by the host platform.
    pub form_factor: FormFactor,
    /// When `true`, Page-mode text/block mutations are suppressed.
    pub page_readonly: bool,
    /// Defaults to `false`. When set to `true` (e.g. on touch hosts or via `?mobile=1`,
    /// `?edgeless_readonly=1`, or `--edgeless-readonly`), Edgeless mode hides the creation
    /// toolbar, disables element authoring/mutation, and pans smoothly on single-finger drags.
    pub edgeless_readonly: bool,
    /// When `true`, Database-block mutations are suppressed.
    pub database_readonly: bool,
    /// When `true`, the native host provides system selection handles, magnifier, and edit menu,
    /// so the GPU editor never opens its fallback `touch_selection_menu`.
    pub native_selection_ui: bool,
    /// When `true` (iOS `UITextInteraction`), UIKit renders the authoritative cursor and selection
    /// highlight views, so GPU suppresses local caret and selection highlight painting.
    pub native_suppresses_gpu_caret_and_selection: bool,
    /// When `true`, hides the standalone playground top bar so an enclosing shell
    /// (such as `affine-desktop` or `affine-mobile`) can embed [`PlaygroundView`] inside a pane.
    pub hide_chrome: bool,
    /// Language of the editor texts. [`PlaygroundView::set_locale`](crate::PlaygroundView::set_locale)
    /// changes it later.
    pub locale: ui_i18n::Locale,
    /// When `true`, an enclosing host fetches blobs asynchronously and reports confirmed misses
    /// via [`PlaygroundView::set_embedded_image_blobs`](crate::PlaygroundView::set_embedded_image_blobs),
    /// so referenced images without bytes yet render in the loading state instead of failing immediately.
    pub host_manages_blobs: bool,
}

impl PlaygroundOptions {
    /// Builds Stage-1 options for a native touch host (`Phone` or `Tablet`):
    /// Page editing enabled, Edgeless and Database read-only.
    pub fn for_form_factor(form_factor: FormFactor) -> Self {
        let caps = EditorCapabilities::for_form_factor(form_factor);
        Self {
            pointer_kind: caps.pointer_kind,
            form_factor: caps.form_factor,
            page_readonly: caps.page_readonly,
            edgeless_readonly: caps.edgeless_readonly,
            database_readonly: caps.database_readonly,
            ..Self::default()
        }
    }
}
