use ui::{
    AnyElement, App, ClickEvent, Div, ElementId, HighlightStyle, InteractiveElement, IntoElement,
    ParentElement, SnapshotId, Stateful, StatefulInteractiveElement, Styled, StyledText, Window,
    div, prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_kit::MotionPreset;
use ui_tokens::{TYPOGRAPHY, ThemeMode, icons};

use crate::{
    DesktopFlexExt as _, DesktopPalette,
    motion::{OverlayTransform, overlay_presence},
    theme_color, theme_shadow, theme_tokens_for,
    widgets::menu_item::{apply_menu_row_hover, menu_row_icon},
};

const MOTION: MotionPreset = MotionPreset {
    duration_ms: 200.0,
    curve: ui::MotionCurve::CubicBezier {
        x1: 0.42,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    },
};

pub(in crate::views_extra) struct FloatingToolbar {
    pub key: ElementId,
    pub selection: Option<usize>,
    pub snapshot: SnapshotId,
    pub count_snapshot: SnapshotId,
    pub parent: SnapshotId,
    pub locale: Locale,
    pub palette: DesktopPalette,
    pub theme: ThemeMode,
}

impl FloatingToolbar {
    pub fn render(
        self,
        window: &mut Window,
        app: &mut App,
        buttons: impl FnOnce(ToolbarButtons) -> (Stateful<Div>, Option<Stateful<Div>>, Stateful<Div>),
    ) -> Option<AnyElement> {
        self.render_with_count(
            window,
            app,
            |locale, count| affine_i18n::shell_selection_count(locale, &count),
            buttons,
        )
    }

    pub(super) fn render_with_count(
        self,
        window: &mut Window,
        app: &mut App,
        format_count: impl FnOnce(Locale, usize) -> String,
        buttons: impl FnOnce(ToolbarButtons) -> (Stateful<Div>, Option<Stateful<Div>>, Stateful<Div>),
    ) -> Option<AnyElement> {
        let frame = overlay_presence(self.key, self.selection, MOTION, window, app)?;
        let palette = self.palette;
        let tokens = theme_tokens_for(self.theme);
        let label = format_count(self.locale, frame.item);
        let digits = frame.item.to_string();
        let count = label.find(&digits).map(|start| {
            (
                start..start + digits.len(),
                HighlightStyle {
                    color: Some(palette.text_secondary),
                    ..HighlightStyle::default()
                },
            )
        });
        let number = StyledText::new(label.clone()).with_highlights(count);
        let (close, restore, delete) = buttons(ToolbarButtons {
            parent: self.parent.clone(),
            palette,
            icon_color: theme_color(tokens, "--affine-icon-color", tokens.text_secondary),
            accepts_input: frame.style.accepts_input,
            has_selection: frame.item > 0,
        });
        let mut surface = div()
            .id("selection-toolbar")
            .snapshot(self.snapshot, Some(self.parent.clone()))
            .flex()
            .items_center()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .shadow(theme_shadow(self.theme, "--affine-menu-shadow"))
            .when(frame.style.accepts_input, |bar| bar.occlude())
            .child(
                div()
                    .snapshot(self.count_snapshot, Some(self.parent))
                    .snapshot_text(label)
                    .flex()
                    .min_w_0()
                    .items_center()
                    .h(px(32.0))
                    .px(px(6.0))
                    .text_size(px(TYPOGRAPHY.font_base_px))
                    .line_height(px(TYPOGRAPHY.line_height_base_px))
                    .truncate()
                    .child(number),
            )
            .child(close)
            .child(
                div()
                    .w(px(1.0))
                    .h(px(24.0))
                    .flex_shrink(0.0)
                    .bg(theme_color(tokens, "--affine-divider-color", tokens.border)),
            )
            .children(restore)
            .child(delete);
        surface.style().max_size.width = Some(ui::relative(1.0).into());
        Some(
            div()
                .absolute()
                .bottom(px(26.0))
                .left_0()
                .right(px(0.0))
                .px(px(8.0))
                .flex()
                .justify_center()
                .child(frame.style.wrap(
                    surface.into_any_element(),
                    OverlayTransform {
                        scale_from: 0.95,
                        slide_y_px: 20.0,
                        slide_y_ratio: 0.0,
                    },
                ))
                .into_any_element(),
        )
    }
}

pub(in crate::views_extra) struct ToolbarButtons {
    parent: SnapshotId,
    palette: DesktopPalette,
    icon_color: ui::Hsla,
    accepts_input: bool,
    pub has_selection: bool,
}

impl ToolbarButtons {
    pub fn button(
        &self,
        (id, snapshot): (&'static str, SnapshotId),
        icon: icons::IconDef,
        enabled: bool,
        action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let danger = matches!(icon.name, "DeleteIcon" | "DeletePermanentlyIcon");
        let interactive = enabled && self.accepts_input;
        let icon_color = if enabled {
            self.icon_color
        } else {
            palette.text_muted
        };
        let button = div()
            .id(id)
            .snapshot(snapshot, Some(self.parent.clone()))
            .size(px(32.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .child(menu_row_icon(
                icon.svg.as_bytes(),
                TYPOGRAPHY.font_h5_px,
                icon_color,
                id,
                interactive && danger,
                palette,
            ));
        apply_menu_row_hover(button, id, interactive, danger, palette).when(interactive, |b| {
            b.tab_stop(true)
                .cursor_pointer()
                .focus_visible(move |s| s.bg(palette.hover_color))
                .on_click(action)
        })
    }
}
