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
    pub(crate) last_bottom: f32,
    pub(crate) last_safe_bottom: f32,
    pub(crate) host_override: f32,
    pub(crate) host_bottom_inset: f32,
    /// Learned software keyboard height, index 0 for portrait and 1 for landscape.
    pub(crate) last_keyboard_height_by_orientation: [Option<f32>; 2],
    pub(crate) keyboard_hidden_by_toolbar: bool,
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
        self.sync_ime_insets(window);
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
    /// or the table toolbar takes its place. A toolbar that shows reveals the caret, and one
    /// that hides forgets that `Dismiss` took the keyboard down.
    pub(super) fn sync_keyboard_toolbar_visible(&mut self, viewport_width: f32, window: &Window) {
        let mobile_slot = super::uses_mobile_keyboard_slot(
            self.is_touch_host(),
            self.hide_chrome,
            viewport_width,
        );
        let visible = self.mode == crate::PlaygroundMode::Page
            && self.database_record_sheet.is_none()
            && !self.table_bar_owns_keyboard_slot(viewport_width)
            && !self.page_readonly
            && (mobile_slot || self.effective_ime_bottom(window) > 0.0)
            && self.editor.selection.is_some()
            && self.editor_focus.is_focused(window)
            && !self.keyboard_toolbar_dismissed;
        let was_visible = self.overlays.keyboard_toolbar_visible();
        if visible && !was_visible {
            self.editor.reveal = true;
        }
        if was_visible && !visible {
            self.ime_insets.keyboard_hidden_by_toolbar = false;
        }
        self.overlays.set_keyboard_toolbar_visible(visible);
    }

    /// Recomputes bottom safe-area/IME overlap after `set_embedded_rect` updates the canvas
    /// bounds in window space, returning `true` when the editor needs another frame to apply
    /// the updated inset.
    pub fn refresh_embedded_ime_overlap(&mut self, window: &Window) -> bool {
        let before = self.ime_notify_snapshot();
        self.sync_ime_insets(window);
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

    pub(super) fn sync_ime_insets(&mut self, window: &Window) {
        let kb_inset = self.effective_ime_bottom(window);
        let raw_eff_bottom = f32::from(window.insets().effective().bottom)
            .max(kb_inset)
            .max(0.0);
        let eff_bottom = self.canvas_bottom_overlap(raw_eff_bottom, window);
        if self.ime_insets.last_keyboard > 0.0 && kb_inset == 0.0 {
            if !self.ime_insets.keyboard_hidden_by_toolbar
                && self.overlays.keyboard_toolbar_active_panel().is_none()
            {
                self.keyboard_toolbar_dismissed = true;
                self.overlays.set_keyboard_toolbar_visible(false);
            }
        } else if kb_inset > 0.0 && self.ime_insets.last_keyboard == 0.0 {
            self.clear_keyboard_dismissed_state();
        } else if kb_inset > self.ime_insets.last_keyboard
            || eff_bottom > self.ime_insets.last_bottom
        {
            self.editor.reveal = true;
        }
        let viewport = window.viewport_size();
        let orientation = usize::from(viewport.width > viewport.height);
        let mut remembered = self.ime_insets.last_keyboard_height_by_orientation[orientation];
        if kb_inset >= MIN_REMEMBERED_KEYBOARD_HEIGHT
            && (kb_inset > self.ime_insets.last_keyboard || remembered.is_none())
            && self.wants_software_keyboard()
        {
            remembered = Some(kb_inset);
            self.ime_insets.last_keyboard_height_by_orientation[orientation] = remembered;
        }
        self.ime_insets.last_keyboard = kb_inset;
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
    use super::MIN_REMEMBERED_KEYBOARD_HEIGHT;
    use crate::{
        FormFactor, PlaygroundMode, PlaygroundOptions, PlaygroundView,
        media_picker::PendingMediaPick,
        overlays::{ActiveSelection, KEYBOARD_TOOLBAR_HEIGHT, KeyboardToolbarAction, OverlayEvent},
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

    #[test]
    fn toolbar_hidden_keyboard_flag_clears_when_toolbar_leaves() {
        type Exit = fn(&Session);
        let exits: [(&str, Exit); 2] = [
            ("selection dropped", |s| {
                overlay(s, OverlayEvent::SetSelection(None));
            }),
            ("toolbar hidden on render", |s| {
                s.view(|v, cx| {
                    v.editor.selection = None;
                    cx.notify();
                });
                s.frame();
            }),
        ];
        for (why, exit) in exits {
            let session = phone(390, 844);
            select_body(&session);
            keyboard_frame(&session, 300.0);
            overlay(
                &session,
                OverlayEvent::KeyboardToolbar(KeyboardToolbarAction::Dismiss),
            );
            assert!(
                session.view(|v, _| v.ime_insets.keyboard_hidden_by_toolbar
                    && v.overlays().keyboard_toolbar_visible()),
                "{why}: Dismiss hides only the keyboard"
            );
            exit(&session);
            session.view(|v, _| {
                assert!(!v.overlays().keyboard_toolbar_visible(), "{why}");
                assert!(!v.ime_insets.keyboard_hidden_by_toolbar, "{why}");
            });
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
}
