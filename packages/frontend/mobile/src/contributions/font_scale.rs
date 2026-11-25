//! Read-only reactive shell font scale handle for mobile contributions.

use std::cell::Cell;

use ui::{App, AppContext as _, Entity};

use super::WindowContributions;

/// Minimum allowed shell font scale factor.
pub const MIN_FONT_SCALE: f32 = 0.5;
/// Default shell font scale factor used when the input is non-finite or non-positive.
pub const DEFAULT_FONT_SCALE: f32 = 1.0;
/// Maximum allowed shell font scale factor.
pub const MAX_FONT_SCALE: f32 = 3.0;

/// Normalize a raw shell font scale into `[MIN_FONT_SCALE, MAX_FONT_SCALE]`.
///
/// Non-finite (`NaN`, `+/-inf`) and non-positive (`<= 0.0`) inputs fall back to
/// [`DEFAULT_FONT_SCALE`].
pub fn normalize_font_scale(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        return DEFAULT_FONT_SCALE;
    }
    raw.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE)
}

/// The normalized font scale of the mobile shell.
///
/// A contributed view that reads this handle during render updates when the shell font scale
/// changes, without rebuilding the view.
#[derive(Clone)]
pub struct ShellFontScale(Entity<f32>);

impl ShellFontScale {
    /// Read the current normalized shell font scale factor.
    pub fn get(&self, cx: &App) -> f32 {
        *self.0.read(cx)
    }

    /// Read the current normalized shell font scale factor.
    pub fn read(&self, cx: &App) -> f32 {
        self.get(cx)
    }

    /// Scale `base_px` by the current normalized shell font scale factor.
    pub fn scale(&self, cx: &App, base_px: f32) -> f32 {
        base_px * self.get(cx)
    }
}

pub(super) struct FontScaleSlot {
    handle: ShellFontScale,
    synced: Cell<f32>,
}

impl FontScaleSlot {
    pub(super) fn new(initial_raw: f32, cx: &mut App) -> Self {
        let initial = normalize_font_scale(initial_raw);
        Self {
            handle: ShellFontScale(cx.new(|_| initial)),
            synced: Cell::new(initial),
        }
    }

    pub(super) fn handle(&self) -> ShellFontScale {
        self.handle.clone()
    }

    pub(super) fn sync(&self, raw: f32, cx: &mut App) {
        let next = normalize_font_scale(raw);
        if self.synced.get().to_bits() == next.to_bits() {
            return;
        }
        self.synced.set(next);
        self.handle.0.update(cx, |shown, cx| {
            *shown = next;
            cx.notify();
        });
    }
}

impl WindowContributions<'_> {
    /// The reactive normalized font scale of this shell, for contributed views.
    pub fn font_scale(&self) -> ShellFontScale {
        self.shell.contributions.font_scale.handle()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use ui::{
        Context, InteractiveElement as _, IntoElement, Render, Styled as _, WeakEntity, Window, px,
    };

    use super::*;
    use crate::contributions::{ContributedPresentation, ContributedSheet, tests::MobileTestHost};

    struct FontScaleSheet {
        font_scale: ShellFontScale,
        observed: Rc<RefCell<Vec<(f32, f32)>>>,
        renders: Rc<Cell<usize>>,
    }

    impl Render for FontScaleSheet {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let factor = self.font_scale.read(cx);
            let scaled = self.font_scale.scale(cx, 16.0);
            self.observed.borrow_mut().push((factor, scaled));
            self.renders.set(self.renders.get() + 1);
            ui::div()
                .id("contrib.font_scale_sheet")
                .h(px(60.0))
                .text_size(px(scaled))
        }
    }

    #[test]
    fn normalize_font_scale_clamps_and_handles_invalid_values() {
        let cases = [
            (f32::NAN, DEFAULT_FONT_SCALE),
            (f32::INFINITY, DEFAULT_FONT_SCALE),
            (f32::NEG_INFINITY, DEFAULT_FONT_SCALE),
            (-2.0, DEFAULT_FONT_SCALE),
            (-0.0, DEFAULT_FONT_SCALE),
            (0.0, DEFAULT_FONT_SCALE),
            (0.1, MIN_FONT_SCALE),
            (0.49, MIN_FONT_SCALE),
            (0.5, 0.5),
            (1.0, 1.0),
            (1.3, 1.3),
            (2.5, 2.5),
            (3.0, 3.0),
            (3.01, MAX_FONT_SCALE),
            (100.0, MAX_FONT_SCALE),
            (f32::MAX, MAX_FONT_SCALE),
        ];
        for (input, expected) in cases {
            assert_eq!(
                normalize_font_scale(input),
                expected,
                "normalize_font_scale({input:?}) should return {expected}"
            );
        }
    }

    #[test]
    fn font_scale_updates_mounted_sheet_in_single_frame_without_rebuild_or_leak() {
        let host = MobileTestHost::open(None, None);
        let builds = Rc::new(Cell::new(0usize));
        let renders = Rc::new(Cell::new(0usize));
        let observed = Rc::new(RefCell::new(Vec::new()));
        let weak_sheet: Rc<RefCell<Option<WeakEntity<FontScaleSheet>>>> = Rc::default();

        let builds_cb = builds.clone();
        let renders_cb = renders.clone();
        let observed_cb = observed.clone();
        let weak_sheet_cb = weak_sheet.clone();
        let (sheets, handle) = host.update(|shell, _, _| {
            let mut slots = WindowContributions { shell };
            let font_scale = slots.font_scale();
            let font_scale_cb = font_scale.clone();
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.font_scale",
                title: "Scale",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::default(),
                visible: None,
                build: Rc::new(move |_, _, cx| {
                    builds_cb.set(builds_cb.get() + 1);
                    let font_scale = font_scale_cb.clone();
                    let observed = observed_cb.clone();
                    let renders = renders_cb.clone();
                    let entity = cx.new(|_| FontScaleSheet {
                        font_scale,
                        observed,
                        renders,
                    });
                    *weak_sheet_cb.borrow_mut() = Some(entity.downgrade());
                    entity.into()
                }),
            });
            (slots.sheets(), font_scale)
        });

        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.font_scale", cx))
        );
        host.pump();
        assert_eq!(builds.get(), 1);
        assert_eq!(observed.borrow().last().copied(), Some((1.0, 16.0)));

        // Single-frame update: 1.0 -> 1.3 must take effect within one frame without rebuilding.
        let renders_before = renders.get();
        host.update(|shell, _, cx| {
            shell.state.font_scale = 1.3;
            cx.notify();
        });
        host.headless.request_frame();
        host.platform.run_until_parked();

        assert_eq!(builds.get(), 1, "font scale update must not rebuild view");
        assert_eq!(
            observed.borrow().last().copied(),
            Some((1.3, 16.0 * 1.3)),
            "subscriber must observe 1.3 in the same frame"
        );
        assert_eq!(
            renders.get(),
            renders_before + 1,
            "single update must trigger exactly one subscriber render"
        );
        assert_eq!(host.app.update(|cx| handle.get(cx)), 1.3);

        // No-op frame with unchanged font scale must not spuriously re-render the subscriber.
        let renders_steady = renders.get();
        host.headless.request_frame();
        host.platform.run_until_parked();
        assert_eq!(renders.get(), renders_steady);

        // Boundary and invalid updates clamp cleanly on the same entity without rebuilding.
        for (raw, expected) in [
            (f32::NAN, DEFAULT_FONT_SCALE),
            (0.0, DEFAULT_FONT_SCALE),
            (-1.5, DEFAULT_FONT_SCALE),
            (0.25, MIN_FONT_SCALE),
            (9.0, MAX_FONT_SCALE),
        ] {
            host.update(|shell, _, cx| {
                shell.state.font_scale = raw;
                cx.notify();
            });
            host.headless.request_frame();
            host.platform.run_until_parked();
            assert_eq!(builds.get(), 1);
            assert_eq!(
                observed.borrow().last().copied(),
                Some((expected, 16.0 * expected)),
                "raw scale {raw:?} should clamp to {expected}"
            );
        }

        // Closing the sheet and draining frames drops the view entity without leaking it.
        let weak = weak_sheet
            .borrow()
            .clone()
            .expect("sheet weak entity captured");
        assert!(weak.upgrade().is_some());
        assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
        host.pump();
        assert!(
            weak.upgrade().is_none(),
            "closing the sheet must drop the FontScaleSheet entity"
        );
    }
}
