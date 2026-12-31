mod media_insert;

pub(super) use blocksuite_playground_doc::read::{BlockContent, BlockNode};
pub(super) use ui::{Context, Window};

#[cfg(target_arch = "wasm32")]
pub(super) use crate::block_flow::EmbedCardState;
pub(super) use crate::{
    ImageResizeDrag, PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowLayout},
};

pub(super) use super::{
    AttachmentToolbarAction, BlockMenuAction, DocEdit, ImageResizeSide, ImageToolbarAction,
    InlineTargetEnd, OverlayEvent, external_drop::attachment_spec, find_parent, sha256_base64url,
};
pub(crate) use media_insert::is_bmp_header;
use media_insert::sniff_image_mime_and_ext;

impl PlaygroundView {
    pub(crate) fn active_mode_readonly(&self) -> bool {
        (self.mode == PlaygroundMode::Page && self.page_readonly)
            || (self.mode == PlaygroundMode::Edgeless && self.edgeless_readonly)
    }

    pub(super) fn toolbar_can_download(&self, attachment: Option<&BlockNode>) -> bool {
        match attachment.map(|node| &node.content) {
            Some(BlockContent::Attachment { source_id, .. }) => self.can_download_blob(source_id),
            _ => self.images.can_deliver_downloads(),
        }
    }

    /// Reset whole-block selection state (`block_selection`, anchor/focus, and return-caret state)
    /// without firing extra platform input notifications when a higher-level handler already owns them.
    pub(crate) fn clear_block_selection_fields(&mut self) {
        self.editor.block_selection.clear();
        self.editor.block_selection_anchor = None;
        self.editor.block_selection_focus = None;
        self.keep_keyboard_on_block_selection = false;
        self.block_selection_return_caret = None;
    }

    /// Scroll a code block sideways so the caret at world x `caret_x` stays in view.
    pub(crate) fn reveal_code_caret(&mut self, block_id: &str, caret_x: f32) {
        let Some(layout) = self.flow_layout() else {
            return;
        };
        if let Some(block) = layout.block(block_id)
            && let Some(code) = block.body.code_scroll
        {
            self.overlays
                .reveal_code_x(block_id, caret_x - block.x - code.area.x, code);
        }
    }

    pub(crate) fn sync_embeds_shielded(&mut self) {
        let embeds_shielded = self.page_find.is_some()
            || self.doc_panel_tab.is_some()
            || self.overlays.slash_menu().is_some()
            || self.overlays.linked_doc_menu().is_some()
            || self.overlays.linked_doc_date_picker().is_some()
            || self.overlays.equation_editor().is_some()
            || self.overlays.bookmark_prompt().is_some()
            || self.overlays.code_more_menu().is_some()
            || self.overlays.context_menu().is_some()
            || self.overlays.active_text_field().is_some()
            || self.overlays.dragged_block().is_some()
            || self.image_resize_drag.is_some()
            || self.scrollbar_drag.is_some()
            || self.audio.is_scrubbing()
            || self.editor.dragging
            || self.touch_selection_menu_open
            || self.pdf_viewer.is_open()
            || self.overlays.image_lightbox().is_some();
        if self.flow.embeds_shielded != embeds_shielded {
            self.flow.embeds_shielded = embeds_shielded;
            if self
                .flow
                .embed_states
                .values()
                .any(|state| *state == crate::block_flow::EmbedCardState::Active)
            {
                self.env_rev += 1;
            }
            #[cfg(target_arch = "wasm32")]
            crate::wasm_preview::sync_embed_shield(embeds_shielded);
        }
    }

    /// Block id of the currently focused or selected code block, if any, so its
    /// touch docked toolbar stays visible while editing or inspecting it (hidden while
    /// editing a caption in place).
    pub(crate) fn focused_code_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.caption_editor.is_some() {
            return None;
        }
        self.editor
            .selection
            .as_ref()
            .and_then(|sel| layout.block(&sel.focus.block_id))
            .filter(|b| matches!(b.body.kind, FlowKind::Code))
            .or_else(|| {
                self.editor
                    .block_selection
                    .iter()
                    .find_map(|id| layout.block(id))
                    .filter(|b| matches!(b.body.kind, FlowKind::Code))
            })
            .map(|b| b.block_id.as_str())
    }

    /// Block id of a singly selected `affine:code` block in Page mode, if any.
    pub(crate) fn selected_code_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Code))
            .map(|b| b.block_id.as_str())
    }

    /// Block id of a singly selected `affine:image` block in Page mode, if any.
    pub(crate) fn selected_image_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Image))
            .map(|b| b.block_id.as_str())
    }

    pub(crate) fn cancel_image_resize_drag(&mut self) {
        if self.image_resize_drag.take().is_some()
            || self.flow.image_resize_preview.take().is_some()
        {
            self.flow.image_resize_preview = None;
            self.env_rev += 1;
        }
    }

    pub(crate) fn update_image_resize_drag(
        &mut self,
        mx: f32,
        pressed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        const MIN_IMAGE_WIDTH: f32 = 50.0;
        let Some(drag) = self.image_resize_drag.as_mut() else {
            return false;
        };
        if !pressed {
            self.cancel_image_resize_drag();
            cx.notify();
            return false;
        }
        let dx = mx - drag.start_x;
        if dx.abs() >= 1.0 {
            drag.moved = true;
        }
        let delta_w = match (drag.align, drag.side) {
            (blocksuite_playground_doc::read::TextAlign::Center, ImageResizeSide::Right) => {
                2.0 * dx
            }
            (blocksuite_playground_doc::read::TextAlign::Center, ImageResizeSide::Left) => {
                -2.0 * dx
            }
            (_, ImageResizeSide::Right) => dx,
            (_, ImageResizeSide::Left) => -dx,
        };
        let min_w = MIN_IMAGE_WIDTH.min(drag.max_w);
        let new_w = (drag.start_w + delta_w).clamp(min_w, drag.max_w).round();
        let new_h = (new_w * drag.aspect).round().max(1.0);
        if (new_w, new_h) != (drag.preview_w, drag.preview_h) {
            drag.preview_w = new_w;
            drag.preview_h = new_h;
            self.flow.image_resize_preview = Some((drag.block_id.clone(), new_w, new_h));
            self.env_rev += 1;
            cx.notify();
        }
        true
    }

    pub(crate) fn finish_image_resize_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.image_resize_drag.take() else {
            return;
        };
        self.flow.image_resize_preview = None;
        self.env_rev += 1;
        let unchanged = (drag.preview_w - drag.start_w.round()).abs() < 0.5
            && (drag.preview_h - drag.start_h.round()).abs() < 0.5;
        if !drag.moved || unchanged || self.active_mode_readonly() {
            cx.notify();
            return;
        }
        let now = self.now_ms(cx) as u64;
        let before = self.selection_snapshot();
        let commit = self.page_mut().ok().and_then(|page| {
            let _ = page.stop_capturing();
            let c = page
                .set_image_size(
                    &drag.block_id,
                    f64::from(drag.preview_w),
                    f64::from(drag.preview_h),
                    now,
                )
                .ok()
                .flatten();
            if c.is_some()
                && let Some(before) = before
            {
                let _ = page.set_undo_selection_snapshot(before);
            }
            let _ = page.stop_capturing();
            c
        });
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.editor.reveal = false;
        self.set_block_selection(vec![drag.block_id], false, window, cx);
    }

    fn convert_image_to_card_view(
        &mut self,
        block_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> blocksuite_playground_doc::DocResult {
        use blocksuite_playground_doc::{DocError, schema::BlockSpec};

        if self.active_mode_readonly() {
            return Ok(());
        }
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| DocError::InvalidState("missing page".into()))?;
        let Some((parent, slot)) = snapshot
            .root
            .as_ref()
            .and_then(|root| find_parent(root, block_id))
        else {
            return Ok(());
        };
        let (source_id, caption) = match &parent.children[slot].content {
            BlockContent::Image {
                source_id, caption, ..
            } if !source_id.is_empty() => (source_id.clone(), caption.clone()),
            _ => return Ok(()),
        };
        let Some(bytes) = self.state.blobs.get(&source_id) else {
            return Ok(());
        };
        let (mime_type, ext) = sniff_image_mime_and_ext(bytes);
        let (size, mime_type) = (bytes.len() as i64, mime_type.to_string());
        let name = format!("image.{ext}");
        let parent_id = parent.id.clone();
        let fresh = self.fresh_block_id();
        let spec = BlockSpec::Attachment {
            name,
            size,
            mime_type,
            source_id,
            embed: false,
            caption,
        };
        let before = self.selection_snapshot();
        let now = self.now_ms(cx) as u64;
        let page = self.page_mut()?;
        page.stop_capturing()?;
        let commit = page.structural_edit(now, |page| {
            page.add_block(&fresh, spec, Some(&parent_id), Some(slot as u64 + 1), now)?;
            page.delete_block_subtree(&parent_id, block_id, now)?;
            Ok(())
        })?;
        if commit.is_some()
            && let Some(before) = before
        {
            page.set_undo_selection_snapshot(before)?;
        }
        page.stop_capturing()?;
        self.editor.last_typing = None;
        self.did_edit(commit, None, window, cx);
        self.editor.reveal = false;
        self.set_block_selection(vec![fresh], false, window, cx);
        Ok(())
    }

    /// Non-mutating check that `request_id` still matches the active, writable origin page & anchor.
    pub(crate) fn is_media_pick_request_valid(&self, request_id: u64) -> bool {
        if self.active_mode_readonly() {
            return false;
        }
        self.pending_media_pick.as_ref().is_some_and(|p| {
            p.request_id == request_id
                && p.page_id == self.page_id
                && self
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.block(&p.anchor.0))
                    .is_some()
        })
    }

    pub(crate) fn first_note_child_id(&self) -> Option<String> {
        let root = self.snapshot.as_ref()?.root.as_ref()?;
        let note = root
            .children
            .iter()
            .find(|c| matches!(c.content, BlockContent::Note { .. }))?;
        note.children.first().map(|c| c.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use blocksuite_playground_doc::{
        read::{BlockContent, ExternalEmbedKind},
        schema::BlockSpec,
    };
    use ui::{KeyDownEvent, Keystroke, Modifiers, PlatformInput};

    use crate::{
        DocPanelTab, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundTheme,
        PlaygroundView,
        block_flow::EmbedCardState,
        overlays::{
            OverlayEvent,
            tests::{Session, element, open_with_options},
        },
        room_client::DocState,
    };

    fn shield_page(block: Option<BlockSpec>) -> DocState {
        let mut state = DocState::new("embed-shield", 74).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Page", 1)
            .unwrap();
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        page.add_block(
            "root",
            BlockSpec::Page {
                title: "Page".into(),
            },
            None,
            None,
            1,
        )
        .unwrap();
        page.add_block(
            "note",
            BlockSpec::Note { xywh: None },
            Some("root"),
            None,
            2,
        )
        .unwrap();
        if let Some(block) = block {
            page.add_block("embed", block, Some("note"), None, 3)
                .unwrap();
        }
        state
    }

    fn html_card() -> BlockSpec {
        BlockSpec::ExternalEmbed {
            kind: ExternalEmbedKind::Html,
            url: String::new(),
            title: None,
            description: None,
            html: Some("<p>Card</p>".into()),
            caption: String::new(),
        }
    }

    fn open_find(session: &Session) {
        session
            .headless
            .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers {
                        platform: true,
                        ..Default::default()
                    },
                    key: "f".into(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            }));
    }

    fn iframe_visibility(view: &PlaygroundView) -> Vec<bool> {
        let (width, height) = view.window_size;
        view.reconcile_wasm_html_embeds(width, height - view.topbar_height());
        view.wasm_html_embed_mounts()
            .into_iter()
            .map(|(_, visible)| visible)
            .collect()
    }

    fn assert_embed_body_matches_state(session: &Session, expected: EmbedCardState) {
        session.app.update(|cx| {
            session
                .window
                .update(cx, |view, window, _| {
                    let saved = view.layout.take().unwrap();
                    let body = &saved.1.block("embed").unwrap().body;
                    let width = view.current_page_geometry(view.window_size.0).column_width;
                    let shielded = std::mem::replace(&mut view.flow.embeds_shielded, false);
                    view.flow.embed_states.insert("embed".into(), expected);
                    let explicit = view.ensure_layout(width, window).unwrap();
                    let same_body = Rc::ptr_eq(body, &explicit.block("embed").unwrap().body);
                    view.flow
                        .embed_states
                        .insert("embed".into(), EmbedCardState::Active);
                    view.flow.embeds_shielded = shielded;
                    view.layout = Some(saved);
                    assert!(same_body, "{expected:?}");
                })
                .unwrap();
        });
    }

    #[test]
    fn find_shield_reuses_warm_layout_without_active_cards() {
        for state in [
            None,
            Some(EmbedCardState::Idle),
            Some(EmbedCardState::Selected),
        ] {
            let session = open_with_options(1280, 800, PlaygroundOptions::default());
            session.view(|view, cx| {
                view.set_document(shield_page(state.map(|_| html_card())), cx);
                if let Some(state) = state {
                    view.flow.embed_states.insert("embed".into(), state);
                }
            });
            session.frame();
            let (rev, warm) = session.view(|view, _| (view.env_rev, view.flow_layout().unwrap()));
            for shielded in [true, false] {
                if shielded {
                    open_find(&session);
                } else {
                    session.key("escape");
                }
                let frame = session.frame();
                assert_eq!(
                    frame.elements.contains_key("overlay.page_find.query"),
                    shielded
                );
                session.view(|view, _| {
                    assert_eq!(view.flow.embeds_shielded, shielded, "{state:?}");
                    assert_eq!(view.env_rev, rev, "{state:?}");
                    assert!(Rc::ptr_eq(&warm, &view.flow_layout().unwrap()), "{state:?}");
                });
            }
        }
    }

    #[test]
    fn overlapping_shields_refresh_active_card_layout_and_visibility_at_the_edges() {
        let session = open_with_options(1280, 800, PlaygroundOptions::default());
        session.view(|view, cx| {
            view.set_document(shield_page(Some(html_card())), cx);
            view.flow
                .embed_states
                .insert("embed".into(), EmbedCardState::Active);
        });
        session.frame();
        let (rev, mut previous) = session.view(|view, _| {
            assert_eq!(iframe_visibility(view), [true]);
            (view.env_rev, view.flow_layout().unwrap())
        });
        assert_embed_body_matches_state(&session, EmbedCardState::Active);
        open_find(&session);
        for (find, panel, shielded, bumps) in [
            (true, None, true, 1),
            (true, Some(DocPanelTab::Outline), true, 1),
            (false, Some(DocPanelTab::Outline), true, 1),
            (false, None, false, 2),
        ] {
            session.view(|view, cx| view.set_doc_panel_tab(panel, cx));
            if !find && session.view(|view, _| view.page_find.is_some()) {
                session.app.update(|cx| {
                    session
                        .window
                        .update(cx, |view, window, cx| {
                            assert!(view.close_page_find(window, cx));
                        })
                        .unwrap();
                });
            }
            session.frame();
            let layout = session.view(|view, _| {
                assert_eq!(view.page_find.is_some(), find);
                assert_eq!(view.flow.embeds_shielded, shielded);
                assert_eq!(view.env_rev, rev + bumps);
                assert_eq!(
                    view.flow.embed_states.get("embed"),
                    Some(&EmbedCardState::Active)
                );
                assert_eq!(iframe_visibility(view), [!shielded]);
                view.flow_layout().unwrap()
            });
            assert_eq!(Rc::ptr_eq(&previous, &layout), panel.is_some());
            assert_embed_body_matches_state(
                &session,
                if shielded {
                    EmbedCardState::Shielded
                } else {
                    EmbedCardState::Active
                },
            );
            previous = layout;
        }
    }

    #[test]
    fn code_preview_visibility_obeys_first_frame_and_host_shields_without_active_cards() {
        let session = open_with_options(1280, 800, PlaygroundOptions::default());
        let rev = session.view(|view, cx| {
            view.set_document(
                shield_page(Some(BlockSpec::Code {
                    language: Some("html".into()),
                    text: "<main>\n<p>Preview</p>\n</main>".into(),
                    caption: String::new(),
                })),
                cx,
            );
            view.set_html_code_preview_active("embed", true, cx);
            view.set_doc_panel_tab(Some(DocPanelTab::Outline), cx);
            assert!(view.flow_layout().is_none());
            view.env_rev
        });
        for (local, host, visible) in [
            (true, false, false),
            (true, true, false),
            (false, true, false),
            (false, false, true),
        ] {
            session.view(|view, cx| {
                view.set_doc_panel_tab(local.then_some(DocPanelTab::Outline), cx);
                view.set_host_embeds_shielded(host, cx);
            });
            session.frame();
            session.view(|view, _| {
                assert!(view.flow.embed_states.is_empty());
                assert_eq!(view.flow.embeds_shielded, local);
                assert_eq!(view.host_embeds_shielded, host);
                assert_eq!(view.env_rev, rev);
                assert_eq!(iframe_visibility(view), [visible]);
            });
        }
    }

    fn open_empty_iframe(
        mode: PlaygroundMode,
        page_readonly: bool,
        edgeless_readonly: bool,
    ) -> Session {
        let session = open_with_options(
            1280,
            800,
            PlaygroundOptions {
                mode,
                theme: PlaygroundTheme::Light,
                page_readonly,
                edgeless_readonly,
                ..Default::default()
            },
        );
        let mut state = DocState::new("iframe-readonly-matrix", 73).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Iframe Matrix", 1)
            .unwrap();
        {
            let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
            for (id, spec, parent) in [
                (
                    "root",
                    BlockSpec::Page {
                        title: "Iframe Matrix".into(),
                    },
                    None,
                ),
                (
                    "n",
                    BlockSpec::Note {
                        xywh: Some("[0,0,800,600]".into()),
                    },
                    Some("root"),
                ),
                (
                    "iframe",
                    BlockSpec::ExternalEmbed {
                        kind: ExternalEmbedKind::Iframe,
                        url: String::new(),
                        title: None,
                        description: None,
                        html: None,
                        caption: String::new(),
                    },
                    Some("n"),
                ),
            ] {
                page.add_block(id, spec, parent, None, 2).unwrap();
            }
        }
        session.view(|v, cx| v.set_document(state, cx));
        session.settle();
        if mode == PlaygroundMode::Edgeless {
            let started = session.app.update(|cx| {
                session
                    .window
                    .update(cx, |v, w, cx| v.edgeless_begin_inline_edit("n", w, cx))
                    .unwrap()
            });
            assert_eq!(started, !edgeless_readonly);
            session.settle();
        }
        session
    }

    fn iframe_url(session: &Session) -> String {
        session.view(|v, _| {
            let snap = v.page_snapshot().unwrap();
            match &snap.block("iframe").unwrap().content {
                BlockContent::ExternalEmbed { kind, url, .. } => {
                    assert_eq!(*kind, ExternalEmbedKind::Iframe);
                    url.clone()
                }
                other => panic!("unexpected block content: {other:?}"),
            }
        })
    }

    #[test]
    fn empty_iframe_url_prompt_and_writeback_follow_active_mode_readonly_matrix() {
        for mode in [PlaygroundMode::Page, PlaygroundMode::Edgeless] {
            for (page_readonly, edgeless_readonly) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let expected_writable = match mode {
                    PlaygroundMode::Page => !page_readonly,
                    PlaygroundMode::Edgeless => !edgeless_readonly,
                };
                let case = format!(
                    "{mode:?} page_readonly={page_readonly} edgeless_readonly={edgeless_readonly}"
                );
                let session = open_empty_iframe(mode, page_readonly, edgeless_readonly);
                let written_before = session.written();
                let frame = session.settle();
                if mode == PlaygroundMode::Page || !edgeless_readonly {
                    assert!(
                        frame
                            .elements
                            .contains_key("page.block.iframe.embed_shield"),
                        "{case}: embed shield must be rendered"
                    );
                    session.click(&frame, "page.block.iframe.embed_shield");
                } else {
                    session.overlay(OverlayEvent::ExternalEmbedInteract {
                        block_id: "iframe".into(),
                        activate: false,
                    });
                }
                let after_click = session.settle();
                assert_eq!(
                    session.view(|v, _| v.overlays().bookmark_prompt().is_some()),
                    expected_writable,
                    "{case}: prompt open state must match active mode writability"
                );
                assert_eq!(
                    after_click.elements.contains_key("overlay.bookmark_prompt"),
                    expected_writable,
                    "{case}: rendered prompt must match active mode writability"
                );
                assert_eq!(
                    session.written(),
                    written_before,
                    "{case}: clicking empty iframe writes nothing"
                );

                if expected_writable {
                    let input_bounds =
                        element(&after_click, "overlay.bookmark_prompt.input").bounds;
                    assert!(input_bounds.width > 0.0 && input_bounds.height > 0.0);
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                ui::EntityInputHandler::replace_text_in_range(
                                    v,
                                    None,
                                    "https://example.com/embed",
                                    w,
                                    cx,
                                );
                            })
                            .unwrap();
                    });
                    session.click(&session.settle(), "overlay.bookmark_prompt.apply");
                    session.settle();
                    assert_eq!(
                        iframe_url(&session),
                        "https://example.com/embed",
                        "{case}: writable submit must persist iframe url"
                    );
                    assert!(
                        session.view(|v, _| v.overlays().bookmark_prompt().is_none()),
                        "{case}: prompt closes after apply"
                    );

                    // Undo back to empty URL, reopen prompt while writable, then lock active mode
                    // before applying and verify writeback is still blocked.
                    session.undo();
                    session.settle();
                    assert_eq!(iframe_url(&session), "");
                    session.click(&session.settle(), "page.block.iframe.embed_shield");
                    assert!(session.view(|v, _| v.overlays().bookmark_prompt().is_some()));
                    session.app.update(|cx| {
                        session
                            .window
                            .update(cx, |v, w, cx| {
                                ui::EntityInputHandler::replace_text_in_range(
                                    v,
                                    None,
                                    "https://example.com/blocked",
                                    w,
                                    cx,
                                );
                                match mode {
                                    PlaygroundMode::Page => v.set_page_readonly(true, cx),
                                    PlaygroundMode::Edgeless => {
                                        v.set_edgeless_readonly(true, w, cx)
                                    }
                                }
                            })
                            .unwrap();
                    });
                    let written_locked = session.written();
                    session.overlay(OverlayEvent::BookmarkApply);
                    session.settle();
                    assert_eq!(
                        session.written(),
                        written_locked,
                        "{case}: writeback must remain blocked when active mode becomes readonly"
                    );
                    assert_eq!(iframe_url(&session), "");
                } else {
                    // Direct event dispatch in readonly active mode also keeps prompt closed and
                    // performs zero writes.
                    session.overlay(OverlayEvent::ExternalEmbedInteract {
                        block_id: "iframe".into(),
                        activate: false,
                    });
                    session.settle();
                    assert!(session.view(|v, _| v.overlays().bookmark_prompt().is_none()));
                    assert_eq!(session.written(), written_before);
                    assert_eq!(iframe_url(&session), "");
                }
            }
        }
    }
}
