use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, canvas, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    overlays::{Placement, place_popover},
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu,
    widgets::{isolate_floating_chrome, toolbar_chrome_tokens},
};

const FAMILIES: [(&str, &str); 7] = [
    ("BebasNeue", "blocksuite:surface:BebasNeue"),
    ("Inter", "blocksuite:surface:Inter"),
    ("Kalam", "blocksuite:surface:Kalam"),
    ("Lora", "blocksuite:surface:Lora"),
    ("OrelegaOne", "blocksuite:surface:OrelegaOne"),
    ("Poppins", "blocksuite:surface:Poppins"),
    ("Satoshi", "blocksuite:surface:Satoshi"),
];
/// `(id, wire value, weight, shown text)` of each font weight.
const WEIGHTS: [(&str, &str, FontWeight, Key); 5] = [
    (
        "Light",
        "300",
        FontWeight::LIGHT,
        Key::EditorElementToolbarFontWeightLight,
    ),
    (
        "Regular",
        "400",
        FontWeight::NORMAL,
        Key::EditorElementToolbarFontWeightRegular,
    ),
    (
        "Medium",
        "500",
        FontWeight::MEDIUM,
        Key::EditorElementToolbarFontWeightMedium,
    ),
    (
        "Semibold",
        "600",
        FontWeight::SEMIBOLD,
        Key::EditorElementToolbarFontWeightSemibold,
    ),
    (
        "Bold",
        "700",
        FontWeight::BOLD,
        Key::EditorElementToolbarFontWeightBold,
    ),
];

/// The shown text of the font weight with the `id` of [`ElementTypography::weight`].
pub(super) fn weight_text(id: &str, locale: Locale) -> &'static str {
    WEIGHTS
        .iter()
        .find(|&&(label, ..)| label == id)
        .map_or(Key::EditorElementToolbarFontWeightRegular, |&(.., key)| key)
        .t(locale)
}

#[derive(Clone, Debug)]
pub(super) struct ElementTypography {
    pub family: &'static str,
    pub weight: &'static str,
    pub italic: bool,
}

impl ElementTypography {
    pub fn new(family: &str, weight: &str, style: &str) -> Self {
        let family = family.strip_prefix("blocksuite:surface:").unwrap_or(family);
        let weight = match weight {
            "light" => "300",
            "medium" => "500",
            "semibold" => "600",
            "bold" => "700",
            other => other,
        };
        Self {
            family: FAMILIES
                .iter()
                .map(|&(name, _)| name)
                .find(|name| name.eq_ignore_ascii_case(family))
                .unwrap_or("Inter"),
            weight: WEIGHTS
                .iter()
                .find_map(|&(label, value, ..)| (weight == value).then_some(label))
                .unwrap_or("Regular"),
            italic: matches!(style, "italic" | "oblique"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_font_menu<V: EdgelessElementToolbarHost>(
    menu: ElementSubMenu,
    style: &ElementTypography,
    anchor: FlowRect,
    viewport: FlowRect,
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let (bg, border, shadows) = toolbar_chrome_tokens(palette, theme);
    let is_family = menu == ElementSubMenu::FontFamily;
    let (id, width, rows) = if is_family {
        ("font_family", 148.0, FAMILIES.len())
    } else {
        ("font_weight", 126.0, 4)
    };
    let height = 30.0 * rows as f32 + 13.0;
    let placed = place_popover(
        anchor,
        (width, height),
        viewport,
        Placement::Above,
        8.0,
        10.0,
    );
    let mut panel = isolate_floating_chrome(
        div()
            .absolute()
            .left(px(placed.rect.x))
            .top(px(placed.rect.y))
            .w(px(width))
            .p(px(6.0))
            .rounded(px(8.0))
            .bg(bg)
            .border(px(0.5))
            .border_color(border)
            .flex()
            .flex_col(),
    )
    .snapshot(
        "chrome.edgeless_element_toolbar.sub_menu",
        Some(EDGELESS_VIEWPORT_ID),
    );
    // `label` names the row in IDs, `text` is the text it shows.
    let add_row = |label: &'static str,
                   text: &'static str,
                   weight: FontWeight,
                   action: EdgelessElementAction| {
        let active = match action {
            EdgelessElementAction::SetItalic(_) => style.italic,
            _ => {
                label
                    == if is_family {
                        style.family
                    } else {
                        style.weight
                    }
            }
        };
        let icon = palette.icon;
        let hover = palette.hover;
        let btn_id = SharedString::from(format!("el-tb-{id}-{label}"));
        div()
            .id(btn_id)
            .w_full()
            .h(px(30.0))
            .px(px(8.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .text_color(palette.text_primary)
            .font_weight(weight)
            .when(is_family, |row| row.font_family(label))
            .when(active, |row| row.bg(hover))
            .hover(move |row| row.bg(hover))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(action.clone(), window, cx);
            }))
            .snapshot(
                format_args!("chrome.edgeless_element_toolbar.{id}.{label}"),
                Some("chrome.edgeless_element_toolbar.sub_menu"),
            )
            .snapshot_text(text)
            .child(div().flex_1().child(text))
            .when(active, |row| {
                row.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, cx| {
                            IconPaint::named("DoneIcon").paint(bounds, icon, window, cx);
                        },
                    )
                    .w(px(16.0))
                    .h(px(16.0)),
                )
            })
    };
    if is_family {
        for (label, value) in FAMILIES {
            panel = panel.child(add_row(
                label,
                label,
                FontWeight::NORMAL,
                EdgelessElementAction::SetFontFamily(value),
            ));
        }
    } else {
        for (label, value, weight, key) in WEIGHTS
            .into_iter()
            .filter(|(label, ..)| matches!(*label, "Light" | "Regular" | "Semibold"))
        {
            panel = panel.child(add_row(
                label,
                key.t(locale),
                weight,
                EdgelessElementAction::SetFontWeight(value),
            ));
        }
        panel = panel.child(add_row(
            "Italic",
            Key::EditorElementToolbarItalic.t(locale),
            FontWeight::NORMAL,
            EdgelessElementAction::SetItalic(!style.italic),
        ));
    }
    if !shadows.is_empty() {
        panel = panel.shadow(shadows.into());
    }
    (panel.into_any_element(), placed.rect)
}
