use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseButton, SharedString, canvas, div,
    prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::{self, Key, Locale},
    overlays::Placement,
    theme::{IconPaint, Palette, PlaygroundTheme, TYPOGRAPHY},
};

use super::{
    EDGELESS_VIEWPORT_ID, EdgelessElementAction, EdgelessElementToolbarHost, ElementSubMenu,
    floating_panel::{floating_popover, place_toolbar_popover},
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

/// One selectable `(fontWeight, fontStyle)` face in `<edgeless-font-weight-and-style-panel>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontFaceOption {
    pub weight_id: &'static str,
    pub weight_wire: &'static str,
    pub font_weight: FontWeight,
    pub weight_key: Key,
    pub italic: bool,
}

const LIGHT_NORMAL: FontFaceOption = FontFaceOption {
    weight_id: "Light",
    weight_wire: "300",
    font_weight: FontWeight::LIGHT,
    weight_key: Key::EditorElementToolbarFontWeightLight,
    italic: false,
};
const REGULAR_NORMAL: FontFaceOption = FontFaceOption {
    weight_id: "Regular",
    weight_wire: "400",
    font_weight: FontWeight::NORMAL,
    weight_key: Key::EditorElementToolbarFontWeightRegular,
    italic: false,
};
const MEDIUM_NORMAL: FontFaceOption = FontFaceOption {
    weight_id: "Medium",
    weight_wire: "500",
    font_weight: FontWeight::MEDIUM,
    weight_key: Key::EditorElementToolbarFontWeightMedium,
    italic: false,
};
const SEMIBOLD_NORMAL: FontFaceOption = FontFaceOption {
    weight_id: "Semibold",
    weight_wire: "600",
    font_weight: FontWeight::SEMIBOLD,
    weight_key: Key::EditorElementToolbarFontWeightSemibold,
    italic: false,
};
const LIGHT_ITALIC: FontFaceOption = FontFaceOption {
    weight_id: "Light",
    weight_wire: "300",
    font_weight: FontWeight::LIGHT,
    weight_key: Key::EditorElementToolbarFontWeightLight,
    italic: true,
};
const REGULAR_ITALIC: FontFaceOption = FontFaceOption {
    weight_id: "Regular",
    weight_wire: "400",
    font_weight: FontWeight::NORMAL,
    weight_key: Key::EditorElementToolbarFontWeightRegular,
    italic: true,
};
const SEMIBOLD_ITALIC: FontFaceOption = FontFaceOption {
    weight_id: "Semibold",
    weight_wire: "600",
    font_weight: FontWeight::SEMIBOLD,
    weight_key: Key::EditorElementToolbarFontWeightSemibold,
    italic: true,
};

// Matches BlockSuite 0.27.5 `AffineCanvasTextFonts` + `FONT_WEIGHT_CHOOSE`.
const FACES_FULL: &[FontFaceOption] = &[
    LIGHT_NORMAL,
    REGULAR_NORMAL,
    SEMIBOLD_NORMAL,
    LIGHT_ITALIC,
    REGULAR_ITALIC,
    SEMIBOLD_ITALIC,
];
const FACES_POPPINS: &[FontFaceOption] = &[
    LIGHT_NORMAL,
    REGULAR_NORMAL,
    MEDIUM_NORMAL,
    SEMIBOLD_NORMAL,
    LIGHT_ITALIC,
    REGULAR_ITALIC,
    SEMIBOLD_ITALIC,
];
const FACES_KALAM: &[FontFaceOption] = &[LIGHT_NORMAL, REGULAR_NORMAL, SEMIBOLD_NORMAL];
const FACES_LORA: &[FontFaceOption] = &[
    REGULAR_NORMAL,
    SEMIBOLD_NORMAL,
    REGULAR_ITALIC,
    SEMIBOLD_ITALIC,
];
const FACES_BEBAS_NEUE: &[FontFaceOption] = &[LIGHT_NORMAL, REGULAR_NORMAL];
const FACES_ORELEGA_ONE: &[FontFaceOption] = &[REGULAR_NORMAL];

fn normalize_family_name(family: &str) -> &str {
    family
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .strip_prefix("blocksuite:surface:")
        .unwrap_or_else(|| family.trim().trim_matches('"').trim_matches('\''))
}

fn normalize_weight_wire(weight: &str) -> &str {
    match weight.trim() {
        "light" | "Light" => "300",
        "regular" | "Regular" | "normal" => "400",
        "medium" | "Medium" => "500",
        "semibold" | "Semibold" | "SemiBold" => "600",
        "bold" | "Bold" => "700",
        other => other,
    }
}

/// Supported `(weight, style)` faces for `family`, falling back to `Inter` for legacy/unknown
/// families (matching JS `0.27.5` `EdgelessFontWeightAndStylePanel.render()`).
pub fn font_faces_for_family(family: &str) -> &'static [FontFaceOption] {
    let name = normalize_family_name(family);
    if name.eq_ignore_ascii_case("Poppins") {
        FACES_POPPINS
    } else if name.eq_ignore_ascii_case("Kalam") {
        FACES_KALAM
    } else if name.eq_ignore_ascii_case("Lora") {
        FACES_LORA
    } else if name.eq_ignore_ascii_case("BebasNeue") {
        FACES_BEBAS_NEUE
    } else if name.eq_ignore_ascii_case("OrelegaOne") {
        FACES_ORELEGA_ONE
    } else {
        // Inter, Satoshi, and legacy/unknown fallback to Inter.
        FACES_FULL
    }
}

/// Whether `family` supports `weight` (wire `"300"`/`"400"`/`"600"` or legacy name).
pub fn is_font_weight_supported(family: &str, weight: &str) -> bool {
    let wire = normalize_weight_wire(weight);
    font_faces_for_family(family)
        .iter()
        .any(|face| face.weight_wire == wire)
}

/// Whether `family` supports `italic` (`FontStyle::Italic` vs `FontStyle::Normal`).
pub fn is_font_style_supported(family: &str, italic: bool) -> bool {
    font_faces_for_family(family)
        .iter()
        .any(|face| face.italic == italic)
}

/// The shown text of the font weight with the `id` of [`ElementTypography::weight`].
pub(super) fn weight_text(id: &str, locale: Locale) -> &'static str {
    WEIGHTS
        .iter()
        .find(|&&(label, ..)| label == id)
        .map_or(Key::EditorElementToolbarFontWeightRegular, |&(.., key)| key)
        .t(locale)
}

/// Localized label for a `(weight_id, italic)` pair, matching JS `0.27.5`
/// `renderCurrentMenuItemWith` and `${choose(weight)} Italic`.
pub(super) fn weight_style_label(weight_id: &str, italic: bool, locale: Locale) -> SharedString {
    let weight = weight_text(weight_id, locale);
    if italic {
        i18n::editor_element_toolbar_font_weight_italic(locale, &weight).into()
    } else {
        weight.into()
    }
}

/// Matches JS `0.27.5` `actions.ts:276-279`: disable the font-style trigger when the family has
/// only one supported face and the selection already uses it (e.g. `OrelegaOne` Regular Normal).
pub(super) fn is_font_weight_style_disabled(style: &ElementTypography) -> bool {
    let faces = font_faces_for_family(style.family);
    faces.len() == 1 && faces[0].weight_id == style.weight && faces[0].italic == style.italic
}

#[derive(Clone, Debug)]
pub(super) struct ElementTypography {
    pub family: &'static str,
    pub weight: &'static str,
    pub italic: bool,
}

impl ElementTypography {
    pub fn new(family: &str, weight: &str, style: &str) -> Self {
        let family = normalize_family_name(family);
        let weight = normalize_weight_wire(weight);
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

    /// Aggregate per-field mode across a multi-selection, matching JS `0.27.5`
    /// `getMostCommonValue` (first-seen wins on equal counts for `family`/`italic`;
    /// integer-key `weight` ties pick the smallest numeric weight).
    pub fn most_common(items: &[Self]) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let family = most_common_value(items.iter().map(|t| t.family))?;
        let weight = most_common_weight(items.iter().map(|t| t.weight))?;
        let italic = most_common_value(items.iter().map(|t| t.italic))?;
        Some(Self {
            family,
            weight,
            italic,
        })
    }
}

fn weight_rank(label: &str) -> u16 {
    WEIGHTS
        .iter()
        .find_map(|&(name, wire, ..)| {
            (name == label).then(|| wire.parse::<u16>().unwrap_or(u16::MAX))
        })
        .unwrap_or(u16::MAX)
}

fn most_common_weight(values: impl IntoIterator<Item = &'static str>) -> Option<&'static str> {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for value in values {
        if let Some((_, count)) = counts.iter_mut().find(|(v, _)| *v == value) {
            *count += 1;
        } else {
            counts.push((value, 1));
        }
    }
    counts
        .into_iter()
        .min_by_key(|&(label, count)| (std::cmp::Reverse(count), weight_rank(label)))
        .map(|(label, _)| label)
}

fn most_common_value<T: Copy + Eq>(values: impl IntoIterator<Item = T>) -> Option<T> {
    let mut counts: Vec<(T, usize)> = Vec::new();
    for value in values {
        if let Some((_, count)) = counts.iter_mut().find(|(v, _)| *v == value) {
            *count += 1;
        } else {
            counts.push((value, 1));
        }
    }
    let mut best: Option<(T, usize)> = None;
    for (value, count) in counts {
        if best.is_none_or(|(_, best_count)| count > best_count) {
            best = Some((value, count));
        }
    }
    best.map(|(value, _)| value)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_font_menu<V: EdgelessElementToolbarHost>(
    menu: ElementSubMenu,
    style: &ElementTypography,
    anchor: FlowRect,
    viewport: (f32, f32),
    palette: &Palette,
    theme: PlaygroundTheme,
    locale: Locale,
    cx: &mut Context<V>,
) -> (AnyElement, FlowRect) {
    let is_family = menu == ElementSubMenu::FontFamily;
    let faces = font_faces_for_family(style.family);
    let normal_count = faces.iter().filter(|f| !f.italic).count();
    let italic_count = faces.iter().filter(|f| f.italic).count();
    let has_divider = !is_family && normal_count > 0 && italic_count > 0;
    let (id, width, rows) = if is_family {
        ("font_family", 148.0, FAMILIES.len())
    } else {
        ("font_weight", 148.0, normal_count + italic_count)
    };
    let divider_h = if has_divider { 9.0 } else { 0.0 };
    let height = 30.0 * rows as f32 + divider_h + 13.0;
    let rect = place_toolbar_popover(anchor, (width, height), viewport, Placement::Above);
    let mut panel = floating_popover(rect, palette, theme)
        .w(px(width))
        .p(px(6.0))
        .flex()
        .flex_col()
        .snapshot(
            ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu"),
            Some(ui::snap_id!("{EDGELESS_VIEWPORT_ID}")),
        );
    // `row_key` names the row in IDs, `text` is the localized text it shows.
    let add_row = |row_key: String,
                   text: SharedString,
                   weight: FontWeight,
                   active: bool,
                   action: EdgelessElementAction| {
        let icon = palette.icon;
        let hover = palette.hover;
        let btn_id = SharedString::from(format!("el-tb-{id}-{row_key}"));
        let snap_id = ui::snap_id!("chrome.edgeless_element_toolbar.{id}.{row_key}");
        let family_name = is_family.then(|| row_key.clone());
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
            .when_some(family_name, |row, family| row.font_family(family))
            .when(active, |row| row.bg(hover))
            .hover(move |row| row.bg(hover))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.edgeless_element_action(action.clone(), window, cx);
            }))
            .snapshot(
                snap_id,
                Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
            )
            .snapshot_text(text.clone())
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
                label.to_owned(),
                label.into(),
                FontWeight::NORMAL,
                label == style.family,
                EdgelessElementAction::SetFontFamily(value),
            ));
        }
    } else {
        for face in faces.iter().filter(|f| !f.italic) {
            let active = style.weight == face.weight_id && !style.italic;
            panel = panel.child(add_row(
                face.weight_id.to_owned(),
                face.weight_key.t(locale).into(),
                face.font_weight,
                active,
                EdgelessElementAction::SetFontWeightAndStyle {
                    weight: face.weight_wire,
                    italic: false,
                },
            ));
        }
        if has_divider {
            panel = panel.child(
                div()
                    .w_full()
                    .h(px(1.0))
                    .my(px(4.0))
                    .bg(palette.border)
                    .snapshot(
                        ui::snap_id!("chrome.edgeless_element_toolbar.font_weight.divider"),
                        Some(ui::snap_id!("chrome.edgeless_element_toolbar.sub_menu")),
                    ),
            );
        }
        for face in faces.iter().filter(|f| f.italic) {
            let active = style.weight == face.weight_id && style.italic;
            panel = panel.child(add_row(
                format!("{}_Italic", face.weight_id),
                weight_style_label(face.weight_id, true, locale),
                face.font_weight,
                active,
                EdgelessElementAction::SetFontWeightAndStyle {
                    weight: face.weight_wire,
                    italic: true,
                },
            ));
        }
    }
    (panel.into_any_element(), rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_face_matrix_matches_js_0275_across_all_families() {
        let cases: &[(&str, &[(&str, bool)])] = &[
            (
                "blocksuite:surface:Inter",
                &[
                    ("300", false),
                    ("400", false),
                    ("600", false),
                    ("300", true),
                    ("400", true),
                    ("600", true),
                ],
            ),
            (
                "blocksuite:surface:Kalam",
                &[("300", false), ("400", false), ("600", false)],
            ),
            (
                "blocksuite:surface:Satoshi",
                &[
                    ("300", false),
                    ("400", false),
                    ("600", false),
                    ("300", true),
                    ("400", true),
                    ("600", true),
                ],
            ),
            (
                "blocksuite:surface:Poppins",
                &[
                    ("300", false),
                    ("400", false),
                    ("500", false),
                    ("600", false),
                    ("300", true),
                    ("400", true),
                    ("600", true),
                ],
            ),
            (
                "blocksuite:surface:Lora",
                &[("400", false), ("600", false), ("400", true), ("600", true)],
            ),
            (
                "blocksuite:surface:BebasNeue",
                &[("300", false), ("400", false)],
            ),
            ("blocksuite:surface:OrelegaOne", &[("400", false)]),
            // Unknown / legacy family falls back to Inter.
            (
                "ComicSans",
                &[
                    ("300", false),
                    ("400", false),
                    ("600", false),
                    ("300", true),
                    ("400", true),
                    ("600", true),
                ],
            ),
        ];

        for &(family, expected) in cases {
            let actual: Vec<(&str, bool)> = font_faces_for_family(family)
                .iter()
                .map(|f| (f.weight_wire, f.italic))
                .collect();
            assert_eq!(actual, expected, "family={family}");
        }
    }

    #[test]
    fn support_and_disabled_checks_match_js_0275() {
        assert!(is_font_weight_supported("Poppins", "500"));
        assert!(!is_font_weight_supported("Inter", "500"));
        assert!(is_font_weight_supported("Inter", "600"));
        assert!(is_font_style_supported("Inter", true));
        assert!(!is_font_style_supported("Kalam", true));
        assert!(!is_font_weight_supported("Lora", "300"));
        assert!(is_font_style_supported("Lora", true));
        assert!(!is_font_weight_supported("BebasNeue", "600"));
        assert!(!is_font_style_supported("BebasNeue", true));
        assert!(!is_font_weight_supported("OrelegaOne", "600"));
        assert!(!is_font_style_supported("OrelegaOne", true));

        let orelega_regular = ElementTypography::new("OrelegaOne", "400", "normal");
        assert!(is_font_weight_style_disabled(&orelega_regular));
        let orelega_semibold = ElementTypography::new("OrelegaOne", "600", "normal");
        assert!(!is_font_weight_style_disabled(&orelega_semibold));
        let inter_regular = ElementTypography::new("Inter", "400", "normal");
        assert!(!is_font_weight_style_disabled(&inter_regular));

        assert_eq!(
            weight_style_label("Semibold", false, Locale::En).as_ref(),
            "Semibold"
        );
        assert_eq!(
            weight_style_label("Semibold", true, Locale::En).as_ref(),
            "Semibold Italic"
        );
    }
}
