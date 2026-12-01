//! `DocIconPicker` above the title (`doc-icon-picker.tsx`).

use std::hash::{DefaultHasher, Hash, Hasher};

use affine_client::domain::CivilDate;
use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Styled,
    WeakEntity, div, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::{ThemeMode, icons};

use super::{HeaderTarget, KeyedPageSlot, PageHeaderOverlayKind, emoji_font};
use crate::{
    doc_store::{DesktopDocMeta, ExplorerIconData},
    playground_theme_for, theme_color, theme_tokens_for,
    workbench::DesktopShellView,
};

const ICON_SIZE: f32 = 64.0;
const GLYPH_SIZE: f32 = 60.0;
const ADD_ICON_HEIGHT: f32 = 28.0;
/// Padding below the icon. The title has no top padding of its own.
const BOTTOM_PADDING: f32 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DocFallbackIcon {
    Page,
    Edgeless,
    Yesterday,
    Today,
    Tomorrow,
}

impl DocFallbackIcon {
    pub(crate) fn journal(date: &str, today: Option<&str>) -> Self {
        let days = CivilDate::parse(date).zip(today.and_then(CivilDate::parse));
        match days.map(|(day, today)| day.cmp(&today)) {
            Some(std::cmp::Ordering::Less) => Self::Yesterday,
            Some(std::cmp::Ordering::Greater) => Self::Tomorrow,
            _ => Self::Today,
        }
    }

    pub(crate) fn from_doc(doc: &DesktopDocMeta, today: &str) -> Self {
        match doc.journal_date.as_deref() {
            Some(date) => Self::journal(date, Some(today)),
            None if doc.default_mode == DocMode::Edgeless => Self::Edgeless,
            None => Self::Page,
        }
    }

    pub(crate) fn icon_svg(self) -> &'static [u8] {
        match self {
            Self::Page => icons::PAGE,
            Self::Edgeless => icons::EDGELESS,
            Self::Yesterday => icons::YESTERDAY,
            Self::Today => icons::TODAY,
            Self::Tomorrow => icons::TOMORROW,
        }
        .svg
        .as_bytes()
    }
}

struct DocIconSnapshot {
    icon: Option<ExplorerIconData>,
    theme: ThemeMode,
    add_icon_label: &'static str,
}

fn content_key(
    target: &HeaderTarget,
    icon: Option<&ExplorerIconData>,
    theme: ThemeMode,
    locale: Locale,
    add_icon_label: &'static str,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    (
        target.pane_idx,
        target.pane_id,
        target.tab_id,
        target.doc_id.as_str(),
        target.readonly,
        theme == ThemeMode::Dark,
        locale,
        add_icon_label,
    )
        .hash(&mut hasher);
    match icon {
        None => 0u8.hash(&mut hasher),
        Some(ExplorerIconData::Emoji(emoji)) => {
            1u8.hash(&mut hasher);
            emoji.hash(&mut hasher);
        }
        Some(ExplorerIconData::AffineIcon { name, color }) => {
            2u8.hash(&mut hasher);
            name.hash(&mut hasher);
            color.hash(&mut hasher);
        }
        Some(ExplorerIconData::Other(value)) => {
            3u8.hash(&mut hasher);
            value.to_string().hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Reserve space for an icon or an enabled Add icon control.
pub(super) fn slot(
    target: &HeaderTarget,
    shell: &DesktopShellView,
    cx: &Context<DesktopShellView>,
) -> Option<KeyedPageSlot> {
    let icon = shell.state.store.doc_icon(&target.doc_id);
    let height = match (
        icon.is_some(),
        !target.readonly && shell.state.editor_settings.display_add_icon,
    ) {
        (true, _) => ICON_SIZE,
        (false, true) => ADD_ICON_HEIGHT,
        (false, false) => return None,
    };
    let theme = shell.state.theme;
    let locale = shell.state.locale();
    let add_icon_label = Key::DocPageHeaderAddIcon.t(locale);
    let content = content_key(target, icon.as_ref(), theme, locale, add_icon_label);
    let snapshot = DocIconSnapshot {
        icon,
        theme,
        add_icon_label,
    };
    Some(target.slot(
        height + BOTTOM_PADDING,
        content,
        cx,
        move |target, shell| render(target, &snapshot, shell),
    ))
}

fn render(
    target: &HeaderTarget,
    snapshot: &DocIconSnapshot,
    shell: &WeakEntity<DesktopShellView>,
) -> AnyElement {
    let content = match &snapshot.icon {
        Some(icon) => render_icon(target, snapshot.theme, icon, shell),
        None => render_add_icon(target, snapshot.theme, snapshot.add_icon_label, shell),
    };
    div()
        .flex()
        .pb(px(BOTTOM_PADDING))
        .child(content)
        .into_any_element()
}

/// Render a custom [`ExplorerIconData`] (`Emoji` or `AffineIcon`) with emoji font fallback
/// inside a `box_px` square. Returns `None` for unrecognized payloads (`Other`).
pub(crate) fn custom_icon_element(
    icon: &ExplorerIconData,
    box_px: f32,
    glyph_px: f32,
    fallback_color: ui::Hsla,
    theme: ui_tokens::ThemeMode,
) -> Option<AnyElement> {
    let glyph = custom_icon_glyph(icon, glyph_px, fallback_color, theme)?;
    Some(
        div()
            .size(px(box_px))
            .flex_shrink(0.0)
            .flex()
            .items_center()
            .justify_center()
            .child(glyph)
            .into_any_element(),
    )
}

/// Render `custom` when recognized (`Emoji` or `AffineIcon`), else the fallback SVG `fallback_svg`.
pub(crate) fn doc_icon_or_svg(
    custom: Option<&ExplorerIconData>,
    fallback_svg: &'static [u8],
    box_px: f32,
    glyph_px: f32,
    fallback_color: ui::Hsla,
    theme: ui_tokens::ThemeMode,
) -> AnyElement {
    custom
        .and_then(|c| custom_icon_element(c, box_px, glyph_px, fallback_color, theme))
        .unwrap_or_else(|| {
            svg()
                .data(fallback_svg)
                .size(px(box_px))
                .flex_shrink(0.0)
                .text_color(fallback_color)
                .into_any_element()
        })
}

/// Same as [`doc_icon_or_svg`], deriving color and light/dark mode from `palette`.
pub(crate) fn doc_icon_or_palette(
    custom: Option<&ExplorerIconData>,
    fallback_svg: &'static [u8],
    box_px: f32,
    glyph_px: f32,
    palette: crate::DesktopPalette,
) -> AnyElement {
    let mode = if palette.bg_canvas.l < 0.5 {
        ui_tokens::ThemeMode::Dark
    } else {
        ui_tokens::ThemeMode::Light
    };
    doc_icon_or_svg(
        custom,
        fallback_svg,
        box_px,
        glyph_px,
        palette.text_secondary,
        mode,
    )
}

fn custom_icon_glyph(
    icon: &ExplorerIconData,
    glyph_px: f32,
    fallback_color: ui::Hsla,
    theme: ui_tokens::ThemeMode,
) -> Option<AnyElement> {
    match icon {
        ExplorerIconData::Emoji(emoji) => Some(
            div()
                .font(emoji_font())
                .text_size(px(glyph_px))
                .line_height(px(glyph_px))
                .child(emoji.clone())
                .into_any_element(),
        ),
        ExplorerIconData::AffineIcon { name, color } => {
            let icon_def = icons::icon_by_name(&format!("{name}Icon")).unwrap_or(&icons::PAGE);
            Some(
                svg()
                    .data(icon_def.svg.as_bytes())
                    .size(px(glyph_px))
                    .text_color(
                        playground_theme_for(theme)
                            .css_color(color)
                            .unwrap_or(fallback_color),
                    )
                    .into_any_element(),
            )
        }
        ExplorerIconData::Other(_) => None,
    }
}

fn render_icon(
    target: &HeaderTarget,
    theme: ThemeMode,
    icon: &ExplorerIconData,
    shell: &WeakEntity<DesktopShellView>,
) -> AnyElement {
    let glyph = custom_icon_glyph(icon, GLYPH_SIZE, target.palette.text_secondary, theme)
        .unwrap_or_else(|| {
            svg()
                .data(icons::PAGE.svg.as_bytes())
                .size(px(GLYPH_SIZE))
                .text_color(target.palette.text_secondary)
                .into_any_element()
        });
    let label = icon.display_glyph().unwrap_or_default().to_owned();
    if target.readonly {
        div()
            .snapshot(
                target.snapshot("icon"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .snapshot_text(label)
            .size(px(ICON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .child(glyph)
            .into_any_element()
    } else {
        target
            .picker_trigger(
                target.element_id("page_header.icon"),
                target.snapshot("icon"),
                PageHeaderOverlayKind::Icon,
                shell,
            )
            .snapshot_text(label)
            .size(px(ICON_SIZE))
            .justify_center()
            .rounded(px(8.0))
            .child(glyph)
            .into_any_element()
    }
}

fn render_add_icon(
    target: &HeaderTarget,
    theme: ThemeMode,
    add_icon_label: &'static str,
    shell: &WeakEntity<DesktopShellView>,
) -> AnyElement {
    let tokens = theme_tokens_for(theme);
    target
        .picker_trigger(
            target.element_id("page_header.add_icon"),
            target.snapshot("add_icon"),
            PageHeaderOverlayKind::Icon,
            shell,
        )
        .snapshot_text(add_icon_label)
        .h(px(ADD_ICON_HEIGHT))
        .px(px(4.0))
        .gap(px(4.0))
        .rounded(px(8.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme_color(
            tokens,
            "--affine-v2-text-secondary",
            tokens.text_secondary,
        ))
        .child(
            svg()
                .data(icons::SMILE_SOLID.svg.as_bytes())
                .size(px(16.0))
                .text_color(theme_color(
                    tokens,
                    "--affine-v2-icon-secondary",
                    tokens.text_secondary,
                )),
        )
        .child(add_icon_label)
        .into_any_element()
}

#[cfg(test)]
mod custom_icon_tests {
    use ui::px;

    use super::*;

    #[test]
    fn journal_icons_compare_calendar_days_across_year_boundaries() {
        for (date, today, icon) in [
            ("2026-12-31", "2027-01-01", icons::YESTERDAY),
            ("2027-01-01", "2027-01-01", icons::TODAY),
            ("2027-01-02", "2027-01-01", icons::TOMORROW),
            ("2027-01-02", "2027-01-02", icons::TODAY),
            ("2027-01-02", "2027-01-03", icons::YESTERDAY),
            ("2027-02-30", "2027-01-01", icons::TODAY),
        ] {
            assert_eq!(
                DocFallbackIcon::journal(date, Some(today)).icon_svg(),
                icon.svg.as_bytes(),
                "{date} vs {today}",
            );
        }
    }

    #[test]
    fn custom_doc_icon_renders_emoji_with_fallbacks_and_affine_icon_or_falls_back() {
        let font = super::emoji_font();
        assert_eq!(
            font.fallbacks.as_ref(),
            Some(&blocksuite_editor::default_font_fallbacks())
        );
        let color: ui::Hsla = ui::rgb(0x445566).into();
        assert!(
            custom_icon_element(
                &ExplorerIconData::emoji("🚀"),
                18.0,
                16.0,
                color,
                ui_tokens::ThemeMode::Light,
            )
            .is_some()
        );
        assert!(
            custom_icon_element(
                &ExplorerIconData::AffineIcon {
                    name: "Heart".into(),
                    color: "--affine-palette-shape-orange".into(),
                },
                18.0,
                16.0,
                color,
                ui_tokens::ThemeMode::Light,
            )
            .is_some()
        );
        assert!(
            custom_icon_element(
                &ExplorerIconData::Other(serde_json::json!({ "type": "unknown" })),
                18.0,
                16.0,
                color,
                ui_tokens::ThemeMode::Light,
            )
            .is_none()
        );
        let _ = px(18.0);
    }
}
