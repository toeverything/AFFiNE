//! Desktop editor overlay context menu (right-click) and clipboard fallback toast.
//!
//! Renders a compact GPU-drawn context menu in both Page and Edgeless editing contexts
//! without modifying `packages/ui/ui`. Includes Copy, Cut, Paste (with a scheduler-timed
//! shortcut toast when platform clipboard read is unavailable), and Open Link / Copy Link
//! when right-clicking an inline link or Bookmark block.

use ui::{
    AnyElement, Bounds, Context, FocusHandle, Hsla, MouseButton, SharedString, div, point,
    prelude::*, px, size,
};
use ui_kit::notification::{LineToastPalette, line_toast_max_width, line_toast_surface};

use crate::{
    block_flow::FlowRect,
    i18n::{Key, Locale},
    theme::{Palette, TYPOGRAPHY},
};

use super::{
    OverlayEvent, OverlayHost, POPOVER_BORDER, POPOVER_EDGE_MARGIN, Presence, emit_val, icon,
    measured_popover, place,
};

/// Width of the desktop editor context menu in logical pixels.
pub const CONTEXT_MENU_WIDTH: f32 = 196.0;
/// Padding around context menu rows (concentric with `CONTEXT_MENU_RADIUS`).
pub const CONTEXT_MENU_PADDING: f32 = 4.0;
/// Outer corner radius of the context menu.
pub const CONTEXT_MENU_RADIUS: f32 = 8.0;
/// Height of one context menu row.
pub const CONTEXT_MENU_ROW_HEIGHT: f32 = 30.0;
/// Vertical space occupied by a separator between clipboard and link sections.
const CONTEXT_MENU_SEPARATOR_HEIGHT: f32 = 9.0;
/// Duration of the clipboard fallback toast in milliseconds on the scheduler clock.
pub const CONTEXT_TOAST_MS: u64 = 2_200;

/// Command executed when clicking a desktop context menu item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuAction {
    Copy,
    Cut,
    Paste,
    OpenLink(String),
    CopyLink(String),
}

impl ContextMenuAction {
    fn icon_name(&self) -> Option<&'static str> {
        match self {
            Self::Copy | Self::CopyLink(_) => Some(ui_tokens::icons::COPY.name),
            Self::OpenLink(_) => Some(ui_tokens::icons::OPEN_IN_NEW.name),
            Self::Cut | Self::Paste => None,
        }
    }
}

/// Open desktop right-click context menu state.
#[derive(Clone, Debug, PartialEq)]
pub struct ContextMenuState {
    /// Window-space cursor position where the menu was requested.
    pub anchor: (f32, f32),
    /// Pane viewport size when the menu opened; a change dismisses the fixed-anchor menu.
    pub opened_viewport: Option<(f32, f32)>,
    pub can_copy: bool,
    pub can_cut: bool,
    pub can_paste: bool,
    /// Optional URL hit at the right-click position (inline link mark or Bookmark block).
    pub link_url: Option<String>,
    /// Currently highlighted menu row index for keyboard navigation (`Up`/`Down`/`Enter`).
    pub selected: Option<usize>,
    pub presence: Presence,
    pub rect: Option<FlowRect>,
}

impl ContextMenuState {
    pub fn entries(&self) -> Vec<(bool, ContextMenuAction)> {
        let mut items = vec![
            (self.can_copy, ContextMenuAction::Copy),
            (self.can_cut, ContextMenuAction::Cut),
            (self.can_paste, ContextMenuAction::Paste),
        ];
        if let Some(url) = &self.link_url {
            items.push((true, ContextMenuAction::OpenLink(url.clone())));
            items.push((true, ContextMenuAction::CopyLink(url.clone())));
        }
        items
    }

    /// Move keyboard focus to the next (`forward = true`) or previous enabled row, wrapping around.
    pub fn step_selection(&mut self, forward: bool) -> bool {
        let entries = self.entries();
        let enabled: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter_map(|(i, (ok, _))| ok.then_some(i))
            .collect();
        let (Some(&first), Some(&last)) = (enabled.first(), enabled.last()) else {
            self.selected = None;
            return false;
        };
        let current = self
            .selected
            .and_then(|s| enabled.iter().position(|&i| i == s));
        let next = match (current, forward) {
            (Some(pos), true) => enabled.get(pos + 1).copied().unwrap_or(first),
            (Some(pos), false) => pos
                .checked_sub(1)
                .and_then(|prev| enabled.get(prev).copied())
                .unwrap_or(last),
            (None, true) => first,
            (None, false) => last,
        };
        self.selected = Some(next);
        true
    }

    /// Action of the currently keyboard-selected enabled row, if any.
    pub fn selected_action(&self) -> Option<ContextMenuAction> {
        let idx = self.selected?;
        let entries = self.entries();
        let (enabled, action) = entries.get(idx)?;
        enabled.then(|| action.clone())
    }

    /// Handle `Escape`/`Up`/`Down`/`Enter` for an open context menu.
    /// Returns `Some((close_menu, action))` when consumed.
    pub fn handle_key(&mut self, key: &str) -> Option<(bool, Option<ContextMenuAction>)> {
        if self.presence.closing {
            return None;
        }
        match key {
            "escape" => Some((true, None)),
            "down" | "up" => {
                self.step_selection(key == "down");
                Some((false, None))
            }
            "enter" => Some((true, self.selected_action())),
            _ => None,
        }
    }
}

/// Transient non-blocking toast shown when Paste cannot read the platform clipboard directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextToast {
    pub message: String,
    pub generation: u64,
}

/// Place a context menu anchored at `(anchor_x, anchor_y)` inside `viewport`, flipping
/// horizontally or vertically when it would overflow the viewport edge margins.
pub fn place_context_menu(
    anchor: (f32, f32),
    menu_size: (f32, f32),
    viewport: FlowRect,
    edge_margin: f32,
) -> FlowRect {
    let (w, h) = menu_size;
    let min_x = viewport.x + edge_margin;
    let max_x = (viewport.right() - edge_margin - w).max(min_x);
    let min_y = viewport.y + edge_margin;
    let max_y = (viewport.bottom() - edge_margin - h).max(min_y);

    let x = if anchor.0 + w <= viewport.right() - edge_margin {
        anchor.0
    } else {
        anchor.0 - w
    }
    .clamp(min_x, max_x)
    .round();

    let y = if anchor.1 + h <= viewport.bottom() - edge_margin {
        anchor.1
    } else {
        anchor.1 - h
    }
    .clamp(min_y, max_y)
    .round();

    FlowRect::new(x, y, w, h)
}

/// Render the desktop right-click context menu when open or fading out.
pub(super) fn render_context_menu<V: OverlayHost>(
    menu: &mut ContextMenuState,
    viewport: FlowRect,
    focus_handle: Option<&FocusHandle>,
    palette: &Palette,
    locale: Locale,
    now_ms: f64,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    menu.rect = None;
    let progress = menu.presence.progress(now_ms);
    if menu.presence.closing && progress <= 0.0 {
        return None;
    }
    let interactive = !menu.presence.closing;
    let progress = if interactive {
        progress.max(0.01)
    } else {
        progress
    };

    let has_link = menu.link_url.is_some();
    let row_count = 3 + if has_link { 2 } else { 0 };
    let sep_h = if has_link {
        CONTEXT_MENU_SEPARATOR_HEIGHT
    } else {
        0.0
    };
    let width = CONTEXT_MENU_WIDTH
        .min((viewport.w - 2.0 * POPOVER_EDGE_MARGIN).max(120.0))
        .floor();
    let height = (2.0 * (CONTEXT_MENU_PADDING + POPOVER_BORDER)
        + row_count as f32 * CONTEXT_MENU_ROW_HEIGHT
        + sep_h)
        .round();
    let rect = place_context_menu(menu.anchor, (width, height), viewport, POPOVER_EDGE_MARGIN);
    menu.rect = Some(rect);

    let row_radius = CONTEXT_MENU_RADIUS - CONTEXT_MENU_PADDING;
    let hover_bg = palette.hover;
    let selected_idx = menu.selected;
    let make_row = |idx: usize,
                    id: &'static str,
                    snap_id: ui::SnapshotId,
                    label: &'static str,
                    shortcut: Option<&'static str>,
                    enabled: bool,
                    action: ContextMenuAction,
                    cx: &mut Context<V>| {
        let is_selected = interactive && enabled && selected_idx == Some(idx);
        let fg = if enabled {
            palette.text_primary
        } else {
            palette.placeholder
        };
        let icon_fg = if enabled {
            palette.icon
        } else {
            palette.placeholder
        };
        let icon_name = action.icon_name();
        let mut row = div()
            .id(id)
            .w_full()
            .h(px(CONTEXT_MENU_ROW_HEIGHT))
            .px(px(8.0))
            .rounded(px(row_radius))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(TYPOGRAPHY.font_sm_px))
            .text_color(fg)
            .when(is_selected, |el| el.bg(hover_bg))
            .snapshot(snap_id, Some(ui::snap_id!("overlay.context_menu")))
            .snapshot_focused(is_selected)
            .snapshot_text(label);
        if interactive && enabled {
            row = row
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(emit_val(
                    cx,
                    OverlayEvent::ContextMenuAction(action.clone()),
                ));
        }
        let mut left = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .gap(px(8.0));
        if let Some(name) = icon_name {
            left = left.child(icon(name, 16.0, icon_fg));
        } else {
            left = left.child(div().flex_none().w(px(16.0)).h(px(16.0)));
        }
        left = left.child(label);
        row = row.child(left);
        if let Some(hint) = shortcut {
            row = row.child(
                div()
                    .text_size(px(TYPOGRAPHY.font_xs_px))
                    .text_color(palette.text_secondary)
                    .child(hint),
            );
        }
        row
    };

    let mut root = place(rect)
        .id("editor-context-menu")
        .when_some(focus_handle, |el, fh| el.track_focus(fh))
        .flex()
        .flex_col()
        .p(px(CONTEXT_MENU_PADDING))
        .rounded(px(CONTEXT_MENU_RADIUS))
        .bg(palette.panel)
        .border_1()
        .border_color(palette.border)
        .shadow(
            palette
                .theme
                .shadows("--affine-overlay-panel-shadow")
                .into(),
        )
        .opacity(progress)
        .snapshot(
            ui::snap_id!("overlay.context_menu"),
            Some(ui::snap_id!("root.canvas")),
        )
        .snapshot_focused(interactive);
    if interactive {
        root = root
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(emit_val(cx, OverlayEvent::CloseContextMenu));
    }

    root = root
        .child(make_row(
            0,
            "ctx-copy",
            ui::snap_id!("overlay.context_menu.copy"),
            Key::EditorCommonCopy.t(locale),
            Some("Ctrl/Cmd+C"),
            menu.can_copy,
            ContextMenuAction::Copy,
            cx,
        ))
        .child(make_row(
            1,
            "ctx-cut",
            ui::snap_id!("overlay.context_menu.cut"),
            Key::EditorContextMenuCut.t(locale),
            Some("Ctrl/Cmd+X"),
            menu.can_cut,
            ContextMenuAction::Cut,
            cx,
        ))
        .child(make_row(
            2,
            "ctx-paste",
            ui::snap_id!("overlay.context_menu.paste"),
            Key::EditorContextMenuPaste.t(locale),
            Some("Ctrl/Cmd+V"),
            menu.can_paste,
            ContextMenuAction::Paste,
            cx,
        ));

    if let Some(url) = &menu.link_url {
        root = root
            .child(div().w_full().h(px(1.0)).my(px(4.0)).bg(palette.border))
            .child(make_row(
                3,
                "ctx-open-link",
                ui::snap_id!("overlay.context_menu.open_link"),
                Key::EditorContextMenuOpenLink.t(locale),
                None,
                true,
                ContextMenuAction::OpenLink(url.clone()),
                cx,
            ))
            .child(make_row(
                4,
                "ctx-copy-link",
                ui::snap_id!("overlay.context_menu.copy_link"),
                Key::EditorContextMenuCopyLink.t(locale),
                None,
                true,
                ContextMenuAction::CopyLink(url.clone()),
                cx,
            ));
    }

    Some(root.into_any_element())
}

/// Background and foreground colors of the inverted borderless toast pill, matching
/// JS `0.27.5` `packages/frontend/component/src/ui/toast/toast.ts:78-84` (`--affine-tooltip`
/// surface with `--affine-white` text in both light and dark themes).
pub(crate) fn context_toast_colors(palette: &Palette) -> (Hsla, Hsla) {
    let bg = palette
        .theme
        .css_var("--affine-tooltip")
        .unwrap_or(palette.text_primary);
    let fg = palette
        .theme
        .css_var("--affine-white")
        .unwrap_or(palette.panel);
    (bg, fg)
}

/// Render the transient toast centered near the bottom of the viewport, avoiding soft-keyboard
/// and mobile toolbar insets. The text wraps inside `min(480, viewport width - 32)` px on the
/// shared line toast surface of `ui_kit`, aligned with JS `0.27.5` `toast.ts:78-84`.
pub(super) fn render_context_toast(
    toast: &ContextToast,
    viewport: FlowRect,
    bottom_clearance: f32,
    palette: &Palette,
) -> AnyElement {
    let (background, foreground) = context_toast_colors(palette);
    let surface_palette = LineToastPalette {
        background,
        foreground,
        shadow: palette.theme.shadows("--affine-float-button-shadow"),
    };
    let message = SharedString::from(toast.message.clone());
    let max_w = line_toast_max_width(viewport.w);
    let max_h = (viewport.h - 2.0 * POPOVER_EDGE_MARGIN).max(40.0);
    let pill = line_toast_surface(message.clone(), &surface_palette, max_w)
        .id("editor-context-toast")
        .snapshot(
            ui::snap_id!("overlay.context_menu.toast"),
            Some(ui::snap_id!("root.canvas")),
        )
        .snapshot_text(message);
    measured_popover(pill, move |measured| {
        let w = f32::from(measured.width);
        let h = f32::from(measured.height);
        let x = (viewport.x + (viewport.w - w) * 0.5)
            .clamp(
                viewport.x + POPOVER_EDGE_MARGIN,
                (viewport.right() - POPOVER_EDGE_MARGIN - w).max(viewport.x + POPOVER_EDGE_MARGIN),
            )
            .round();
        let y = (viewport.bottom() - bottom_clearance - h - 16.0)
            .clamp(
                viewport.y + POPOVER_EDGE_MARGIN,
                (viewport.bottom() - POPOVER_EDGE_MARGIN - h).max(viewport.y + POPOVER_EDGE_MARGIN),
            )
            .round();
        Some(Bounds::new(point(px(x), px(y)), size(px(w), px(h))))
    })
    .max_width(px(max_w))
    .max_height(px(max_h))
    .into_any_element()
}

impl super::Overlays {
    /// Open or reopen the desktop right-click context menu at pane-local `anchor`, recording
    /// `viewport_size` so a subsequent viewport resize dismisses the fixed-anchor menu cleanly.
    #[allow(clippy::too_many_arguments)]
    pub fn open_context_menu(
        &mut self,
        anchor: (f32, f32),
        viewport_size: (f32, f32),
        can_copy: bool,
        can_cut: bool,
        can_paste: bool,
        link_url: Option<String>,
        now_ms: f64,
    ) {
        let presence = match self.context_menu.take() {
            Some(menu) => menu.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        self.context_menu = Some(ContextMenuState {
            anchor,
            opened_viewport: Some(viewport_size),
            can_copy,
            can_cut,
            can_paste,
            link_url,
            selected: None,
            presence,
            rect: None,
        });
    }

    /// Idempotently close the fixed-anchor context menu if the pane viewport size changed since
    /// it opened. Returns `true` only on the transition that dismisses an open menu.
    pub fn dismiss_context_menu_if_viewport_changed(&mut self, viewport_size: (f32, f32)) -> bool {
        let Some(menu) = self.context_menu.as_ref() else {
            return false;
        };
        let Some(opened) = menu.opened_viewport else {
            return false;
        };
        if (opened.0 - viewport_size.0).abs() > 0.5 || (opened.1 - viewport_size.1).abs() > 0.5 {
            self.context_menu = None;
            true
        } else {
            false
        }
    }

    /// Dismiss the desktop right-click context menu with a fade-out transition.
    pub fn close_context_menu(&mut self, now_ms: f64) -> bool {
        match self
            .context_menu
            .as_mut()
            .filter(|menu| !menu.presence.closing)
        {
            Some(menu) => {
                menu.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    /// Active (non-closing) desktop right-click context menu.
    pub fn context_menu(&self) -> Option<&ContextMenuState> {
        self.context_menu
            .as_ref()
            .filter(|menu| !menu.presence.closing)
    }

    /// Show a transient clipboard fallback toast and return its generation token.
    pub fn show_context_toast(&mut self, message: impl Into<String>) -> u64 {
        self.context_toast_generation += 1;
        let generation = self.context_toast_generation;
        self.context_toast = Some(ContextToast {
            message: message.into(),
            generation,
        });
        generation
    }

    /// Expire the context toast if its generation matches.
    pub fn context_toast_expired(&mut self, generation: u64) -> bool {
        if self
            .context_toast
            .as_ref()
            .is_some_and(|toast| toast.generation == generation)
        {
            self.context_toast = None;
            return true;
        }
        false
    }

    /// Active context toast message, if any.
    pub fn context_toast_message(&self) -> Option<&str> {
        self.context_toast
            .as_ref()
            .map(|toast| toast.message.as_str())
    }

    /// Render the desktop context menu and clipboard toast.
    #[allow(clippy::too_many_arguments)]
    pub fn context_overlays<V: OverlayHost>(
        &mut self,
        window_size: (f32, f32),
        menu_focus: Option<&FocusHandle>,
        palette: &Palette,
        locale: Locale,
        now_ms: f64,
        window: &mut ui::Window,
        cx: &mut Context<V>,
    ) -> Vec<AnyElement> {
        self.dismiss_context_menu_if_viewport_changed(window_size);
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.presence.gone(now_ms))
        {
            self.context_menu = None;
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.presence.in_flight(now_ms) || m.presence.closing)
        {
            window.request_animation_frame();
        }
        let viewport = FlowRect::new(
            0.0,
            crate::TOPBAR_HEIGHT,
            window_size.0,
            (window_size.1 - crate::TOPBAR_HEIGHT).max(0.0),
        );
        let mut elements = Vec::new();
        if let Some(menu) = self.context_menu.as_mut() {
            elements.extend(render_context_menu(
                menu, viewport, menu_focus, palette, locale, now_ms, cx,
            ));
        }
        let kb_clearance = self.keyboard_toolbar_reserved_height(window_size.1);
        let bottom_clearance = kb_clearance.max(48.0);
        if let Some(toast) = self.context_toast.as_ref() {
            elements.push(render_context_toast(
                toast,
                viewport,
                bottom_clearance,
                palette,
            ));
        }
        elements
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_menu_link_actions_use_their_own_icons() {
        let url = "https://example.com".to_string();
        assert_eq!(
            ContextMenuAction::OpenLink(url.clone()).icon_name(),
            Some("OpenInNewIcon"),
        );
        assert_eq!(
            ContextMenuAction::CopyLink(url).icon_name(),
            Some("CopyIcon")
        );
    }

    #[test]
    fn context_menu_clamps_and_flips_near_edges() {
        let vp = FlowRect::new(0.0, 52.0, 1280.0, 748.0);
        let size = (196.0, 100.0);

        // Normal interior position stays anchored to cursor.
        let mid = place_context_menu((400.0, 300.0), size, vp, 8.0);
        assert_eq!(mid, FlowRect::new(400.0, 300.0, 196.0, 100.0));

        // Near bottom-right corner flips left and above cursor while staying inside margins.
        let corner = place_context_menu((1260.0, 780.0), size, vp, 8.0);
        assert!(corner.right() <= vp.right() - 8.0);
        assert!(corner.bottom() <= vp.bottom() - 8.0);
        assert!(corner.x >= vp.x + 8.0);
        assert!(corner.y >= vp.y + 8.0);

        // Above top bar clamps below top bar + margin.
        let top = place_context_menu((10.0, 20.0), size, vp, 8.0);
        assert_eq!(top.y, 60.0);
    }

    #[test]
    fn context_menu_viewport_resize_dismissal_is_idempotent() {
        let mut overlays = super::super::Overlays::new();
        overlays.open_context_menu(
            (120.0, 140.0),
            (1280.0, 800.0),
            true,
            false,
            true,
            None,
            0.0,
        );
        assert!(overlays.context_menu().is_some());
        // Unchanged viewport keeps menu open.
        assert!(!overlays.dismiss_context_menu_if_viewport_changed((1280.0, 800.0)));
        assert!(overlays.context_menu().is_some());
        // Resized viewport dismisses once and is idempotent on repeated calls.
        assert!(overlays.dismiss_context_menu_if_viewport_changed((960.0, 800.0)));
        assert!(overlays.context_menu().is_none());
        assert!(!overlays.dismiss_context_menu_if_viewport_changed((960.0, 800.0)));
    }

    #[test]
    fn context_toast_is_an_inverted_capsule_that_wraps_in_narrow_windows() {
        use crate::theme::{PlaygroundTheme, register_bundled_fonts};
        use ui::{
            AppContext, Application, Bounds, HeadlessPlatform, Render, WindowBounds, WindowOptions,
        };

        fn relative_luminance(c: ui::Hsla) -> f32 {
            let rgba: ui::Rgba = c.into();
            let lin = |ch: f32| {
                if ch <= 0.03928 {
                    ch / 12.92
                } else {
                    ((ch + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(rgba.r) + 0.7152 * lin(rgba.g) + 0.0722 * lin(rgba.b)
        }

        fn contrast_ratio(a: ui::Hsla, b: ui::Hsla) -> f32 {
            let la = relative_luminance(a);
            let lb = relative_luminance(b);
            let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
            (hi + 0.05) / (lo + 0.05)
        }

        struct ToastHost(PlaygroundTheme, &'static str, f32);
        impl Render for ToastHost {
            fn render(&mut self, _: &mut ui::Window, _: &mut Context<Self>) -> impl IntoElement {
                let palette = self.0.palette();
                let toast = ContextToast {
                    message: self.1.into(),
                    generation: 1,
                };
                let vp = FlowRect::new(0.0, 52.0, self.2, 748.0);
                div()
                    .relative()
                    .size_full()
                    .child(render_context_toast(&toast, vp, 48.0, &palette))
            }
        }

        const LONG: &str =
            "The presentation requires at least 1 frame. You can firstly create a frame.";
        // (window width, message, width range, height range): the long message on a phone
        // wraps inside 16 px side gaps instead of overflowing the window.
        let cases = [
            (
                1280.0,
                "Use Ctrl/Cmd+V to paste",
                (120.0, 480.0),
                (34.0, 56.0),
            ),
            (390.0, LONG, (300.0, 358.0), (57.0, 120.0)),
        ];
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let palette = theme.palette();
            let (bg, fg) = context_toast_colors(&palette);
            assert_eq!(bg, palette.theme.css_var("--affine-tooltip").unwrap());
            assert_eq!(fg, palette.theme.css_var("--affine-white").unwrap());
            let ratio = contrast_ratio(bg, fg);
            assert!(
                ratio >= 15.0,
                "{theme:?}: inverted toast pill contrast must be >= 15:1, got {ratio:.2}"
            );

            for (vw, message, (min_w, max_w), (min_h, max_h)) in cases {
                let platform = HeadlessPlatform::new(vw as u32, 800, 1.0);
                let app = Application::with_platform(platform.clone()).run_embedded(|cx| {
                    register_bundled_fonts(cx).expect("register fonts");
                });
                let win = app
                    .update(|cx| {
                        cx.open_window(
                            WindowOptions {
                                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                    point(px(0.0), px(0.0)),
                                    size(px(vw), px(800.0)),
                                ))),
                                ..Default::default()
                            },
                            |_, cx| cx.new(|_| ToastHost(theme, message, vw)),
                        )
                    })
                    .expect("open window");
                let hw = platform.windows().into_iter().next().expect("window");
                platform.run_until_parked();
                hw.request_frame();
                platform.run_until_parked();
                let bounds = app.update(|cx| {
                    win.update(cx, |_, w, _| {
                        w.frame_snapshot().elements["overlay.context_menu.toast"].bounds
                    })
                    .expect("snapshot")
                });
                assert!(
                    bounds.width > min_w && bounds.width <= max_w,
                    "{theme:?} {vw}: toast width should size to text within {max_w}px, got {}",
                    bounds.width
                );
                assert!(
                    bounds.height >= min_h && bounds.height <= max_h,
                    "{theme:?} {vw}: toast height should be in {min_h}..={max_h}, got {}",
                    bounds.height
                );
                let center_x = bounds.x + bounds.width * 0.5;
                assert!(
                    (center_x - vw * 0.5).abs() <= 2.0,
                    "{theme:?} {vw}: toast should stay centered, got center_x={center_x}"
                );
            }
        }
    }
}
