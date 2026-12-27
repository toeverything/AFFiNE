//! Label and width of the `Open` trigger shared by the `@reference` capsule and the embed
//! toolbars.

use crate::i18n::{Key, Locale};

/// Single direct `Open` button width (`embed_toolbar` on non-desktop/touch hosts).
const OPEN_SINGLE_BUTTON_WIDTH: f32 = 62.0;
/// Single direct `Open in edgeless` button width (`affine:surface-ref` toolbar).
const OPEN_EDGELESS_BUTTON_WIDTH: f32 = 128.0;
/// Width of the right `▾` chevron half of the desktop `Open | ▾` split button.
pub(super) const OPEN_CHEVRON_BUTTON_WIDTH: f32 = 20.0;
/// Gap between left `Open` and right `▾` inside the desktop split button.
pub(super) const OPEN_SPLIT_GAP: f32 = 2.0;

/// What the `Open` trigger and the active-view row of its menu open: a document, or the
/// whiteboard element of an `affine:surface-ref` block (`Open in edgeless`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenTarget {
    Doc,
    Edgeless,
}

impl OpenTarget {
    pub(super) fn button_label(self, locale: Locale) -> &'static str {
        match self {
            Self::Doc => Key::EditorCommonOpen,
            Self::Edgeless => Key::EditorOpenDocMenuOpenInEdgeless,
        }
        .t(locale)
    }

    pub(super) fn menu_label(self, locale: Locale) -> &'static str {
        match self {
            Self::Doc => Key::EditorOpenDocMenuOpenThisDoc,
            Self::Edgeless => Key::EditorOpenDocMenuOpenInEdgeless,
        }
        .t(locale)
    }

    /// Width of the single direct `Open` button.
    pub(crate) const fn button_width(self) -> f32 {
        match self {
            Self::Doc => OPEN_SINGLE_BUTTON_WIDTH,
            Self::Edgeless => OPEN_EDGELESS_BUTTON_WIDTH,
        }
    }

    /// Width of the desktop `Open | ▾` split group.
    pub(crate) const fn split_width(self) -> f32 {
        self.button_width() + OPEN_SPLIT_GAP + OPEN_CHEVRON_BUTTON_WIDTH
    }
}
