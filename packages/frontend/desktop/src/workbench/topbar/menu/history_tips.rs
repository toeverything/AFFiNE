//! The `Version history needs AFFiNE Sync` dialog that `View history version` opens in a local
//! workspace, as the `0.27.5` `HistoryTipsModal` on an `OverlayModal`.

use std::{cell::Cell, sync::LazyLock};

use affine_i18n::Key;
use ui::{
    AnyElement, App, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use ui_tokens::{Rgba, TYPOGRAPHY, ThemeMode};

use super::{DesktopPalette, DesktopShellView, DocTarget, HeaderOverlay, OverlayKind};
use crate::{theme_color, theme_shadow, theme_tokens_for};

/// The `OverlayModal` width and the size of its top image.
const WIDTH: f32 = 400.0;
const ART_HEIGHT: f32 = 220.0;

/// The top image of the dialog. Each `{name}` stands for the theme color `cssVar(name)`.
const ART: &str = include_str!("history_tips.svg");
static LIGHT_ART: LazyLock<String> = LazyLock::new(|| themed_art(ThemeMode::Light));
static DARK_ART: LazyLock<String> = LazyLock::new(|| themed_art(ThemeMode::Dark));

fn themed_art(mode: ThemeMode) -> String {
    let tokens = theme_tokens_for(mode);
    let mut parts = ART.split('{');
    let mut out = String::from(parts.next().unwrap_or_default());
    for part in parts {
        let (name, rest) = part.split_once('}').unwrap_or((part, ""));
        let mut var = String::from("--affine-");
        for ch in name.chars() {
            if ch.is_ascii_uppercase() {
                var.push('-');
            }
            var.push(ch.to_ascii_lowercase());
        }
        let Rgba { r, g, b, a } = tokens.color(&var).unwrap_or(Rgba::new(0, 0, 0, 0));
        out.push_str(&format!("rgba({r},{g},{b},{})", f32::from(a) / 255.0));
        out.push_str(rest);
    }
    out
}

struct TipsArt(ThemeMode);

impl RenderOnce for TipsArt {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let svg = match self.0 {
            ThemeMode::Light => LIGHT_ART.as_str(),
            ThemeMode::Dark => DARK_ART.as_str(),
        };
        let image =
            ui_kit::polychrome_svg::svg_render_image_sized(svg, WIDTH, ART_HEIGHT, window, app);
        div()
            .snapshot(
                ui::snap_id!("desktop.header.history_tips.art"),
                Some(ui::snap_id!("desktop.header.history_tips")),
            )
            .w(px(WIDTH))
            .h(px(ART_HEIGHT))
            .flex_shrink(0.0)
            .children(image.map(|image| ui::img(image).size_full()))
    }
}

pub(super) struct HistoryTips {
    cancel: FocusHandle,
    confirm: FocusHandle,
    focus_on_open: Cell<bool>,
}

impl HeaderOverlay {
    pub(super) fn history_tips(target: DocTarget, cx: &Context<DesktopShellView>) -> Self {
        Self {
            target,
            kind: OverlayKind::HistoryTips(HistoryTips {
                cancel: cx.focus_handle(),
                confirm: cx.focus_handle(),
                focus_on_open: Cell::new(true),
            }),
        }
    }
}

impl DesktopShellView {
    /// The confirm button closes the dialog and starts the move of the workspace to the cloud.
    fn confirm_history_tips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let can_enable_cloud = self.state.store.can_enable_cloud()
            && self.header_overlay.as_ref().is_some_and(|overlay| {
                matches!(overlay.kind, OverlayKind::HistoryTips(_)) && overlay.is_current(self)
            });
        self.close_header_overlay(window, cx);
        if can_enable_cloud {
            self.open_enable_cloud(cx);
        }
    }

    /// `Tab` moves between the two buttons, and `Enter` or `Space` presses the focused one.
    fn capture_history_tips_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(OverlayKind::HistoryTips(tips)) = self.header_overlay.as_ref().map(|o| &o.kind)
        else {
            return;
        };
        let (cancel, confirm) = (tips.cancel.clone(), tips.confirm.clone());
        let modifiers = &event.keystroke.modifiers;
        match event.keystroke.key.as_str() {
            "tab" if modifiers.number_of_modifiers() == u8::from(modifiers.shift) => {
                let next = if cancel.is_focused(window) {
                    &confirm
                } else {
                    &cancel
                };
                window.focus(next, cx);
            }
            "enter" | "space" | " " if !modifiers.modified() && !event.is_held => {
                if confirm.is_focused(window) {
                    self.confirm_history_tips(window, cx);
                } else if cancel.is_focused(window) {
                    self.close_header_overlay(window, cx);
                } else {
                    return;
                }
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

impl HistoryTips {
    pub(super) fn render(
        &self,
        shell: &DesktopShellView,
        (width, height): (f32, f32),
        palette: DesktopPalette,
        cx: &mut Context<DesktopShellView>,
    ) -> AnyElement {
        if self.focus_on_open.replace(false) {
            // Radix focuses the first button of the dialog, `Cancel`, once it mounts.
            let (entity, cancel, scope) = (
                cx.entity_id(),
                self.cancel.clone(),
                shell.header_focus.clone(),
            );
            cx.defer(move |app| {
                let _ = app.with_window(entity, |window, app| {
                    if scope.contains(&cancel, window) {
                        window.focus(&cancel, app);
                    }
                });
            });
        }
        let theme = shell.state.theme;
        let locale = shell.state.locale();
        let tokens = theme_tokens_for(theme);
        let token = |name, fallback| theme_color(tokens, name, fallback);
        let panel_bg = token(
            "--affine-background-overlay-panel-color",
            tokens.background_overlay_panel,
        );
        let border = token(
            "--affine-v2-layer-insideBorder-blackBorder",
            Rgba::new(0, 0, 0, 26),
        );
        let secondary = token(
            "--affine-v2-button-secondary",
            Rgba::new(255, 255, 255, 255),
        );
        let primary = token("--affine-v2-button-primary", Rgba::new(30, 150, 235, 255));
        let ring = token(
            "--affine-v2-layer-insideBorder-primaryBorder",
            Rgba::new(30, 150, 235, 255),
        );
        let ring = move |style: ui::StyleRefinement| {
            style.shadow(
                [ui::BoxShadow::new(px(0.0), px(0.0), ring).spread_radius(px(1.0))]
                    .into_iter()
                    .collect(),
            )
        };
        let surface = panel_bg.blend(secondary);
        let button = |id: &'static str, label: &'static str, focus: &FocusHandle| {
            div()
                .id(id)
                .snapshot(
                    ui::snap_id!("{id}"),
                    Some(ui::snap_id!("desktop.header.history_tips")),
                )
                .snapshot_text(label)
                .track_focus(focus)
                .tab_index(0)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .justify_center()
                .h(px(28.0))
                .px(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(border)
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .line_height(px(20.0))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .focus(ring)
                .child(label)
        };
        let cancel = button(
            "desktop.header.history_tips.cancel",
            Key::ShellWorkbenchCancel.t(locale),
            &self.cancel,
        )
        .bg(surface)
        .text_color(palette.text_primary)
        .hover(move |style| style.bg(surface.blend(palette.hover_overlay)))
        .on_click(cx.listener(|shell, _, window, cx| shell.close_header_overlay(window, cx)));
        let confirm = button(
            "desktop.header.history_tips.confirm",
            Key::DocHistoryTipsConfirm.t(locale),
            &self.confirm,
        )
        .bg(primary)
        .text_color(ui::white())
        .hover(move |style| style.bg(primary.blend(palette.hover_overlay)))
        .on_click(cx.listener(|shell, _, window, cx| shell.confirm_history_tips(window, cx)));
        let title: SharedString = Key::DocHistoryTipsTitle.t(locale).into();
        let description = Key::DocHistoryTipsDescription.t(locale);
        let mut footer = div()
            .flex()
            .gap(px(20.0))
            .px(px(24.0))
            .py(px(20.0))
            .child(cancel)
            .child(confirm);
        footer.style().justify_content = Some(ui::JustifyContent::FlexEnd);
        let mut card = div()
            .id("desktop.header.history_tips")
            .snapshot(
                ui::snap_id!("desktop.header.history_tips"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .snapshot_text(title.clone())
            .track_focus(&shell.header_focus)
            .capture_key_down(cx.listener(DesktopShellView::capture_history_tips_key))
            .w(px((width - 20.0).clamp(0.0, WIDTH)))
            .overflow_hidden()
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .bg(panel_bg)
            .shadow(theme_shadow(theme, "--affine-menu-shadow"))
            .text_color(palette.text_primary)
            .occlude()
            .child(ui::ViewElement::new(TipsArt(theme)))
            .child(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.header.history_tips.title"),
                        Some(ui::snap_id!("desktop.header.history_tips")),
                    )
                    .snapshot_text(title.clone())
                    .pt(px(20.0))
                    .px(px(24.0))
                    .pb(px(8.0))
                    .text_size(px(TYPOGRAPHY.font_h6_px))
                    .line_height(px(26.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .snapshot(
                        ui::snap_id!("desktop.header.history_tips.description"),
                        Some(ui::snap_id!("desktop.header.history_tips")),
                    )
                    .snapshot_text(description)
                    .px(px(24.0))
                    .pb(px(8.0))
                    .text_size(px(TYPOGRAPHY.font_base_px))
                    .line_height(px(24.0))
                    .child(description),
            )
            .child(footer);
        card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());

        // The `OverlayModal` mask is `white80`, which the dark theme turns to black.
        let mask = div()
            .id("desktop.header.history_tips.backdrop")
            .snapshot(
                ui::snap_id!("desktop.header.history_tips.backdrop"),
                Some(ui::snap_id!("desktop.shell.root")),
            )
            .absolute()
            .inset_0()
            .occlude()
            .bg(token("--affine-white-80", Rgba::new(255, 255, 255, 204)));
        let mask = crate::confirm_modal::backdrop_press(mask).into_any_element();
        let card = card.into_any_element();
        let modal = crate::motion::modal_enter_layer(
            "header-history-tips",
            ui_kit::motion::MODAL_FADE_SCALE,
            move |mask_style, card_style, _, _| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mask_style.wrap(mask, crate::motion::OverlayTransform::MASK_FADE))
                    .child(card_style.wrap(card, crate::motion::OverlayTransform::MODAL_FADE_SCALE))
                    .into_any_element()
            },
        );
        let shell = cx.entity();
        ui_kit::dismiss_layer(
            "desktop.header.history_tips.layer",
            modal,
            move |window, app| {
                shell.update(app, |shell, cx| shell.close_header_overlay(window, cx));
            },
        )
        .blocking(true)
        .restore_focus(false)
        .into_any_element()
    }
}
