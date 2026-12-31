//! Host-wired link preview reload for `affine:bookmark` and external embed blocks.

use std::rc::Rc;

use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::read::{BlockContent, ExternalEmbedKind};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::{PlaygroundMode, PlaygroundView};

/// Metadata returned by the host's link preview service for a bookmark or external embed URL.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkPreviewResult {
    pub title: Option<String>,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub image: Option<String>,
}

/// Writable prop schema for a link-previewable block, matching JS `0.27.5` block models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkPreviewWriteSchema {
    /// `affine:bookmark`: `title`, `description`, `image`, `icon`.
    Bookmark,
    /// `youtube` / `github` / `loom`: `title`, `description`, `image` (no `icon`).
    RichEmbed,
    /// `iframe` / `web`: `title`, `description` (no `image`, no `icon`).
    BasicIframe,
}

impl LinkPreviewResult {
    /// True when none of the fields writable by `schema` carries non-empty text.
    fn is_empty_for(&self, schema: LinkPreviewWriteSchema) -> bool {
        let non_empty =
            |value: &Option<String>| value.as_deref().is_some_and(|text| !text.trim().is_empty());
        match schema {
            LinkPreviewWriteSchema::Bookmark => {
                !non_empty(&self.title)
                    && !non_empty(&self.description)
                    && !non_empty(&self.icon)
                    && !non_empty(&self.image)
            }
            LinkPreviewWriteSchema::RichEmbed => {
                !non_empty(&self.title) && !non_empty(&self.description) && !non_empty(&self.image)
            }
            LinkPreviewWriteSchema::BasicIframe => {
                !non_empty(&self.title) && !non_empty(&self.description)
            }
        }
    }
}

/// Completion callback passed to [`LinkPreviewHandler`] once the preview request finishes.
pub type LinkPreviewCompletion = Box<dyn FnOnce(Result<LinkPreviewResult, String>, &mut ui::App)>;

/// Host callback that fetches link preview metadata for a URL without blocking the UI thread.
pub type LinkPreviewHandler = Rc<dyn Fn(String, LinkPreviewCompletion, &mut ui::App)>;

fn normalize_field(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

fn schema_for_content(content: &BlockContent) -> Option<(String, LinkPreviewWriteSchema)> {
    match content {
        BlockContent::Bookmark { url, .. } if !url.trim().is_empty() => {
            Some((url.clone(), LinkPreviewWriteSchema::Bookmark))
        }
        BlockContent::ExternalEmbed { kind, url, .. } if !url.trim().is_empty() => match kind {
            ExternalEmbedKind::Youtube | ExternalEmbedKind::Github | ExternalEmbedKind::Loom => {
                Some((url.clone(), LinkPreviewWriteSchema::RichEmbed))
            }
            ExternalEmbedKind::Iframe | ExternalEmbedKind::Web => {
                Some((url.clone(), LinkPreviewWriteSchema::BasicIframe))
            }
            ExternalEmbedKind::Figma | ExternalEmbedKind::Html => None,
        },
        _ => None,
    }
}

impl PlaygroundView {
    /// Attach or clear the host callback that resolves link preview metadata for `Reload`.
    pub fn set_link_preview_handler(&mut self, handler: Option<LinkPreviewHandler>) {
        self.on_link_preview = handler;
    }

    /// Whether a link preview reload is currently in flight for `block_id`.
    pub fn is_link_preview_reloading(&self, block_id: &str) -> bool {
        self.reloading_link_previews.contains_key(block_id)
    }

    /// Lock check covering `block_id` itself, any Surface Group directly containing it,
    /// and every ancestor block up to the root (including an enclosing `affine:note` and
    /// any Surface Group containing that note).
    pub(super) fn is_block_in_locked_subtree(&self, block_id: &str) -> bool {
        if self.is_note_locked(block_id) {
            return true;
        }
        let Some(root) = self.snapshot.as_deref().and_then(|snap| snap.root.as_ref()) else {
            return false;
        };
        let mut cur = block_id;
        while let Some((parent, _)) = super::find_parent(root, cur) {
            if self.is_note_locked(&parent.id) {
                return true;
            }
            cur = &parent.id;
        }
        false
    }

    /// Trigger a link preview reload for a `Bookmark` or `ExternalEmbed` block.
    pub(crate) fn reload_link_preview_block(&mut self, block_id: &str, cx: &mut Context<Self>) {
        self.overlays.close_block_submenu();
        self.edgeless.authoring.open_sub_menu = None;

        let readonly = match self.mode {
            PlaygroundMode::Page => self.page_readonly,
            PlaygroundMode::Edgeless => self.edgeless_readonly,
        };
        if readonly || self.is_block_in_locked_subtree(block_id) {
            cx.notify();
            return;
        }
        let Some((url, schema)) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.block(block_id))
            .and_then(|node| schema_for_content(&node.content))
        else {
            // Includes JS 0.27.5 `embed-figma-block.ts:26` intentional no-op (`refreshData = () => {}`),
            // `ExternalEmbedKind::Html`, and empty URLs: 0 HTTP, 0 toast, 0 CRDT write.
            cx.notify();
            return;
        };

        let Some(handler) = self.on_link_preview.clone() else {
            self.show_timed_context_toast(Key::EditorCommonLinkPreviewFailed.t(self.locale), cx);
            cx.notify();
            return;
        };

        self.link_preview_seq = self.link_preview_seq.wrapping_add(1);
        let seq = self.link_preview_seq;
        self.reloading_link_previews
            .insert(block_id.to_owned(), seq);
        let orig_page_id = self.page_id.clone();
        let orig_doc_epoch = self.doc_epoch;
        let expected_url = url.clone();
        let block_id_owned = block_id.to_owned();
        let view = cx.weak_entity();
        cx.notify();

        let completion: LinkPreviewCompletion = Box::new(move |result, app| {
            // Defer so synchronous host rejections (e.g. offline/unwired ports) never
            // re-entrantly update `PlaygroundView` while it is already borrowed.
            app.defer(move |app| {
                let _ = view.update(app, |view, cx| {
                    view.finish_link_preview_reload(
                        &block_id_owned,
                        seq,
                        orig_page_id.as_deref(),
                        orig_doc_epoch,
                        &expected_url,
                        schema,
                        result,
                        cx,
                    );
                });
            });
        });
        handler(url, completion, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_link_preview_reload(
        &mut self,
        block_id: &str,
        seq: u64,
        orig_page_id: Option<&str>,
        orig_doc_epoch: u64,
        expected_url: &str,
        schema: LinkPreviewWriteSchema,
        result: Result<LinkPreviewResult, String>,
        cx: &mut Context<Self>,
    ) {
        if self.reloading_link_previews.get(block_id).copied() != Some(seq) {
            return;
        }
        self.reloading_link_previews.remove(block_id);

        let readonly = match self.mode {
            PlaygroundMode::Page => self.page_readonly,
            PlaygroundMode::Edgeless => self.edgeless_readonly,
        };
        if readonly
            || self.is_block_in_locked_subtree(block_id)
            || self.page_id.as_deref() != orig_page_id
            || self.doc_epoch != orig_doc_epoch
        {
            cx.notify();
            return;
        }

        let still_matches = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.block(block_id))
            .and_then(|node| schema_for_content(&node.content))
            .is_some_and(|(url, cur_schema)| url == expected_url && cur_schema == schema);
        if !still_matches {
            cx.notify();
            return;
        }

        let preview = match result {
            Ok(preview) if !preview.is_empty_for(schema) => preview,
            Ok(_) | Err(_) => {
                self.show_timed_context_toast(
                    Key::EditorCommonLinkPreviewFailed.t(self.locale),
                    cx,
                );
                cx.notify();
                return;
            }
        };

        let title = normalize_field(preview.title);
        let description = normalize_field(preview.description);
        let icon = normalize_field(preview.icon);
        let image = normalize_field(preview.image);

        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let Ok(page) = self.page_mut() else {
            cx.notify();
            return;
        };
        let _ = page.stop_capturing();
        let commit = match page.structural_edit(now, |page| {
            let mut props: Vec<(&'static str, Option<String>)> =
                vec![("prop:title", title), ("prop:description", description)];
            match schema {
                LinkPreviewWriteSchema::Bookmark => {
                    props.push(("prop:image", image));
                    props.push(("prop:icon", icon));
                }
                LinkPreviewWriteSchema::RichEmbed => {
                    props.push(("prop:image", image));
                }
                LinkPreviewWriteSchema::BasicIframe => {}
            }
            for (key, value) in props {
                page.set_block_prop(
                    block_id,
                    key,
                    SessionValue::Any(value.map_or(Any::Null, Any::String)),
                    now,
                )?;
            }
            Ok(())
        }) {
            Ok(commit) => commit,
            Err(error) => {
                eprintln!("link preview reload writeback: {error}");
                None
            }
        };
        if commit.is_some()
            && let Some(before) = before
        {
            let _ = page.set_undo_selection_snapshot(before);
        }
        let _ = page.stop_capturing();
        self.editor.last_typing = None;
        if self.mode == PlaygroundMode::Edgeless {
            if let Some(commit) = commit {
                self.did_edgeless_doc_commit(commit, cx);
            } else {
                cx.notify();
            }
        } else {
            self.did_edit_in(commit, None, None, cx);
            self.editor.reveal = false;
        }
    }
}
