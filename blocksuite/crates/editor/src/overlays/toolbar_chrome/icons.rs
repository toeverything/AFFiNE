//! Vector icons for `ToolbarChrome` items backed by `ui-tokens/icons.rs`.

use ui::{AnyElement, FontWeight, Hsla, canvas, div, prelude::*, px};
use ui_tokens::icons::{self, IconDef};

use crate::theme::IconPaint;

/// Vector icon rendered by `ToolbarChrome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChromeIcon {
    MoreVertical,
    Caption,
    Bookmark,
    Download,
    DatabaseTable,
    Palette,
    Smile,
    OpenInNew,
    Edit,
    Unlink,
    ChevronDown,
}

impl ChromeIcon {
    const fn def(self) -> &'static IconDef {
        match self {
            Self::MoreVertical => &icons::MORE_VERTICAL,
            Self::Caption => &icons::CAPTION,
            Self::Bookmark => &icons::BOOKMARK,
            Self::Download => &icons::DOWNLOAD,
            Self::DatabaseTable => &icons::DATABASE_TABLE_VIEW,
            Self::Palette => &icons::PALETTE,
            Self::Smile => &icons::SMILE,
            Self::OpenInNew => &icons::OPEN_IN_NEW,
            Self::Edit => &icons::EDIT,
            Self::Unlink => &icons::UNLINK,
            Self::ChevronDown => &icons::ARROW_DOWN_SMALL,
        }
    }
}

/// Paint a `ChromeIcon` inside a fixed `side × side` element.
pub fn chrome_icon(kind: ChromeIcon, side: f32, color: Hsla) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            IconPaint::from_def(kind.def()).paint(bounds, color, window, cx);
        },
    )
    .flex_none()
    .w(px(side))
    .h(px(side))
    .into_any_element()
}

/// Duotone `A` badge used in Highlight and Callout color menus (`20 × 20`, radius `4`).
pub fn duotone_text_badge(fg: Hsla, bg: Option<Hsla>, border: Hsla) -> AnyElement {
    div()
        .flex_none()
        .w(px(20.0))
        .h(px(20.0))
        .rounded(px(4.0))
        .when_some(bg, |el, fill_col| el.bg(fill_col))
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .line_height(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .child("A")
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_chrome_icons_resolve_in_token_table() {
        const ALL: [ChromeIcon; 11] = [
            ChromeIcon::MoreVertical,
            ChromeIcon::Caption,
            ChromeIcon::Bookmark,
            ChromeIcon::Download,
            ChromeIcon::DatabaseTable,
            ChromeIcon::Palette,
            ChromeIcon::Smile,
            ChromeIcon::OpenInNew,
            ChromeIcon::Edit,
            ChromeIcon::Unlink,
            ChromeIcon::ChevronDown,
        ];
        for icon in ALL {
            let def = icon.def();
            assert_eq!(
                icons::icon_by_name(def.name),
                Some(def),
                "icon {icon:?} ({}) must resolve in ui_tokens::icons",
                def.name,
            );
        }
    }
}
