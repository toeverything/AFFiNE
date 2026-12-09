//! Menu rows and panels shared by the workspace property settings.

use std::rc::Rc;

use ui::{
    App, Div, Entity, FontWeight, Hsla, InteractiveElement, MouseButton, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px, svg,
};
use ui_tokens::{
    ThemeMode,
    icons::{self, IconDef},
};

use super::{
    MODAL_ID,
    properties_page::{PropertiesPageState, run_entry},
};
use crate::{DesktopFlexExt, DesktopPalette, workbench::DesktopShellView};

/// One item of a property menu.
#[derive(Clone)]
pub(in crate::settings_modal) struct MenuEntry {
    pub(in crate::settings_modal) id: SharedString,
    pub(in crate::settings_modal) snap: ui::SnapshotId,
    pub(in crate::settings_modal) icon: Option<IconDef>,
    pub(in crate::settings_modal) label: SharedString,
    /// Text at the end of the item, such as `Added`.
    pub(in crate::settings_modal) suffix: Option<&'static str>,
    pub(in crate::settings_modal) selected: bool,
    pub(in crate::settings_modal) danger: bool,
    pub(in crate::settings_modal) enabled: bool,
    /// The item changes a value and the menu stays open, as the visibility items do.
    pub(in crate::settings_modal) keep_open: bool,
    pub(in crate::settings_modal) action: Rc<dyn Fn(&mut Window, &mut App)>,
}

struct MenuColors {
    icon: Hsla,
    icon_disabled: Hsla,
    error: Hsla,
    error_bg: Hsla,
}

fn menu_colors(mode: ThemeMode) -> MenuColors {
    let tokens = crate::theme_tokens_for(mode);
    let color = |name, fallback| crate::theme_color(tokens, name, fallback);
    MenuColors {
        icon: color("--affine-v2-icon-primary", tokens.text_primary),
        icon_disabled: color("--affine-v2-icon-disable", tokens.text_secondary),
        error: color("--affine-error-color", tokens.text_primary),
        error_bg: color(
            "--affine-background-error-color",
            tokens.background_overlay_panel,
        ),
    }
}

/// The `0.27.5` `menuContent`: an overlay panel with 8 px padding and a 4 px item gap.
pub(in crate::settings_modal) fn menu_panel(
    id: &'static str,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let tokens = crate::theme_tokens_for(mode);
    let bg = crate::theme_color(
        tokens,
        "--affine-v2-layer-background-overlayPanel",
        tokens.background_overlay_panel,
    );
    div()
        .id(id)
        .snapshot(ui::snap_id!("{id}"), Some(MODAL_ID))
        .occlude()
        .min_w(px(180.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(8.0))
        .rounded(px(8.0))
        .bg(bg)
        .shadow(crate::theme_shadow(mode, "--affine-menu-shadow"))
        .text_size(px(14.0))
        .line_height(px(22.0))
        .text_color(palette.text_primary)
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        // The menu floats inside its trigger, so a click must not reach the trigger.
        .on_click(|_, _, app| app.stop_propagation())
}

/// The `0.27.5` `menuHeader` of the property type list.
pub(in crate::settings_modal) fn menu_header(label: &'static str, palette: DesktopPalette) -> Div {
    div()
        .flex()
        .items_center()
        .min_w(px(200.0))
        .px(px(16.0))
        .py(px(8.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .child(label.to_uppercase())
}

/// The `0.27.5` `MenuSeparator`: an 8 px tall gap with a hairline in its middle.
pub(in crate::settings_modal) fn menu_separator(palette: DesktopPalette) -> Div {
    div()
        .w_full()
        .h(px(8.0))
        .flex()
        .items_center()
        .child(div().w_full().h(px(0.5)).bg(palette.border))
}

pub(in crate::settings_modal) fn glyph(icon: IconDef, size: f32, color: Hsla) -> ui::Svg {
    svg()
        .data(icon.svg.as_bytes())
        .size(px(size))
        .flex_shrink(0.0)
        .text_color(color)
}

/// One `0.27.5` `MenuItem`: a 4 px padded row with a 20 px prefix icon, its label, an optional
/// suffix, and a check mark when it is selected.
pub(in crate::settings_modal) fn menu_item(
    entry: &MenuEntry,
    highlighted: bool,
    page: &Entity<PropertiesPageState>,
    shell: &WeakEntity<DesktopShellView>,
    mode: ThemeMode,
    palette: DesktopPalette,
) -> Stateful<Div> {
    let colors = menu_colors(mode);
    let icon_color = if !entry.enabled {
        colors.icon_disabled
    } else if entry.selected {
        palette.accent
    } else {
        colors.icon
    };
    let text = entry.suffix.map_or_else(
        || entry.label.clone(),
        |suffix| format!("{} {suffix}", entry.label).into(),
    );
    let mut item = div()
        .id(("desktop.settings.properties.menu.item", ui::hash(&entry.id)))
        .snapshot(entry.snap.clone(), Some(MODAL_ID))
        .snapshot_text(text)
        .snapshot_focused(highlighted)
        .flex()
        .items_center()
        .gap(px(8.0))
        .p(px(4.0))
        .rounded(px(4.0))
        .text_color(if entry.enabled {
            palette.text_primary
        } else {
            palette.text_secondary
        })
        .children(entry.icon.map(|icon| glyph(icon, 20.0, icon_color)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(entry.label.clone()),
        )
        .children(entry.suffix.map(|suffix| {
            div()
                .flex_shrink(0.0)
                .text_color(palette.text_secondary)
                .child(suffix)
        }))
        .children(
            entry
                .selected
                .then(|| glyph(icons::DONE, 20.0, palette.accent)),
        );
    if !entry.enabled {
        return item.cursor(ui::CursorStyle::Arrow);
    }
    if highlighted {
        item = item.bg(palette.hover_color);
    }
    if entry.danger {
        let (error, error_bg) = (colors.error, colors.error_bg);
        item = item.hover(move |s| s.bg(error_bg).text_color(error));
    } else {
        item = item.hover(move |s| s.bg(palette.hover_color));
    }
    let (page, shell, entry) = (page.clone(), shell.clone(), entry.clone());
    item.cursor_pointer().on_click(move |_, window, app| {
        app.stop_propagation();
        run_entry(&entry, &page, &shell, window, app);
    })
}
