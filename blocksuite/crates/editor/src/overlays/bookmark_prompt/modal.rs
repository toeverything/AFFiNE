//! Centered dialog for creating a bookmark or embed card.

use super::*;
use crate::i18n::{Key, Locale};

/// `embed-card-modal/styles.ts`: a `305px` card with `12px` padding and row gap.
const MODAL_WIDTH: f32 = 305.0;
const MODAL_PAD: f32 = 12.0;
const MODAL_GAP: f32 = 12.0;
const MODAL_TITLE_H: f32 = 26.0;
const MODAL_DESCRIPTION_LINE_H: f32 = 24.0;
/// `12px` text on a `20px` line, `4px` vertical padding, and a `1px` border.
const MODAL_CONTROL_H: f32 = 30.0;

/// Title and description of the `EmbedCardCreateModal` that a Slash or toolbar link entry
/// opens (`bookmark/configs/slash-menu.ts` and each `embed-*-block/configs/slash-menu.ts`).
pub(super) fn embed_card_modal_text(
    kind: &BookmarkPromptKind,
    locale: Locale,
) -> Option<(&'static str, &'static str)> {
    let (title, description) = match kind {
        BookmarkPromptKind::BookmarkUrl { .. } => (
            Key::EditorBookmarkPromptLinks.t(locale),
            Key::EditorBookmarkPromptLinksDescription,
        ),
        BookmarkPromptKind::EmbedUrl { kind, .. } => match kind {
            SlashEmbedKind::Youtube => ("YouTube", Key::EditorBookmarkPromptYoutubeDescription),
            SlashEmbedKind::Figma => ("Figma", Key::EditorBookmarkPromptFigmaDescription),
            SlashEmbedKind::Loom => ("Loom", Key::EditorBookmarkPromptLoomDescription),
            SlashEmbedKind::Github => ("GitHub", Key::EditorBookmarkPromptGithubDescription),
            SlashEmbedKind::Iframe => return None,
        },
        _ => return None,
    };
    Some((title, description.t(locale)))
}

impl Overlays {
    /// BlockSuite `EmbedCardCreateModal`: a centered card (title, description, a link input, and
    /// `Confirm`) over a transparent mask. A press on the mask or `Escape` closes it without a
    /// write; `Confirm` stays disabled until the input holds a usable link.
    pub(super) fn render_embed_card_create_modal<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        use crate::block_flow::{InlineAlign, InlineBaseline, InlineStyle, layout_inline};

        let prompt = self.bookmark.as_mut()?;
        let (title, description) = embed_card_modal_text(&prompt.kind, scene.locale)?;
        prompt.rect = None;
        let progress = prompt.presence.progress(now_ms);
        if prompt.presence.closing && progress <= 0.0 {
            self.bookmark = None;
            return None;
        }
        if prompt.presence.in_flight(now_ms) {
            window.request_animation_frame();
        }
        let interactive = !prompt.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let mut viewport = scene.popover_viewport();
        viewport.h += viewport.y;
        viewport.y = 0.0;
        let width = MODAL_WIDTH
            .min(viewport.w - 2.0 * POPOVER_EDGE_MARGIN)
            .max(24.0)
            .floor();
        let inner_w = (width - 2.0 * MODAL_PAD - 1.0).max(1.0);
        let description_style =
            InlineStyle::new(crate::theme::FONT_SANS, 15.0, 500.0, palette.text_primary);
        let description_h = layout_inline(
            description,
            &description_style,
            inner_w,
            MODAL_DESCRIPTION_LINE_H,
            InlineBaseline::Of(&description_style),
            InlineAlign::Left,
            window,
        )
        .height()
        .max(MODAL_DESCRIPTION_LINE_H)
        .ceil();
        let height = 2.0 * MODAL_PAD
            + 1.0
            + MODAL_TITLE_H
            + description_h
            + 2.0 * MODAL_CONTROL_H
            + 3.0 * MODAL_GAP;
        let rect = FlowRect::new(
            (viewport.x + (viewport.w - width) * 0.5).round(),
            (viewport.y + (viewport.h - height) * 0.5)
                .max(viewport.y + POPOVER_EDGE_MARGIN)
                .round(),
            width,
            height,
        );
        prompt.rect = Some(rect);
        let field_y = rect.y + 0.5 + MODAL_PAD + MODAL_TITLE_H + description_h + 2.0 * MODAL_GAP;
        prompt.input.bounds = Some(FlowRect::new(
            rect.x + 0.5 + MODAL_PAD,
            field_y,
            inner_w,
            MODAL_CONTROL_H,
        ));
        let valid = prompt_http_url(&prompt.input.text()).is_some();
        let shown: ui::SharedString = prompt.input.text().into();
        let inner_height = MODAL_CONTROL_H - 2.0;
        let caret_height = 15.0;
        let inner = paint_single_line_input_inner(
            &prompt.input,
            &shown,
            SingleLineInputSpec {
                text_room: (inner_w - 22.0).max(16.0),
                inner_height,
                caret_height,
                caret_top: ((inner_height - caret_height) * 0.5).round(),
                placeholder: Key::EditorBookmarkPromptModalPlaceholder.t(scene.locale),
                focused: true,
            },
            &Palette {
                placeholder: palette.text_secondary,
                ..*palette
            },
            window,
        );
        let var = |name: &str, fallback| palette.theme.css_var(name).unwrap_or(fallback);
        let field = div()
            .w(px(inner_w))
            .h(px(MODAL_CONTROL_H))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(palette.background)
            .border_1()
            .border_color(var("--affine-blue-700", palette.brand))
            .shadow(palette.theme.shadows("--affine-active-shadow").into())
            .flex()
            .items_center()
            .overflow_hidden()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .snapshot(
                ui::snap_id!("overlay.bookmark_prompt.input"),
                Some(ui::snap_id!("overlay.bookmark_prompt")),
            )
            .snapshot_focused(true)
            .snapshot_text(shown)
            .child(inner);
        let mut confirm = div()
            .id("embed_card_modal_confirm")
            .flex_none()
            .h(px(MODAL_CONTROL_H))
            .px(px(18.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(var("--affine-black-10", palette.border))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .snapshot(
                ui::snap_id!("overlay.bookmark_prompt.apply"),
                Some(ui::snap_id!("overlay.bookmark_prompt")),
            )
            .snapshot_focused(valid)
            .snapshot_text(Key::EditorCommonConfirm.t(scene.locale))
            .child(Key::EditorCommonConfirm.t(scene.locale));
        confirm = if valid {
            confirm
                .bg(palette.brand)
                .text_color(var("--affine-pure-white", palette.on_accent))
        } else {
            confirm.text_color(var("--affine-text-disable-color", palette.placeholder))
        };
        if interactive && valid {
            confirm = confirm
                .cursor_pointer()
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::BookmarkApply));
        }
        let card = place(rect)
            .id("embed-card-create-modal")
            .rounded(px(8.0))
            .bg(chrome_panel_bg(palette))
            .border(px(0.5))
            .border_color(chrome_border_color(palette))
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .line_height(px(20.0))
            .text_color(palette.text_primary)
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.bookmark_prompt"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive)
            .when(interactive, |el| {
                el.occlude()
                    .on_mouse_down(ui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            });
        let contents = div()
            .flex()
            .flex_col()
            .gap(px(MODAL_GAP))
            .p(px(MODAL_PAD))
            .child(
                div()
                    .h(px(MODAL_TITLE_H))
                    .text_size(px(18.0))
                    .line_height(px(MODAL_TITLE_H))
                    .font_weight(FontWeight::SEMIBOLD)
                    .snapshot(
                        ui::snap_id!("overlay.bookmark_prompt.title"),
                        Some(ui::snap_id!("overlay.bookmark_prompt")),
                    )
                    .snapshot_text(title)
                    .child(title),
            )
            .child(
                div()
                    .w(px(inner_w))
                    .h(px(description_h))
                    .text_size(px(15.0))
                    .line_height(px(MODAL_DESCRIPTION_LINE_H))
                    .font_weight(FontWeight::MEDIUM)
                    .snapshot(
                        ui::snap_id!("overlay.bookmark_prompt.description"),
                        Some(ui::snap_id!("overlay.bookmark_prompt")),
                    )
                    .snapshot_text(description)
                    .child(description),
            )
            .child(field)
            .child(div().flex().child(div().flex_1()).child(confirm));
        // `.embed-card-modal-mask`: transparent, covers the viewport, and closes on a press.
        let mut mask = place(FlowRect::new(0.0, 0.0, scene.window.0, scene.window.1))
            .id("embed-card-create-modal-mask");
        if interactive {
            mask = mask.occlude().on_mouse_down(
                ui::MouseButton::Left,
                emit(cx, |_: &MouseDownEvent| OverlayEvent::CloseBookmarkPrompt),
            );
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .child(mask)
                .child(card.child(contents))
                .into_any_element(),
        )
    }
}
