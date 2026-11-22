//! `Create linked doc` title dialog (BlockSuite `0.27.5` `promptDocTitle`): a centered card
//! with a title, a message, one input with the `Untitled` placeholder, and `Cancel` /
//! `Confirm`. Confirming writes the content into the new document. Cancelling writes nothing.

use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, Window, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

const DIALOG_WIDTH: f32 = 400.0;
const DIALOG_PAD: f32 = 20.0;
const TITLE_HEIGHT: f32 = 24.0;
const MESSAGE_HEIGHT: f32 = 20.0;
const FIELD_HEIGHT: f32 = 32.0;
const BUTTON_HEIGHT: f32 = 28.0;
const BUTTON_WIDTH: f32 = 72.0;
const ROW_GAP: f32 = 12.0;

/// Title that the new linked document gets in the document data when the dialog input is
/// blank.
pub const UNTITLED_DOC_TITLE: &str = "Untitled";

/// Content that `Create linked doc` moves into a new document once its title is confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkedDocSource {
    /// Page blocks with their subtrees, in document order.
    Blocks(Vec<String>),
    /// One Edgeless note (`Turn into linked doc`).
    Note(String),
    /// Edgeless blocks and surface elements (`Create linked doc`).
    Elements(Vec<String>),
}

impl Overlays {
    /// Open the title dialog for `source`, with `autofill` as the initial title.
    /// `anchor_block_id` is a block of the source that the open prompt follows.
    pub fn open_linked_doc_title_prompt(
        &mut self,
        anchor_block_id: String,
        source: LinkedDocSource,
        autofill: String,
        now_ms: f64,
    ) {
        self.open_single_line_prompt(
            anchor_block_id,
            BookmarkPromptKind::LinkedDocTitle { source },
            autofill,
            now_ms,
        );
    }

    /// The open `Create linked doc` title dialog, if any.
    pub fn linked_doc_title_prompt(&self) -> Option<&BookmarkPrompt> {
        self.bookmark_prompt()
            .filter(|prompt| matches!(prompt.kind, BookmarkPromptKind::LinkedDocTitle { .. }))
    }

    /// Whether the title dialog is open or still fading out.
    pub fn linked_doc_title_prompt_painted(&self) -> bool {
        self.bookmark
            .as_ref()
            .is_some_and(|prompt| matches!(prompt.kind, BookmarkPromptKind::LinkedDocTitle { .. }))
    }

    /// Render the title dialog centered in the popover viewport of `scene`.
    pub fn render_linked_doc_title_prompt<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        let prompt = self
            .bookmark
            .as_mut()
            .filter(|prompt| matches!(prompt.kind, BookmarkPromptKind::LinkedDocTitle { .. }))?;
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
        let locale = scene.locale;
        let viewport = scene.popover_viewport();
        let width = DIALOG_WIDTH
            .min(viewport.w - 2.0 * POPOVER_EDGE_MARGIN)
            .max(200.0)
            .floor();
        let height = 2.0 * DIALOG_PAD
            + TITLE_HEIGHT
            + MESSAGE_HEIGHT
            + FIELD_HEIGHT
            + BUTTON_HEIGHT
            + 3.0 * ROW_GAP;
        let rect = FlowRect::new(
            (viewport.x + (viewport.w - width) * 0.5).round(),
            (viewport.y + ((viewport.h - height) * 0.4).max(POPOVER_EDGE_MARGIN)).round(),
            width,
            height,
        );
        prompt.rect = Some(rect);
        let field_width = width - 2.0 * DIALOG_PAD;
        let field_y = rect.y + DIALOG_PAD + TITLE_HEIGHT + MESSAGE_HEIGHT + 2.0 * ROW_GAP;
        prompt.input.bounds = Some(FlowRect::new(
            rect.x + DIALOG_PAD,
            field_y,
            field_width,
            FIELD_HEIGHT,
        ));

        let shown: ui::SharedString = prompt.input.text().into();
        let inner_height = FIELD_HEIGHT - 2.0;
        let caret_height = 15.0;
        let inner = paint_single_line_input_inner(
            &prompt.input,
            &shown,
            SingleLineInputSpec {
                text_room: (field_width - 20.0).max(16.0),
                inner_height,
                caret_height,
                caret_top: ((inner_height - caret_height) * 0.5).round(),
                placeholder: Key::EditorCommonUntitled.t(locale),
                focused: true,
            },
            palette,
            window,
        );
        let field = div()
            .w(px(field_width))
            .h(px(FIELD_HEIGHT))
            .px(px(10.0))
            .rounded(px(6.0))
            .bg(palette.background)
            .border_1()
            .border_color(palette.brand)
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

        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .w(px(BUTTON_WIDTH))
                .h(px(BUTTON_HEIGHT))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .font_weight(FontWeight::MEDIUM)
                .child(label)
        };
        let hover_bg = palette.hover;
        let brand_hover = palette.brand.opacity(0.88);
        let cancel_label = Key::EditorCommonCancel.t(locale);
        let confirm_label = Key::EditorCommonConfirm.t(locale);
        let mut cancel = button("linked_doc_title_cancel", cancel_label)
            .border_1()
            .border_color(palette.border)
            .text_color(palette.text_primary)
            .snapshot(
                ui::snap_id!("overlay.bookmark_prompt.cancel"),
                Some(ui::snap_id!("overlay.bookmark_prompt")),
            )
            .snapshot_text(cancel_label);
        let mut confirm = button("linked_doc_title_confirm", confirm_label)
            .bg(palette.brand)
            .text_color(palette.on_accent)
            .snapshot(
                ui::snap_id!("overlay.bookmark_prompt.apply"),
                Some(ui::snap_id!("overlay.bookmark_prompt")),
            )
            .snapshot_text(confirm_label);
        if interactive {
            cancel = cancel
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::CloseBookmarkPrompt));
            confirm = confirm
                .cursor_pointer()
                .hover(move |s| s.bg(brand_hover))
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::BookmarkApply));
        }

        let mut card = place(rect)
            .id("linked-doc-title-prompt")
            .flex()
            .flex_col()
            .gap(px(ROW_GAP))
            .p(px(DIALOG_PAD))
            .rounded(px(12.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-overlay-shadow").into())
            .opacity(progress)
            .snapshot(
                ui::snap_id!("overlay.bookmark_prompt"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive)
            .child(
                div()
                    .h(px(TITLE_HEIGHT))
                    .text_size(px(TYPOGRAPHY.font_base_px))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child(Key::EditorCommonCreateLinkedDoc.t(locale)),
            )
            .child(
                div()
                    .h(px(MESSAGE_HEIGHT))
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .text_color(palette.text_secondary)
                    .child(Key::EditorLinkedDocTitlePromptMessage.t(locale)),
            )
            .child(field)
            .child(
                div()
                    .h(px(BUTTON_HEIGHT))
                    .flex()
                    .gap(px(8.0))
                    .child(div().flex_1())
                    .child(cancel)
                    .child(confirm),
            );
        if interactive {
            card = card
                .occlude()
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                    OverlayEvent::CloseBookmarkPrompt
                }));
        }
        Some(card.into_any_element())
    }
}
