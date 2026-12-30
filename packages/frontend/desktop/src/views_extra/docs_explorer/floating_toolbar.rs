use std::{cell::Cell, rc::Rc};

use ui::{
    Anchor, AnyElement, App, Bounds, ClickEvent, Div, ElementId, HighlightStyle,
    InteractiveElement, IntoElement, ParentElement, Pixels, SnapshotId, Stateful,
    StatefulInteractiveElement, Styled, StyledText, Window, anchored, canvas, div, point,
    prelude::FluentBuilder as _, px,
};
use ui_i18n::Locale;
use ui_kit::MotionPreset;
use ui_tokens::{TYPOGRAPHY, ThemeMode, icons};

use crate::{
    DesktopFlexExt as _, DesktopPalette,
    motion::{OverlayTransform, overlay_presence},
    peek_view::{TOOLTIP_GAP, tooltip_bubble},
    theme_color, theme_shadow, theme_tokens_for,
    widgets::menu_item::{apply_menu_row_hover, menu_row_icon},
};

const MOTION: MotionPreset = MotionPreset {
    duration_ms: 200.0,
    curve: ui::MotionCurve::CubicBezier {
        x1: 0.42,
        y1: 0.0,
        x2: 0.58,
        y2: 1.0,
    },
};

pub(in crate::views_extra) struct FloatingToolbar {
    pub key: ElementId,
    pub selection: Option<usize>,
    pub snapshot: SnapshotId,
    pub count_snapshot: SnapshotId,
    pub parent: SnapshotId,
    pub locale: Locale,
    pub palette: DesktopPalette,
    pub theme: ThemeMode,
    pub allow_tooltips: bool,
}

impl FloatingToolbar {
    pub fn render(
        self,
        window: &mut Window,
        app: &mut App,
        buttons: impl FnOnce(ToolbarButtons) -> (Stateful<Div>, Option<Stateful<Div>>, Stateful<Div>),
    ) -> Option<AnyElement> {
        self.render_with_count(
            window,
            app,
            |locale, count| affine_i18n::shell_selection_count(locale, &count),
            buttons,
        )
    }

    pub(super) fn render_with_count(
        self,
        window: &mut Window,
        app: &mut App,
        format_count: impl FnOnce(Locale, usize) -> String,
        buttons: impl FnOnce(ToolbarButtons) -> (Stateful<Div>, Option<Stateful<Div>>, Stateful<Div>),
    ) -> Option<AnyElement> {
        let frame = overlay_presence(self.key, self.selection, MOTION, window, app)?;
        let palette = self.palette;
        let tokens = theme_tokens_for(self.theme);
        let label = format_count(self.locale, frame.item);
        let digits = frame.item.to_string();
        let count = label.find(&digits).map(|start| {
            (
                start..start + digits.len(),
                HighlightStyle {
                    color: Some(palette.text_secondary),
                    ..HighlightStyle::default()
                },
            )
        });
        let number = StyledText::new(label.clone()).with_highlights(count);
        let (close, restore, delete) = buttons(ToolbarButtons {
            parent: self.parent.clone(),
            palette,
            theme: self.theme,
            icon_color: theme_color(tokens, "--affine-icon-color", tokens.text_secondary),
            accepts_input: frame.style.accepts_input,
            allow_tooltips: self.allow_tooltips,
            has_selection: frame.item > 0,
        });
        let mut surface = div()
            .id("selection-toolbar")
            .snapshot(self.snapshot, Some(self.parent.clone()))
            .flex()
            .items_center()
            .gap(px(4.0))
            .p(px(4.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_canvas)
            .shadow(theme_shadow(self.theme, "--affine-menu-shadow"))
            .when(frame.style.accepts_input, |bar| bar.occlude())
            .child(
                div()
                    .snapshot(self.count_snapshot, Some(self.parent))
                    .snapshot_text(label)
                    .flex()
                    .min_w_0()
                    .items_center()
                    .h(px(32.0))
                    .px(px(6.0))
                    .text_size(px(TYPOGRAPHY.font_base_px))
                    .line_height(px(TYPOGRAPHY.line_height_base_px))
                    .truncate()
                    .child(number),
            )
            .child(close)
            .child(
                div()
                    .w(px(1.0))
                    .h(px(24.0))
                    .flex_shrink(0.0)
                    .bg(theme_color(tokens, "--affine-divider-color", tokens.border)),
            )
            .children(restore)
            .child(delete);
        surface.style().max_size.width = Some(ui::relative(1.0).into());
        Some(
            div()
                .absolute()
                .bottom(px(26.0))
                .left_0()
                .right(px(0.0))
                .px(px(8.0))
                .flex()
                .justify_center()
                .child(frame.style.wrap(
                    surface.into_any_element(),
                    OverlayTransform {
                        scale_from: 0.95,
                        slide_y_px: 20.0,
                        slide_y_ratio: 0.0,
                    },
                ))
                .into_any_element(),
        )
    }
}

pub(in crate::views_extra) struct ToolbarButtons {
    parent: SnapshotId,
    palette: DesktopPalette,
    theme: ThemeMode,
    icon_color: ui::Hsla,
    accepts_input: bool,
    allow_tooltips: bool,
    pub has_selection: bool,
}

pub(super) fn explorer_tooltips_allowed(controls: &super::Controls, app: &App) -> bool {
    let state = controls.state.read(app);
    let shell = controls.shell.read(app);
    state.popup.is_none()
        && state.navigation_list.delete.is_none()
        && state.navigation_list.editor.is_none()
        && !controls.prompt.read(app).is_open()
        && !controls.collection_create.read(app).is_open()
        && !shell.has_open_shell_overlay()
        && shell.state.sidebar.popup.is_none()
}

pub(super) fn with_optional_top_tooltip(
    button: Stateful<Div>,
    enabled: bool,
    label: &'static str,
    theme: ThemeMode,
    snapshot: SnapshotId,
) -> Stateful<Div> {
    if enabled {
        with_top_tooltip(button, label, theme, snapshot)
    } else {
        button
    }
}

pub(super) fn with_top_tooltip(
    mut button: Stateful<Div>,
    label: &'static str,
    theme: ThemeMode,
    snapshot: SnapshotId,
) -> Stateful<Div> {
    let anchor = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let anchor_capture = Rc::clone(&anchor);
    button = button.relative().child(
        canvas(
            move |bounds, _, _| anchor_capture.set(bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0(),
    );
    button
        .interactivity()
        .tooltip(ui_kit::static_tooltip(move |_, _| {
            anchored()
                .anchor(Anchor::BottomCenter)
                .attach(anchor.get(), Anchor::TopCenter)
                .offset(point(px(0.0), px(-TOOLTIP_GAP)))
                .child(
                    tooltip_bubble(label, theme)
                        .shadow(theme_shadow(theme, "--affine-shadow-1"))
                        .snapshot(snapshot.clone(), Some(ui::snap_id!("desktop.shell.root")))
                        .snapshot_text(label),
                )
        }));
    button
}

impl ToolbarButtons {
    pub fn button(
        &self,
        (id, snapshot): (&'static str, SnapshotId),
        icon: icons::IconDef,
        tooltip: Option<&'static str>,
        enabled: bool,
        action: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let danger = matches!(icon.name, "DeleteIcon" | "DeletePermanentlyIcon");
        let interactive = enabled && self.accepts_input;
        let icon_color = if enabled {
            self.icon_color
        } else {
            palette.text_muted
        };
        let button = div()
            .id(id)
            .snapshot(snapshot, Some(self.parent.clone()))
            .size(px(32.0))
            .flex()
            .flex_shrink(0.0)
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .child(menu_row_icon(
                icon.svg.as_bytes(),
                TYPOGRAPHY.font_h5_px,
                icon_color,
                id,
                interactive && danger,
                palette,
            ));
        let button =
            apply_menu_row_hover(button, id, interactive, danger, palette).when(interactive, |b| {
                b.tab_stop(true)
                    .cursor_pointer()
                    .focus_visible(move |s| s.bg(palette.hover_color))
                    .on_click(action)
            });
        if interactive
            && self.allow_tooltips
            && let Some(label) = tooltip
        {
            with_top_tooltip(
                button,
                label,
                self.theme,
                ui::snap_id!("desktop.selection.toolbar.tooltip"),
            )
        } else {
            button
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ui::{MouseMoveEvent, PlatformInput, point, px};
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, DesktopRoute, views_extra::docs_explorer::tests::ExplorerShell};

    #[test]
    fn floating_toolbar_and_overview_row_action_tooltips_anchor_without_overlap() {
        const BAR_TIP: &str = "desktop.selection.toolbar.tooltip";
        const ROW_TIP: &str = "desktop.explorer.overview.action.tooltip";
        const VP_W: f32 = 1280.0;
        const VP_H: f32 = 800.0;

        let hover_and_wait = |shell: &ExplorerShell, id: &str| {
            let b = shell.bounds(id);
            let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }));
            shell.platform.advance_clock(Duration::from_millis(600));
            shell.platform.run_until_parked();
            shell.window.request_frame();
            b
        };

        let clear_hover = |shell: &ExplorerShell| {
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(4.0), px(4.0)),
                    ..Default::default()
                }));
            shell.platform.run_until_parked();
            shell.window.request_frame();
        };

        let assert_top_tooltip =
            |shell: &ExplorerShell, tip_id: &str, btn_id: &str, expected: &str| {
                let btn = hover_and_wait(shell, btn_id);
                shell.update(|_, window, _| {
                    let els = &window.frame_snapshot().elements;
                    let tip = els
                        .get(tip_id)
                        .unwrap_or_else(|| panic!("missing tooltip `{tip_id}` for `{btn_id}`"));
                    assert_eq!(tip.text.as_deref(), Some(expected), "{btn_id}");
                    let tb = tip.bounds;
                    assert!(
                        tb.y + tb.height <= btn.y - 4.0,
                        "{btn_id}: tooltip {tb:?} must sit >=4px above button {btn:?}"
                    );
                    assert!(
                        tb.x >= -0.5
                            && tb.x + tb.width <= VP_W + 0.5
                            && tb.y >= -0.5
                            && tb.y + tb.height <= VP_H + 0.5,
                        "{btn_id}: tooltip {tb:?} overflows viewport {VP_W}x{VP_H}"
                    );
                });
                clear_hover(shell);
            };

        // 1. Docs Explorer floating toolbar: Move to trash tooltip, Close has none, disabled has none.
        let shell = ExplorerShell::open(
            VP_W as u32,
            VP_H as u32,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.shift_click("desktop.list.doc.doc-arch");
        shell.platform.advance_clock(Duration::from_millis(250));
        shell.window.request_frame();

        assert_top_tooltip(&shell, BAR_TIP, "desktop.explorer.trash", "Move to trash");
        hover_and_wait(&shell, "desktop.explorer.selection.close");
        assert!(
            !shell.contains(BAR_TIP),
            "close button must not show tooltip"
        );
        clear_hover(&shell);

        // Deselect to 0 items (enabled == false): trash button must not show tooltip.
        shell.click("desktop.list.doc.doc-arch");
        shell.window.request_frame();
        hover_and_wait(&shell, "desktop.explorer.trash");
        assert!(
            !shell.contains(BAR_TIP),
            "disabled floating toolbar button must not show tooltip"
        );
        clear_hover(&shell);

        // 2. Collections overview: Rename & Edit collection row tooltips + Delete bulk tooltip.
        shell.click("desktop.explorer.nav.collections");
        shell.window.request_frame();
        assert_top_tooltip(
            &shell,
            ROW_TIP,
            "desktop.explorer.overview.edit.col-rust-core",
            "Rename",
        );
        assert_top_tooltip(
            &shell,
            ROW_TIP,
            "desktop.explorer.overview.rules.col-rust-core",
            "Edit collection",
        );
        shell.shift_click("desktop.explorer.group.0");
        shell.platform.advance_clock(Duration::from_millis(250));
        shell.window.request_frame();
        assert_top_tooltip(
            &shell,
            BAR_TIP,
            "desktop.explorer.overview.selection.delete",
            "Delete",
        );
        hover_and_wait(&shell, "desktop.explorer.overview.selection.close");
        assert!(!shell.contains(BAR_TIP));
        clear_hover(&shell);

        // 3. Tags overview: Rename row tooltip.
        shell.click("desktop.explorer.nav.tags");
        shell.window.request_frame();
        assert_top_tooltip(
            &shell,
            ROW_TIP,
            "desktop.explorer.overview.edit.architecture",
            "Rename",
        );

        // 4. Trash floating toolbar: Restore it & Delete permanently tooltips, Close has none.
        shell.update(|view, _, cx| {
            assert!(view.state.store.trash_doc("doc-sync", 2_000_000_000_100));
            view.state.navigate_active_pane(DesktopRoute::Trash);
            cx.notify();
        });
        shell.window.request_frame();
        shell.click("desktop.trash.select.doc-sync");
        shell.platform.advance_clock(Duration::from_millis(250));
        shell.window.request_frame();
        assert_top_tooltip(
            &shell,
            BAR_TIP,
            "desktop.trash.restore_selected",
            "Restore it",
        );
        assert_top_tooltip(
            &shell,
            BAR_TIP,
            "desktop.trash.delete_selected",
            "Delete permanently",
        );
        hover_and_wait(&shell, "desktop.trash.select_done");
        assert!(!shell.contains(BAR_TIP));
    }

    #[test]
    fn fast_click_modal_suppresses_pending_floating_and_overview_tooltips() {
        use ui::{MouseButton, MouseDownEvent, MouseUpEvent};

        const BAR_TIP: &str = "desktop.selection.toolbar.tooltip";
        const ROW_TIP: &str = "desktop.explorer.overview.action.tooltip";

        let hover_100ms_then_click_in_place = |shell: &ExplorerShell, id: &str| {
            let b = shell.bounds(id);
            let pos = point(px(b.x + b.width * 0.5), px(b.y + b.height * 0.5));
            shell
                .window
                .dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }));
            shell.platform.advance_clock(Duration::from_millis(100));
            shell.platform.run_until_parked();
            shell.window.request_frame();
            shell
                .window
                .dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    position: pos,
                    button: MouseButton::Left,
                    ..Default::default()
                }));
            shell
                .window
                .dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    position: pos,
                    button: MouseButton::Left,
                    ..Default::default()
                }));
            shell.platform.advance_clock(Duration::from_millis(600));
            shell.platform.run_until_parked();
            shell.window.request_frame();
        };

        // 1. Docs Explorer floating toolbar -> Move to trash confirm modal.
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.shift_click("desktop.list.doc.doc-arch");
        shell.platform.advance_clock(Duration::from_millis(250));
        shell.window.request_frame();
        hover_100ms_then_click_in_place(&shell, "desktop.explorer.trash");
        assert!(shell.contains("desktop.trash_prompt"));
        assert!(
            !shell.contains(BAR_TIP),
            "pending Move to trash tooltip must not appear over delete confirmation"
        );

        // 2. Collections overview row -> Edit collection modal.
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.click("desktop.explorer.nav.collections");
        shell.window.request_frame();
        hover_100ms_then_click_in_place(&shell, "desktop.explorer.overview.rules.col-rust-core");
        assert!(shell.contains("desktop.collection_editor"));
        assert!(
            !shell.contains(ROW_TIP),
            "pending Edit collection tooltip must not appear over collection editor modal"
        );

        // 3. Collections overview row -> Rename collection prompt modal.
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.click("desktop.explorer.nav.collections");
        shell.window.request_frame();
        hover_100ms_then_click_in_place(&shell, "desktop.explorer.overview.edit.col-rust-core");
        assert!(shell.contains("desktop.collection_prompt"));
        assert!(
            !shell.contains(ROW_TIP),
            "pending Rename tooltip must not appear over collection prompt modal"
        );

        // 4. Tags overview floating toolbar -> Delete confirm modal.
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.click("desktop.explorer.nav.tags");
        shell.window.request_frame();
        shell.shift_click("desktop.explorer.group.0");
        shell.platform.advance_clock(Duration::from_millis(250));
        shell.window.request_frame();
        hover_100ms_then_click_in_place(&shell, "desktop.explorer.overview.selection.delete");
        assert!(shell.contains("desktop.explorer.overview.delete"));
        assert!(
            !shell.contains(BAR_TIP),
            "pending overview Delete tooltip must not appear over delete confirmation"
        );

        // 5. Trash floating toolbar -> Delete permanently confirm modal.
        let shell = ExplorerShell::open(
            1280,
            800,
            DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-05"),
        );
        shell.update(|view, _, cx| {
            assert!(view.state.store.trash_doc("doc-sync", 2_000_000_000_100));
            view.state.navigate_active_pane(DesktopRoute::Trash);
            cx.notify();
        });
        shell.window.request_frame();
        shell.click("desktop.trash.select.doc-sync");
        shell.platform.advance_clock(Duration::from_millis(250));
        shell.window.request_frame();
        hover_100ms_then_click_in_place(&shell, "desktop.trash.delete_selected");
        assert!(shell.contains("desktop.trash.confirm"));
        assert!(
            !shell.contains(BAR_TIP),
            "pending Trash Delete permanently tooltip must not appear over confirmation"
        );
    }
}
