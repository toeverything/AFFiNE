use ui::{Context, Window};

use super::*;

fn canonical_bits(value: f32) -> u32 {
    if value == 0.0 { 0 } else { value.to_bits() }
}

/// The smallest keyboard inset (logical px) that is kept as the learned keyboard height.
/// Smaller insets are entry animation frames or accessory bars.
pub(crate) const MIN_REMEMBERED_KEYBOARD_HEIGHT: f32 = 160.0;

/// Cached per-frame software-keyboard and bottom safe-area insets (logical px).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ImeInsetsState {
    pub(crate) last_keyboard: f32,
    /// Whether that keyboard typed into this view, not into a sheet or dock over it.
    pub(crate) keyboard_in_view: bool,
    pub(crate) last_bottom: f32,
    pub(crate) last_safe_bottom: f32,
    pub(crate) host_override: f32,
    pub(crate) host_bottom_inset: f32,
    /// Learned software keyboard height, index 0 for portrait and 1 for landscape.
    pub(crate) last_keyboard_height_by_orientation: [Option<f32>; 2],
    pub(crate) keyboard_hidden_by_toolbar: bool,
    pub(crate) host_toolbar_suppressed: bool,
}

impl ImeInsetsState {
    /// Records the latest keyboard inset and whether that keyboard belongs to this view.
    pub(crate) fn set_keyboard_state(&mut self, height_px: f32, owns_keyboard: bool) {
        self.last_keyboard = height_px;
        self.keyboard_in_view = owns_keyboard && height_px > 0.0;
    }

    /// Clears the active keyboard inset and ownership together when the keyboard closes.
    pub(crate) fn clear_keyboard_state(&mut self) {
        self.set_keyboard_state(0.0, false);
    }
}

impl PlaygroundView {
    /// Clears dismissed/hidden keyboard flags and closes any docked keyboard tool panel,
    /// keeping the caret reveal flag ready for focus changes without requiring a `Window`.
    pub(crate) fn clear_keyboard_dismissed_state(&mut self) {
        self.keyboard_toolbar_dismissed = false;
        self.ime_insets.keyboard_hidden_by_toolbar = false;
        self.overlays.close_keyboard_toolbar_panel();
        self.editor.reveal = true;
    }

    /// Single recovery entry point when user interaction or editing actions return focus
    /// to editable content: clears dismissal state, closes any docked panel, requests the
    /// virtual keyboard when appropriate, and notifies native text-selection observers.
    pub(crate) fn restore_software_keyboard(&mut self, window: &mut Window) {
        self.clear_keyboard_dismissed_state();
        if self.wants_software_keyboard() {
            window.request_virtual_keyboard();
        }
        window.notify_text_selection_changed(&self.editor_focus);
    }

    /// Applies an explicit host-reported software keyboard height (logical px) in
    /// addition to `window.insets().ime.bottom`.
    pub fn set_host_ime_bottom(&mut self, height_px: f32) {
        self.ime_insets.host_override = height_px.max(0.0);
    }

    /// Sets an explicit host-reserved bottom inset (logical px) for floating overlays such as
    /// host-contributed selection bars above the canvas bottom edge (applied on touch form
    /// factors). Returns `true` when the inset changed.
    pub fn set_host_bottom_inset(&mut self, height_px: f32) -> bool {
        let next = height_px.max(0.0);
        if canonical_bits(self.ime_insets.host_bottom_inset) == canonical_bits(next) {
            return false;
        }
        self.ime_insets.host_bottom_inset = next;
        true
    }

    fn ime_notify_snapshot(&self) -> (u32, u32, [Option<u32>; 2], u32, u8, bool) {
        (
            canonical_bits(self.ime_insets.last_keyboard),
            canonical_bits(self.ime_insets.last_bottom),
            self.ime_insets
                .last_keyboard_height_by_orientation
                .map(|v| v.map(canonical_bits)),
            canonical_bits(self.ime_insets.last_safe_bottom),
            self.keyboard_toolbar_notify_state(),
            self.editor.reveal,
        )
    }

    /// Let a host dock own the toolbar slot until it closes.
    pub fn set_host_keyboard_toolbar_suppressed(&mut self, suppressed: bool) {
        self.ime_insets.host_toolbar_suppressed = suppressed;
    }

    /// Apply the keyboard height that the host resolved before the view draws, and report
    /// whether the keyboard toolbar or one of its panels shows with it in a viewport
    /// `viewport_width` wide. A host that lays out around the toolbar reads this before its own
    /// layout, so it never lags a frame behind.
    pub fn sync_host_keyboard(
        &mut self,
        height_px: f32,
        viewport_width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let before = self.ime_notify_snapshot();
        self.set_host_ime_bottom(height_px);
        self.sync_ime_insets(window, cx);
        self.sync_keyboard_toolbar_visible(viewport_width, window);
        if self.ime_notify_snapshot() != before {
            cx.notify();
        }
        self.keyboard_toolbar_visible()
    }

    /// What decides the keyboard toolbar apart from the window focus and insets, as bits. A
    /// host that lays out around the toolbar draws again when they change.
    pub fn keyboard_toolbar_notify_state(&self) -> u8 {
        [
            self.mode == crate::PlaygroundMode::Page,
            self.page_readonly,
            self.editor.selection.is_some(),
            self.keyboard_toolbar_dismissed,
            self.overlays.keyboard_toolbar_active_panel().is_some(),
            self.table_cell.is_some(),
            self.database_record_sheet.is_some(),
            self.keyboard_toolbar_visible(),
        ]
        .into_iter()
        .fold(0, |bits, on| bits << 1 | u8::from(on))
    }

    /// Whether the docked table toolbar of an editable focused table cell takes the slot of
    /// the keyboard toolbar.
    pub(super) fn table_bar_owns_keyboard_slot(&self, viewport_width: f32) -> bool {
        super::uses_mobile_keyboard_slot(self.is_touch_host(), self.hide_chrome, viewport_width)
            && self.database_record_sheet.is_none()
            && self.table_cell.is_some()
            && !self.table_is_readonly()
    }

    /// Show the keyboard toolbar for a writable Page-mode text selection that has the editor
    /// focus, in the mobile slot or over the software keyboard, until `Dismiss`. A record sheet
    /// or the table toolbar takes its place. A toolbar that shows reveals the caret.
    ///
    /// A keyboard that `Dismiss` took down stays down while the toolbar hides only because the
    /// editor lost the focus or a host dock took the slot. So it does not come back when a sheet
    /// or dock closes. Any other reason to hide the toolbar clears that state.
    pub(super) fn sync_keyboard_toolbar_visible(&mut self, viewport_width: f32, window: &Window) {
        let mobile_slot = super::uses_mobile_keyboard_slot(
            self.is_touch_host(),
            self.hide_chrome,
            viewport_width,
        );
        let page_wants_toolbar = self.mode == crate::PlaygroundMode::Page
            && self.database_record_sheet.is_none()
            && !self.table_bar_owns_keyboard_slot(viewport_width)
            && !self.page_readonly
            && (mobile_slot || self.effective_ime_bottom(window) > 0.0)
            && self.editor.selection.is_some()
            && !self.keyboard_toolbar_dismissed;
        let visible = page_wants_toolbar
            && !self.ime_insets.host_toolbar_suppressed
            && self.editor_focus.is_focused(window);
        if visible && !self.overlays.keyboard_toolbar_visible() {
            self.editor.reveal = true;
        }
        if !page_wants_toolbar {
            self.ime_insets.keyboard_hidden_by_toolbar = false;
        }
        self.overlays.set_keyboard_toolbar_visible(visible);
    }

    /// Recomputes bottom safe-area/IME overlap after `set_embedded_rect` updates the canvas
    /// bounds in window space, returning `true` when the editor needs another frame to apply
    /// the updated inset.
    pub fn refresh_embedded_ime_overlap(&mut self, window: &Window, cx: &ui::App) -> bool {
        let before = self.ime_notify_snapshot();
        self.sync_ime_insets(window, cx);
        self.ime_notify_snapshot() != before
    }

    /// Bottom inset (logical px) that actually overlaps this view's canvas in window space.
    ///
    /// When a host places this view above a tab bar, bottom dock, or safe-area/IME padding,
    /// `embedded_probe` records the canvas's window-space bottom (`oy + h`), so any portion of
    /// `window_bottom_inset` already cleared below the canvas is not subtracted a second time.
    pub(crate) fn canvas_bottom_overlap(&self, window_bottom_inset: f32, window: &Window) -> f32 {
        let inset = window_bottom_inset.max(0.0);
        if inset <= 0.0 {
            return 0.0;
        }
        let Some((_, oy, _, h)) = self
            .embedded_probe
            .get()
            .filter(|(_, _, w, h)| *w > 0.0 && *h > 0.0)
        else {
            return inset;
        };
        let window_h = f32::from(window.viewport_size().height).max(0.0);
        let canvas_bottom = (oy + h).clamp(0.0, window_h);
        (canvas_bottom - (window_h - inset)).max(0.0)
    }

    pub(crate) fn effective_ime_bottom(&self, window: &Window) -> f32 {
        f32::from(window.insets().ime.bottom)
            .max(self.ime_insets.host_override)
            .max(0.0)
    }

    /// Software-keyboard bottom overlap (logical px) clipped to this view's embedded canvas.
    pub(crate) fn canvas_ime_bottom(&self, window: &Window) -> f32 {
        self.canvas_bottom_overlap(self.effective_ime_bottom(window), window)
    }

    /// Whether the software keyboard types into this view.
    ///
    /// Uses the focus subtree rooted at `editor_focus`, plus an active Edgeless label link field
    /// on its opening frame (before its first paint) and while a remote edit is returning focus
    /// from a closed link field back to the editor.
    fn owns_keyboard(&self, window: &Window, cx: &ui::App) -> bool {
        self.editor_focus.contains_focused(window, cx)
            || self.has_focused_edgeless_label_link_field(window, cx)
            || (window.focused(cx).is_none()
                && self.edgeless.authoring.label_editor().is_some_and(
                    crate::edgeless::EdgelessLabelEditor::pending_restore_editor_focus,
                ))
    }

    /// Follow the bottom insets of the window.
    ///
    /// Only the keyboard of this view changes its keyboard state. It counts as closed when it
    /// moves down or when a sheet or dock takes it, so the state after the close does not depend
    /// on text input in the sheet or dock.
    pub(super) fn sync_ime_insets(&mut self, window: &Window, cx: &ui::App) {
        let kb_inset = self.effective_ime_bottom(window);
        let owns_keyboard = self.owns_keyboard(window, cx);
        let keyboard_in_view = owns_keyboard && kb_inset > 0.0;
        let raw_eff_bottom = f32::from(window.insets().effective().bottom)
            .max(kb_inset)
            .max(0.0);
        let eff_bottom = self.canvas_bottom_overlap(raw_eff_bottom, window);
        if self.ime_insets.last_keyboard > 0.0
            && self.ime_insets.keyboard_in_view
            && !keyboard_in_view
        {
            if !self.ime_insets.keyboard_hidden_by_toolbar
                && self.overlays.keyboard_toolbar_active_panel().is_none()
            {
                self.keyboard_toolbar_dismissed = true;
                self.overlays.set_keyboard_toolbar_visible(false);
            }
        } else if keyboard_in_view && self.ime_insets.last_keyboard == 0.0 {
            self.clear_keyboard_dismissed_state();
        } else if owns_keyboard
            && (kb_inset > self.ime_insets.last_keyboard
                || eff_bottom > self.ime_insets.last_bottom)
        {
            self.editor.reveal = true;
        }
        let viewport = window.viewport_size();
        let orientation = usize::from(viewport.width > viewport.height);
        let mut remembered = self.ime_insets.last_keyboard_height_by_orientation[orientation];
        if owns_keyboard
            && kb_inset >= MIN_REMEMBERED_KEYBOARD_HEIGHT
            && (kb_inset > self.ime_insets.last_keyboard || remembered.is_none())
            && self.wants_software_keyboard()
        {
            remembered = Some(kb_inset);
            self.ime_insets.last_keyboard_height_by_orientation[orientation] = remembered;
        }
        self.ime_insets.set_keyboard_state(kb_inset, owns_keyboard);
        self.ime_insets.last_bottom = eff_bottom;
        let safe_bottom = f32::from(window.insets().safe_area.bottom);
        let clamped_safe_bottom = if safe_bottom.is_finite() {
            self.canvas_bottom_overlap(safe_bottom.max(0.0), window)
        } else {
            0.0
        };
        self.ime_insets.last_safe_bottom = clamped_safe_bottom;
        self.overlays
            .set_keyboard_toolbar_last_keyboard_height(remembered);
        self.overlays
            .set_keyboard_toolbar_safe_bottom(clamped_safe_bottom);
    }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};

    use super::MIN_REMEMBERED_KEYBOARD_HEIGHT;
    use crate::{
        DocState, FormFactor, HOME_PAGE_ID, PlaygroundMode, PlaygroundOptions, PlaygroundView,
        media_picker::PendingMediaPick,
        overlays::{
            ActiveSelection, FormatAction, KEYBOARD_TOOLBAR_HEIGHT, KeyboardToolbarAction,
            OverlayEvent,
        },
        showcase::ShowcaseSeed,
        tests::{Session, open},
    };

    fn phone(width: u32, height: u32) -> Session {
        let session = open(
            width,
            height,
            PlaygroundOptions::for_form_factor(FormFactor::Phone),
        );
        session.frame();
        session
    }

    fn update<R>(
        session: &Session,
        f: impl FnOnce(&mut PlaygroundView, &mut ui::Window, &mut ui::Context<PlaygroundView>) -> R,
    ) -> R {
        session
            .app
            .update(|cx| session.window.update(cx, f).expect("update view"))
    }

    fn overlay(session: &Session, event: OverlayEvent) {
        update(session, |v, w, cx| v.dispatch_overlay(event, w, cx));
        session.frame();
    }

    fn select_body(session: &Session) {
        overlay(
            session,
            OverlayEvent::SetSelection(Some(ActiveSelection::caret("showcase-intro", 0))),
        );
    }

    /// Reports one keyboard inset frame and gives the learned heights after it.
    fn keyboard_frame(session: &Session, inset: f32) -> [Option<f32>; 2] {
        session.view(|v, cx| {
            v.set_host_ime_bottom(inset);
            cx.notify();
        });
        session.frame();
        session.view(|v, _| v.ime_insets.last_keyboard_height_by_orientation)
    }

    /// Opens the `More` panel and gives its height, which follows the learned keyboard height.
    fn more_panel_height(session: &Session, window_height: f32) -> f32 {
        overlay(
            session,
            OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::ToggleMorePanel),
        );
        session.view(|v, _| {
            v.overlays().keyboard_toolbar_reserved_height(window_height) - KEYBOARD_TOOLBAR_HEIGHT
        })
    }

    #[test]
    fn learned_keyboard_height_skips_short_and_equal_frames_per_orientation() {
        let portrait = phone(390, 844);
        select_body(&portrait);
        let p = |h: f32| [Some(h), None];
        for (inset, expected, why) in [
            (100.0, [None, None], "entry frame below the minimum"),
            (
                MIN_REMEMBERED_KEYBOARD_HEIGHT,
                p(160.0),
                "first frame at the minimum",
            ),
            (300.0, p(300.0), "rising frame"),
            (200.0, p(300.0), "interactive dismiss frame"),
            (200.0, p(300.0), "equal pause frame"),
            (0.0, p(300.0), "closed keyboard"),
            (120.0, p(300.0), "short frame of the next show"),
            (250.0, p(250.0), "rising frame of the next show"),
            (250.0, p(250.0), "steady frame"),
        ] {
            assert_eq!(keyboard_frame(&portrait, inset), expected, "{why}");
        }
        assert_eq!(more_panel_height(&portrait, 844.0), 250.0);

        let landscape = phone(844, 390);
        select_body(&landscape);
        landscape.view(|v, _| {
            v.ime_insets.last_keyboard_height_by_orientation = p(300.0);
        });
        assert_eq!(
            keyboard_frame(&landscape, 180.0),
            [Some(300.0), Some(180.0)]
        );
        assert_eq!(
            more_panel_height(&landscape, 390.0),
            180.0,
            "the panel reads the slot of the current orientation"
        );
    }

    #[test]
    fn document_and_mode_changes_keep_learned_height_and_clear_keyboard_state() {
        let session = phone(390, 844);
        select_body(&session);
        keyboard_frame(&session, 300.0);
        session.view(|v, _| {
            v.ime_insets.keyboard_hidden_by_toolbar = true;
            v.reset_document_interaction();
            assert_eq!(
                v.ime_insets.last_keyboard_height_by_orientation,
                [Some(300.0), None]
            );
            assert_eq!(v.ime_insets.last_keyboard, 0.0);
            assert!(!v.ime_insets.keyboard_hidden_by_toolbar);
        });

        session.view(|v, cx| {
            v.keyboard_toolbar_dismissed = true;
            v.ime_insets.keyboard_hidden_by_toolbar = true;
            v.pending_media_pick = Some(PendingMediaPick {
                request_id: 1,
                page_id: None,
                anchor: ("showcase-intro".into(), false),
                replace: false,
            });
            v.set_mode_immediate(PlaygroundMode::Edgeless, cx);
            assert!(!v.keyboard_toolbar_dismissed);
            assert!(!v.ime_insets.keyboard_hidden_by_toolbar);
            assert!(v.pending_media_pick.is_none());
        });
    }

    type Step = fn(&Session);

    /// What a sheet or dock over the page does to the editor, and what its close undoes.
    const COVERS: [(&str, Step, Step); 3] = [
        ("focus lost", blur_editor, focus_editor),
        (
            "host dock",
            |s| suppress_toolbar(s, true),
            |s| suppress_toolbar(s, false),
        ),
        (
            "focus lost under a host dock",
            |s| {
                blur_editor(s);
                suppress_toolbar(s, true);
            },
            |s| {
                suppress_toolbar(s, false);
                focus_editor(s);
            },
        ),
    ];

    fn blur_editor(session: &Session) {
        update(session, |v, w, cx| {
            v.context_menu_focus.focus(w, cx);
            cx.notify();
        });
        session.frame();
    }

    fn focus_editor(session: &Session) {
        update(session, |v, w, cx| {
            v.editor_focus.focus(w, cx);
            cx.notify();
        });
        session.frame();
    }

    fn suppress_toolbar(session: &Session, suppressed: bool) {
        session.view(|v, cx| {
            v.set_host_keyboard_toolbar_suppressed(suppressed);
            cx.notify();
        });
        session.frame();
    }

    fn press_toolbar(session: &Session, action: KeyboardToolbarAction) {
        overlay(session, OverlayEvent::KeyboardToolbar(action));
    }

    /// A phone page with a caret whose keyboard `Dismiss` took down.
    fn phone_with_dismissed_keyboard() -> Session {
        let session = phone(390, 844);
        select_body(&session);
        keyboard_frame(&session, 300.0);
        press_toolbar(&session, KeyboardToolbarAction::Dismiss);
        keyboard_frame(&session, 0.0);
        assert_eq!(keyboard_state(&session), (true, false), "after Dismiss");
        session
    }

    const OTHER_PAGE: &str = "doc:other";

    fn add_other_page(state: &mut DocState) {
        state.workspace.create_page(OTHER_PAGE, "Other", 1).unwrap();
        let page = state.workspace.page_mut(OTHER_PAGE).unwrap();
        let mut seed = ShowcaseSeed { page, now_ms: 0 };
        let title = "Other".to_owned();
        seed.add("other-root", BlockSpec::Page { title }, None)
            .unwrap();
        seed.add(
            "other-note",
            BlockSpec::Note { xywh: None },
            Some("other-root"),
        )
        .unwrap();
        seed.paragraph("other-text", ParagraphType::Text, "Body", "other-note")
            .unwrap();
    }

    /// Whether the keyboard toolbar shows, and whether the editor asks for the keyboard.
    fn keyboard_state(session: &Session) -> (bool, bool) {
        session.view(|v, _| {
            (
                v.overlays().keyboard_toolbar_visible(),
                v.wants_software_keyboard(),
            )
        })
    }

    fn click_block(session: &Session, id: &str, x: f32) {
        let bounds = session.frame().0.elements[id].bounds;
        session.headless.simulate_click(ui::point(
            ui::px(bounds.x + x),
            ui::px(bounds.y + bounds.height * 0.5),
        ));
        session.frame();
    }

    #[test]
    fn dismissed_keyboard_stays_down_under_a_cover_until_editing_resumes() {
        let resumes: [(&str, Step); 7] = [
            ("tap at the caret", |s| {
                let caret = s.view(|v, _| v.editor.selection.clone());
                let bounds = s.frame().0.elements["page.block.showcase-intro"].bounds;
                s.headless
                    .simulate_click(ui::point(ui::px(bounds.x + 1.0), ui::px(bounds.y + 12.0)));
                s.frame();
                assert_eq!(s.view(|v, _| v.editor.selection.clone()), caret);
            }),
            ("tap elsewhere in the paragraph", |s| {
                click_block(s, "page.block.showcase-intro", 120.0);
            }),
            ("tap in another paragraph", |s| {
                click_block(s, "page.block.showcase-h1", 20.0);
            }),
            ("tap in the title", |s| {
                click_block(s, "page.title_block", 20.0);
            }),
            ("toolbar keyboard button", |s| {
                press_toolbar(s, KeyboardToolbarAction::Dismiss);
            }),
            ("toolbar panel opened and closed", |s| {
                press_toolbar(s, KeyboardToolbarAction::ToggleMorePanel);
                assert!(!keyboard_state(s).1, "a panel replaces the keyboard");
                press_toolbar(s, KeyboardToolbarAction::ToggleMorePanel);
            }),
            ("keyboard shown by the platform", |s| {
                keyboard_frame(s, 300.0);
            }),
        ];
        for (cover, open_cover, close_cover) in COVERS {
            for (resume, act) in resumes {
                let session = phone_with_dismissed_keyboard();
                open_cover(&session);
                assert_eq!(keyboard_state(&session), (false, false), "{cover}: open");
                close_cover(&session);
                assert_eq!(keyboard_state(&session), (true, false), "{cover}: closed");
                act(&session);
                assert_eq!(
                    keyboard_state(&session),
                    (true, true),
                    "{cover}: {resume} brings the keyboard back"
                );
            }

            let session = phone_with_dismissed_keyboard();
            session.view(|v, cx| v.edit_document(cx, add_other_page));
            open_cover(&session);
            session.view(|v, cx| v.set_active_page_id(OTHER_PAGE, cx));
            session.frame();
            close_cover(&session);
            assert_eq!(
                keyboard_state(&session),
                (false, false),
                "{cover}: a document opened under the cover has no caret"
            );
            click_block(&session, "page.block.other-text", 20.0);
            assert_eq!(
                keyboard_state(&session),
                (true, true),
                "{cover}: first tap in a document opened under the cover"
            );
        }
    }

    #[test]
    fn toolbar_hidden_keyboard_flag_clears_when_the_page_gives_up_the_toolbar() {
        type Change = fn(&mut PlaygroundView, &mut ui::Context<PlaygroundView>);
        // Each change hides the toolbar, and its undo keeps the caret.
        let changes: [(&str, Change, Change); 2] = [
            (
                "read-only page",
                |v, cx| v.set_page_readonly(true, cx),
                |v, cx| v.set_page_readonly(false, cx),
            ),
            (
                "record sheet",
                |v, cx| {
                    v.open_database_record_sheet("showcase-database", "showcase-db-row-1", cx);
                },
                |v, cx| assert!(v.close_database_record_sheet(cx)),
            ),
        ];
        let uncovered: (&str, Step, Step) = ("no cover", |_| {}, |_| {});
        for (cover, open_cover, close_cover) in COVERS.into_iter().chain([uncovered]) {
            for (why, change, undo) in changes {
                let session = phone_with_dismissed_keyboard();
                open_cover(&session);
                session.view(change);
                session.frame();
                assert!(!keyboard_state(&session).0, "{cover}: {why}");
                session.view(undo);
                session.frame();
                close_cover(&session);
                assert_eq!(keyboard_state(&session), (true, true), "{cover}: {why}");
            }
        }

        for (cover, open_cover, close_cover) in COVERS {
            let session = phone_with_dismissed_keyboard();
            open_cover(&session);
            overlay(&session, OverlayEvent::SetSelection(None));
            close_cover(&session);
            assert_eq!(keyboard_state(&session), (false, false), "{cover}");
            update(&session, |v, w, cx| v.focus_first_text_block(w, cx));
            session.frame();
            assert_eq!(keyboard_state(&session), (true, true), "{cover}");
        }
    }

    #[test]
    fn keyboard_and_focus_bring_the_toolbar_back_in_either_order() {
        let tap: Step = |s| click_block(s, "page.block.showcase-intro", 20.0);
        let keyboard: Step = |s| {
            keyboard_frame(s, 300.0);
        };
        let same_frame: Step = |s| {
            update(s, |v, w, cx| {
                v.set_host_ime_bottom(300.0);
                v.focus_first_text_block(w, cx);
            });
            s.frame();
        };
        let orders: [(&str, &[Step]); 3] = [
            ("keyboard, then tap", &[keyboard, tap]),
            ("tap, then keyboard", &[tap, keyboard]),
            ("one frame", &[same_frame]),
        ];
        for (order, steps) in orders {
            let session = phone(390, 844);
            select_body(&session);
            keyboard_frame(&session, 300.0);
            keyboard_frame(&session, 0.0);
            blur_editor(&session);
            assert_eq!(keyboard_state(&session), (false, false), "{order}: before");
            for step in steps {
                step(&session);
            }
            assert_eq!(keyboard_state(&session), (true, true), "{order}");
        }
    }

    #[test]
    fn fields_of_the_view_keep_its_keyboard_until_it_moves_down() {
        let fields: [(&str, Step); 5] = [
            ("link bar", |s| {
                overlay(
                    s,
                    OverlayEvent::SetSelection(Some(ActiveSelection {
                        block_id: "showcase-intro".into(),
                        start_utf16: 0,
                        end_utf16: 2,
                    })),
                );
                press_toolbar(s, KeyboardToolbarAction::Link);
                assert!(s.view(|v, _| v.overlays().link_field().is_some()));
            }),
            ("table cell", |s| {
                overlay(
                    s,
                    OverlayEvent::FocusTableCell {
                        block_id: "table".into(),
                        row_id: "row-1".into(),
                        column_id: "col-0".into(),
                        screen_pos: None,
                    },
                );
                assert!(s.view(|v, _| v.table_cell.is_some()));
            }),
            ("caption", |s| {
                update(s, |v, w, cx| {
                    v.focus_caption("showcase-image".into(), None, 1, false, w, cx);
                });
                s.frame();
                assert!(s.view(|v, _| v.caption_editor.is_some()));
            }),
            ("database cell", |s| {
                update(s, |v, w, cx| {
                    v.set_database_mobile_readonly(false, cx);
                    v.focus_database_first_editable_cell(
                        "showcase-database",
                        "showcase-db-row-1",
                        Some(w),
                        cx,
                    );
                });
                s.frame();
                assert!(s.view(|v, _| v.database_input.is_some()));
            }),
            ("Edgeless label link", |s| {
                update(s, |v, w, cx| {
                    v.set_edgeless_readonly(false, w, cx);
                    v.set_mode(PlaygroundMode::Edgeless, w, cx);
                });
                s.frame();
                update(s, |v, w, cx| {
                    assert!(v.edgeless_begin_inline_edit("collect", w, cx));
                    v.edgeless_label_input(w, cx, |editor| editor.select(0..2));
                });
                keyboard_frame(s, 300.0);
                update(s, |v, w, cx| {
                    assert!(v.edgeless_format_label(FormatAction::Link, w, cx));
                });
                s.frame();
            }),
        ];
        for (field, open_field) in fields {
            let session = phone(390, 844);
            session.view(|v, cx| {
                v.edit_document(cx, |state| {
                    let rows = vec![vec!["a".to_owned(), "b".to_owned()]; 2];
                    let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                    page.add_block(
                        "table",
                        BlockSpec::Table { rows },
                        Some("showcase-note"),
                        None,
                        1,
                    )
                    .unwrap();
                });
            });
            select_body(&session);
            keyboard_frame(&session, 300.0);
            open_field(&session);
            keyboard_frame(&session, 300.0);
            assert!(keyboard_state(&session).1, "{field}: open");
            keyboard_frame(&session, 0.0);
            assert!(!keyboard_state(&session).1, "{field}: keyboard down");
        }
    }

    #[test]
    fn sync_host_keyboard_notifies_only_when_ime_state_tuple_changes() {
        let portrait = phone(390, 844);
        select_body(&portrait);
        let notifies = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let notifies_obs = notifies.clone();
        let _sub = portrait.app.update(|cx| {
            let entity = portrait.window.entity(cx).expect("root view");
            cx.observe(&entity, move |_, _| {
                notifies_obs.set(notifies_obs.get() + 1);
            })
        });
        for (height, expect_notify, label) in [
            (0.0, false, "initial steady zero"),
            (100.0, true, "keyboard rises to 100"),
            (100.0, false, "steady at 100"),
            (250.0, true, "keyboard rises to 250"),
            (250.0, false, "steady at 250"),
            (300.0, true, "keyboard rises to 300"),
            (300.0, false, "steady at 300"),
            (0.0, true, "keyboard dismisses"),
            (0.0, false, "steady after dismiss"),
        ] {
            notifies.set(0);
            update(&portrait, |v, w, cx| {
                v.sync_host_keyboard(height, 390.0, w, cx);
            });
            assert_eq!(notifies.get() > 0, expect_notify, "{label}");
        }
    }

    #[test]
    fn embedded_canvas_clips_window_bottom_insets_to_actual_overlap() {
        let portrait = phone(390, 844);
        let insets = ui::WindowInsets {
            safe_area: ui::Edges {
                bottom: ui::px(34.0),
                ..ui::Edges::default()
            },
            ime: ui::Edges {
                bottom: ui::px(260.0),
                ..ui::Edges::default()
            },
            ..ui::WindowInsets::default()
        };
        portrait.headless.set_insets(insets);

        // Window height is 844: IME covers [584, 844] and safe_area covers [810, 844].
        for (oy, h, expect_bottom, expect_safe, label) in [
            (52.0, 792.0, 260.0, 34.0, "canvas reaches window bottom"),
            (
                52.0,
                592.0,
                60.0,
                0.0,
                "canvas partially overlaps IME only (bottom 644)",
            ),
            (
                52.0,
                392.0,
                0.0,
                0.0,
                "canvas sits completely above dock + IME (bottom 444)",
            ),
        ] {
            update(&portrait, |v, w, cx| {
                v.set_embedded_rect(0.0, oy, 390.0, h);
                v.sync_host_keyboard(260.0, 390.0, w, cx);
                assert!(
                    (v.ime_insets.last_bottom - expect_bottom).abs() <= 0.5,
                    "{label}: expected last_bottom={expect_bottom}, got {}",
                    v.ime_insets.last_bottom
                );
                assert!(
                    (v.ime_insets.last_safe_bottom - expect_safe).abs() <= 0.5,
                    "{label}: expected last_safe_bottom={expect_safe}, got {}",
                    v.ime_insets.last_safe_bottom
                );
            });
        }
    }

    #[test]
    fn ime_fall_and_rise_transitions_distinguish_focused_and_blurred_keyboards() {
        // 1. fall-focused: when the keyboard owned by this view falls to 0 without `Dismiss`
        //    or an open docked panel, the toolbar is dismissed and stays hidden until focus/rise.
        let focused = phone(390, 844);
        select_body(&focused);
        keyboard_frame(&focused, 300.0);
        assert_eq!(keyboard_state(&focused), (true, true), "fall-focused: up");
        keyboard_frame(&focused, 0.0);
        assert!(
            focused.view(|v, _| v.keyboard_toolbar_dismissed),
            "fall-focused: dismisses toolbar"
        );
        assert!(
            !focused.view(|v, _| v.ime_insets.keyboard_hidden_by_toolbar),
            "fall-focused: does not mark toolbar-hidden"
        );
        assert_eq!(
            keyboard_state(&focused),
            (false, false),
            "fall-focused: toolbar hides and does not immediately re-request keyboard"
        );

        // 2. rise-any + fall-any (blurred): a sheet or dock rising and dismissing its own
        //    keyboard while the editor is blurred must not clear the editor's dismissed state,
        //    must not trigger caret reveal, and must not dismiss a previously visible toolbar.
        let blurred_dismissed = phone_with_dismissed_keyboard();
        blur_editor(&blurred_dismissed);
        blurred_dismissed.view(|v, _| v.editor.reveal = false);
        keyboard_frame(&blurred_dismissed, 300.0);
        assert!(
            blurred_dismissed.view(|v, _| v.ime_insets.keyboard_hidden_by_toolbar),
            "rise-any (blurred): preserves editor keyboard_hidden_by_toolbar"
        );
        assert!(
            !blurred_dismissed.view(|v, _| v.editor.reveal),
            "rise-any (blurred): does not trigger editor caret reveal"
        );
        keyboard_frame(&blurred_dismissed, 0.0);
        assert!(
            !blurred_dismissed.view(|v, _| v.keyboard_toolbar_dismissed),
            "fall-any (blurred): does not set keyboard_toolbar_dismissed"
        );
        focus_editor(&blurred_dismissed);
        assert_eq!(
            keyboard_state(&blurred_dismissed),
            (true, false),
            "rise-any + fall-any (blurred): editor toolbar state survives sheet keyboard cycle"
        );

        // 3. rise-any + fall-any (blurred with active toolbar): when the editor had a visible
        //    toolbar with keyboard=0, a sheet keyboard rising and falling while blurred leaves
        //    the toolbar intact when focus returns.
        let blurred_open = phone(390, 844);
        select_body(&blurred_open);
        assert_eq!(
            keyboard_state(&blurred_open),
            (true, true),
            "blurred_open: initial"
        );
        blur_editor(&blurred_open);
        keyboard_frame(&blurred_open, 300.0);
        keyboard_frame(&blurred_open, 0.0);
        assert!(
            !blurred_open.view(|v, _| v.keyboard_toolbar_dismissed),
            "fall-any (blurred): never dismisses toolbar when keyboard_in_view was false"
        );
        focus_editor(&blurred_open);
        assert_eq!(
            keyboard_state(&blurred_open),
            (true, true),
            "fall-any (blurred): toolbar returns when focus returns"
        );

        // 4. rise-focused: rising from 0 while focused clears dismissed state and triggers reveal.
        keyboard_frame(&focused, 300.0);
        assert!(
            !focused.view(|v, _| v.keyboard_toolbar_dismissed),
            "rise-focused: clears dismissed state"
        );
        assert_eq!(
            keyboard_state(&focused),
            (true, true),
            "rise-focused: restores toolbar"
        );
    }

    #[test]
    fn blurred_external_keyboard_does_not_pollute_learned_height_or_label_link_ownership() {
        // 1. Blurred sheet/dock opening a taller keyboard must not overwrite or seed the
        //    editor's remembered keyboard height.
        let session = phone(390, 844);
        select_body(&session);
        blur_editor(&session);
        assert_eq!(
            keyboard_frame(&session, 420.0),
            [None, None],
            "blurred keyboard must not seed learned height"
        );
        keyboard_frame(&session, 0.0);
        focus_editor(&session);
        assert_eq!(
            keyboard_frame(&session, 300.0),
            [Some(300.0), None],
            "focused editor learns its own keyboard height"
        );
        blur_editor(&session);
        assert_eq!(
            keyboard_frame(&session, 420.0),
            [Some(300.0), None],
            "blurred taller keyboard must not overwrite editor learned height"
        );

        // 2. An open Edgeless label link field whose focus was stolen by an external sheet
        //    must not claim keyboard ownership when the sheet's keyboard rises and falls.
        let edgeless = phone(390, 844);
        update(&edgeless, |v, w, cx| {
            v.set_edgeless_readonly(false, w, cx);
            v.set_mode(PlaygroundMode::Edgeless, w, cx);
        });
        edgeless.frame();
        update(&edgeless, |v, w, cx| {
            assert!(v.edgeless_begin_inline_edit("collect", w, cx));
            v.edgeless_label_input(w, cx, |editor| editor.select(0..2));
        });
        keyboard_frame(&edgeless, 300.0);
        update(&edgeless, |v, w, cx| {
            assert!(v.edgeless_format_label(FormatAction::Link, w, cx));
        });
        edgeless.frame();
        assert!(
            edgeless.view(|v, _| v
                .edgeless
                .authoring
                .label_editor()
                .is_some_and(|ed| ed.link_field().is_some())),
            "label link field open"
        );
        // External sheet steals focus while keyboard is down, then raises and drops its own
        // taller keyboard.
        keyboard_frame(&edgeless, 0.0);
        blur_editor(&edgeless);
        assert_eq!(
            keyboard_frame(&edgeless, 420.0),
            [Some(300.0), None],
            "blurred label link field must not learn external sheet keyboard height"
        );
        assert!(
            !edgeless.view(|v, _| v.ime_insets.keyboard_in_view),
            "blurred label link field must not report keyboard_in_view"
        );
    }

    #[test]
    fn remote_edit_closing_edgeless_label_link_field_keeps_keyboard_ownership() {
        use blocksuite_playground_doc::session::PageDocSession;

        let session = phone(390, 844);
        update(&session, |v, w, cx| {
            v.set_edgeless_readonly(false, w, cx);
            v.set_mode(PlaygroundMode::Edgeless, w, cx);
        });
        session.frame();
        update(&session, |v, w, cx| {
            assert!(v.edgeless_begin_inline_edit("collect", w, cx));
            v.edgeless_label_input(w, cx, |editor| editor.select(0..2));
        });
        keyboard_frame(&session, 300.0);
        update(&session, |v, w, cx| {
            assert!(v.edgeless_format_label(FormatAction::Link, w, cx));
        });
        session.frame();
        assert!(
            session.view(|v, _| v.ime_insets.keyboard_in_view && v.wants_software_keyboard()),
            "before remote edit: keyboard owned and wanted"
        );

        // A peer edits the label text, which closes the open link field without a Window and
        // defers returning focus to the editor until the next frame.
        session.view(|v, cx| {
            let target = v
                .edgeless
                .authoring
                .label_editor()
                .expect("label editor")
                .target
                .clone();
            let local_bytes = v.page().unwrap().encode_update_v1().unwrap();
            let mut peer = PageDocSession::new("peer", 309).unwrap();
            peer.apply_remote_update_v1(&local_bytes).unwrap();
            let sv = peer.encode_state_vector_v1().unwrap();
            let crate::edgeless::LabelTarget::Shape { surface_id, id } = target else {
                panic!("expected shape target");
            };
            peer.splice_surface_element_text(&surface_id, &id, "text", 0, 0, "Peer ", 100)
                .unwrap();
            let diff = peer.encode_diff_v1(&sv).unwrap();
            let local = v.page_mut().unwrap();
            local.apply_remote_update_v1(&diff).unwrap();
            v.snapshot = Some(local.read_page_snapshot_arc().unwrap());
            v.doc_rev += 1;
            v.edgeless_refresh_label_editor_from_snapshot(None);
            assert!(
                v.edgeless
                    .authoring
                    .label_editor()
                    .is_some_and(|ed| ed.link_field().is_none()),
                "remote edit closed the link field"
            );
            cx.notify();
        });

        // Both an immediate host keyboard sync and the following frame must keep keyboard
        // ownership and must not dismiss the software keyboard.
        update(&session, |v, w, cx| {
            v.sync_host_keyboard(300.0, 390.0, w, cx);
        });
        assert!(
            session.view(|v, _| v.ime_insets.keyboard_in_view && v.wants_software_keyboard()),
            "immediate sync after remote edit must keep keyboard_in_view and wants_software_keyboard"
        );
        session.frame();
        session.frame();
        assert!(
            session.view(|v, _| v.ime_insets.keyboard_in_view
                && !v.keyboard_toolbar_dismissed
                && v.wants_software_keyboard()),
            "frames after remote edit must keep keyboard up instead of dismissing it"
        );
    }

    #[test]
    fn table_toolbar_takeover_and_system_dismiss_exit_paths_keep_ime_state_consistent() {
        // 1. Table toolbar takeover: focusing an editable table cell while the page keyboard was
        //    dismissed via the toolbar hands the slot to the table toolbar and clears
        //    `keyboard_hidden_by_toolbar`, so returning to body text restores `(true, true)`.
        let session = phone_with_dismissed_keyboard();
        session.view(|v, cx| {
            v.edit_document(cx, |state| {
                let rows = vec![vec!["a".to_owned(), "b".to_owned()]; 2];
                let page = state.workspace.page_mut(HOME_PAGE_ID).unwrap();
                page.add_block(
                    "table",
                    BlockSpec::Table { rows },
                    Some("showcase-note"),
                    None,
                    1,
                )
                .unwrap();
            });
        });
        session.frame();
        overlay(
            &session,
            OverlayEvent::FocusTableCell {
                block_id: "table".into(),
                row_id: "row-1".into(),
                column_id: "col-0".into(),
                screen_pos: None,
            },
        );
        assert!(
            session.view(|v, _| v.table_cell.is_some() && !v.ime_insets.keyboard_hidden_by_toolbar),
            "table toolbar takeover clears keyboard_hidden_by_toolbar"
        );
        assert_eq!(
            keyboard_state(&session),
            (false, true),
            "table toolbar takes over the keyboard slot and requests software keyboard"
        );
        select_body(&session);
        assert_eq!(
            keyboard_state(&session),
            (true, true),
            "returning from table cell to body restores page keyboard toolbar and keyboard"
        );

        // 2. System dismiss via `set_software_keyboard_visible(false)`: clears `last_keyboard`
        //    and `keyboard_in_view` together, dismisses the toolbar, and recovers on `true`.
        keyboard_frame(&session, 300.0);
        assert!(
            session
                .view(|v, _| v.ime_insets.last_keyboard == 300.0 && v.ime_insets.keyboard_in_view),
            "before system dismiss: keyboard up and owned"
        );
        session.view(|v, cx| v.set_software_keyboard_visible(false, cx));
        assert!(
            session.view(|v, _| v.ime_insets.last_keyboard == 0.0
                && !v.ime_insets.keyboard_in_view
                && v.keyboard_toolbar_dismissed
                && !v.ime_insets.keyboard_hidden_by_toolbar),
            "system dismiss must clear last_keyboard and keyboard_in_view together"
        );
        assert_eq!(
            keyboard_state(&session),
            (false, false),
            "system dismiss hides toolbar and stops requesting keyboard"
        );
        session.view(|v, cx| v.set_software_keyboard_visible(true, cx));
        session.frame();
        assert_eq!(
            keyboard_state(&session),
            (true, true),
            "system keyboard show restores toolbar and keyboard"
        );
    }
}
