//! The blink of the editing caret and its focus.

use super::*;
use crate::PlaygroundMode;

/// Half-period of the editing text caret blink in milliseconds (`500ms` on / `500ms` off).
pub const CARET_BLINK_HALF_PERIOD_MS: f64 = 500.0;

/// The focus of the editor as the caret sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CaretFocus {
    /// The editor did not have the focus yet. Its caret shows and blinks, so a host or a test
    /// that sets a selection without the focus still draws the caret.
    #[default]
    Never,
    /// The editor has the focus in an active window.
    Focused,
    /// The editor or its window lost the focus: the caret hides and does not blink.
    Lost,
}

impl PlaygroundView {
    /// Closed-form scheduler-clock caret opacity (`1.0` for `0..500ms`, `0.0` for `500..1000ms`),
    /// failing open to solid `1.0` whenever no periodic blink timer is active. The caret is
    /// hidden (`0.0`) after the editor or its window lost the focus.
    pub fn caret_blink_alpha(&self, now_ms: f64) -> f32 {
        if self.caret_focus == CaretFocus::Lost {
            return 0.0;
        }
        if self.caret_blink_task.is_none() {
            return 1.0;
        }
        let elapsed = (now_ms - self.caret_active_since_ms).max(0.0);
        if (elapsed % (2.0 * CARET_BLINK_HALF_PERIOD_MS)) < CARET_BLINK_HALF_PERIOD_MS {
            1.0
        } else {
            0.0
        }
    }

    /// Whether a visible collapsed caret is currently mounted in the page body or a table cell
    /// (and not superseded by the link bar or an Edgeless label editor).
    fn has_blinking_collapsed_caret(&self) -> bool {
        if self.caret_focus == CaretFocus::Lost
            || self.mode != PlaygroundMode::Page
            || self.overlays.active_text_field().is_some()
            || self.edgeless.authoring.label_editor().is_some()
        {
            return false;
        }
        if let Some(cell) = self.table_cell.as_ref() {
            return cell.input.selection.is_empty();
        }
        if let Some(ed) = self.caption_editor.as_ref() {
            return ed.input.selection.is_empty();
        }
        if let Some(db) = self.database_input.as_ref() {
            return db.anchored.input.selection.is_empty();
        }
        self.editor.selection.as_ref().is_some_and(|s| s.empty())
    }

    /// Whether the caret blink timer runs (only for a collapsed caret in the focused editor).
    pub fn caret_blink_running(&self) -> bool {
        self.caret_blink_task.is_some()
    }

    /// Hide the caret once the editor or its window loses the focus, as a browser hides the
    /// caret of a blurred `contenteditable` element, and stop the blink. Getting the focus back
    /// shows the caret solid and starts the blink again.
    pub(crate) fn sync_caret_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = window.is_window_active()
            && (self.editor_focus.contains_focused(window, cx)
                || self.context_menu_focus.is_focused(window));
        let next = match (self.caret_focus, focused) {
            (_, true) => CaretFocus::Focused,
            (CaretFocus::Never, false) => CaretFocus::Never,
            (CaretFocus::Focused | CaretFocus::Lost, false) => CaretFocus::Lost,
        };
        let shown = |focus| focus != CaretFocus::Lost;
        if shown(std::mem::replace(&mut self.caret_focus, next)) != shown(next) {
            self.reset_caret_blink(cx);
        }
    }

    /// Reset the caret blink phase so the caret is solid for the next `500ms` and schedule
    /// scheduler-clock redraws on each `500ms` phase boundary while a collapsed caret remains active.
    pub(crate) fn reset_caret_blink(&mut self, cx: &mut Context<Self>) {
        self.caret_active_since_ms = self.now_ms(cx);
        if !self.has_blinking_collapsed_caret() {
            self.caret_blink_task = None;
            return;
        }
        self.caret_blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(
                        CARET_BLINK_HALF_PERIOD_MS as u64,
                    ))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let active = this.has_blinking_collapsed_caret();
                        if active {
                            cx.notify();
                        } else {
                            this.caret_blink_task = None;
                        }
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
    use ui::{AppContext as _, Application, HeadlessPlatform, WindowHandle, WindowOptions};

    use super::CaretFocus;
    use crate::{
        DocState, HOME_PAGE_ID, PlaygroundView,
        editor_session::{DocPoint, DocumentSelection},
    };

    /// A page with a paragraph `p`, a table `tbl`, and a code block `code` with a caption.
    fn caret_doc() -> DocState {
        let mut doc = DocState::new("caret-focus", 71).expect("doc");
        doc.workspace
            .create_page(HOME_PAGE_ID, "Caret", 1)
            .expect("page");
        let page = doc.workspace.ensure_page(HOME_PAGE_ID).expect("page");
        let mut add = |id: &str, spec: BlockSpec, parent: Option<&str>| {
            page.add_block(id, spec, parent, None, 1).expect("block");
        };
        add(
            "root",
            BlockSpec::Page {
                title: "Caret".into(),
            },
            None,
        );
        add("note", BlockSpec::Note { xywh: None }, Some("root"));
        let paragraph = BlockSpec::Paragraph {
            paragraph_type: ParagraphType::Text,
            text: "Caret focus".into(),
        };
        add("p", paragraph, Some("note"));
        let table = BlockSpec::Table {
            rows: vec![vec!["A".into(), "B".into()]],
        };
        add("tbl", table, Some("note"));
        let code = BlockSpec::Code {
            text: "let x = 1;".into(),
            language: Some("rust".into()),
            caption: "Caption".into(),
        };
        add("code", code, Some("note"));
        doc
    }

    struct View {
        app: ui::ApplicationHandle,
        handle: WindowHandle<PlaygroundView>,
        window: ui::HeadlessWindow,
    }

    impl View {
        /// A view in a headless window. With `outside_focus`, a handle outside the editor holds
        /// the focus before the first frame, so the view does not give it to its editor.
        fn open(outside_focus: bool) -> Self {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                crate::register_bundled_fonts(cx).expect("fonts");
            });
            let handle = app.update(|cx| {
                cx.open_window(WindowOptions::default(), |window, cx| {
                    if outside_focus {
                        let outside = cx.focus_handle();
                        window.focus(&outside, cx);
                        std::mem::forget(outside);
                    }
                    cx.new(|cx| {
                        let mut view = PlaygroundView::new(cx);
                        view.set_document(caret_doc(), cx);
                        view
                    })
                })
                .expect("window")
            });
            let window = platform.windows().into_iter().next().expect("window");
            let view = Self {
                app,
                handle,
                window,
            };
            view.window.request_frame();
            view
        }

        fn update<T>(
            &self,
            f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> T,
        ) -> T {
            self.app
                .update(|cx| self.handle.update(cx, f).expect("view"))
        }

        /// The caret state that one drawn frame shows: the focus of the editor, whether the
        /// frame paints the page caret, its opacity, and whether the blink timer runs.
        fn frame(&self) -> (CaretFocus, bool, f32, bool) {
            self.window.request_frame();
            self.update(|view, window, cx| {
                let painted = window
                    .frame_snapshot()
                    .elements
                    .contains_key("page.local_caret");
                let alpha = view.caret_blink_alpha(view.now_ms(cx));
                (view.caret_focus, painted, alpha, view.caret_blink_running())
            })
        }
    }

    type Act = fn(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>);

    /// Move the focus to a handle outside the editor that stays alive for the test.
    fn focus_outside(
        _: &mut PlaygroundView,
        w: &mut ui::Window,
        cx: &mut ui::Context<PlaygroundView>,
    ) {
        let outside = cx.focus_handle();
        w.focus(&outside, cx);
        std::mem::forget(outside);
    }

    fn place_caret(
        view: &mut PlaygroundView,
        w: &mut ui::Window,
        cx: &mut ui::Context<PlaygroundView>,
    ) {
        view.select_document_range(DocumentSelection::caret(DocPoint::new("p", 2)), w, cx);
    }

    #[test]
    fn caret_hides_and_stops_blinking_after_focus_loss_and_returns_on_refocus() {
        use CaretFocus::{Focused, Lost};
        // (case, the editing caret to place, the page caret it paints while focused)
        let starts: [(&str, Act, bool); 3] = [
            ("body", place_caret, true),
            (
                "table cell",
                |view, w, cx| {
                    let (tbl, row, col) = ("tbl".into(), "row-0".into(), "col-0".into());
                    view.focus_table_cell(tbl, row, col, None, w, cx);
                },
                false,
            ),
            (
                "caption",
                |view, w, cx| view.focus_caption("code".into(), None, 1, false, w, cx),
                false,
            ),
        ];
        // The focus moves to a handle outside the editor, then back without a selection change.
        let blur: Act = focus_outside;
        let refocus: Act = |view, w, cx| view.editor_focus.focus(w, cx);
        let menu: Act = |view, w, cx| view.context_menu_focus.focus(w, cx);
        for (case, start, page_caret) in starts {
            let view = View::open(false);
            view.update(start);
            let (focus, painted, alpha, running) = view.frame();
            assert_eq!(
                (focus, painted, alpha, running),
                (Focused, page_caret, 1.0, true),
                "{case}"
            );
            // (step, action, focus, whether the caret shows and blinks)
            let steps: [(&str, Act, CaretFocus, bool); 3] = [
                ("blurred", blur, Lost, false),
                ("focused again", refocus, Focused, true),
                ("context menu", menu, Focused, true),
            ];
            for (step, act, expected, shown) in steps {
                view.update(act);
                let (focus, painted, alpha, running) = view.frame();
                let alpha_expected = if shown { 1.0 } else { 0.0 };
                assert_eq!(focus, expected, "{case}: {step}");
                assert_eq!(painted, page_caret && shown, "{case}: {step}");
                assert_eq!((alpha, running), (alpha_expected, shown), "{case}: {step}");
            }
        }
    }

    #[test]
    fn caret_of_an_editor_that_never_had_focus_shows_and_blinks() {
        let view = View::open(true);
        view.update(|view, w, cx| {
            let caret = DocumentSelection::caret(DocPoint::new("p", 2));
            view.change_selection(caret, w, cx);
        });
        assert_eq!(view.frame(), (CaretFocus::Never, true, 1.0, true));
    }

    #[test]
    fn a_view_without_any_focus_takes_it_and_shows_its_caret_in_the_same_frame() {
        let view = View::open(false);
        view.update(place_caret);
        view.frame();
        view.update(|_, w, cx| w.blur(cx));
        // The view gives the empty window focus to its editor while it draws this one frame.
        let (focus, painted, alpha, running) = view.frame();
        let focused = view.update(|view, w, cx| view.editor_focus.contains_focused(w, cx));
        assert!(focused);
        assert_eq!(
            (focus, painted, alpha, running),
            (CaretFocus::Focused, true, 1.0, true)
        );
    }
}
