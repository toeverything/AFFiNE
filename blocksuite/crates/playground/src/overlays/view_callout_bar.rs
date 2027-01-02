//! PlaygroundView glue for Bookmark toolbar, Callout toolbar/icon picker, `SelectBlock`
//! (2-step LaTeX selection), and Edgeless Note LaTeX click interception.

use blocksuite_editor::clipboard::sanitize::sanitize_url;
use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{BlockSpec, ParagraphType},
};
use ui::{ClipboardItem, Context, Window, point, px};
use y_octo::{Any, SessionValue, TextAttributes};

use crate::{
    PlaygroundMode, PlaygroundView,
    block_flow::{FlowKind, FlowLayout, FlowTextLayout},
    rich_text::DecorationKind,
};

use super::{
    BlockMenuAction, BlockToolbarSubmenu, BookmarkToolbarAction, CalloutAction, EquationTarget,
    OverlayEvent, embed_view_kind_for_url, find_parent,
};

impl PlaygroundView {
    /// Single selected `affine:bookmark` block id in Page mode, if any.
    pub(crate) fn selected_bookmark_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Bookmark))
            .map(|b| b.block_id.as_str())
    }

    /// Single selected `EmbedLinkedDoc`, `EmbedSyncedDoc`, or `ExternalEmbed` block id in Page mode.
    pub(crate) fn selected_embed_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| {
                matches!(
                    b.body.kind,
                    FlowKind::EmbedLinkedDoc | FlowKind::EmbedSyncedDoc | FlowKind::ExternalEmbed
                )
            })
            .map(|b| b.block_id.as_str())
    }

    /// Single selected `affine:callout` block id in Page mode, if any.
    pub(crate) fn selected_callout_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Callout))
            .map(|b| b.block_id.as_str())
    }

    /// Single selected `affine:latex` block id in Page or Edgeless Note mode, if any.
    pub(super) fn selected_latex_block_id<'a>(&self, layout: &'a FlowLayout) -> Option<&'a str> {
        if self.editor.selection.is_some() || self.editor.block_selection.len() != 1 {
            return None;
        }
        layout
            .block(&self.editor.block_selection[0])
            .filter(|b| matches!(b.body.kind, FlowKind::Latex))
            .map(|b| b.block_id.as_str())
    }

    /// Handle Bookmark, Callout, and `SelectBlock` overlay events in `PlaygroundView`.
    pub(super) fn handle_bookmark_and_callout_event(
        &mut self,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match event {
            OverlayEvent::SelectBlock(block_id) => {
                self.editor_focus.focus(window, cx);
                self.set_block_selection(vec![block_id.clone()], false, window, cx);
                cx.notify();
                true
            }
            OverlayEvent::OpenBookmarkUrl(url) => {
                self.open_editor_url(url.clone(), cx);
                true
            }
            OverlayEvent::CalloutAction {
                block_id,
                action: CalloutAction::ToggleIconPicker,
            } => {
                if self.is_block_write_blocked(block_id)
                    || !self
                        .active_overlay_target()
                        .is_some_and(|(snapshot, layout, _)| {
                            layout.block(block_id).is_some()
                                && matches!(
                                    snapshot.block(block_id).map(|block| &block.content),
                                    Some(BlockContent::Callout { .. })
                                )
                        })
                {
                    return true;
                }

                if self.overlays.callout_icon_picker_is_open_for(block_id) {
                    self.editor_focus.focus(window, cx);
                } else if self.editor.selection.is_some() {
                    self.clear_body_selection(window, cx);
                }
                self.overlays.toggle_callout_icon_picker(block_id.clone());
                cx.notify();
                true
            }
            OverlayEvent::CalloutAction {
                block_id,
                action: CalloutAction::SetIcon(_) | CalloutAction::SetGlyph { .. },
            } if !self.overlays.callout_icon_picker_is_open_for(block_id)
                && self.editor.block_selection.as_slice() != [block_id.as_str()] =>
            {
                true
            }
            OverlayEvent::ToggleBlockSubmenu(
                BlockToolbarSubmenu::CalloutColor(block_id)
                | BlockToolbarSubmenu::CalloutMore(block_id),
            ) if self.overlays.callout_icon_picker_is_open_for(block_id) => {
                if self.editor.block_selection.as_slice() != [block_id.as_str()] {
                    self.set_block_selection(vec![block_id.clone()], false, window, cx);
                }
                false
            }
            OverlayEvent::CalloutAction {
                block_id,
                action: CalloutAction::Delete,
            } => {
                if !self.is_block_write_blocked(block_id)
                    && let Err(error) = self.execute_block_menu_action(
                        block_id,
                        BlockMenuAction::Delete,
                        window,
                        cx,
                    )
                {
                    eprintln!("callout delete: {error}");
                }
                true
            }
            OverlayEvent::BookmarkToolbarAction { block_id, action } => {
                self.run_bookmark_toolbar_action(block_id, *action, window, cx);
                true
            }
            OverlayEvent::EmbedToolbarAction { block_id, action } => {
                self.run_embed_toolbar_action(block_id, *action, window, cx);
                true
            }
            _ => false,
        }
    }

    fn run_bookmark_toolbar_action(
        &mut self,
        block_id: &str,
        action: BookmarkToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now_ms = self.now_ms(cx);
        let (url, bm_title, bm_desc, bm_caption) = self
            .snapshot
            .as_ref()
            .and_then(|s| s.block(block_id))
            .and_then(|n| match &n.content {
                BlockContent::Bookmark {
                    url,
                    title,
                    description,
                    caption,
                } => Some((
                    url.clone(),
                    title.clone(),
                    description.clone(),
                    caption.clone(),
                )),
                _ => None,
            })
            .unwrap_or_default();
        match action {
            BookmarkToolbarAction::Open => {
                self.open_editor_url(url, cx);
            }
            BookmarkToolbarAction::CopyAsMarkdown => self.copy_media_block_markdown(block_id, cx),
            BookmarkToolbarAction::CopyLinkToBlock => self.copy_media_block_link(block_id, cx),
            BookmarkToolbarAction::CopyBlock => {
                self.overlays.close_block_submenu();
                let _ = self.execute_block_menu_action(block_id, BlockMenuAction::Copy, window, cx);
            }
            BookmarkToolbarAction::CopyLink | BookmarkToolbarAction::Copy => {
                if !url.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    self.show_timed_context_toast(Key::EditorCommonLinkCopied.t(self.locale), cx);
                    cx.notify();
                }
            }
            BookmarkToolbarAction::Edit => {
                if !self.is_block_write_blocked(block_id) {
                    self.overlays
                        .open_bookmark_edit_prompt(block_id.to_owned(), url, now_ms);
                    cx.notify();
                }
            }
            BookmarkToolbarAction::EditDescription => {
                if !self.is_block_write_blocked(block_id) {
                    self.open_media_card_alias(block_id, cx);
                }
            }
            BookmarkToolbarAction::Caption => {
                if !self.is_block_write_blocked(block_id) {
                    self.dispatch_overlay_event(
                        OverlayEvent::EditCaption {
                            block_id: block_id.to_string(),
                        },
                        window,
                        cx,
                    );
                }
            }
            BookmarkToolbarAction::SetStyle(style) => {
                if self.is_block_write_blocked(block_id) {
                    return;
                }
                let before = self.selection_snapshot();
                let now = now_ms as u64;
                if let Ok(page) = self.page_mut() {
                    let _ = page.stop_capturing();
                    let commit = match page.set_block_prop(
                        block_id,
                        "prop:style",
                        SessionValue::Any(Any::String(style.wire_value().to_string())),
                        now,
                    ) {
                        Ok(commit) => commit,
                        Err(error) => {
                            eprintln!("bookmark set style: {error}");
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
                    self.did_edit(commit, None, window, cx);
                }
            }
            BookmarkToolbarAction::ConvertToInline | BookmarkToolbarAction::ConvertToEmbed => {
                if self.is_block_write_blocked(block_id) {
                    return;
                }
                let Some(clean_url) = sanitize_url(&url).filter(|u| !u.starts_with('#')) else {
                    return;
                };
                let Some(snapshot) = self.snapshot.clone() else {
                    return;
                };
                let Some((parent, slot)) = snapshot
                    .root
                    .as_ref()
                    .and_then(|root| find_parent(root, block_id))
                else {
                    return;
                };
                let is_inline = action == BookmarkToolbarAction::ConvertToInline;
                let inline_label = bm_title
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!bm_caption.is_empty()).then(|| bm_caption.clone()))
                    .unwrap_or_else(|| clean_url.clone());
                let spec = if is_inline {
                    BlockSpec::Paragraph {
                        paragraph_type: ParagraphType::Text,
                        text: inline_label.clone(),
                    }
                } else {
                    let Some(kind) = embed_view_kind_for_url(&clean_url) else {
                        return;
                    };
                    BlockSpec::ExternalEmbed {
                        kind,
                        url: clean_url.clone(),
                        title: bm_title,
                        description: bm_desc,
                        html: None,
                        caption: bm_caption,
                    }
                };
                let parent_id = parent.id.clone();
                let fresh = self.fresh_block_id();
                let now = now_ms as u64;
                let before = self.selection_snapshot();
                if let Ok(page) = self.page_mut() {
                    let _ = page.stop_capturing();
                    let commit = match page.structural_edit(now, |page| {
                        page.add_block(&fresh, spec, Some(&parent_id), Some(slot as u64 + 1), now)?;
                        if is_inline {
                            let len = inline_label.encode_utf16().count() as u64;
                            if len > 0 {
                                page.format_text(
                                    &fresh,
                                    "prop:text",
                                    0,
                                    len,
                                    TextAttributes::from([(
                                        "link".to_string(),
                                        Any::String(clean_url.clone()),
                                    )]),
                                    now,
                                )?;
                            }
                        }
                        page.delete_block_subtree(&parent_id, block_id, now)?;
                        Ok(())
                    }) {
                        Ok(commit) => commit,
                        Err(error) => {
                            eprintln!("bookmark convert: {error}");
                            None
                        }
                    };
                    if commit.is_some() {
                        if let Some(before) = before {
                            let _ = page.set_undo_selection_snapshot(before);
                        }
                        let _ = page.stop_capturing();
                        self.editor.last_typing = None;
                        self.did_edit(commit, None, window, cx);
                        self.set_block_selection(vec![fresh], false, window, cx);
                    } else {
                        let _ = page.stop_capturing();
                    }
                }
            }
            BookmarkToolbarAction::Reload => {
                self.reload_link_preview_block(block_id, cx);
            }
            BookmarkToolbarAction::Duplicate => {
                if !self.is_block_write_blocked(block_id)
                    && let Err(error) = self.execute_block_menu_action(
                        block_id,
                        BlockMenuAction::Duplicate,
                        window,
                        cx,
                    )
                {
                    eprintln!("bookmark duplicate: {error}");
                }
            }
            BookmarkToolbarAction::Delete => {
                if !self.is_block_write_blocked(block_id)
                    && let Err(error) = self.execute_block_menu_action(
                        block_id,
                        BlockMenuAction::Delete,
                        window,
                        cx,
                    )
                {
                    eprintln!("bookmark delete: {error}");
                }
            }
        }
    }

    /// Intercept clicks on block-level `affine:latex` or inline `LatexChip` inside an active
    /// Edgeless Note edit session.
    pub(crate) fn try_click_edgeless_note_latex(
        &mut self,
        screen_x: f32,
        screen_y: f32,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode != PlaygroundMode::Edgeless || self.edgeless_readonly {
            return false;
        }
        let Some((snapshot, layout, Some(transform))) = self.active_overlay_target() else {
            return false;
        };
        let (wx, wy) = transform.screen_to_local(screen_x, screen_y);
        for block in &layout.blocks {
            if !block.rect().contains(wx, wy) {
                continue;
            }
            if matches!(block.body.kind, FlowKind::Latex) {
                let already_selected = self.editor.block_selection.len() == 1
                    && self.editor.block_selection[0] == block.block_id;
                if already_selected || click_count >= 2 {
                    let initial = snapshot
                        .block(&block.block_id)
                        .and_then(|n| match &n.content {
                            BlockContent::Latex { latex } => Some(latex.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    self.dispatch_overlay_event(
                        OverlayEvent::OpenEquationEditor {
                            target: EquationTarget::Block {
                                block_id: block.block_id.clone(),
                            },
                            initial,
                        },
                        window,
                        cx,
                    );
                } else {
                    self.set_block_selection(vec![block.block_id.clone()], false, window, cx);
                }
                return true;
            }
            if let Some(text) = &block.body.text
                && let FlowTextLayout::Rich(rich) = &text.layout
            {
                let pt = point(px(wx - block.x - text.x), px(wy - block.y - text.y));
                for deco in rich.inline_decorations() {
                    if let DecorationKind::LatexChip(latex) = &deco.kind
                        && deco.bounds.contains(&pt)
                    {
                        self.dispatch_overlay_event(
                            OverlayEvent::OpenEquationEditor {
                                target: EquationTarget::Inline {
                                    block_id: block.block_id.clone(),
                                    utf16_offset: deco.source_utf16.start,
                                },
                                initial: latex.clone(),
                            },
                            window,
                            cx,
                        );
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{
        read::BlockContent,
        schema::{BlockSpec, ParagraphType},
        session::PageDocSession,
    };
    use ui::{
        AppContext, Application, Bounds, Context, Entity, HeadlessPlatform, KeyDownEvent,
        Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
        PlatformInput, PlatformWindow, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchEvent,
        TouchId, TouchPhase, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, size,
    };

    use crate::{
        BlockLink, HOME_PAGE_ID, PlaygroundOptions, PlaygroundTheme, PlaygroundView,
        block_flow::FormFactor,
        overlays::{
            ActiveSelection, OverlayEvent,
            tests::{Session, element, open_with_options},
        },
        room_client::DocState,
    };

    const TRIGGER: &str = "page.block.callout.callout_icon";
    const PICKER: &str = "overlay.callout_icon_picker";
    const SEARCH: &str = "overlay.callout_icon_picker.search";

    fn callout_page(width: u32, height: u32, options: PlaygroundOptions) -> Session {
        let session = open_with_options(width, height, options);
        session.view(|view, cx| view.set_document(callout_document("callout"), cx));
        session
    }

    fn callout_document(room: &str) -> DocState {
        let mut state = DocState::new(room, 94).unwrap();
        state
            .workspace
            .create_page(HOME_PAGE_ID, "Field notes", 1)
            .unwrap();
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        for (id, parent, spec) in [
            (
                "root",
                None,
                BlockSpec::Page {
                    title: "Field notes".into(),
                },
            ),
            (
                "note",
                Some("root"),
                BlockSpec::Note {
                    xywh: Some("[0,0,800,600]".into()),
                },
            ),
            (
                "callout",
                Some("note"),
                BlockSpec::Callout {
                    icon: "💡".into(),
                    background_color: None,
                },
            ),
            (
                "body",
                Some("callout"),
                BlockSpec::Paragraph {
                    paragraph_type: ParagraphType::Text,
                    text: "Review the launch checklist before sharing the update.".into(),
                },
            ),
        ] {
            page.add_block(id, spec, parent, None, 2).unwrap();
        }
        state
    }

    fn icon(session: &Session) -> String {
        session.view(|view, _| {
            let snapshot = view.page_snapshot().unwrap();
            let BlockContent::Callout { icon, .. } = &snapshot.block("callout").unwrap().content
            else {
                unreachable!("expected a Callout");
            };
            icon.clone()
        })
    }

    #[test]
    fn callout_icon_press_writes_only_in_the_document_that_opened_the_picker() {
        for switch_workspace in [false, true] {
            let session = callout_page(900, 620, PlaygroundOptions::default());
            session.click(&session.settle(), TRIGGER);
            session.type_text("rocket");
            let frame = session.frame();
            let tile = element(&frame, "overlay.callout_icon_picker.item.8").bounds;
            let position = point(
                px(tile.x + tile.width * 0.5),
                px(tile.y + tile.height * 0.5),
            );
            let modifiers = Modifiers::default();
            session
                .headless
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }));
            session
                .headless
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
            if switch_workspace {
                session.view(|view, cx| view.set_document(callout_document("other-workspace"), cx));
            }
            let before = session.written();
            session
                .headless
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers,
                    click_count: 1,
                }));
            assert!(!session.frame().elements.contains_key(PICKER));
            if switch_workspace {
                assert_eq!(icon(&session), "💡");
                assert_eq!(session.written(), before);
            } else {
                assert_eq!(icon(&session), "🚀");
                session.undo();
                assert_eq!(icon(&session), "💡");
                session
                    .headless
                    .dispatch_input(PlatformInput::KeyDown(KeyDownEvent {
                        keystroke: Keystroke {
                            modifiers: Modifiers {
                                platform: true,
                                control: true,
                                shift: true,
                                ..Default::default()
                            },
                            key: "z".into(),
                            key_char: None,
                        },
                        is_held: false,
                        prefer_character_input: false,
                    }));
                assert_eq!(icon(&session), "🚀");
            }
        }
    }

    #[test]
    fn callout_picker_escape_cancels_preedit_before_closing() {
        let session = callout_page(900, 620, PlaygroundOptions::default());
        session.click(&session.settle(), TRIGGER);
        session.type_text("ro");
        let mut headless = session.headless.clone();
        let mut input = headless.take_input_handler().expect("search input");
        input.replace_and_mark_text_in_range(None, "cket", Some(0..4));
        assert_eq!(input.marked_text_range(), Some(2..6));
        headless.set_input_handler(input);
        assert_eq!(
            element(&session.frame(), SEARCH).text.as_deref(),
            Some("rocket")
        );

        session.key("escape");
        assert_eq!(
            element(&session.frame(), SEARCH).text.as_deref(),
            Some("ro")
        );
        let mut input = headless.take_input_handler().expect("search input");
        assert_eq!(input.marked_text_range(), None);
        headless.set_input_handler(input);

        session.key("escape");
        assert!(!session.frame().elements.contains_key(PICKER));
        assert_eq!(icon(&session), "💡");
    }

    #[test]
    fn callout_picker_second_trigger_click_and_outside_click_close_in_offset_panes() {
        struct Host {
            editor: Entity<PlaygroundView>,
            x: f32,
            y: f32,
        }

        impl ui::Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().relative().size_full().child(
                    div()
                        .absolute()
                        .left(px(self.x))
                        .top(px(self.y))
                        .w(px(800.0))
                        .h(px(620.0))
                        .child(self.editor.clone()),
                )
            }
        }

        for (x, y) in [(0.0, 0.0), (850.0, 0.0), (0.0, 84.0), (850.0, 84.0)] {
            let platform = HeadlessPlatform::new(1700, 740, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).unwrap();
            });
            let window = app.update(|cx| {
                let editor = cx.new(|cx| {
                    let mut editor = PlaygroundView::with_options(
                        PlaygroundOptions {
                            hide_chrome: true,
                            ..Default::default()
                        },
                        cx,
                    );
                    editor.set_embedded_bounds(800.0, 620.0);
                    editor.set_document(callout_document("room"), cx);
                    editor
                });
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1700.0), px(740.0)),
                        ))),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Host { editor, x, y }),
                )
                .unwrap()
            });
            let headless = platform.windows().pop().unwrap();
            let frame = || {
                headless.request_frame();
                platform.run_until_parked();
                app.update(|cx| {
                    window
                        .update(cx, |host, window, cx| {
                            assert_eq!(host.editor.read(cx).pane_origin(), point(px(x), px(y)));
                            window.frame_snapshot().clone()
                        })
                        .unwrap()
                })
            };
            headless.request_frame();
            let bounds = element(&frame(), TRIGGER).bounds;
            let trigger = point(
                px(bounds.x + bounds.width * 0.5),
                px(bounds.y + bounds.height * 0.5),
            );
            headless.simulate_click(trigger);
            assert!(frame().elements.contains_key(PICKER), "open at ({x}, {y})");
            headless.simulate_click(trigger);
            assert!(
                !frame().elements.contains_key(PICKER),
                "toggle at ({x}, {y})"
            );
            headless.simulate_click(trigger);
            assert!(
                frame().elements.contains_key(PICKER),
                "reopen at ({x}, {y})"
            );
            headless.simulate_click(point(px(if x == 0.0 { 900.0 } else { 10.0 }), px(y + 20.0)));
            assert!(
                !frame().elements.contains_key(PICKER),
                "outside at ({x}, {y})"
            );
        }
    }

    #[test]
    fn bookmark_toolbar_open_routes_block_links_and_rejects_unsafe_urls() {
        use crate::overlays::BookmarkToolbarAction;
        use std::{cell::RefCell, rc::Rc};

        let session = open_with_options(900, 620, PlaygroundOptions::default());
        let origin = "https://team.example:8443";
        let link = BlockLink::url(origin, "docs", "destination", "block");
        let mut state = callout_document("docs");
        let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
        for (id, url) in [
            ("bookmark", link.as_str()),
            ("unsafe", "javascript:alert(1)"),
        ] {
            page.add_block(
                id,
                BlockSpec::Bookmark {
                    url: url.into(),
                    title: None,
                    description: None,
                },
                Some("note"),
                None,
                3,
            )
            .unwrap();
        }
        let opened = Rc::new(RefCell::new(Vec::new()));
        session.view(|view, cx| {
            view.set_document(state, cx);
            view.set_block_link_origin(Some(origin));
            let opened = opened.clone();
            view.set_block_link_handler(move |target, raw, _| {
                opened.borrow_mut().push((target, raw.to_owned()));
            });
        });
        session.overlay(OverlayEvent::SelectBlock("bookmark".into()));
        session.click(&session.settle(), "overlay.bookmark_toolbar.open");
        session.overlay(OverlayEvent::BookmarkToolbarAction {
            block_id: "unsafe".into(),
            action: BookmarkToolbarAction::Open,
        });
        assert_eq!(
            *opened.borrow(),
            [(
                BlockLink {
                    origin: origin.into(),
                    workspace_id: "docs".into(),
                    doc_id: "destination".into(),
                    block_id: "block".into(),
                },
                link.clone()
            )]
        );
        session.view(|view, _| assert_eq!(view.last_opened_link_url(), Some(link.as_str())));
    }

    #[test]
    fn clicking_callout_icon_clears_body_selection_and_hides_format_toolbar() {
        let session = callout_page(900, 620, PlaygroundOptions::default());
        session.overlay(OverlayEvent::SetSelection(Some(ActiveSelection {
            block_id: "body".into(),
            start_utf16: 0,
            end_utf16: 6,
        })));
        let selected = session.settle();
        assert!(selected.elements.contains_key("overlay.format_toolbar"));
        let before = session.written();

        session.click(&selected, TRIGGER);
        let opened = session.frame();
        assert!(opened.elements.contains_key(PICKER));
        assert!(!opened.elements.contains_key("overlay.format_toolbar"));
        assert!(!opened.elements.contains_key("page.selection"));
        assert!(!opened.elements.contains_key("page.local_caret"));
        assert!(element(&opened, SEARCH).focused);
        assert!(session.view(|view, _| view.document_selection().is_none()));
        assert_eq!(session.written(), before);

        session.key("escape");
        let closed = session.frame();
        assert!(!closed.elements.contains_key(PICKER));
        assert!(!closed.elements.contains_key("overlay.format_toolbar"));
        assert!(!closed.elements.contains_key("page.local_caret"));
    }

    #[test]
    fn callout_picker_search_scroll_and_icon_changes_use_one_undo_step_each() {
        let session = callout_page(900, 620, PlaygroundOptions::default());
        let before = session.written();
        session.click(&session.settle(), TRIGGER);
        let opened = session.frame();
        let bounds = element(&opened, PICKER).bounds;
        let first = "overlay.callout_icon_picker.item.0";
        let rocket = "overlay.callout_icon_picker.item.8";
        let last = "overlay.callout_icon_picker.item.73";
        assert!(opened.elements.contains_key(first));
        assert!(!opened.elements.contains_key(last));

        session
            .headless
            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                position: point(px(bounds.x + 25.0), px(bounds.y + 90.0)),
                delta: ScrollDelta::Pixels(point(px(0.0), px(-700.0))),
                modifiers: Modifiers::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            }));
        assert!(session.frame().elements.contains_key(last));

        session.type_text("ROCKETx");
        let empty = session.frame();
        assert!(
            empty
                .elements
                .contains_key("overlay.callout_icon_picker.empty")
        );
        session.key("enter");
        assert!(session.frame().elements.contains_key(PICKER));
        session.key("backspace");
        let filtered = session.frame();
        assert!(filtered.elements.contains_key(rocket));
        assert!(!filtered.elements.contains_key(first));
        assert_eq!(session.written(), before);

        session.key("enter");
        assert_eq!(icon(&session), "🚀");
        assert!(!session.frame().elements.contains_key(PICKER));
        session.undo();
        assert_eq!(icon(&session), "💡");

        session.click(&session.frame(), TRIGGER);
        session.click(&session.frame(), "overlay.callout_icon_picker.remove");
        assert_eq!(icon(&session), "");
        session.undo();
        assert_eq!(icon(&session), "💡");

        session.click(&session.frame(), TRIGGER);
        session.type_text("warn");
        session.click(&session.frame(), "overlay.callout_icon_picker.item.2");
        assert_eq!(icon(&session), "⚠️");
        session.click(&session.frame(), TRIGGER);
        session.click(&session.frame(), "overlay.callout_icon_picker.tab.Icons");
        session.click(&session.frame(), "overlay.callout_icon_picker.glyph.0");
        assert_eq!(icon(&session), "BackwardPanel");
        session.view(|view, _| {
            let wire = view
                .page_snapshot()
                .and_then(|snapshot| snapshot.block("callout"))
                .and_then(|block| block.props.get("prop:icon"));
            assert_eq!(
                wire,
                Some(&serde_json::json!({
                    "type": "affine-icon",
                    "name": "BackwardPanel",
                    "color": "var(--affine-v2-block-callout-icon-blue)",
                }))
            );
        });
        session.undo();
        assert_eq!(icon(&session), "⚠️");
        session.undo();
        assert_eq!(icon(&session), "💡");

        session.click(&session.frame(), TRIGGER);
        session.type_text("bug");
        session.key("escape");
        session.click(&session.frame(), TRIGGER);
        let reopened = session.frame();
        assert!(reopened.elements.contains_key(SEARCH));
        assert!(reopened.elements.contains_key(first));
        session.click(&reopened, TRIGGER);
        assert!(!session.frame().elements.contains_key(PICKER));
    }

    #[test]
    fn callout_search_keeps_empty_results_visible_below_recent_icons() {
        let session = callout_page(900, 620, PlaygroundOptions::default());
        let icons = "overlay.callout_icon_picker.tab.Icons";
        session.click(&session.settle(), TRIGGER);
        session.click(&session.frame(), icons);
        session.click(&session.frame(), "overlay.callout_icon_picker.glyph.0");
        session.click(&session.frame(), TRIGGER);
        session.click(&session.frame(), icons);
        session.type_text("no-match-query");
        let frame = session.frame();
        let recent = element(&frame, "overlay.callout_icon_picker.recent.0");
        let empty = element(&frame, "overlay.callout_icon_picker.empty");
        assert_eq!(empty.text.as_deref(), Some("No icons found"));
        assert!(empty.bounds.y >= recent.bounds.y + recent.bounds.height);
    }

    #[test]
    fn changing_a_callout_glyph_keeps_its_color_and_undo_restores_the_original() {
        use y_octo::{Any, SessionValue};

        let session = open_with_options(900, 620, PlaygroundOptions::default());
        let mut document = callout_document("callout-color");
        let color = "#8d3347";
        assert!(
            document
                .workspace
                .page_mut(HOME_PAGE_ID)
                .is_some_and(|page| {
                    page.set_block_prop(
                        "callout",
                        "prop:icon",
                        SessionValue::Map(
                            [("type", "affine-icon"), ("name", "Quote"), ("color", color)]
                                .map(|(key, value)| {
                                    (key.into(), SessionValue::Any(Any::String(value.into())))
                                })
                                .to_vec(),
                        ),
                        3,
                    )
                    .is_ok()
                })
        );
        session.view(|view, cx| view.set_document(document, cx));

        let assert_glyph = |name: &str| {
            session.view(|view, _| {
                let wire = view
                    .page_snapshot()
                    .and_then(|snapshot| snapshot.block("callout"))
                    .and_then(|block| block.props.get("prop:icon"));
                assert_eq!(
                    wire,
                    Some(&serde_json::json!({
                        "type": "affine-icon",
                        "name": name,
                        "color": color,
                    }))
                );
            });
        };
        let backward = "overlay.callout_icon_picker.glyph.0";
        let icons_tab = "overlay.callout_icon_picker.tab.Icons";
        assert_glyph("Quote");
        session.click(&session.settle(), TRIGGER);
        session.click(&session.frame(), icons_tab);
        session.click(&session.frame(), backward);
        assert_glyph("BackwardPanel");

        session.click(&session.frame(), TRIGGER);
        session.click(&session.frame(), icons_tab);
        let frame = session.frame();
        assert!(element(&frame, backward).focused);
        assert!(element(&frame, "overlay.callout_icon_picker.recent.0").focused);
        assert_glyph("BackwardPanel");
        session.key("escape");
        session.undo();
        assert_glyph("Quote");
    }
    fn tap(session: &Session, position: Point<Pixels>) {
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            session
                .headless
                .dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(1),
                    phase,
                    position,
                    ..TouchEvent::default()
                }));
            session.platform.run_until_parked();
        }
    }

    #[test]
    fn callout_search_pointer_places_text_caret_and_keeps_body_caret_hidden() {
        for form_factor in [FormFactor::Desktop, FormFactor::Phone] {
            let session = callout_page(
                900,
                620,
                PlaygroundOptions {
                    form_factor,
                    ..PlaygroundOptions::default()
                },
            );
            session.click(&session.settle(), TRIGGER);
            session.type_text("rxocket");
            let frame = session.frame();
            let search = element(&frame, SEARCH).bounds;
            let after_x = point(px(search.x + 39.0), px(search.y + search.height * 0.5));

            let mut headless = session.headless.clone();
            let mut input = headless.take_input_handler().expect("focused search input");
            assert_eq!(input.character_index_for_point(after_x), Some(2));
            headless.set_input_handler(input);

            if form_factor == FormFactor::Phone {
                tap(&session, after_x);
            } else {
                session.headless.simulate_click(after_x);
            }
            session.key("backspace");
            let filtered = session.frame();
            assert_eq!(element(&filtered, SEARCH).text.as_deref(), Some("rocket"));
            assert!(!filtered.elements.contains_key("page.local_caret"));

            session.key("end");
            session.type_text("🚀");
            let frame = session.frame();
            let search = element(&frame, SEARCH).bounds;
            let after_text = point(
                px(search.x + search.width - 10.0),
                px(search.y + search.height * 0.5),
            );
            let mut input = headless.take_input_handler().expect("focused search input");
            assert_eq!(input.character_index_for_point(after_text), Some(8));
            headless.set_input_handler(input);
        }
    }

    #[test]
    fn callout_picker_and_toolbar_submenus_replace_each_other() {
        let session = callout_page(900, 620, PlaygroundOptions::default());
        session.click(&session.settle(), TRIGGER);
        for (button, submenu) in [
            (
                "overlay.callout_toolbar.color",
                "overlay.callout_toolbar.color_menu",
            ),
            (
                "overlay.callout_toolbar.more",
                "overlay.callout_toolbar.more_menu",
            ),
        ] {
            let picker = session.settle();
            assert!(picker.elements.contains_key(PICKER));
            session.click(&picker, button);

            let menu = session.settle();
            assert!(!menu.elements.contains_key(PICKER));
            assert!(menu.elements.contains_key(submenu));
            session.click(&menu, "overlay.callout_toolbar.icon");

            let picker = session.settle();
            assert!(picker.elements.contains_key(PICKER));
            assert!(!picker.elements.contains_key(submenu));
            assert!(element(&picker, SEARCH).focused);
        }
    }

    #[test]
    fn landscape_keyboard_leaves_rocket_tappable_and_persists_one_undo_step() {
        for (width, height, keyboard) in [(844, 390, 190.0), (568, 320, 150.0)] {
            let session = callout_page(
                width,
                height,
                PlaygroundOptions {
                    form_factor: FormFactor::Phone,
                    ..PlaygroundOptions::default()
                },
            );
            session.click(&session.settle(), TRIGGER);
            session.view(|view, cx| {
                view.set_host_ime_bottom(keyboard);
                cx.notify();
            });
            session.type_text("rocket");

            let filtered = session.settle();
            let panel = element(&filtered, PICKER).bounds;
            let item = element(&filtered, "overlay.callout_icon_picker.item.8");
            let tile = item.bounds;
            assert_eq!(item.text.as_deref(), Some("🚀"));
            assert!(panel.bottom() <= height as f32 - keyboard - 8.0);
            assert!(tile.width >= 44.0 && tile.height >= 44.0);
            for clip in [panel, item.content_mask] {
                assert!(clip.contains_point(tile.x, tile.y));
                assert!(clip.contains_point(tile.right(), tile.bottom()));
            }
            tap(&session, point(px(tile.x + 22.0), px(tile.y + 22.0)));

            assert_eq!(icon(&session), "🚀");
            assert!(!session.frame().elements.contains_key(PICKER));
            let update = session.view(|view, _| {
                view.document()
                    .workspace
                    .page(HOME_PAGE_ID)
                    .unwrap()
                    .encode_update_v1()
                    .unwrap()
            });
            let mut reopened = PageDocSession::new(HOME_PAGE_ID, 95).unwrap();
            reopened.apply_remote_update_v1(&update).unwrap();
            let snapshot = reopened.read_page_snapshot().unwrap();
            assert!(matches!(
                &snapshot.block("callout").unwrap().content,
                BlockContent::Callout { icon, .. } if icon == "🚀"
            ));
            session.undo();
            assert_eq!(icon(&session), "💡");
        }
    }

    #[test]
    fn callout_picker_fits_narrow_touch_viewports() {
        for width in [320, 390] {
            let session = callout_page(
                width,
                620,
                PlaygroundOptions {
                    theme: PlaygroundTheme::Dark,
                    form_factor: FormFactor::Phone,
                    ..PlaygroundOptions::default()
                },
            );
            session.click(&session.settle(), TRIGGER);
            let frame = session.frame();
            let picker = element(&frame, PICKER).bounds;
            let search = element(&frame, SEARCH).bounds;
            let tile = element(&frame, "overlay.callout_icon_picker.item.0").bounds;
            assert!(picker.x >= 8.0 && picker.x + picker.width <= width as f32 - 8.0);
            assert!(search.height >= 44.0);
            assert!(tile.width >= 44.0 && tile.height >= 44.0);
            session.type_text("bug");
            session.click(&session.frame(), "overlay.callout_icon_picker.item.36");
            assert_eq!(icon(&session), "🐛");
        }
    }
}
