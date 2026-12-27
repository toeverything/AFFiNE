use blocksuite_editor::i18n::Key;
use ui::{
    AnyElement, BorderStyle, Bounds, Corners, Edges, FontWeight, SharedString, TextRun, Window,
    canvas, div, point, prelude::*, px, size,
};

use crate::{
    PILL_EDGELESS_X, PILL_PAGE_X, PILL_WIDTH, PlaygroundMode, PlaygroundTheme, PlaygroundView,
    THEME_TOGGLE_SIZE, TOPBAR_EDGE,
    block_flow::RemotePresence,
    theme::{FONT_SANS, Palette},
};

impl PlaygroundView {
    pub(super) fn render_mode_switcher(
        &mut self,
        palette: &Palette,
        left: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let now_ms = self.now_ms(cx);
        let raw_indicator_x = self.indicator_x(now_ms);
        if let Some(motion) = self.pill_motion {
            if motion.is_finished(now_ms) {
                self.pill_motion = None;
            } else {
                window.request_animation_frame();
            }
        }
        let indicator_x = raw_indicator_x.round() as f32;
        let is_page = self.mode == PlaygroundMode::Page;
        let is_edgeless = self.mode == PlaygroundMode::Edgeless;
        let locale = self.locale;

        let indicator = div()
            .absolute()
            .left(px(indicator_x))
            .top(px(4.0))
            .w(px(86.0))
            .h(px(26.0))
            .rounded(px(6.0))
            .bg(palette.background)
            .border_1()
            .border_color(palette.brand)
            .snapshot(
                ui::snap_id!("chrome.mode_switcher.indicator"),
                Some(ui::snap_id!("chrome.mode_switcher")),
            );

        let segment = |id: &'static str, x: f64, active: bool| {
            div()
                .id(id)
                .absolute()
                .left(px(x as f32))
                .top(px(4.0))
                .w(px(86.0))
                .h(px(26.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(if active {
                    palette.text_primary
                } else {
                    palette.text_secondary
                })
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
        };

        let page_button = segment("mode-page", PILL_PAGE_X, is_page)
            .on_click(cx.listener(|this, _, window, cx| {
                this.edgeless_camera_transition = None;
                let now_ms = this.now_ms(cx);
                this.overlays.close_context_menu(now_ms);
                this.set_mode(PlaygroundMode::Page, window, cx);
            }))
            .snapshot(
                ui::snap_id!("chrome.mode_switcher.page"),
                Some(ui::snap_id!("chrome.mode_switcher")),
            )
            .snapshot_focused(is_page)
            .snapshot_text(Key::EditorModeSwitcherPage.t(locale))
            .child(Key::EditorModeSwitcherPage.t(locale));

        let edgeless_button = segment("mode-edgeless", PILL_EDGELESS_X, is_edgeless)
            .on_click(cx.listener(|this, _, window, cx| {
                let now_ms = this.now_ms(cx);
                this.overlays.close_context_menu(now_ms);
                this.set_mode(PlaygroundMode::Edgeless, window, cx);
            }))
            .snapshot(
                ui::snap_id!("chrome.mode_switcher.edgeless"),
                Some(ui::snap_id!("chrome.mode_switcher")),
            )
            .snapshot_focused(is_edgeless)
            .snapshot_text(Key::EditorModeSwitcherEdgeless.t(locale))
            .child(Key::EditorModeSwitcherEdgeless.t(locale));

        div()
            .absolute()
            .left(px(left))
            .top(px(8.0))
            .w(px(PILL_WIDTH))
            .h(px(36.0))
            .p(px(4.0))
            .rounded(px(10.0))
            .bg(palette.background_secondary)
            .border_1()
            .border_color(palette.border)
            .snapshot(
                ui::snap_id!("chrome.mode_switcher"),
                Some(ui::snap_id!("chrome.topbar")),
            )
            .child(indicator)
            .child(page_button)
            .child(edgeless_button)
    }

    pub(super) fn render_theme_toggle(
        &self,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let ink = palette.text_primary;
        let hover = palette.hover;
        div()
            .id("theme-toggle")
            .flex_none()
            .w(px(THEME_TOGGLE_SIZE))
            .h(px(THEME_TOGGLE_SIZE))
            .rounded(px(8.0))
            .bg(palette.background)
            .border_1()
            .border_color(palette.border)
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| {
                let next = this.theme.toggled();
                this.set_theme(next, cx);
            }))
            .snapshot(
                ui::snap_id!("chrome.theme_toggle"),
                Some(ui::snap_id!("chrome.topbar")),
            )
            .snapshot_text(
                match self.theme {
                    PlaygroundTheme::Light => Key::EditorThemeToggleLight,
                    PlaygroundTheme::Dark => Key::EditorThemeToggleDark,
                }
                .t(self.locale),
            )
            .child(
                // Contrast glyph: a ring whose left half is filled.
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let glyph = Bounds::new(
                            point(
                                bounds.origin.x + (bounds.size.width - px(14.0)) / 2.0,
                                bounds.origin.y + (bounds.size.height - px(14.0)) / 2.0,
                            ),
                            size(px(14.0), px(14.0)),
                        );
                        window.paint_quad(ui::quad(
                            glyph,
                            Corners::all(px(7.0)),
                            ui::transparent_black(),
                            Edges::all(px(1.5)),
                            ink,
                            BorderStyle::Solid,
                        ));
                        window.paint_quad(ui::quad(
                            Bounds::new(glyph.origin, size(px(7.0), px(14.0))),
                            Corners {
                                top_left: px(7.0),
                                top_right: px(0.0),
                                bottom_right: px(0.0),
                                bottom_left: px(7.0),
                            },
                            ink,
                            Edges::all(px(0.0)),
                            ui::transparent_black(),
                            BorderStyle::Solid,
                        ));
                    },
                )
                .size_full(),
            )
    }

    /// Presence badges that fit in `available` px: name pills on regular viewports,
    /// initials on narrow ones, and a `+N` chip for collaborators that do not fit.
    pub(super) fn render_presence(
        presences: &[RemotePresence],
        palette: &Palette,
        available: f32,
        compact: bool,
        window: &Window,
    ) -> Vec<AnyElement> {
        const NAME_MAX: f32 = 72.0;
        let slot = if compact {
            32.0
        } else {
            8.0 + 8.0 + 6.0 + NAME_MAX + 10.0 + 8.0
        };
        let capacity = ((available / slot).floor().max(0.0) as usize).min(3);
        if capacity == 0 || presences.is_empty() {
            return Vec::new();
        }
        let shown = if presences.len() > capacity {
            capacity - 1
        } else {
            presences.len()
        };
        let mut badges = Vec::new();
        let hidden = presences.len() - shown;
        if hidden > 0 {
            badges.push(
                div()
                    .flex_none()
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(12.0))
                    .bg(palette.background_secondary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .snapshot(
                        ui::snap_id!("chrome.presence.more"),
                        Some(ui::snap_id!("chrome.topbar")),
                    )
                    .snapshot_text(ui::snap_id!("+{hidden}"))
                    .child(format!("+{hidden}"))
                    .into_any_element(),
            );
        }
        for presence in &presences[..shown] {
            let id = ui::snap_id!("chrome.presence.{}", presence.client_id);
            let name = SharedString::from(presence.name.clone());
            let badge = if compact {
                let initial: String = presence
                    .name
                    .chars()
                    .find(|ch| ch.is_alphanumeric())
                    .map(|ch| ch.to_uppercase().collect())
                    .unwrap_or_else(|| "?".to_string());
                div()
                    .flex_none()
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(12.0))
                    .bg(presence.color)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.on_accent)
                    .snapshot(id, Some(ui::snap_id!("chrome.topbar")))
                    .snapshot_text(name)
                    .child(initial)
            } else {
                // The name box gets an explicit whole-pixel width so the pill stays on
                // the pixel grid whatever the name measures.
                let mut font = ui::font(FONT_SANS);
                font.weight = FontWeight::MEDIUM;
                let measured = window.text_system().shape_line(
                    name.clone(),
                    px(12.0),
                    &[TextRun {
                        len: name.len(),
                        font,
                        color: palette.text_primary,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                let name_width = f32::from(measured.width()).ceil().min(NAME_MAX);
                div()
                    .flex_none()
                    .h(px(24.0))
                    .pl(px(8.0))
                    .pr(px(10.0))
                    .rounded(px(12.0))
                    .bg(presence.color.opacity(0.14))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .snapshot(id, Some(ui::snap_id!("chrome.topbar")))
                    .snapshot_text(name.clone())
                    .child(
                        div()
                            .flex_none()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded(px(4.0))
                            .bg(presence.color),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(name_width))
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .child(name),
                    )
            };
            badges.push(badge.into_any_element());
        }
        badges
    }

    pub(super) fn render_topbar(
        &mut self,
        palette: &Palette,
        viewport_width: f32,
        presences: &[RemotePresence],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let switcher_left = ((viewport_width - PILL_WIDTH) / 2.0).floor().max(0.0);
        let mode_switcher = self.render_mode_switcher(palette, switcher_left, window, cx);
        let doc_panel_toggle = self.render_doc_panel_toggle(palette, viewport_width < 440.0, cx);
        let theme_toggle = self.render_theme_toggle(palette, cx);
        let presence_room = viewport_width
            - TOPBAR_EDGE
            - THEME_TOGGLE_SIZE
            - 8.0
            - (switcher_left + PILL_WIDTH + 8.0);
        let badges = Self::render_presence(
            presences,
            palette,
            presence_room,
            viewport_width < 720.0,
            window,
        );
        let topbar_h = self.topbar_height();
        div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(topbar_h))
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .snapshot(
                ui::snap_id!("chrome.topbar"),
                Some(ui::snap_id!("root.canvas")),
            )
            .child(
                div()
                    .absolute()
                    .left(px(TOPBAR_EDGE))
                    .top(px(0.0))
                    .h(px(topbar_h - 1.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(doc_panel_toggle)
                    .children(self.render_nav_back(palette, cx)),
            )
            .child(mode_switcher)
            .child(
                div()
                    .absolute()
                    .right(px(TOPBAR_EDGE))
                    .top(px(0.0))
                    .h(px(topbar_h - 1.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .children(badges)
                    .child(theme_toggle),
            )
            .into_any_element()
    }
}
