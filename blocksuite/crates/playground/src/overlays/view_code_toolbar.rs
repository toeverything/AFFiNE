//! Code toolbar and More menu actions.

use blocksuite_editor::i18n::Key;
use ui::{ClipboardItem, Context, Window};

use super::{BlockMenuAction, CodeMoreActionKind, OverlayEvent, OverlayHost};
use crate::PlaygroundView;

fn fenced_markdown(language: &str, text: &str) -> String {
    let language = language.trim();
    let language = if language.contains(['`', '\r', '\n']) {
        ""
    } else {
        language
    };
    let longest = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    let newline = if text.ends_with('\n') || text.is_empty() {
        ""
    } else {
        "\n"
    };
    format!("{fence}{language}\n{text}{newline}{fence}")
}

impl PlaygroundView {
    pub(super) fn handle_code_more_action(
        &mut self,
        block_id: String,
        action: CodeMoreActionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let markdown = matches!(action, CodeMoreActionKind::CopyMarkdown { .. });
        match action {
            CodeMoreActionKind::Wrap => {
                self.dispatch_overlay_event(OverlayEvent::ToggleCodeWrap(block_id), window, cx);
            }
            CodeMoreActionKind::LineNumber => {
                self.dispatch_overlay_event(
                    OverlayEvent::ToggleCodeLineNumber(block_id),
                    window,
                    cx,
                );
            }
            CodeMoreActionKind::CopyMarkdown { generation, doc_id }
            | CodeMoreActionKind::CopyLink { generation, doc_id } => {
                let Some((language, text)) = self.code_menu_source(generation, &doc_id, &block_id)
                else {
                    return;
                };
                let (value, toast) = if markdown {
                    (
                        fenced_markdown(language, text),
                        Key::EditorCommonCopiedAsMarkdown,
                    )
                } else {
                    (
                        self.block_url(&doc_id, &block_id),
                        Key::EditorCommonCopiedLinkToClipboard,
                    )
                };
                cx.write_to_clipboard(ClipboardItem::new_string(value));
                self.show_timed_context_toast(toast.t(self.locale), cx);
                self.dispatch_overlay_event(OverlayEvent::CloseCodeMoreMenu, window, cx);
            }
            CodeMoreActionKind::Duplicate => {
                let now_ms = self.now_ms(cx);
                self.overlays.close_code_more_menu(now_ms);
                if let Err(error) = self.execute_block_menu_action(
                    &block_id,
                    BlockMenuAction::Duplicate,
                    window,
                    cx,
                ) {
                    eprintln!("code toolbar: {error}");
                }
            }
            CodeMoreActionKind::Delete => {
                let now_ms = self.now_ms(cx);
                self.overlays.close_code_more_menu(now_ms);
                if let Err(error) =
                    self.execute_block_menu_action(&block_id, BlockMenuAction::Delete, window, cx)
                {
                    eprintln!("code toolbar: {error}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::read::BlockContent;
    use ui::{
        FrameSnapshot, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TouchEvent, TouchId,
        TouchPhase, point, px,
    };

    use crate::{
        FormFactor, PlaygroundOptions,
        overlays::{
            OverlayEvent,
            tests::{Session, element, open_with_options},
        },
    };

    fn activate(session: &Session, frame: &FrameSnapshot, id: &str, touch: bool) {
        if !touch {
            session.click(frame, id);
            return;
        }
        let bounds = element(frame, id).bounds;
        let position = point(
            px(bounds.x + bounds.width * 0.5),
            px(bounds.y + bounds.height * 0.5),
        );
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            session
                .headless
                .dispatch_input(PlatformInput::Touch(TouchEvent {
                    id: TouchId(1),
                    phase,
                    position,
                    predicted_position: None,
                    force: None,
                    timestamp_ms: None,
                }));
            session.platform.run_until_parked();
        }
    }

    #[test]
    fn code_toolbar_menu_edits_apply_and_undo_in_one_step() {
        let session = open_with_options(1280, 800, PlaygroundOptions::default());
        session.view(|view, cx| {
            let y = view
                .flow_layout()
                .unwrap()
                .block("showcase-code")
                .unwrap()
                .y;
            view.scroll_y = (y - 80.0).max(0.0);
            cx.notify();
        });
        let _ = session.settle();
        let state = || {
            session.view(|view, _| {
                let snapshot = view.page_snapshot().unwrap();
                (
                    snapshot.block_count(),
                    snapshot.block("showcase-code").map(|block| {
                        let BlockContent::Code { wrap, .. } = &block.content else {
                            panic!("expected a code block");
                        };
                        let line_number = block
                            .props
                            .get("prop:lineNumber")
                            .and_then(|value| value.as_bool())
                            .unwrap_or(true);
                        (*wrap, line_number)
                    }),
                )
            })
        };
        let (count, flags) = state();
        let (wrap, line_number) = flags.unwrap();

        for (action, expected) in [
            ("wrap", (count, Some((!wrap, line_number)))),
            ("line_number", (count, Some((wrap, !line_number)))),
            ("duplicate", (count + 1, flags)),
            ("delete", (count - 1, None)),
        ] {
            session.overlay(OverlayEvent::ToggleCodeMoreMenu("showcase-code".into()));
            let frame = session.settle();
            session.click(&frame, &format!("overlay.code_more_menu.{action}"));
            assert_eq!(state(), expected, "{action}");
            session.undo();
            assert_eq!(state(), (count, flags), "{action} undo");
            session.overlay(OverlayEvent::CloseCodeMoreMenu);
        }
    }

    #[test]
    fn code_more_copies_markdown_and_links_and_keeps_phone_actions_reachable() {
        let block = "page.block.showcase-code";
        for (form_factor, width, touch) in [
            (FormFactor::Desktop, 1280, false),
            (FormFactor::Phone, 320, true),
            (FormFactor::Phone, 390, true),
        ] {
            for page_readonly in [false, true] {
                let session = open_with_options(
                    width,
                    800,
                    PlaygroundOptions {
                        form_factor,
                        page_readonly,
                        ..Default::default()
                    },
                );
                session.view(|view, cx| {
                    let y = view
                        .flow_layout()
                        .unwrap()
                        .block("showcase-code")
                        .unwrap()
                        .y;
                    view.scroll_y = (y - 80.0).max(0.0);
                    view.set_block_link_origin(Some("https://docs.example.test/"));
                    cx.notify();
                });
                let frame = session.settle();
                if touch {
                    activate(&session, &frame, block, true);
                } else {
                    let bounds = element(&frame, block).bounds;
                    session.pointer(bounds.x + 20.0, bounds.y + 20.0, false);
                }

                let trigger = format!("{block}.more");
                for (row, expected, toast) in [
                    (
                        "copy_markdown",
                        "```rust\nfn main() {\n    println!(\"hello, blocks\");\n}\n```",
                        "Copied as Markdown",
                    ),
                    (
                        "copy_block_link",
                        "https://docs.example.test/workspace/showcase/doc%3Ahome?blockIds=showcase-code",
                        "Copied link to clipboard",
                    ),
                ] {
                    if touch {
                        session.view(|view, cx| {
                            view.show_timed_context_toast("Read-only on mobile", cx);
                            cx.notify();
                        });
                    }
                    let bar = session.settle();
                    if touch {
                        assert!(bar.elements.contains_key("overlay.context_menu.toast"));
                    }
                    assert!(bar.elements.contains_key(&format!("{block}.copy")));
                    let trigger_bounds = element(&bar, &trigger).bounds;
                    activate(&session, &bar, &trigger, touch);
                    let menu = session.settle();
                    let bounds = element(&menu, "overlay.code_more_menu").bounds;
                    assert!(bounds.x >= 0.0 && bounds.x + bounds.width <= width as f32);
                    if touch {
                        assert!(!menu.elements.contains_key("overlay.context_menu.toast"));
                        assert!(trigger_bounds.width >= 44.0 && trigger_bounds.height >= 44.0);
                        assert!(bounds.y + bounds.height <= trigger_bounds.y);
                    }

                    for action in ["wrap", "line_number", "duplicate", "delete"] {
                        assert_eq!(
                            menu.elements
                                .contains_key(&format!("overlay.code_more_menu.{action}")),
                            !page_readonly && (!touch || action == "duplicate"),
                        );
                        if page_readonly {
                            assert!(!menu.elements.contains_key(&format!("{block}.{action}")));
                        }
                    }

                    let row_id = format!("overlay.code_more_menu.{row}");
                    if touch {
                        assert!(element(&menu, &row_id).bounds.height >= 44.0);
                    }
                    activate(&session, &menu, &row_id, touch);
                    assert_eq!(
                        session
                            .app
                            .update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
                            .as_deref(),
                        Some(expected),
                    );
                    session.view(|view, _| {
                        assert!(view.overlays().code_more_menu().is_none());
                        assert_eq!(view.overlays().context_toast_message(), Some(toast));
                    });
                    assert!(
                        !session
                            .settle()
                            .elements
                            .contains_key("overlay.code_more_menu")
                    );
                }
                if touch && !page_readonly {
                    let collapse = format!("{block}.collapse");
                    let bar = session.settle();
                    assert_eq!(bar.elements.contains_key(&collapse), width == 390);
                    let bar = if width == 320 {
                        let bounds = element(&bar, &format!("{block}.toolbar")).bounds;
                        session
                            .headless
                            .dispatch_input(PlatformInput::Scroll(ScrollEvent {
                                position: point(px(bounds.x + 74.0), px(bounds.y + 22.0)),
                                delta: ScrollDelta::Pixels(point(px(-200.0), px(0.0))),
                                modifiers: Default::default(),
                                touch_phase: TouchPhase::Moved,
                                source: ScrollSource::Touch,
                            }));
                        session.settle()
                    } else {
                        bar
                    };
                    activate(&session, &bar, &collapse, true);
                    session.view(|view, _| {
                        let snap = view.page_snapshot().unwrap();
                        let node = snap.block("showcase-code").unwrap();
                        assert_eq!(
                            node.props
                                .get("prop:collapsed")
                                .and_then(|value| value.as_bool()),
                            Some(true),
                        );
                    });
                    let bar = session.settle();
                    activate(&session, &bar, &trigger, true);
                    let menu = session.settle();
                    let code_count = || {
                        session.view(|view, _| {
                            view.flow_layout()
                                .unwrap()
                                .blocks
                                .iter()
                                .filter(|block| {
                                    matches!(block.body.kind, crate::block_flow::FlowKind::Code)
                                })
                                .count()
                        })
                    };
                    let before = code_count();
                    activate(&session, &menu, "overlay.code_more_menu.duplicate", true);
                    session.settle();
                    assert_eq!(code_count(), before + 1);
                }
            }
        }
    }
}
