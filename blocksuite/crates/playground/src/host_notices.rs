use blocksuite_editor::i18n::Key;
use blocksuite_playground_doc::DocResult;
use ui::{App, Context, EntityId, Window};
use ui_kit::notification::Notification;

use crate::{PlaygroundMode, PlaygroundView};

/// Notification action key for opening the document outline (TOC) from an editor notice.
pub const NOTICE_ACTION_VIEW_IN_TOC: &str = "view-in-toc";

/// A notice the host can show, or an instruction to close an obsolete Undo notice.
#[derive(Clone, Debug, PartialEq)]
pub enum HostNotice {
    Show {
        notification: Notification,
        undo: Option<UndoNotice>,
    },
    DismissUndo(UndoNotice),
}

/// Identifies the editor, page visit, and document state of one undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UndoNotice {
    editor: EntityId,
    page_generation: u64,
    session: u64,
    revision: u64,
}

pub type HostNoticeHandler = Box<dyn Fn(HostNotice, &mut App)>;

#[derive(Default)]
pub(super) struct HostNotices {
    handler: Option<HostNoticeHandler>,
    undo: Option<UndoNotice>,
}

impl PlaygroundView {
    /// Set the host callback for notice delivery and dismissal.
    ///
    /// The callback can run while the host updates the editor. Defer host entity updates.
    pub fn set_on_host_notice(&mut self, handler: HostNoticeHandler, cx: &mut Context<Self>) {
        self.dismiss_host_undo_notice(cx);
        if self.host_notices.handler.replace(handler).is_none() {
            let editor = cx.entity();
            App::observe(cx, &editor, |editor, app| {
                let view = editor.read(app);
                if view
                    .host_notices
                    .undo
                    .is_some_and(|undo| !view.can_undo_host_notice(undo))
                {
                    editor.update(app, |view, cx| view.dismiss_host_undo_notice(cx));
                }
            })
            .detach();
            cx.on_release(|view, app| view.dismiss_host_undo_notice(app))
                .detach();
        }
    }

    /// Show a notification after a successful edit. Set `with_undo` after an isolated undo step.
    pub(crate) fn emit_host_notice(
        &mut self,
        notification: Notification,
        with_undo: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.host_notices.handler.is_none() {
            return false;
        }
        let undo = if with_undo {
            self.dismiss_host_undo_notice(cx);
            let undo = self.undo_notice_at(cx.entity_id());
            self.host_notices.undo = undo;
            undo
        } else {
            None
        };
        if let Some(handler) = &self.host_notices.handler {
            handler(HostNotice::Show { notification, undo }, cx);
        }
        true
    }

    /// Show the shared `notifyDocCreated` notification after moving content into a linked doc.
    pub(crate) fn emit_linked_doc_created_notice(&mut self, cx: &mut Context<Self>) {
        let notification = Notification::info(Key::EditorLinkedDocCreatedTitle.t(self.locale))
            .message(Key::EditorLinkedDocCreatedMessage.t(self.locale))
            .duration_ms(10_000.0);
        let _ = self.emit_host_notice(notification, true, cx);
    }

    fn undo_notice_at(&self, editor: EntityId) -> Option<UndoNotice> {
        let page = self.page()?;
        let readonly = match self.mode {
            PlaygroundMode::Page => self.page_readonly,
            PlaygroundMode::Edgeless => self.page_readonly || self.edgeless_readonly,
        };
        (!readonly && page.can_undo()).then(|| UndoNotice {
            editor,
            page_generation: self.page_generation(),
            session: page.instance_id(),
            revision: page.revision(),
        })
    }

    /// Check the step again before delivery or before an action runs.
    pub fn can_undo_host_notice(&self, undo: UndoNotice) -> bool {
        self.host_notices.undo == Some(undo) && self.undo_notice_at(undo.editor) == Some(undo)
    }

    pub(crate) fn refresh_host_undo_notice(&mut self, app: &mut App) {
        if self
            .host_notices
            .undo
            .is_some_and(|undo| !self.can_undo_host_notice(undo))
        {
            self.dismiss_host_undo_notice(app);
        }
    }

    /// Close an Undo notice when the host hides or detaches this editor.
    pub fn dismiss_host_undo_notice(&mut self, app: &mut App) {
        if let Some(undo) = self.host_notices.undo.take()
            && let Some(handler) = &self.host_notices.handler
        {
            handler(HostNotice::DismissUndo(undo), app);
        }
    }

    /// Undo this notice's step if the same editor still shows it and no input method composes.
    pub fn undo_host_notice(
        &mut self,
        undo: UndoNotice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DocResult<bool> {
        if !self.can_undo_host_notice(undo) || self.has_active_ime_composition(cx) {
            return Ok(false);
        }
        self.history(false, window, cx)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use blocksuite_editor::directory::EditorDocMode;
    use blocksuite_playground_doc::{
        read::{BlockContent, NoteDisplayMode},
        schema::{BlockSpec, ParagraphType},
    };
    use ui::{
        AppContext as _, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, px, size,
    };
    use ui_kit::notification::Tone;
    use y_octo::{Any, TextAttributes};

    use super::*;
    use crate::{
        PlaygroundOptions,
        edgeless::EdgelessElementAction,
        overlays::{LinkPopupAction, LinkPopupTarget, LinkedDocSource, OverlayEvent},
    };

    fn start_notice_view(
        mode: PlaygroundMode,
    ) -> (
        ui::ApplicationHandle,
        ui::WindowHandle<PlaygroundView>,
        ui::HeadlessWindow,
        Rc<RefCell<Vec<HostNotice>>>,
    ) {
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let app = ui::Application::with_platform(platform.clone()).run_embedded(|_| {});
        let notices = Rc::new(RefCell::new(Vec::new()));
        let notices_cb = Rc::clone(&notices);
        let win = app.update(|cx| {
            crate::theme::register_bundled_fonts(cx).unwrap();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.0), px(0.0)),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..WindowOptions::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let mut view = PlaygroundView::with_options(
                            PlaygroundOptions {
                                mode,
                                ..PlaygroundOptions::default()
                            },
                            cx,
                        );
                        view.set_on_host_notice(
                            Box::new(move |notice, _| notices_cb.borrow_mut().push(notice)),
                            cx,
                        );
                        view
                    })
                },
            )
            .unwrap()
        });
        let hw = platform.windows().into_iter().next().unwrap();
        (app, win, hw, notices)
    }

    #[test]
    fn edgeless_note_display_and_linked_doc_entries_emit_undo_notices() {
        let (app, win, hw, notices) = start_notice_view(PlaygroundMode::Edgeless);
        app.update(|cx| {
            win.update(cx, |v, _, cx| {
                let root_id = v.page_snapshot().unwrap().root.as_ref().unwrap().id.clone();
                v.edit_page(cx, move |page| {
                    page.add_block(
                        "note-toggle",
                        BlockSpec::Note {
                            xywh: Some("[60,380,260,120]".into()),
                        },
                        Some(&root_id),
                        None,
                        10,
                    )?;
                    page.add_block(
                        "note-toggle-p",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Note body".into(),
                        },
                        Some("note-toggle"),
                        None,
                        10,
                    )
                })
                .unwrap();
                v.edgeless_set_selection(["note-toggle".into()], cx);
            })
            .unwrap();
        });
        hw.request_frame();
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                // Edgeless Note -> ToggleNoteDisplayMode (Both -> EdgelessOnly -> Both) + Undo.
                v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteDisplayMode, cx);
                v.apply_edgeless_element_action(EdgelessElementAction::ToggleNoteDisplayMode, cx);

                let (removed, displayed, last_undo) = {
                    let list = notices.borrow();
                    let shows: Vec<_> = list
                        .iter()
                        .filter_map(|n| match n {
                            HostNotice::Show { notification, undo } => Some((notification, *undo)),
                            HostNotice::DismissUndo(_) => None,
                        })
                        .collect();
                    assert_eq!(shows.len(), 2);
                    (
                        shows[0].0.clone(),
                        shows[1].0.clone(),
                        shows[1].1.expect("undo token"),
                    )
                };
                assert_eq!(removed.tone, Tone::Success);
                assert_eq!(removed.title.as_ref(), "Note removed from Page Mode");
                assert_eq!(
                    removed.message.as_deref(),
                    Some(
                        "Content removed from your page. Find it in the TOC for quick navigation."
                    )
                );
                assert_eq!(removed.duration_ms, 5_000.0);
                assert_eq!(removed.actions.len(), 1);
                assert_eq!(removed.actions[0].key, NOTICE_ACTION_VIEW_IN_TOC);
                assert_eq!(removed.actions[0].label.as_ref(), "View in Toc");

                assert_eq!(displayed.tone, Tone::Success);
                assert_eq!(displayed.title.as_ref(), "Note displayed in Page Mode");
                assert!(v.undo_host_notice(last_undo, w, cx).unwrap());
                assert!(matches!(
                    v.page_snapshot()
                        .unwrap()
                        .block("note-toggle")
                        .unwrap()
                        .content,
                    BlockContent::Note {
                        display_mode: NoteDisplayMode::EdgelessOnly,
                        ..
                    }
                ));

                // Note quick action -> TurnIntoLinkedDoc + Undo.
                notices.borrow_mut().clear();
                v.edgeless_move_note_into_linked_doc("note-toggle", "Note Linked", cx);
                let note_undo = match notices.borrow().last().unwrap() {
                    HostNotice::Show { notification, undo } => {
                        assert_eq!(notification.tone, Tone::Info);
                        assert_eq!(notification.title.as_ref(), "Linked doc created");
                        assert_eq!(
                            notification.message.as_deref(),
                            Some("You can click undo to recovery block content")
                        );
                        assert_eq!(notification.duration_ms, 10_000.0);
                        undo.expect("undo token")
                    }
                    other => panic!("unexpected notice: {other:?}"),
                };
                assert!(v.undo_host_notice(note_undo, w, cx).unwrap());
                assert!(v.page_snapshot().unwrap().block("note-toggle").is_some());

                // Edgeless selection More -> CreateLinkedDoc + Undo.
                notices.borrow_mut().clear();
                v.edgeless_move_elements_into_linked_doc(
                    &["note-toggle".into()],
                    "Selection Linked",
                    cx,
                );
                let sel_undo = match notices.borrow().last().unwrap() {
                    HostNotice::Show { notification, undo } => {
                        assert_eq!(notification.tone, Tone::Info);
                        assert_eq!(notification.title.as_ref(), "Linked doc created");
                        assert_eq!(notification.duration_ms, 10_000.0);
                        undo.expect("undo token")
                    }
                    other => panic!("unexpected notice: {other:?}"),
                };
                assert!(v.undo_host_notice(sel_undo, w, cx).unwrap());
                assert!(v.page_snapshot().unwrap().block("note-toggle").is_some());
            })
            .unwrap();
        });
    }

    #[test]
    fn page_linked_doc_reference_embed_and_card_reset_emit_undo_notices() {
        let (app, win, _hw, notices) = start_notice_view(PlaygroundMode::Page);
        app.update(|cx| {
            win.update(cx, |v, w, cx| {
                let target = v
                    .create_linked_doc("Target Doc", EditorDocMode::Page, None)
                    .unwrap();
                let note_id = v
                    .page_snapshot()
                    .unwrap()
                    .root
                    .as_ref()
                    .unwrap()
                    .children
                    .iter()
                    .find(|b| matches!(b.content, BlockContent::Note { .. }))
                    .unwrap()
                    .id
                    .clone();
                let target_id = target.id.to_string();
                v.edit_page(cx, move |page| {
                    page.add_block(
                        "p-move",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: "Move me".into(),
                        },
                        Some(&note_id),
                        None,
                        10,
                    )?;
                    page.add_block(
                        "p-ref",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: " ".into(),
                        },
                        Some(&note_id),
                        None,
                        10,
                    )?;
                    page.format_text(
                        "p-ref",
                        "prop:text",
                        0,
                        1,
                        TextAttributes::from([(
                            "reference".to_string(),
                            Any::Object(Box::new(
                                [
                                    ("type".to_string(), Any::String("LinkedPage".into())),
                                    ("pageId".to_string(), Any::String(target_id.clone())),
                                    ("title".to_string(), Any::String("Custom Alias".into())),
                                ]
                                .into_iter()
                                .collect(),
                            )),
                        )]),
                        10,
                    )?;
                    page.add_block(
                        "card-reset",
                        BlockSpec::EmbedLinkedDoc {
                            page_id: target_id.clone(),
                            style: "horizontal".into(),
                            caption: String::new(),
                        },
                        Some(&note_id),
                        None,
                        10,
                    )?;
                    page.set_block_prop(
                        "card-reset",
                        "prop:title",
                        y_octo::SessionValue::Any(Any::String("Custom Card Title".into())),
                        10,
                    )
                })
                .unwrap();

                // Page format bar -> Create linked doc.
                v.set_block_selection(vec!["p-move".into()], false, w, cx);
                v.run_create_linked_doc(
                    LinkedDocSource::Blocks(vec!["p-move".into()]),
                    "Moved Page",
                    w,
                    cx,
                )
                .unwrap();
                let page_undo = match notices.borrow().last().unwrap() {
                    HostNotice::Show { notification, undo } => {
                        assert_eq!(notification.tone, Tone::Info);
                        assert_eq!(notification.title.as_ref(), "Linked doc created");
                        undo.expect("undo token")
                    }
                    other => panic!("unexpected notice: {other:?}"),
                };
                assert!(v.undo_host_notice(page_undo, w, cx).unwrap());

                // Inline reference with custom alias -> Embed view.
                notices.borrow_mut().clear();
                v.overlays.open_link_popup(
                    LinkPopupTarget::Reference {
                        block_id: "p-ref".into(),
                        utf16_offset: 0,
                        page_id: target.id.to_string(),
                        title: "Custom Alias".into(),
                        can_convert: true,
                        can_embed: true,
                    },
                    None,
                    false,
                    10.0,
                );
                v.dispatch_overlay(
                    OverlayEvent::LinkPopupAction(LinkPopupAction::ConvertToEmbed),
                    w,
                    cx,
                );
                let ref_undo = match notices.borrow().last().unwrap() {
                    HostNotice::Show { notification, undo } => {
                        assert_eq!(notification.tone, Tone::Info);
                        assert_eq!(notification.title.as_ref(), "Embed View Restored");
                        assert_eq!(
                            notification.message.as_deref(),
                            Some(
                                "Custom alias removed. The linked doc now displays the original title and description."
                            )
                        );
                        undo.expect("undo token")
                    }
                    other => panic!("unexpected notice: {other:?}"),
                };
                assert!(v.undo_host_notice(ref_undo, w, cx).unwrap());

                // Linked card edit -> Reset (clear custom title and description); Save emits none.
                notices.borrow_mut().clear();
                v.set_media_card_alias(
                    "card-reset",
                    Some("Updated Title".into()),
                    Some("Updated Desc".into()),
                    w,
                    cx,
                )
                .unwrap();
                assert!(notices.borrow().is_empty(), "Save must not emit reset notice");

                v.set_media_card_alias("card-reset", None, None, w, cx)
                    .unwrap();
                let reset_undo = match notices.borrow().last().unwrap() {
                    HostNotice::Show { notification, undo } => {
                        assert_eq!(notification.tone, Tone::Info);
                        assert_eq!(notification.title.as_ref(), "Reset successful");
                        assert_eq!(
                            notification.message.as_deref(),
                            Some(
                                "Card view has been restored to original doc title and description. All custom aliases have been removed."
                            )
                        );
                        undo.expect("undo token")
                    }
                    other => panic!("unexpected notice: {other:?}"),
                };
                assert!(v.undo_host_notice(reset_undo, w, cx).unwrap());
            })
            .unwrap();
        });
    }
}
