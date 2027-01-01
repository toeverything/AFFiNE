use blocksuite_playground_doc::read::ExternalEmbedKind;
use ui::{
    AnyElement, ClickEvent, Context, FontWeight, MouseDownEvent, Window, div, prelude::*, px,
};

use crate::{
    block_flow::FlowRect,
    i18n::Key,
    theme::{Palette, TYPOGRAPHY},
};

use super::*;

mod modal;
use modal::embed_card_modal_text;

const BOOKMARK_FIELD_WIDTH: f32 = 220.0;
const BOOKMARK_APPLY_WIDTH: f32 = 56.0;
const BOOKMARK_CANCEL_WIDTH: f32 = 56.0;
const BOOKMARK_PAD: f32 = 6.0;
const BOOKMARK_GAP: f32 = 4.0;
fn prompt_http_url(raw: &str) -> Option<String> {
    if raw.trim().starts_with('/') {
        return None;
    }
    let url = normalize_url(raw);
    (url.starts_with("http://") || url.starts_with("https://")).then_some(url)
}

/// Mode of the single-line block prompt (`Bookmark` URL creation/edit, `Embed` URL, or `@reference` alias).
#[derive(Clone, Debug, PartialEq)]
pub enum BookmarkPromptKind {
    CardAlias(super::CardAliasEdit),
    /// Insert an `affine:bookmark` card after `block_id` (optionally replacing an empty
    /// Slash-trigger paragraph).
    BookmarkUrl {
        remove_empty_block: bool,
    },
    /// Insert a link card based on the submitted URL.
    EmbedUrl {
        kind: SlashEmbedKind,
        remove_empty_block: bool,
    },
    /// Update `prop:url` on an existing bookmark.
    BookmarkEdit {
        initial_url: String,
    },
    /// Set the link on a newly inserted iframe.
    IframeUrl,
    AttachmentName {
        initial: String,
    },
    /// Edit custom display alias (`reference.title`) on an inline `@reference` chip.
    ReferenceAlias {
        anchor: InlineAnchor,
        initial: String,
    },
    /// Title of the new document that `Create linked doc` moves `source` into.
    LinkedDocTitle {
        source: LinkedDocSource,
    },
}

/// Floating single-line prompt for `Bookmark`/`Embed` URL insertion and `@reference` alias editing.
/// Cancelling (`Escape`, `Cancel`, outside press, or empty/invalid URL) writes zero blocks.
#[derive(Clone, Debug, PartialEq)]
pub struct BookmarkPrompt {
    pub block_id: String,
    pub kind: BookmarkPromptKind,
    pub input: LinkBar,
    pub(super) presence: Presence,
    pub(super) rect: Option<FlowRect>,
}

impl Overlays {
    /// Active bookmark URL or caption prompt, if open (not closing).
    pub fn bookmark_prompt(&self) -> Option<&BookmarkPrompt> {
        self.bookmark.as_ref().filter(|p| !p.presence.closing)
    }

    /// Mutable access to the open bookmark URL or caption prompt.
    pub fn bookmark_prompt_mut(&mut self) -> Option<&mut BookmarkPrompt> {
        self.bookmark.as_mut().filter(|p| !p.presence.closing)
    }

    /// Open and focus the bookmark URL prompt anchored to `block_id`.
    pub fn open_bookmark_prompt(&mut self, block_id: String, now_ms: f64) {
        self.open_bookmark_prompt_with(block_id, false, now_ms);
    }

    /// Open and focus the bookmark URL prompt anchored to `block_id`, optionally removing
    /// `block_id` when it is an empty Slash-trigger paragraph once confirmed.
    pub fn open_bookmark_prompt_with(
        &mut self,
        block_id: String,
        remove_empty_block: bool,
        now_ms: f64,
    ) {
        self.open_single_line_prompt(
            block_id,
            BookmarkPromptKind::BookmarkUrl { remove_empty_block },
            String::new(),
            now_ms,
        );
    }

    /// Open and focus the external embed URL prompt anchored to `block_id`.
    pub fn open_embed_prompt_with(
        &mut self,
        block_id: String,
        kind: SlashEmbedKind,
        remove_empty_block: bool,
        now_ms: f64,
    ) {
        self.open_single_line_prompt(
            block_id,
            BookmarkPromptKind::EmbedUrl {
                kind,
                remove_empty_block,
            },
            String::new(),
            now_ms,
        );
    }

    /// Open the URL field on a newly inserted iframe block.
    pub fn open_iframe_url_prompt(&mut self, block_id: String, now_ms: f64) {
        self.open_single_line_prompt(
            block_id,
            BookmarkPromptKind::IframeUrl,
            String::new(),
            now_ms,
        );
    }

    /// Open and focus the URL editor for an existing `affine:bookmark` block.
    pub fn open_bookmark_edit_prompt(
        &mut self,
        block_id: String,
        initial_url: String,
        now_ms: f64,
    ) {
        let seed = initial_url.clone();
        self.open_single_line_prompt(
            block_id,
            BookmarkPromptKind::BookmarkEdit { initial_url },
            seed,
            now_ms,
        );
    }

    pub fn open_attachment_name_prompt(&mut self, block_id: String, name: String, now_ms: f64) {
        self.open_single_line_prompt(
            block_id,
            BookmarkPromptKind::AttachmentName {
                initial: name.clone(),
            },
            name,
            now_ms,
        );
    }

    /// Open and focus the custom alias editor for an inline `@reference` chip.
    pub fn open_reference_alias_prompt(
        &mut self,
        block_id: String,
        anchor: InlineAnchor,
        initial: String,
        now_ms: f64,
    ) {
        let seed = initial.clone();
        self.open_single_line_prompt(
            block_id,
            BookmarkPromptKind::ReferenceAlias { anchor, initial },
            seed,
            now_ms,
        );
    }

    pub(super) fn open_single_line_prompt(
        &mut self,
        block_id: String,
        kind: BookmarkPromptKind,
        initial_text: String,
        now_ms: f64,
    ) {
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_field();
        self.close_equation_editor_at(now_ms);
        let presence = match self.bookmark.take() {
            Some(existing) => existing.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        let mut input = LinkBar::new(initial_text);
        let end = input.text().encode_utf16().count();
        input.input.select(end..end);
        self.bookmark = Some(BookmarkPrompt {
            block_id,
            kind,
            input,
            presence,
            rect: None,
        });
    }

    /// Close the bookmark URL prompt immediately without inserting a block.
    pub fn close_bookmark_prompt(&mut self) {
        self.bookmark = None;
    }

    /// Dismiss the bookmark URL prompt with a fade-out transition (zero document writes).
    pub fn close_bookmark_prompt_at(&mut self, now_ms: f64) -> bool {
        match self.bookmark_prompt_mut() {
            Some(prompt) => {
                prompt.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn apply_bookmark(&mut self, now_ms: f64, effects: &mut OverlayEffects) {
        let Some(prompt) = self.bookmark_prompt_mut() else {
            return;
        };
        let raw = prompt.input.clone().into_committed_text();
        let block_id = prompt.block_id.clone();
        match &prompt.kind {
            BookmarkPromptKind::CardAlias(edit) => {
                if !Self::save_card_alias(prompt, edit, effects) {
                    return;
                }
            }
            // `EmbedCardCreateModal` stays open on a link it cannot use, and promotes
            // embeddable URLs (GitHub / YouTube / Figma / Loom) to their embed block flavour
            // matching `0.27.5` `embed-card-create-modal.ts:36-57`.
            BookmarkPromptKind::BookmarkUrl { remove_empty_block }
            | BookmarkPromptKind::EmbedUrl {
                remove_empty_block, ..
            } => {
                let Some(url) = prompt_http_url(&raw) else {
                    return;
                };
                let remove_empty_block = *remove_empty_block;
                let kind =
                    match card_embed_kind_for_url(&url).or_else(|| embed_view_kind_for_url(&url)) {
                        Some(ExternalEmbedKind::Github) => Some(SlashEmbedKind::Github),
                        Some(ExternalEmbedKind::Youtube) => Some(SlashEmbedKind::Youtube),
                        Some(ExternalEmbedKind::Figma) => Some(SlashEmbedKind::Figma),
                        Some(ExternalEmbedKind::Loom) => Some(SlashEmbedKind::Loom),
                        _ => None,
                    };
                if let Some(kind) = kind {
                    effects.embed_insert = Some((block_id, kind, url, remove_empty_block));
                } else {
                    effects.edits.push(DocEdit::Bookmark {
                        block_id,
                        url,
                        remove_empty_block,
                    });
                }
            }
            BookmarkPromptKind::AttachmentName { initial } => {
                let name = raw.trim();
                if !name.is_empty() && name != initial {
                    effects.edits.push(DocEdit::SetProp {
                        block_id,
                        key: "prop:name",
                        value: y_octo::Any::String(name.to_owned()),
                    });
                }
            }
            BookmarkPromptKind::BookmarkEdit { .. } | BookmarkPromptKind::IframeUrl => {
                if let Some(url) = prompt_http_url(&raw)
                    && !matches!(&prompt.kind, BookmarkPromptKind::BookmarkEdit { initial_url } if *initial_url == url)
                {
                    effects.edits.push(DocEdit::SetProp {
                        block_id,
                        key: "prop:url",
                        value: y_octo::Any::String(url),
                    });
                }
            }
            BookmarkPromptKind::LinkedDocTitle { source } => {
                let title = raw.trim();
                effects.edits.push(DocEdit::CreateLinkedDoc {
                    source: source.clone(),
                    title: if title.is_empty() {
                        UNTITLED_DOC_TITLE.to_owned()
                    } else {
                        title.to_owned()
                    },
                });
            }
            BookmarkPromptKind::ReferenceAlias { anchor, initial } => {
                let trimmed = raw.trim().to_string();
                if trimmed != *initial {
                    effects.edits.push(DocEdit::SetReferenceAlias {
                        anchor: anchor.clone(),
                        alias: (!trimmed.is_empty()).then_some(trimmed),
                    });
                }
            }
        }
        if let Some(prompt) = self.bookmark_prompt_mut() {
            prompt.presence.close(now_ms);
        }
        effects.redraw = true;
    }

    pub(super) fn render_bookmark<V: OverlayHost>(
        &mut self,
        scene: &OverlayScene<'_>,
        palette: &Palette,
        now_ms: f64,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Option<AnyElement> {
        if self
            .bookmark
            .as_ref()
            .is_some_and(|prompt| matches!(prompt.kind, BookmarkPromptKind::LinkedDocTitle { .. }))
        {
            return self.render_linked_doc_title_prompt(scene, palette, now_ms, window, cx);
        }
        if self
            .bookmark
            .as_ref()
            .is_some_and(|p| matches!(p.kind, BookmarkPromptKind::CardAlias(_)))
        {
            return self.render_card_alias_prompt(scene, None, palette, now_ms, window, cx);
        }
        if self
            .bookmark
            .as_ref()
            .is_some_and(|p| embed_card_modal_text(&p.kind, scene.locale).is_some())
        {
            return self.render_embed_card_create_modal(scene, palette, now_ms, window, cx);
        }
        let prompt = self.bookmark.as_mut()?;
        prompt.rect = None;
        let progress = prompt.presence.progress(now_ms);
        if prompt.presence.closing && progress <= 0.0 {
            return None;
        }
        let interactive = !prompt.presence.closing;
        let progress = if interactive {
            progress.max(0.01)
        } else {
            progress
        };
        let anchor_world = scene.layout.block(&prompt.block_id).map(|b| b.rect())?;
        if !scene.page_viewport().intersects(&anchor_world) {
            return None;
        }
        let anchor = scene.world_to_screen(&anchor_world);
        let viewport = scene.popover_viewport();
        let max_w = (viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(200.0);
        let desired_w = BOOKMARK_FIELD_WIDTH
            + BOOKMARK_APPLY_WIDTH
            + BOOKMARK_CANCEL_WIDTH
            + 2.0 * BOOKMARK_GAP
            + 2.0 * BOOKMARK_PAD
            + 2.0;
        let width = desired_w.min(max_w).floor();
        let field_width = (width
            - 2.0 * BOOKMARK_PAD
            - 2.0
            - 2.0 * BOOKMARK_GAP
            - BOOKMARK_APPLY_WIDTH
            - BOOKMARK_CANCEL_WIDTH)
            .max(84.0);
        let height = TOOLBAR_BUTTON + 2.0 * BOOKMARK_PAD + 2.0;
        let placed = place_popover(
            anchor,
            (width, height),
            viewport,
            Placement::BelowStart,
            scene.direction,
            POPOVER_GAP,
            POPOVER_EDGE_MARGIN,
        );
        prompt.rect = Some(placed.rect);
        prompt.input.bounds = Some(FlowRect::new(
            placed.rect.x + BOOKMARK_PAD + 1.0,
            placed.rect.y + BOOKMARK_PAD + 1.0,
            field_width,
            TOOLBAR_BUTTON,
        ));

        let shown: ui::SharedString = prompt.input.text().into();
        let (placeholder, snap_root, snap_input, snap_apply, snap_cancel) = match &prompt.kind {
            BookmarkPromptKind::BookmarkUrl { .. }
            | BookmarkPromptKind::BookmarkEdit { .. }
            | BookmarkPromptKind::LinkedDocTitle { .. } => (
                Key::EditorBookmarkPromptLinkPlaceholder.t(scene.locale),
                "overlay.bookmark_prompt",
                "overlay.bookmark_prompt.input",
                "overlay.bookmark_prompt.apply",
                "overlay.bookmark_prompt.cancel",
            ),
            BookmarkPromptKind::CardAlias(_) => return None,
            BookmarkPromptKind::IframeUrl => (
                SlashEmbedKind::Iframe.placeholder(),
                "overlay.bookmark_prompt",
                "overlay.bookmark_prompt.input",
                "overlay.bookmark_prompt.apply",
                "overlay.bookmark_prompt.cancel",
            ),
            BookmarkPromptKind::EmbedUrl { kind, .. } => (
                kind.placeholder(),
                "overlay.bookmark_prompt",
                "overlay.bookmark_prompt.input",
                "overlay.bookmark_prompt.apply",
                "overlay.bookmark_prompt.cancel",
            ),
            BookmarkPromptKind::AttachmentName { .. } => (
                Key::EditorBookmarkPromptFileName.t(scene.locale),
                "overlay.attachment_name_prompt",
                "overlay.attachment_name_prompt.input",
                "overlay.attachment_name_prompt.apply",
                "overlay.attachment_name_prompt.cancel",
            ),
            BookmarkPromptKind::ReferenceAlias { .. } => (
                Key::EditorBookmarkPromptCustomAlias.t(scene.locale),
                "overlay.reference_alias_prompt",
                "overlay.reference_alias_prompt.input",
                "overlay.reference_alias_prompt.apply",
                "overlay.reference_alias_prompt.cancel",
            ),
        };
        let text_room = (field_width - 16.0).max(16.0);
        let inner_height = TOOLBAR_BUTTON - 2.0;
        let caret_height = 15.0;
        let caret_top = ((inner_height - caret_height) * 0.5).round();
        let inner = paint_single_line_input_inner(
            &prompt.input,
            &shown,
            SingleLineInputSpec {
                text_room,
                inner_height,
                caret_height,
                caret_top,
                placeholder,
                focused: true,
            },
            palette,
            window,
        );

        let field = div()
            .flex_none()
            .w(px(field_width))
            .h(px(TOOLBAR_BUTTON))
            .px(px(8.0))
            .rounded(px(4.0))
            .bg(palette.background)
            .border_1()
            .border_color(palette.brand)
            .flex()
            .items_center()
            .overflow_hidden()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .snapshot(
                ui::snap_id!("{snap_input}"),
                Some(ui::snap_id!("{snap_root}")),
            )
            .snapshot_focused(true)
            .snapshot_text(shown)
            .child(inner);

        let mut apply = div()
            .id("bookmark_apply")
            .flex_none()
            .w(px(BOOKMARK_APPLY_WIDTH))
            .h(px(TOOLBAR_BUTTON))
            .rounded(px(4.0))
            .bg(palette.brand)
            .text_color(palette.on_accent)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
            .snapshot(
                ui::snap_id!("{snap_apply}"),
                Some(ui::snap_id!("{snap_root}")),
            )
            .snapshot_text(Key::EditorCommonApply.t(scene.locale))
            .child(Key::EditorCommonApply.t(scene.locale));

        let hover_bg = palette.hover;
        let mut cancel = div()
            .id("bookmark_cancel")
            .flex_none()
            .w(px(BOOKMARK_CANCEL_WIDTH))
            .h(px(TOOLBAR_BUTTON))
            .rounded(px(4.0))
            .text_color(palette.text_secondary)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(TYPOGRAPHY.font_xs_px))
            .font_weight(FontWeight::MEDIUM)
            .snapshot(
                ui::snap_id!("{snap_cancel}"),
                Some(ui::snap_id!("{snap_root}")),
            )
            .snapshot_text(Key::EditorCommonCancel.t(scene.locale))
            .child(Key::EditorCommonCancel.t(scene.locale));

        let brand_hover = palette.brand.opacity(0.88);
        if interactive {
            apply = apply
                .cursor_pointer()
                .hover(move |s| s.bg(brand_hover))
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::BookmarkApply));
            cancel = cancel
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(emit(cx, |_: &ClickEvent| OverlayEvent::CloseBookmarkPrompt));
        }

        let mut root = place(placed.rect)
            .id("bookmark-prompt")
            .flex()
            .items_center()
            .gap(px(BOOKMARK_GAP))
            .p(px(BOOKMARK_PAD))
            .rounded(px(8.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(palette.theme.shadows("--affine-toolbar-shadow").into())
            .opacity(progress)
            .snapshot(
                ui::snap_id!("{snap_root}"),
                Some(ui::snap_id!("root.canvas")),
            )
            .snapshot_focused(interactive)
            .child(field)
            .child(apply)
            .child(cancel);
        if interactive {
            root = root
                .occlude()
                .on_mouse_down_out(emit(cx, |_: &MouseDownEvent| {
                    OverlayEvent::CloseBookmarkPrompt
                }));
        }
        Some(root.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmark_url_prompt_promotes_embeddable_urls_and_keeps_plain_bookmarks() {
        for (url, expected_kind) in [
            (
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                Some(SlashEmbedKind::Youtube),
            ),
            (
                "https://github.com/toeverything/AFFiNE/issues/1196",
                Some(SlashEmbedKind::Github),
            ),
            (
                "https://www.figma.com/file/abcdefghijklmnopqrstuv/Design",
                Some(SlashEmbedKind::Figma),
            ),
            (
                "https://www.loom.com/share/1234567890abcdef",
                Some(SlashEmbedKind::Loom),
            ),
            ("https://example.com/article", None),
        ] {
            let mut overlays = Overlays::new();
            overlays.open_bookmark_prompt("b-1".into(), 10.0);
            overlays
                .bookmark_prompt_mut()
                .expect("prompt")
                .input
                .replace(None, url);
            let mut effects = OverlayEffects::default();
            overlays.apply_bookmark(20.0, &mut effects);
            match expected_kind {
                Some(kind) => {
                    assert_eq!(
                        effects.embed_insert,
                        Some(("b-1".into(), kind, url.into(), false)),
                        "embeddable URL {url} must promote to {kind:?}"
                    );
                    assert!(effects.edits.is_empty());
                }
                None => {
                    assert!(effects.embed_insert.is_none());
                    assert_eq!(effects.edits.len(), 1);
                }
            }
        }
    }
}
